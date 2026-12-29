//! Owns the passphrase-authenticated session for the native desktop adapter.
//!
//! The adapter receives contract DTOs and explicitly requested secrets. The
//! master passphrase, decrypted entries, and verified file snapshot stay in
//! the session. Desktop file operations use the checked save APIs in `vault-core`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use chrono::Utc;
use vault_core::entry as core_entry;
use vault_core::strength::password_strength;
use vault_core::vault::{self as core_vault, VaultFileSnapshot};
use vault_core::{VaultEntry, VaultError, VaultMeta};
use zeroize::Zeroizing;

use crate::audit::build_audit_findings;
use crate::entry_mapping::{entry_from_request, entry_patch, entry_view, revision_view};
use crate::{
    ApiError, ApiOperation, AuditFinding, Capability, ClientKind, CreateEntryRequest,
    EntryMutation, EntryView, ErrorCode, PasswordStrength, RevealedSecret, RevisionView,
    SecretString, VaultSummary,
};

mod quick_unlock;

pub use quick_unlock::{
    DesktopQuickUnlockAttempt, DesktopQuickUnlockStatus, IssuedQuickUnlock, QuickUnlockCredential,
};
use quick_unlock::{DesktopQuickUnlockEnrollment, DesktopQuickUnlockWindow};

pub use vault_core::entry::{DEFAULT_ENTRY_REVISION_LIMIT, MAX_ENTRY_REVISION_LIMIT};

pub const DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES: u64 = 15;

/// Trusted native observations. Workspace or distributed notifications alone cannot verify input.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeDesktopSessionEvent {
    Suspended,
    Unverified,
    VerifiedInput,
}

const NATIVE_ROUTINE_LOCK: u8 = 1;
const NATIVE_FULL_LOCK: u8 = 2;

#[derive(Debug, thiserror::Error)]
pub enum DesktopSessionError {
    #[error("Application state is unavailable")]
    StateUnavailable,
    #[error("The vault was created. Open the existing vault with its master passphrase.")]
    VaultCreatedButNotOpened,
    #[error(transparent)]
    Vault(#[from] ApiError),
}

impl From<VaultError> for DesktopSessionError {
    fn from(error: VaultError) -> Self {
        use ErrorCode::*;

        let code = match error {
            VaultError::InvalidPassword => InvalidPassword,
            VaultError::FileNotFound(_) => FileNotFound,
            VaultError::CorruptedVault => CorruptedVault,
            VaultError::EncryptionError(_) => EncryptionError,
            VaultError::DecryptionError(_) => DecryptionError,
            VaultError::IoError(_) => IoError,
            VaultError::SerializationError(_) => SerializationError,
            VaultError::ExternalFileChanged => {
                return ApiError::new(
                    ExternalFileChanged,
                    "Vault file changed outside Arca. Reopen the vault before saving.",
                )
                .into();
            }
            VaultError::SaveCommitUncertain => {
                return ApiError::new(
                    SaveFailed,
                    "Arca couldn't verify the save. Reopen the vault to check whether changes were saved.",
                )
                .into();
            }
        };
        ApiError::stable(code).into()
    }
}

pub struct DesktopVaultSession {
    macos_quick_unlock: AtomicBool,
    state: Mutex<DesktopSessionState>,
    write_in_progress: AtomicBool,
    pending_native_lock: AtomicU8,
}

impl Default for DesktopVaultSession {
    fn default() -> Self {
        // The native signing and entitlement gate owns selection of MacosDesktopApp.
        Self {
            macos_quick_unlock: AtomicBool::new(false),
            state: Mutex::default(),
            write_in_progress: AtomicBool::new(false),
            pending_native_lock: AtomicU8::new(0),
        }
    }
}

struct DesktopSessionState {
    vault: Option<UnlockedDesktopVault>,
    inactivity_timeout: Option<Duration>,
    inactivity_lock_pending: bool,
    generation: u64,
    quick_unlock_window: Option<DesktopQuickUnlockWindow>,
    enrollment: Option<DesktopQuickUnlockEnrollment>,
    native_session_verified: bool,
}

impl Default for DesktopSessionState {
    fn default() -> Self {
        Self {
            vault: None,
            inactivity_timeout: Some(Duration::from_secs(DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES * 60)),
            inactivity_lock_pending: false,
            generation: 0,
            quick_unlock_window: None,
            enrollment: None,
            native_session_verified: false,
        }
    }
}

impl DesktopSessionState {
    fn inactivity_is_due(&self, now: Duration) -> bool {
        self.vault
            .as_ref()
            .zip(self.inactivity_timeout)
            .is_some_and(|(vault, timeout)| {
                now.checked_sub(vault.last_native_activity)
                    .is_none_or(|elapsed| elapsed >= timeout)
            })
    }

    fn expire_inactivity(&mut self, now: Duration) {
        if self.inactivity_is_due(now) {
            self.routine_lock();
            self.inactivity_lock_pending = true;
        }
    }

    fn record_native_activity(&mut self, now: Duration) {
        self.expire_inactivity(now);
        if let Some(vault) = self.vault.as_mut() {
            vault.last_native_activity = now;
        }
    }

    fn set_inactivity_timeout(&mut self, timeout: Option<Duration>, now: Duration) {
        self.expire_inactivity(now);
        self.inactivity_timeout = timeout;
        self.expire_inactivity(now);
    }
}

struct UnlockedDesktopVault {
    path: PathBuf,
    passphrase: SecretString,
    meta: VaultMeta,
    entries: Vec<VaultEntry>,
    snapshot: Option<VaultFileSnapshot>,
    last_native_activity: Duration,
    registration: u64,
    opened_with_quick_unlock: bool,
}

impl DesktopVaultSession {
    /// Authenticate the exact file snapshot and replace the session on success.
    pub fn unlock(
        &self,
        path: PathBuf,
        passphrase: SecretString,
    ) -> Result<VaultSummary, DesktopSessionError> {
        self.client().require_operation(ApiOperation::UnlockVault)?;
        let generation = self.begin_passphrase_operation()?;
        let (meta, entries, snapshot) =
            core_vault::open_vault_with_snapshot(&path, passphrase.expose_secret())?;
        let window = if self.client().allows(Capability::QuickUnlock) {
            DesktopQuickUnlockWindow::start()
        } else {
            None
        };
        let mut state = self.state()?;
        state.finish_passphrase_operation(generation, window)?;
        let vault = UnlockedDesktopVault {
            path,
            passphrase,
            meta,
            entries,
            snapshot: Some(snapshot),
            last_native_activity: monotonic_now().unwrap_or_default(),
            registration: state.generation,
            opened_with_quick_unlock: false,
        };
        let summary = vault.summary();
        state.vault = Some(vault);
        Ok(summary)
    }

    /// Create a new vault and install its authenticated session after the save.
    /// If the session was superseded after commit, the caller can open the created file.
    pub fn create(
        &self,
        path: PathBuf,
        passphrase: SecretString,
        name: &str,
    ) -> Result<(), DesktopSessionError> {
        self.client().require_operation(ApiOperation::CreateVault)?;
        let generation = self.begin_passphrase_operation()?;
        let (meta, snapshot) =
            core_vault::create_vault_with_snapshot(&path, passphrase.expose_secret(), name)?;
        self.finish_create(generation, path, passphrase, meta, snapshot)
    }

    fn finish_create(
        &self,
        generation: u64,
        path: PathBuf,
        passphrase: SecretString,
        meta: VaultMeta,
        snapshot: VaultFileSnapshot,
    ) -> Result<(), DesktopSessionError> {
        let mut state = self
            .state()
            .map_err(|_| DesktopSessionError::VaultCreatedButNotOpened)?;
        state
            .finish_passphrase_operation(generation, None)
            .map_err(|_| DesktopSessionError::VaultCreatedButNotOpened)?;
        state.vault = Some(UnlockedDesktopVault {
            path,
            passphrase,
            meta,
            entries: Vec::new(),
            snapshot: Some(snapshot),
            last_native_activity: monotonic_now().unwrap_or_default(),
            registration: state.generation,
            opened_with_quick_unlock: false,
        });
        Ok(())
    }

    pub fn lock(&self) -> Result<(), DesktopSessionError> {
        self.client().require_operation(ApiOperation::LockVault)?;
        let mut state = self.lock_state()?;
        state.inactivity_lock_pending = false;
        Ok(())
    }

    fn lock_state(&self) -> Result<MutexGuard<'_, DesktopSessionState>, DesktopSessionError> {
        // A lock requested during a pending write must retire enrollment even if the save
        // verifies successfully before Rust can acquire the session mutex.
        let write_in_progress = self.write_in_progress.load(Ordering::Acquire);
        let mut state = self.state()?;
        state.check_deadlines();
        if write_in_progress {
            state.retire_quick_unlock();
        }
        state.routine_lock();
        Ok(state)
    }

    /// Fully lock and revoke re-entry on vault selection changes or an explicit passphrase requirement.
    pub fn require_master_passphrase(&self) -> Result<(), DesktopSessionError> {
        self.client().require_operation(ApiOperation::LockVault)?;
        let mut state = self.state()?;
        state.retire_quick_unlock();
        state.vault = None;
        state.inactivity_lock_pending = false;
        Ok(())
    }

    fn begin_passphrase_operation(&self) -> Result<u64, DesktopSessionError> {
        let mut state = self.state()?;
        state.check_deadlines();
        // Cancel earlier operations while preserving the current vault until authentication succeeds.
        state.advance_generation();
        Ok(state.generation)
    }

    /// Read native lock state without refreshing inactivity.
    pub fn is_locked(&self) -> Result<bool, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::ReadVaultSummary)?;
        let mut state = self.state()?;
        state.check_deadlines();
        Ok(state.vault.is_none())
    }

    /// Record input observed by the native window adapter. This is not an IPC operation.
    pub fn record_native_activity(&self) -> Result<(), DesktopSessionError> {
        let mut state = self.state()?;
        let now = monotonic_now();
        state.check_deadlines_at(now);
        if let Some(now) = now {
            state.record_native_activity(now);
        }
        Ok(())
    }

    fn client(&self) -> ClientKind {
        if self.macos_quick_unlock.load(Ordering::Acquire) {
            ClientKind::MacosDesktopApp
        } else {
            ClientKind::DesktopApp
        }
    }

    /// The native adapter calls this after verifying the Keychain and lifecycle prerequisites.
    /// This capability is never selected by preferences or IPC.
    #[cfg(target_os = "macos")]
    pub fn enable_macos_quick_unlock(&self) {
        self.macos_quick_unlock.store(true, Ordering::Release);
    }

    pub fn supports_native_quick_unlock(&self) -> bool {
        self.client().allows(Capability::QuickUnlock)
    }

    /// Apply a native lifecycle signal without allowing a resume event to open the vault.
    pub fn observe_native_session(
        &self,
        event: NativeDesktopSessionEvent,
    ) -> Result<(), DesktopSessionError> {
        if event == NativeDesktopSessionEvent::VerifiedInput {
            let mut state = self.state()?;
            state.check_deadlines();
            state.native_session_verified = true;
            return Ok(());
        }

        let full = event == NativeDesktopSessionEvent::Unverified
            || self.write_in_progress.load(Ordering::Acquire);
        let lock = if full {
            NATIVE_FULL_LOCK
        } else {
            NATIVE_ROUTINE_LOCK
        };
        // A notification can arrive while a disk write holds the mutex. Publish the
        // strongest pending lock now and apply it before the next session operation.
        self.pending_native_lock.fetch_max(lock, Ordering::AcqRel);
        match self.state.try_lock() {
            Ok(mut state) => self.apply_pending_native_lock(&mut state),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Poisoned(_)) => return Err(DesktopSessionError::StateUnavailable),
        }
        Ok(())
    }

    /// Enforce the deadline and consume any lock notification pending for the UI.
    pub fn take_inactivity_lock_notification(&self) -> Result<bool, DesktopSessionError> {
        let mut state = self.state()?;
        state.check_deadlines();
        Ok(std::mem::take(&mut state.inactivity_lock_pending))
    }

    /// Return the original locator for the authenticated vault, for recents.
    pub fn current_path(&self) -> Result<PathBuf, DesktopSessionError> {
        self.with_unlocked(ApiOperation::ReadVaultSummary, |vault| {
            Ok(vault.path.clone())
        })
    }

    pub fn list_entries(&self) -> Result<Vec<EntryView>, DesktopSessionError> {
        self.with_unlocked(ApiOperation::ListEntries, |vault| {
            Ok(vault.entries.iter().map(entry_view).collect())
        })
    }

    pub fn get_entry(&self, id: &str) -> Result<EntryView, DesktopSessionError> {
        self.with_unlocked(ApiOperation::GetEntry, |vault| {
            Ok(entry_view(vault.entry(id)?))
        })
    }

    pub fn search_entries(&self, query: &str) -> Result<Vec<EntryView>, DesktopSessionError> {
        self.with_unlocked(ApiOperation::SearchEntries, |vault| {
            Ok(core_entry::search_entries(&vault.entries, query)
                .into_iter()
                .map(entry_view)
                .collect())
        })
    }

    /// Compute local audit findings without returning inspected passwords.
    pub fn audit_findings(&self) -> Result<Vec<AuditFinding>, DesktopSessionError> {
        self.with_unlocked(ApiOperation::AuditVault, |vault| {
            Ok(build_audit_findings(&vault.entries, Utc::now()))
        })
    }

    /// Rate one password without returning it.
    pub fn entry_password_strength(
        &self,
        id: &str,
    ) -> Result<PasswordStrength, DesktopSessionError> {
        self.with_unlocked(ApiOperation::AuditVault, |vault| {
            Ok(password_strength(&vault.entry(id)?.password))
        })
    }

    pub fn reveal_entry_password(&self, id: &str) -> Result<RevealedSecret, DesktopSessionError> {
        self.with_unlocked(ApiOperation::RevealSecret, |vault| {
            Ok(RevealedSecret::new(vault.entry(id)?.password.clone()))
        })
    }

    pub fn get_entry_revisions(&self, id: &str) -> Result<Vec<RevisionView>, DesktopSessionError> {
        self.with_unlocked(ApiOperation::ReadHistory, |vault| {
            let entry = vault.entry(id)?;
            let newer_passwords = std::iter::once(&entry.password)
                .chain(entry.revisions.iter().map(|revision| &revision.password));
            Ok(entry
                .revisions
                .iter()
                .zip(newer_passwords)
                .map(|(revision, newer)| revision_view(revision, &revision.password != newer))
                .collect())
        })
    }

    pub fn reveal_entry_revision_password(
        &self,
        id: &str,
        index: usize,
    ) -> Result<RevealedSecret, DesktopSessionError> {
        self.with_unlocked(ApiOperation::RevealRevisionSecret, |vault| {
            let revision = vault
                .entry(id)?
                .revisions
                .get(index)
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Revision not found"))?;
            Ok(RevealedSecret::new(revision.password.clone()))
        })
    }

    pub fn create_entry(
        &self,
        request: CreateEntryRequest,
    ) -> Result<EntryView, DesktopSessionError> {
        self.with_staged_write(ApiOperation::CreateEntry, |vault| {
            validate_password(&request.password)?;
            let entry = entry_from_request(request);
            let view = entry_view(&entry);
            let mut entries = vault.stage_entries();
            entries.push(entry);
            Ok((view, entries))
        })
    }

    /// Update an entry and keep `revision_limit` earlier versions of it.
    ///
    /// `None` means that nobody chose a limit. The default then bounds new history,
    /// but never deletes versions from a history that is already longer.
    pub fn update_entry(
        &self,
        id: &str,
        mutation: EntryMutation,
        revision_limit: Option<usize>,
    ) -> Result<EntryView, DesktopSessionError> {
        self.with_staged_write(ApiOperation::UpdateEntry, |vault| {
            if let Some(password) = &mutation.password {
                validate_password(password)?;
            }
            let mut entries = vault.stage_entries();
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(entry_not_found)?;
            let limit = revision_limit
                .unwrap_or_else(|| DEFAULT_ENTRY_REVISION_LIMIT.max(entry.revisions.len()));
            core_entry::update_entry_with_revision_limit(entry, entry_patch(mutation), limit);
            let view = entry_view(entry);
            Ok((view, entries))
        })
    }

    pub fn delete_entry(&self, id: &str) -> Result<(), DesktopSessionError> {
        self.with_staged_write(ApiOperation::DeleteEntry, |vault| {
            let mut entries = vault.stage_entries();
            let before = entries.len();
            entries.retain(|entry| entry.id != id);
            if entries.len() == before {
                return Err(entry_not_found().into());
            }
            Ok(((), entries))
        })
    }

    /// Apply vault settings after any required revision trim has committed.
    /// Without a chosen `revision_limit`, existing history stays as it is.
    pub fn apply_settings(
        &self,
        revision_limit: Option<usize>,
        timeout_minutes: Option<u64>,
    ) -> Result<(), DesktopSessionError> {
        self.client().require_operation(ApiOperation::SaveVault)?;
        let timeout = match timeout_minutes {
            None => None,
            Some(minutes @ 1..=240) => Some(Duration::from_secs(minutes * 60)),
            Some(_) => {
                return Err(ApiError::new(
                    ErrorCode::InvalidInput,
                    "Auto-lock timeout must be between 1 and 240 minutes or disabled",
                )
                .into())
            }
        };
        let limit = revision_limit
            .unwrap_or(MAX_ENTRY_REVISION_LIMIT)
            .min(MAX_ENTRY_REVISION_LIMIT);
        let mut state = self.state()?;
        state.check_deadlines();
        if let Some(vault) = state.vault.as_mut() {
            if vault
                .entries
                .iter()
                .any(|entry| entry.revisions.len() > limit)
            {
                let _pending_write = PendingWrite::begin(&self.write_in_progress);
                let mut entries = vault.stage_entries();
                for entry in entries.iter_mut() {
                    core_entry::trim_entry_revisions(entry, limit);
                }
                self.persist_entries(&mut state, entries)?;
            }
        }
        let now = monotonic_now();
        state.check_deadlines_at(now);
        if let Some(now) = now {
            state.set_inactivity_timeout(timeout, now);
        } else {
            state.inactivity_timeout = timeout;
        }
        Ok(())
    }

    fn with_staged_write<T>(
        &self,
        operation: ApiOperation,
        stage: impl FnOnce(
            &UnlockedDesktopVault,
        ) -> Result<(T, Zeroizing<Vec<VaultEntry>>), DesktopSessionError>,
    ) -> Result<T, DesktopSessionError> {
        self.client().require_operation(operation)?;
        let mut state = self.state()?;
        state.check_deadlines();
        let vault = state
            .vault
            .as_ref()
            .ok_or_else(|| ApiError::stable(ErrorCode::VaultLocked))?;
        let _pending_write = PendingWrite::begin(&self.write_in_progress);
        let (response, entries) = stage(vault)?;
        self.persist_entries(&mut state, entries)?;
        Ok(response)
    }

    fn persist_entries(
        &self,
        state: &mut DesktopSessionState,
        entries: Zeroizing<Vec<VaultEntry>>,
    ) -> Result<(), DesktopSessionError> {
        let vault = state
            .vault
            .as_mut()
            .ok_or_else(|| ApiError::stable(ErrorCode::VaultLocked))?;
        let result = vault.persist_entries(entries);
        self.apply_pending_native_lock(state);
        let now = monotonic_now();
        if state.quick_unlock_window.is_some()
            && (result.is_err() || now.is_none_or(|now| state.inactivity_is_due(now)))
        {
            state.retire_quick_unlock();
        } else if result.is_ok() {
            state.update_enrollment_binding();
        }
        state.check_deadlines_at(now);
        result
    }

    fn state(&self) -> Result<MutexGuard<'_, DesktopSessionState>, DesktopSessionError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DesktopSessionError::StateUnavailable)?;
        self.apply_pending_native_lock(&mut state);
        Ok(state)
    }

    fn apply_pending_native_lock(&self, state: &mut DesktopSessionState) {
        let lock = self.pending_native_lock.swap(0, Ordering::AcqRel);
        if lock != 0 {
            let full = lock == NATIVE_FULL_LOCK || self.write_in_progress.load(Ordering::Acquire);
            state.native_session_verified = false;
            state.lock_enrolled_vault(full);
            state.check_deadlines();
        }
    }

    fn with_unlocked<T>(
        &self,
        operation: ApiOperation,
        access: impl FnOnce(&mut UnlockedDesktopVault) -> Result<T, DesktopSessionError>,
    ) -> Result<T, DesktopSessionError> {
        self.client().require_operation(operation)?;
        let mut state = self.state()?;
        state.check_deadlines();
        let vault = state
            .vault
            .as_mut()
            .ok_or_else(|| ApiError::stable(ErrorCode::VaultLocked))?;
        access(vault)
    }
}

#[cfg(target_os = "macos")]
fn monotonic_now() -> Option<Duration> {
    use rustix::time::{clock_gettime_dynamic, ClockId, DynamicClockId};
    // Darwin's CLOCK_MONOTONIC advances during system sleep.
    let time = clock_gettime_dynamic(DynamicClockId::Known(ClockId::Monotonic)).ok()?;
    let seconds = u64::try_from(time.tv_sec).ok()?;
    let nanos = u32::try_from(time.tv_nsec).ok()?;
    (nanos < 1_000_000_000).then(|| Duration::new(seconds, nanos))
}

#[cfg(not(target_os = "macos"))]
fn monotonic_now() -> Option<Duration> {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    Some(START.get_or_init(Instant::now).elapsed())
}

impl DesktopSessionState {
    fn finish_passphrase_operation(
        &mut self,
        generation: u64,
        window: Option<DesktopQuickUnlockWindow>,
    ) -> Result<(), ApiError> {
        if generation != self.generation {
            return Err(ApiError::stable(ErrorCode::VaultLocked));
        }
        self.retire_quick_unlock();
        self.inactivity_lock_pending = false;
        self.quick_unlock_window =
            window.and_then(DesktopQuickUnlockWindow::validate_at_publication);
        Ok(())
    }
}

// Staging and persistence both hold the session mutex, so only one guard is live.
struct PendingWrite<'a>(&'a AtomicBool);

impl<'a> PendingWrite<'a> {
    fn begin(marker: &'a AtomicBool) -> Self {
        marker.store(true, Ordering::Release);
        Self(marker)
    }
}

impl Drop for PendingWrite<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl UnlockedDesktopVault {
    fn summary(&self) -> VaultSummary {
        VaultSummary::new(
            self.meta.name.clone(),
            self.path.display().to_string(),
            self.entries.len(),
            self.meta.modified_at.clone(),
        )
    }

    fn entry(&self, id: &str) -> Result<&VaultEntry, ApiError> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(entry_not_found)
    }

    /// A staged copy keeps the displayed entries intact if the save fails.
    fn stage_entries(&self) -> Zeroizing<Vec<VaultEntry>> {
        Zeroizing::new(self.entries.clone())
    }

    fn persist_entries(
        &mut self,
        mut entries: Zeroizing<Vec<VaultEntry>>,
    ) -> Result<(), DesktopSessionError> {
        let previous = self.snapshot.as_ref().ok_or_else(|| {
            ApiError::new(
                ErrorCode::SaveFailed,
                "Reopen the vault before saving again.",
            )
        })?;
        match core_vault::save_vault_if_unchanged(
            &self.path,
            previous,
            self.passphrase.expose_secret(),
            &self.meta,
            &entries,
        ) {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.entries = std::mem::take(entries.as_mut());
                Ok(())
            }
            Err(error @ (VaultError::SaveCommitUncertain | VaultError::ExternalFileChanged)) => {
                self.snapshot = None;
                Err(error.into())
            }
            Err(error) => Err(error.into()),
        }
    }
}

fn entry_not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Entry not found")
}

fn validate_password(password: &SecretString) -> Result<(), ApiError> {
    if password.expose_secret().is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Entry passwords cannot be empty; passwordless entries are unsupported",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
