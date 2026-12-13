//! Native macOS credential storage for the desktop quick-unlock lifecycle.

use std::{
    ffi::{c_char, CStr, CString},
    os::fd::{FromRawFd, OwnedFd},
    ptr,
};

use vault_api::desktop_session::{IssuedQuickUnlock, QuickUnlockCredential};
use zeroize::Zeroizing;

const CREDENTIAL_SIZE: usize = 32;
const ACCESS_GROUP_SIZE: usize = b"1234567890.dev.akei9.arca\0".len();

mod activation;
pub(crate) use activation::{start, TouchId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainError {
    Unavailable,
    Missing,
    InteractionRequired,
    Cancelled,
    AuthenticationFailed,
    Duplicate,
    InvalidCredential,
    InvalidEnrollment,
    OperationFailed,
    StaleItemCleanupFailed,
}

/// Owns the exclusive per-user guard. Keep this value for the app's whole run.
/// Taking the guard precedes all cleanup and credential operations.
pub struct TouchIdKeychain {
    access_group: CString,
    _instance_guard: OwnedFd,
}

impl TouchIdKeychain {
    /// Verify the signed process, acquire the exclusive guard, and remove stale
    /// process-only items without retrieving their credentials or prompting.
    pub fn open() -> Result<Self, KeychainError> {
        if cfg!(debug_assertions) || tauri::is_dev() {
            return Err(KeychainError::Unavailable);
        }
        let keychain = Self {
            access_group: signed_access_group()?,
            _instance_guard: lock_instance()?,
        };
        keychain.run(Operation::Probe)?;
        ignore_missing(keychain.run(Operation::DeleteAll))
            .map_err(|_| KeychainError::StaleItemCleanupFailed)?;
        Ok(keychain)
    }

    /// Store the wrapping key before confirming enrollment in the Rust session.
    pub fn store(&self, issued: &IssuedQuickUnlock) -> Result<(), KeychainError> {
        let account = enrollment_account(&issued.enrollment_id)?;
        self.run(Operation::Add(&account, issued.credential.expose_secret()))
    }

    fn biometry_available(&self) -> bool {
        self.run(Operation::BiometryAvailable).is_ok()
    }

    /// Determine whether to offer an unlock attempt without prompting or reading the key.
    pub fn can_offer_unlock(&self, enrollment_id: &str) -> Result<bool, KeychainError> {
        let account = enrollment_account(enrollment_id)?;
        inspection_allows_prompt(self.run(Operation::Inspect(&account)))
    }

    /// Retrieve a credential after an explicit user action. This can block for
    /// the system Touch ID prompt and belongs on a native worker thread.
    pub fn retrieve(&self, enrollment_id: &str) -> Result<QuickUnlockCredential, KeychainError> {
        let account = enrollment_account(enrollment_id)?;
        let mut bytes = Zeroizing::new(vec![0; CREDENTIAL_SIZE]);
        let output = bytes
            .first_chunk_mut()
            .ok_or(KeychainError::InvalidCredential)?;
        self.run(Operation::Read(&account, output))?;
        QuickUnlockCredential::from_bytes(std::mem::take(&mut *bytes))
            .ok_or(KeychainError::InvalidCredential)
    }

    /// Delete an item after retiring its Rust record. A missing item is already clean.
    pub fn delete(&self, enrollment_id: &str) -> Result<(), KeychainError> {
        let account = enrollment_account(enrollment_id)?;
        ignore_missing(self.run(Operation::Delete(&account)))
    }
}

fn enrollment_account(id: &str) -> Result<CString, KeychainError> {
    let canonical = id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        });
    if !canonical {
        return Err(KeychainError::InvalidEnrollment);
    }
    CString::new(id).map_err(|_| KeychainError::InvalidEnrollment)
}

fn ignore_missing(result: Result<(), KeychainError>) -> Result<(), KeychainError> {
    match result {
        Err(KeychainError::Missing) => Ok(()),
        result => result,
    }
}

fn inspection_allows_prompt(result: Result<(), KeychainError>) -> Result<bool, KeychainError> {
    match result {
        // macOS may require authentication even for the attributes of a protected item.
        // This only permits offering a button. Retrieval still requires its Keychain ACL.
        Ok(()) | Err(KeychainError::InteractionRequired) => Ok(true),
        Err(KeychainError::Missing) => Ok(false),
        Err(error) => Err(error),
    }
}

// OSStatus constants from the macOS SDK's Security/SecBase.h.
fn status_result(status: i32) -> Result<(), KeychainError> {
    match status {
        0 => Ok(()),
        -128 => Err(KeychainError::Cancelled),
        -25291 | -34018 => Err(KeychainError::Unavailable),
        -25308 => Err(KeychainError::InteractionRequired),
        -25293 => Err(KeychainError::AuthenticationFailed),
        -25299 => Err(KeychainError::Duplicate),
        -25300 => Err(KeychainError::Missing),
        -26275 => Err(KeychainError::InvalidCredential),
        _ => Err(KeychainError::OperationFailed),
    }
}

// Keep this operation order in sync with ArcaKeychainOperation in the native bridge.
#[repr(u32)]
enum NativeOperation {
    Add,
    Inspect,
    Read,
    Delete,
    DeleteAll,
    Probe,
    BiometryAvailable,
}

enum Operation<'a> {
    Add(&'a CStr, &'a [u8; CREDENTIAL_SIZE]),
    Inspect(&'a CStr),
    Read(&'a CStr, &'a mut [u8; CREDENTIAL_SIZE]),
    Delete(&'a CStr),
    DeleteAll,
    Probe,
    BiometryAvailable,
}

extern "C" {
    fn arca_touch_id_signed_access_group(group: *mut c_char) -> bool;
    fn arca_touch_id_lock_instance() -> i32;
    fn arca_touch_id_keychain(
        operation: NativeOperation,
        group: *const c_char,
        account: *const c_char,
        input: *const u8,
        output: *mut u8,
    ) -> i32;
}

fn signed_access_group() -> Result<CString, KeychainError> {
    let mut group = [0; ACCESS_GROUP_SIZE];
    // SAFETY: the native call writes at most ACCESS_GROUP_SIZE bytes and retains no pointer.
    let verified = unsafe { arca_touch_id_signed_access_group(group.as_mut_ptr().cast()) }; // nosemgrep: arca.no-custom-rust-unsafe
    if !verified {
        return Err(KeychainError::Unavailable);
    }
    CString::from_vec_with_nul(group.to_vec()).map_err(|_| KeychainError::Unavailable)
}

fn lock_instance() -> Result<OwnedFd, KeychainError> {
    // SAFETY: the native function has no arguments and returns a fresh owned fd or -1.
    let fd = unsafe { arca_touch_id_lock_instance() }; // nosemgrep: arca.no-custom-rust-unsafe
    if fd < 0 {
        return Err(KeychainError::Unavailable);
    }
    // SAFETY: ownership of the unique live descriptor moves to Rust on success.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) }) // nosemgrep: arca.no-custom-rust-unsafe
}

impl TouchIdKeychain {
    fn run(&self, operation: Operation<'_>) -> Result<(), KeychainError> {
        let no_input = ptr::null();
        let no_output = ptr::null_mut();
        let no_account = ptr::null();
        let (operation, account, input, output) = match operation {
            Operation::Add(account, bytes) => (
                NativeOperation::Add,
                account.as_ptr(),
                bytes.as_ptr(),
                no_output,
            ),
            Operation::Inspect(account) => (
                NativeOperation::Inspect,
                account.as_ptr(),
                no_input,
                no_output,
            ),
            Operation::Read(account, bytes) => (
                NativeOperation::Read,
                account.as_ptr(),
                no_input,
                bytes.as_mut_ptr(),
            ),
            Operation::Delete(account) => (
                NativeOperation::Delete,
                account.as_ptr(),
                no_input,
                no_output,
            ),
            Operation::DeleteAll => (NativeOperation::DeleteAll, no_account, no_input, no_output),
            Operation::Probe => (NativeOperation::Probe, no_account, no_input, no_output),
            Operation::BiometryAvailable => (
                NativeOperation::BiometryAvailable,
                no_account,
                no_input,
                no_output,
            ),
        };
        // SAFETY: the native call uses 32-byte buffers only for Add and Read.
        // The buffers and NUL-terminated inputs are borrowed for the synchronous call.
        // nosemgrep: arca.no-custom-rust-unsafe
        let status = unsafe {
            arca_touch_id_keychain(
                operation,
                self.access_group.as_ptr(),
                account,
                input,
                output,
            )
        };
        status_result(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_executable_has_no_arca_distribution_signature() {
        assert_eq!(signed_access_group(), Err(KeychainError::Unavailable));
        assert!(matches!(
            TouchIdKeychain::open(),
            Err(KeychainError::Unavailable)
        ));
    }

    #[test]
    fn only_canonical_enrollment_ids_can_address_keychain_items() {
        assert!(enrollment_account("01234567-89ab-4def-8123-456789abcdef").is_ok());
        for malformed in [
            "",
            "entitlement-probe",
            "01234567-89ab-4def-8123-456789ABCDEF",
            "0123456789ab4def8123456789abcdef",
        ] {
            assert_eq!(
                enrollment_account(malformed),
                Err(KeychainError::InvalidEnrollment)
            );
        }
    }

    #[test]
    fn protected_inspection_can_offer_a_prompt_without_treating_it_as_authenticated() {
        let result = status_result(-25308);
        assert_eq!(inspection_allows_prompt(result), Ok(true));
        assert_eq!(result, Err(KeychainError::InteractionRequired));
        assert_eq!(
            ignore_missing(result),
            Err(KeychainError::InteractionRequired)
        );
        assert_eq!(inspection_allows_prompt(status_result(0)), Ok(true));
        assert_eq!(inspection_allows_prompt(status_result(-25300)), Ok(false));
        assert_eq!(
            inspection_allows_prompt(status_result(-34018)),
            Err(KeychainError::Unavailable)
        );
    }

    #[test]
    fn only_missing_items_are_ignored_when_cleaning_up() {
        assert_eq!(ignore_missing(status_result(-25300)), Ok(()));
        assert_eq!(
            ignore_missing(status_result(-34018)),
            Err(KeychainError::Unavailable)
        );
        assert_eq!(status_result(-128), Err(KeychainError::Cancelled));
        assert_eq!(
            status_result(-25293),
            Err(KeychainError::AuthenticationFailed)
        );
        assert_eq!(status_result(-26275), Err(KeychainError::InvalidCredential));
    }
}
