//! Owns the passphrase-authenticated session for the native desktop adapter.
//!
//! The adapter receives contract DTOs and explicitly requested secrets. The
//! master passphrase, decrypted entries, and verified file snapshot stay in
//! the session. Desktop file operations use the checked save APIs in `vault-core`.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use vault_core::entry as core_entry;
use vault_core::vault::{self as core_vault, VaultFileSnapshot};
use vault_core::{VaultEntry, VaultError, VaultMeta};
use zeroize::Zeroizing;

use crate::entry_mapping::{entry_from_request, entry_patch, entry_view, revision_view};
use crate::{
    ApiError, ApiOperation, ClientKind, CreateEntryRequest, EntryMutation, EntryView, ErrorCode,
    RevealedSecret, RevisionView, SecretString, VaultSummary,
};

pub use vault_core::entry::{DEFAULT_ENTRY_REVISION_LIMIT, MAX_ENTRY_REVISION_LIMIT};

pub const DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES: u64 = 15;

#[derive(Debug, thiserror::Error)]
pub enum DesktopSessionError {
    #[error("Application state is unavailable")]
    StateUnavailable,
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

#[derive(Default)]
pub struct DesktopVaultSession {
    state: Mutex<DesktopSessionState>,
}

struct DesktopSessionState {
    vault: Option<UnlockedDesktopVault>,
    inactivity_timeout: Option<Duration>,
    inactivity_lock_pending: bool,
}

impl Default for DesktopSessionState {
    fn default() -> Self {
        Self {
            vault: None,
            inactivity_timeout: Some(Duration::from_secs(DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES * 60)),
            inactivity_lock_pending: false,
        }
    }
}

impl DesktopSessionState {
    fn expire_inactivity(&mut self, now: Duration) {
        if let (Some(vault), Some(timeout)) = (&self.vault, self.inactivity_timeout) {
            if now
                .checked_sub(vault.last_native_activity)
                .is_none_or(|elapsed| elapsed >= timeout)
            {
                self.vault = None;
                self.inactivity_lock_pending = true;
            }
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
}

impl DesktopVaultSession {
    /// Authenticate the exact file snapshot and replace the session on success.
    pub fn unlock(
        &self,
        path: PathBuf,
        passphrase: SecretString,
    ) -> Result<VaultSummary, DesktopSessionError> {
        ClientKind::DesktopApp.require_operation(ApiOperation::UnlockVault)?;
        let (meta, entries, snapshot) =
            core_vault::open_vault_with_snapshot(&path, passphrase.expose_secret())?;
        let summary = VaultSummary::new(
            meta.name.clone(),
            path.display().to_string(),
            entries.len(),
            meta.modified_at.clone(),
        );
        let mut state = self.state()?;
        state.inactivity_lock_pending = false;
        state.vault = Some(UnlockedDesktopVault {
            path,
            passphrase,
            meta,
            entries,
            snapshot: Some(snapshot),
            last_native_activity: monotonic_now(),
        });
        Ok(summary)
    }

    /// Create a new vault and install its authenticated session after the save.
    pub fn create(
        &self,
        path: PathBuf,
        passphrase: SecretString,
        name: &str,
    ) -> Result<(), DesktopSessionError> {
        ClientKind::DesktopApp.require_operation(ApiOperation::CreateVault)?;
        let (meta, snapshot) =
            core_vault::create_vault_with_snapshot(&path, passphrase.expose_secret(), name)?;
        let mut state = self.state()?;
        state.inactivity_lock_pending = false;
        state.vault = Some(UnlockedDesktopVault {
            path,
            passphrase,
            meta,
            entries: Vec::new(),
            snapshot: Some(snapshot),
            last_native_activity: monotonic_now(),
        });
        Ok(())
    }

    pub fn lock(&self) -> Result<(), DesktopSessionError> {
        ClientKind::DesktopApp.require_operation(ApiOperation::LockVault)?;
        let mut state = self.state()?;
        state.vault = None;
        state.inactivity_lock_pending = false;
        Ok(())
    }

    /// Read native lock state without refreshing inactivity.
    pub fn is_locked(&self) -> Result<bool, DesktopSessionError> {
        ClientKind::DesktopApp.require_operation(ApiOperation::ReadVaultSummary)?;
        let mut state = self.state()?;
        state.expire_inactivity(monotonic_now());
        Ok(state.vault.is_none())
    }

    /// Record input observed by the native window adapter. This is not an IPC operation.
    pub fn record_native_activity(&self) -> Result<(), DesktopSessionError> {
        self.state()?.record_native_activity(monotonic_now());
        Ok(())
    }

    /// Enforce the deadline and consume any lock notification pending for the UI.
    pub fn take_inactivity_lock_notification(&self) -> Result<bool, DesktopSessionError> {
        let mut state = self.state()?;
        state.expire_inactivity(monotonic_now());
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
        self.with_unlocked(ApiOperation::CreateEntry, |vault| {
            validate_password(&request.password)?;
            let entry = entry_from_request(request);
            let view = entry_view(&entry);
            let mut entries = vault.stage_entries();
            entries.push(entry);
            vault.persist_entries(entries)?;
            Ok(view)
        })
    }

    pub fn update_entry(
        &self,
        id: &str,
        mutation: EntryMutation,
        revision_limit: usize,
    ) -> Result<EntryView, DesktopSessionError> {
        self.with_unlocked(ApiOperation::UpdateEntry, |vault| {
            if let Some(password) = &mutation.password {
                validate_password(password)?;
            }
            let mut entries = vault.stage_entries();
            let entry = entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(entry_not_found)?;
            core_entry::update_entry_with_revision_limit(
                entry,
                entry_patch(mutation),
                revision_limit,
            );
            let view = entry_view(entry);
            vault.persist_entries(entries)?;
            Ok(view)
        })
    }

    pub fn delete_entry(&self, id: &str) -> Result<(), DesktopSessionError> {
        self.with_unlocked(ApiOperation::DeleteEntry, |vault| {
            let mut entries = vault.stage_entries();
            let before = entries.len();
            entries.retain(|entry| entry.id != id);
            if entries.len() == before {
                return Err(entry_not_found().into());
            }
            vault.persist_entries(entries)
        })
    }

    /// Apply vault settings after any required revision trim has committed.
    pub fn apply_settings(
        &self,
        revision_limit: usize,
        timeout_minutes: Option<u64>,
    ) -> Result<(), DesktopSessionError> {
        ClientKind::DesktopApp.require_operation(ApiOperation::SaveVault)?;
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
        let limit = revision_limit.min(MAX_ENTRY_REVISION_LIMIT);
        let mut state = self.state()?;
        state.expire_inactivity(monotonic_now());
        if let Some(vault) = state.vault.as_mut() {
            if vault
                .entries
                .iter()
                .any(|entry| entry.revisions.len() > limit)
            {
                let mut entries = vault.stage_entries();
                for entry in entries.iter_mut() {
                    core_entry::trim_entry_revisions(entry, limit);
                }
                vault.persist_entries(entries)?;
            }
        }
        state.set_inactivity_timeout(timeout, monotonic_now());
        Ok(())
    }

    fn state(&self) -> Result<MutexGuard<'_, DesktopSessionState>, DesktopSessionError> {
        self.state
            .lock()
            .map_err(|_| DesktopSessionError::StateUnavailable)
    }

    fn with_unlocked<T>(
        &self,
        operation: ApiOperation,
        access: impl FnOnce(&mut UnlockedDesktopVault) -> Result<T, DesktopSessionError>,
    ) -> Result<T, DesktopSessionError> {
        ClientKind::DesktopApp.require_operation(operation)?;
        let mut state = self.state()?;
        state.expire_inactivity(monotonic_now());
        let vault = state
            .vault
            .as_mut()
            .ok_or_else(|| ApiError::stable(ErrorCode::VaultLocked))?;
        access(vault)
    }
}

#[cfg(target_os = "macos")]
fn monotonic_now() -> Duration {
    // Darwin's CLOCK_MONOTONIC advances during system sleep.
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(not(target_os = "macos"))]
fn monotonic_now() -> Duration {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

impl UnlockedDesktopVault {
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
