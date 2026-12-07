use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use vault_core::quick_unlock::PersistentQuickUnlockRecord;

use super::quick_unlock::unavailable;
use super::{
    core_vault, encrypted_vault_digest, mobile_summary, ApiError, ApiOperation, Authentication,
    MobileDocument, MobileDocumentHandle, MobileDocumentKind, MobileVaultSession,
    MobileVaultSessionState, MobileVaultSummary, OpenMobileVaultRequest, QuickUnlockCredential,
    QuickUnlockWindow, UnlockedMobileVault,
};

const METADATA_VERSION: u8 = 1;
const FULL_AUTHENTICATION_MILLIS: i64 = 30 * 24 * 60 * 60 * 1_000;

#[derive(Clone, Copy, Debug)]
pub(super) enum PersistentTimeError {
    Expired,
    Unavailable,
}

impl From<PersistentTimeError> for ApiError {
    fn from(_: PersistentTimeError) -> Self {
        unavailable()
    }
}

/// Native code keeps these nonsecret bytes in the app-only Keychain metadata item.
/// The metadata from that item is authoritative across process restarts.
#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PersistentMetadata {
    version: u8,
    enrollment_id: String,
    document: MobileDocument,
    record_digest: [u8; 32],
    vault_digest: [u8; 32],
    passphrase_at: i64,
    last_seen_at: i64,
}

impl PersistentMetadata {
    fn decode(bytes: &[u8]) -> Result<Self, ApiError> {
        // The serialized fields are fixed-size apart from the bounded document
        // handle and revision. Keep a corrupt metadata item out of the parser.
        if bytes.len() > 8_192 {
            return Err(unavailable());
        }
        let metadata: Self = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
        if metadata.version != METADATA_VERSION
            || metadata.enrollment_id.len() != 36
            || metadata.document.kind != MobileDocumentKind::IosAppScoped
        {
            return Err(unavailable());
        }
        Ok(metadata)
    }

    fn encode(&self) -> Result<Vec<u8>, ApiError> {
        serde_json::to_vec(self).map_err(|_| unavailable())
    }

    fn remaining_at(&self, now: i64) -> Result<u64, PersistentTimeError> {
        if self.passphrase_at <= 0
            || self.last_seen_at < self.passphrase_at
            || now < self.last_seen_at
        {
            return Err(PersistentTimeError::Unavailable);
        }
        let remaining = FULL_AUTHENTICATION_MILLIS - (now - self.passphrase_at);
        if remaining <= 0 {
            return Err(PersistentTimeError::Expired);
        }
        Ok(remaining as u64)
    }

    fn observe_time(&mut self, now: i64) -> Result<(), ApiError> {
        self.remaining_at(now)?;
        self.last_seen_at = now;
        Ok(())
    }

    fn checkpoint(
        &self,
        clock: &dyn PersistentQuickUnlockClock,
        timing: &PersistentQuickUnlockTiming,
        now: impl FnMut() -> Result<i64, ApiError>,
    ) -> Result<i64, ApiError> {
        self.retire_on_expiry(clock, self.checkpoint_time(clock, timing, now))
            .map_err(Into::into)
    }

    fn retire_on_expiry<T>(
        &self,
        clock: &dyn PersistentQuickUnlockClock,
        result: Result<T, PersistentTimeError>,
    ) -> Result<T, PersistentTimeError> {
        if matches!(result, Err(PersistentTimeError::Expired)) {
            clock.invalidate_enrollment(&self.enrollment_id);
        }
        result
    }

    fn check_time(
        &self,
        timing: &PersistentQuickUnlockTiming,
        wall_floor: i64,
        now: impl FnOnce() -> Result<i64, ApiError>,
    ) -> Result<(i64, u64), PersistentTimeError> {
        let elapsed_at = timing.sample();
        let observed_at = now().map_err(|_| PersistentTimeError::Unavailable);
        let wall_remaining = observed_at.and_then(|now| {
            let remaining = self.remaining_at(now)?;
            if now < wall_floor {
                return Err(PersistentTimeError::Unavailable);
            }
            Ok(remaining)
        });
        let remaining = timing.limit(&self.enrollment_id, elapsed_at, wall_remaining)?;
        Ok((observed_at?, remaining))
    }

    fn checkpoint_time(
        &self,
        clock: &dyn PersistentQuickUnlockClock,
        timing: &PersistentQuickUnlockTiming,
        mut now: impl FnMut() -> Result<i64, ApiError>,
    ) -> Result<i64, PersistentTimeError> {
        let (observed_at, _) = self.check_time(timing, self.last_seen_at, &mut now)?;
        let recorded = clock.record_observation(&self.enrollment_id, observed_at);

        // Check expiry after the Keychain call even if it failed. Only the
        // first wall reading can authorize access, and only if it was durable.
        self.check_time(timing, observed_at, now)?;
        recorded
            .then_some(observed_at)
            .ok_or(PersistentTimeError::Unavailable)
    }
}

/// Process-local bounds for persistent quick unlock. The iOS adapter shares one
/// instance across its vault sessions and supplies millisecond readings from a
/// monotonic clock that advances during suspend. The callback must never call back
/// into the vault session.
pub struct PersistentQuickUnlockTiming {
    elapsed_milliseconds: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    state: Mutex<PersistentTimingState>,
}

#[derive(Default)]
struct PersistentTimingState {
    last_sample: u64,
    deadlines: HashMap<String, u64>,
}

impl PersistentQuickUnlockTiming {
    pub fn new(elapsed_milliseconds: impl Fn() -> Option<u64> + Send + Sync + 'static) -> Self {
        Self {
            elapsed_milliseconds: Box::new(elapsed_milliseconds),
            state: Mutex::default(),
        }
    }

    pub(super) fn sample(&self) -> Result<u64, PersistentTimeError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| PersistentTimeError::Unavailable)?;
        self.sample_locked(&mut state)
    }

    fn sample_locked(&self, state: &mut PersistentTimingState) -> Result<u64, PersistentTimeError> {
        let elapsed = (self.elapsed_milliseconds)().ok_or(PersistentTimeError::Unavailable)?;
        if elapsed < state.last_sample {
            return Err(PersistentTimeError::Unavailable);
        }
        state.last_sample = elapsed;
        Ok(elapsed)
    }

    fn limit(
        &self,
        enrollment_id: &str,
        sampled_at: Result<u64, PersistentTimeError>,
        remaining: Result<u64, PersistentTimeError>,
    ) -> Result<u64, PersistentTimeError> {
        if matches!(remaining, Err(PersistentTimeError::Expired)) {
            // Remember a confirmed wall-clock expiry even if native retirement fails.
            if let Ok(mut state) = self.state.lock() {
                let last_sample = state.last_sample;
                let deadline = state
                    .deadlines
                    .entry(enrollment_id.to_owned())
                    .or_insert(last_sample);
                *deadline = (*deadline).min(last_sample);
            }
            return Err(PersistentTimeError::Expired);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| PersistentTimeError::Unavailable)?;
        let now = self.sample_locked(&mut state);
        let last_sample = state.last_sample;
        let existing = state.deadlines.get_mut(enrollment_id);
        // A failed clock check must not hide a deadline already known to have elapsed.
        if existing
            .as_deref()
            .is_some_and(|deadline| last_sample >= *deadline)
        {
            return Err(PersistentTimeError::Expired);
        }
        let now = now?;
        let candidate = sampled_at?
            .checked_add(remaining?)
            .ok_or(PersistentTimeError::Unavailable)?;
        let deadline = match existing {
            Some(deadline) => {
                *deadline = (*deadline).min(candidate);
                *deadline
            }
            None => {
                state.deadlines.insert(enrollment_id.to_owned(), candidate);
                candidate
            }
        };
        deadline
            .checked_sub(now)
            .filter(|remaining| *remaining > 0)
            .ok_or(PersistentTimeError::Expired)
    }
}

/// Native durable clock state for a persistent enrollment. The adapter must
/// atomically reject observations older than the stored floor, and report
/// success only once the observation is durable. A missing floor fails closed.
/// The clock floor must remain available while the vault's revision metadata
/// is retired during a coordinated save.
pub trait PersistentQuickUnlockClock: Send + Sync {
    fn record_observation(&self, enrollment_id: &str, observed_at: i64) -> bool;

    /// Retire an expired enrollment. Invalidate restore through durable storage
    /// even if the last clock write failed. This must be safe to repeat.
    fn invalidate_enrollment(&self, enrollment_id: &str);
}

/// Credential and opaque records produced after an authorized passphrase unlock.
/// Store the credential, ciphertext, and current metadata at their separate boundaries.
pub struct IssuedPersistentQuickUnlock {
    pub enrollment_id: String,
    pub credential: QuickUnlockCredential,
    pub sealed_record: Vec<u8>,
    pub metadata: Vec<u8>,
    pub clock_floor_milliseconds: i64,
}

/// Session eligibility for a native client before it requests the biometric item.
pub struct PersistentQuickUnlockInfo {
    pub enrollment_id: String,
    pub document_handle: MobileDocumentHandle,
    pub remaining_milliseconds: u64,
    /// Full duration for a suspend-aware deadline anchored to passphrase authentication.
    pub full_authentication_window_milliseconds: u64,
}

impl MobileVaultSession {
    /// Issue only from a clean, committed passphrase-authenticated iOS session.
    pub fn issue_persistent_quick_unlock(
        &mut self,
    ) -> Result<IssuedPersistentQuickUnlock, ApiError> {
        self.client
            .authorize(ApiOperation::IssuePersistentQuickUnlock)?;
        let timing = self.persistent_timing.clone().ok_or_else(unavailable)?;
        let unlocked = self.unlocked_mut()?;
        let Authentication::Passphrase(window, Some(passphrase_elapsed_at)) =
            unlocked.authentication
        else {
            return Err(unavailable());
        };
        if unlocked.document.kind != MobileDocumentKind::IosAppScoped {
            return Err(unavailable());
        }
        let vault_digest = unlocked
            .committed_digest
            .filter(|_| !unlocked.dirty)
            .ok_or_else(unavailable)?;
        if window.expired() {
            self.clear();
            return Err(unavailable());
        }

        let (sealed, credential) =
            PersistentQuickUnlockRecord::seal(unlocked.master_password.as_str())
                .ok_or_else(unavailable)?;
        let enrollment_id = sealed.enrollment_id().to_owned();
        let sealed_record = sealed.into_bytes();
        let passphrase_at = unix_millis(window.wall_start)?;
        let mut metadata = PersistentMetadata {
            version: METADATA_VERSION,
            enrollment_id: enrollment_id.clone(),
            document: unlocked.document.clone(),
            record_digest: encrypted_vault_digest(&sealed_record),
            vault_digest,
            passphrase_at,
            last_seen_at: passphrase_at,
        };
        let elapsed_at = timing.sample()?;
        if window.expired() || metadata.observe_time(now_millis()?).is_err() {
            self.clear();
            return Err(unavailable());
        }
        timing.limit(
            &enrollment_id,
            Ok(passphrase_elapsed_at),
            Ok(FULL_AUTHENTICATION_MILLIS as u64),
        )?;
        timing.limit(
            &enrollment_id,
            Ok(elapsed_at),
            metadata.remaining_at(metadata.last_seen_at),
        )?;
        let encoded = metadata.encode()?;
        let clock_floor_milliseconds = metadata.last_seen_at;
        unlocked.persistent_enrollment = Some(metadata);
        self.quick_unlock = None;
        Ok(IssuedPersistentQuickUnlock {
            enrollment_id,
            credential: QuickUnlockCredential(credential),
            sealed_record,
            metadata: encoded,
            clock_floor_milliseconds,
        })
    }

    /// Read eligibility from the current metadata before requesting the credential.
    /// The caller supplies the identity of the selected Keychain enrollment so
    /// confirmed expiry can retire only that enrollment.
    pub fn inspect_persistent_quick_unlock(
        &self,
        metadata: &[u8],
        enrollment_id: &str,
        document_handle: &MobileDocumentHandle,
        clock: &dyn PersistentQuickUnlockClock,
    ) -> Result<PersistentQuickUnlockInfo, ApiError> {
        self.inspect_persistent_quick_unlock_at(
            metadata,
            enrollment_id,
            document_handle,
            clock,
            now_millis,
        )
    }

    fn inspect_persistent_quick_unlock_at(
        &self,
        metadata: &[u8],
        enrollment_id: &str,
        document_handle: &MobileDocumentHandle,
        clock: &dyn PersistentQuickUnlockClock,
        now: impl FnOnce() -> Result<i64, ApiError>,
    ) -> Result<PersistentQuickUnlockInfo, ApiError> {
        self.client
            .authorize(ApiOperation::InspectPersistentQuickUnlock)?;
        let timing = self.persistent_timing.as_ref().ok_or_else(unavailable)?;
        let metadata = PersistentMetadata::decode(metadata)?;
        self.client.authorize_document(&metadata.document)?;
        if metadata.enrollment_id != enrollment_id || &metadata.document.handle != document_handle {
            return Err(unavailable());
        }
        let (_, remaining_milliseconds) = metadata.retire_on_expiry(
            clock,
            metadata.check_time(timing, metadata.last_seen_at, now),
        )?;
        Ok(PersistentQuickUnlockInfo {
            enrollment_id: metadata.enrollment_id,
            document_handle: metadata.document.handle,
            remaining_milliseconds,
            full_authentication_window_milliseconds: FULL_AUTHENTICATION_MILLIS as u64,
        })
    }

    /// Stage a vault in a sealed session. The client must commit the returned
    /// metadata to Keychain before asking Rust to expose unlocked contents.
    pub fn prepare_persistent_quick_unlock(
        &mut self,
        metadata: &[u8],
        sealed_record: &[u8],
        credential: QuickUnlockCredential,
        request: OpenMobileVaultRequest,
        clock: Arc<dyn PersistentQuickUnlockClock>,
    ) -> Result<Vec<u8>, ApiError> {
        self.client
            .authorize(ApiOperation::PreparePersistentQuickUnlock)?;
        if !matches!(&self.state, MobileVaultSessionState::Empty) {
            return Err(unavailable());
        }
        let timing = self.persistent_timing.as_ref().ok_or_else(unavailable)?;
        let mut metadata = PersistentMetadata::decode(metadata)?;
        self.client.authorize_document(&request.document)?;
        let bytes = request.encrypted_vault.as_bytes();
        if metadata.document != request.document
            || metadata.record_digest != encrypted_vault_digest(sealed_record)
            || metadata.vault_digest != encrypted_vault_digest(bytes)
        {
            return Err(unavailable());
        }
        metadata.checkpoint(clock.as_ref(), timing, now_millis)?;

        let passphrase = PersistentQuickUnlockRecord::unseal(
            sealed_record,
            &metadata.enrollment_id,
            &credential.0,
        )
        .ok_or_else(unavailable)?;
        drop(credential);
        let (meta, entries) =
            core_vault::open_vault_bytes(bytes, &passphrase).map_err(|_| unavailable())?;
        metadata.last_seen_at = metadata.checkpoint(clock.as_ref(), timing, now_millis)?;
        let encoded = metadata.encode()?;
        self.state = MobileVaultSessionState::PendingPersistentQuickUnlock(UnlockedMobileVault {
            document: request.document,
            master_password: passphrase,
            authentication: Authentication::PersistentQuickUnlock(
                QuickUnlockWindow::start(),
                clock,
            ),
            committed_digest: Some(metadata.vault_digest),
            pending_digest: None,
            meta,
            entries,
            dirty: false,
            persistent_enrollment: Some(metadata),
        });
        Ok(encoded)
    }

    /// Finish staging after the native adapter confirms the metadata write.
    pub fn commit_persistent_quick_unlock(
        &mut self,
        committed_metadata: &[u8],
    ) -> Result<MobileVaultSummary, ApiError> {
        self.client
            .authorize(ApiOperation::CommitPersistentQuickUnlock)?;
        self.clear_expired_quick_unlock();
        let MobileVaultSessionState::PendingPersistentQuickUnlock(_) = &self.state else {
            return Err(unavailable());
        };
        let MobileVaultSessionState::PendingPersistentQuickUnlock(unlocked) =
            core::mem::replace(&mut self.state, MobileVaultSessionState::Empty)
        else {
            unreachable!("pending state was checked before committing")
        };
        let supplied = PersistentMetadata::decode(committed_metadata)?;
        let expected = unlocked
            .persistent_enrollment
            .as_ref()
            .ok_or_else(unavailable)?;
        if supplied != *expected {
            return Err(unavailable());
        }
        let summary = mobile_summary(&unlocked.meta, unlocked.entries.len());
        self.state = MobileVaultSessionState::Unlocked(unlocked);
        Ok(summary)
    }

    /// Return the metadata for the latest committed digest after a coordinated save.
    /// Native code retires the previous Keychain metadata before replacing the file.
    pub fn update_persistent_quick_unlock(
        &mut self,
        clock: &dyn PersistentQuickUnlockClock,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        self.update_persistent_quick_unlock_at(clock, now_millis)
    }

    fn update_persistent_quick_unlock_at(
        &mut self,
        clock: &dyn PersistentQuickUnlockClock,
        now: impl FnOnce() -> Result<i64, ApiError>,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        self.client
            .authorize(ApiOperation::UpdatePersistentQuickUnlock)?;
        let timing = self.persistent_timing.clone();
        let unlocked = self.unlocked_mut()?;
        let Some(metadata) = unlocked.persistent_enrollment.as_mut() else {
            return Ok(None);
        };
        let digest = unlocked
            .committed_digest
            .filter(|_| !unlocked.dirty)
            .ok_or_else(unavailable)?;
        if matches!(unlocked.authentication, Authentication::Passphrase(..)) {
            let timing = timing.ok_or_else(unavailable)?;
            match metadata.retire_on_expiry(
                clock,
                metadata.check_time(&timing, metadata.last_seen_at, now),
            ) {
                Ok((observed_at, _)) => metadata.last_seen_at = observed_at,
                Err(error) => {
                    if matches!(error, PersistentTimeError::Expired) {
                        unlocked.persistent_enrollment = None;
                    }
                    return Err(error.into());
                }
            }
        }
        metadata.document.revision = unlocked.document.revision.clone();
        metadata.vault_digest = digest;
        metadata.encode().map(Some)
    }

    /// Discard in-memory authorization for the retiring native enrollment.
    pub fn revoke_persistent_quick_unlock(&mut self, enrollment_id: &str) -> Result<(), ApiError> {
        self.client
            .authorize(ApiOperation::RevokePersistentQuickUnlock)?;
        let unlocked = match &mut self.state {
            MobileVaultSessionState::Unlocked(vault)
            | MobileVaultSessionState::PendingPersistentQuickUnlock(vault) => vault,
            _ => return Ok(()),
        };
        if unlocked
            .persistent_enrollment
            .as_ref()
            .is_some_and(|metadata| metadata.enrollment_id == enrollment_id)
        {
            if matches!(
                unlocked.authentication,
                Authentication::PersistentQuickUnlock(..)
            ) {
                self.clear();
            } else {
                unlocked.persistent_enrollment = None;
            }
        }
        Ok(())
    }

    pub(super) fn persistent_access_expired(&mut self) -> bool {
        self.persistent_access_expired_at(now_millis)
    }

    fn persistent_access_expired_at(&mut self, now: impl FnMut() -> Result<i64, ApiError>) -> bool {
        let (unlocked, pending) = match &mut self.state {
            MobileVaultSessionState::Unlocked(vault) => (vault, false),
            MobileVaultSessionState::PendingPersistentQuickUnlock(vault) => (vault, true),
            _ => return false,
        };
        let Authentication::PersistentQuickUnlock(window, clock) = &unlocked.authentication else {
            return false;
        };
        let (Some(timing), Some(metadata)) = (
            self.persistent_timing.as_ref(),
            unlocked.persistent_enrollment.as_mut(),
        ) else {
            return true;
        };
        let Ok(observed_at) = metadata.checkpoint(clock.as_ref(), timing, now) else {
            return true;
        };
        if window.expired() {
            return true;
        }
        // While staged, the expected payload remains exactly the one returned
        // to the adapter. The clock callback commits newer observations separately.
        if !pending {
            metadata.last_seen_at = observed_at;
        }
        false
    }
}

fn now_millis() -> Result<i64, ApiError> {
    unix_millis(SystemTime::now())
}

fn unix_millis(time: SystemTime) -> Result<i64, ApiError> {
    time.duration_since(UNIX_EPOCH)
        .map_err(|_| unavailable())?
        .as_millis()
        .try_into()
        .map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::mobile_session::tests::unique_test_secret;
    use crate::mobile_session::{
        CommitMobileVaultWriteRequest, CreateMobileVaultRequest, DocumentRevision,
        MobileDocumentAccess, MobileSessionPhase, PrepareMobileVaultSaveRequest,
    };
    use crate::{CreateEntryRequest, ErrorCode, SecretString};

    struct TestClock {
        enrollment_id: String,
        persisted_floor: Mutex<i64>,
    }

    impl PersistentQuickUnlockClock for TestClock {
        fn record_observation(&self, enrollment_id: &str, observed_at: i64) -> bool {
            let mut floor = self.persisted_floor.lock().unwrap();
            if enrollment_id != self.enrollment_id || *floor <= 0 || observed_at < *floor {
                return false;
            }
            *floor = observed_at;
            true
        }

        fn invalidate_enrollment(&self, enrollment_id: &str) {
            if enrollment_id == self.enrollment_id {
                *self.persisted_floor.lock().unwrap() = 0;
            }
        }
    }

    struct DeadlineWriteClock {
        inner: Arc<TestClock>,
        elapsed: Arc<AtomicU64>,
        write_succeeds: bool,
    }

    impl PersistentQuickUnlockClock for DeadlineWriteClock {
        fn record_observation(&self, enrollment_id: &str, observed_at: i64) -> bool {
            self.elapsed.store(60_000, Ordering::Relaxed);
            self.write_succeeds && self.inner.record_observation(enrollment_id, observed_at)
        }

        fn invalidate_enrollment(&self, enrollment_id: &str) {
            self.inner.invalidate_enrollment(enrollment_id);
        }
    }

    fn clock(issued: &IssuedPersistentQuickUnlock) -> Arc<TestClock> {
        Arc::new(TestClock {
            enrollment_id: issued.enrollment_id.clone(),
            persisted_floor: Mutex::new(issued.clock_floor_milliseconds),
        })
    }

    fn new_session() -> MobileVaultSession {
        MobileVaultSession::new_ios_with_persistent_quick_unlock_timing(Arc::new(
            PersistentQuickUnlockTiming::new(|| Some(0)),
        ))
        .unwrap()
    }

    fn document(revision: &str) -> MobileDocument {
        MobileDocument {
            handle: MobileDocumentHandle::new("registered-vault").unwrap(),
            kind: MobileDocumentKind::IosAppScoped,
            access: MobileDocumentAccess::ReadWrite,
            revision: DocumentRevision::new(revision).unwrap(),
        }
    }

    fn enrolled() -> (
        MobileVaultSession,
        OpenMobileVaultRequest,
        IssuedPersistentQuickUnlock,
    ) {
        let mut session = new_session();
        let request = create_committed_vault(&mut session);
        let issued = session.issue_persistent_quick_unlock().unwrap();
        (session, request, issued)
    }

    fn create_committed_vault(session: &mut MobileVaultSession) -> OpenMobileVaultRequest {
        let created = session
            .create(CreateMobileVaultRequest {
                document: document("new"),
                password: SecretString::new(unique_test_secret()),
                name: "Synthetic persistent fixture".into(),
            })
            .unwrap();
        assert!(session.issue_persistent_quick_unlock().is_err());
        session
            .commit_write(CommitMobileVaultWriteRequest {
                committed_revision: document("initial").revision,
            })
            .unwrap();
        OpenMobileVaultRequest {
            document: document("initial"),
            encrypted_vault: created.encrypted_vault,
        }
    }

    fn transport(issued: &IssuedPersistentQuickUnlock) -> QuickUnlockCredential {
        QuickUnlockCredential::from_bytes(issued.credential.expose_secret().to_vec()).unwrap()
    }

    fn inspect(
        session: &MobileVaultSession,
        metadata: &[u8],
        issued: &IssuedPersistentQuickUnlock,
        clock: &TestClock,
    ) -> Result<PersistentQuickUnlockInfo, ApiError> {
        session.inspect_persistent_quick_unlock(
            metadata,
            &issued.enrollment_id,
            &document("initial").handle,
            clock,
        )
    }

    #[test]
    fn cold_start_stays_sealed_until_metadata_is_committed() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let mut session = new_session();
        let info = inspect(&session, &issued.metadata, &issued, &clock).unwrap();
        assert_eq!(info.document_handle, request.document.handle);
        assert_eq!(info.enrollment_id, issued.enrollment_id);
        let request_again = OpenMobileVaultRequest {
            document: request.document.clone(),
            encrypted_vault: request.encrypted_vault.clone(),
        };
        let metadata = session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock.clone(),
            )
            .unwrap();
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Locked);
        assert_eq!(
            session.list_entries().unwrap_err().code,
            ErrorCode::VaultLocked
        );
        assert!(session
            .commit_persistent_quick_unlock(b"invalid metadata")
            .is_err());
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);

        let metadata = session
            .prepare_persistent_quick_unlock(
                &metadata,
                &issued.sealed_record,
                transport(&issued),
                request_again,
                clock,
            )
            .unwrap();
        session.commit_persistent_quick_unlock(&metadata).unwrap();
        assert!(session.summary().is_ok());
        assert!(session.issue_persistent_quick_unlock().is_err());
        session
            .revoke_persistent_quick_unlock(&issued.enrollment_id)
            .unwrap();
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);
    }

    #[test]
    fn elapsed_deadline_seals_active_and_staged_vaults_even_when_wall_time_still_allows_access() {
        let (_, request, issued) = enrolled();
        let mut metadata = PersistentMetadata::decode(&issued.metadata).unwrap();
        metadata.passphrase_at = metadata.last_seen_at - FULL_AUTHENTICATION_MILLIS + 60_000;
        let metadata = metadata.encode().unwrap();
        let durable_clock = clock(&issued);
        let elapsed = Arc::new(AtomicU64::new(0));
        let timing = Arc::new(PersistentQuickUnlockTiming::new({
            let elapsed = elapsed.clone();
            move || Some(elapsed.load(Ordering::Relaxed))
        }));
        let fresh = || {
            MobileVaultSession::new_ios_with_persistent_quick_unlock_timing(timing.clone()).unwrap()
        };
        let prepare = |session: &mut MobileVaultSession| {
            session.prepare_persistent_quick_unlock(
                &metadata,
                &issued.sealed_record,
                transport(&issued),
                OpenMobileVaultRequest {
                    document: request.document.clone(),
                    encrypted_vault: request.encrypted_vault.clone(),
                },
                durable_clock.clone(),
            )
        };
        let mut unlocked = fresh();
        let info = inspect(&unlocked, &metadata, &issued, &durable_clock).unwrap();
        assert!(info.remaining_milliseconds <= 60_000);

        // A later restore in the same process must keep the original deadline.
        elapsed.store(info.remaining_milliseconds / 2, Ordering::Relaxed);
        let committed = prepare(&mut unlocked).unwrap();
        unlocked.commit_persistent_quick_unlock(&committed).unwrap();
        let mut staged = fresh();
        let staged_metadata = prepare(&mut staged).unwrap();

        elapsed.store(info.remaining_milliseconds, Ordering::Relaxed);
        assert!(PersistentMetadata::decode(&metadata)
            .unwrap()
            .remaining_at(now_millis().unwrap())
            .is_ok());
        assert_eq!(unlocked.summary().unwrap_err().code, ErrorCode::VaultLocked);
        assert!(staged
            .commit_persistent_quick_unlock(&staged_metadata)
            .is_err());
        let mut replacement = fresh();
        assert!(inspect(&replacement, &metadata, &issued, &durable_clock).is_err());
        assert!(prepare(&mut replacement).is_err());
    }

    #[test]
    fn elapsed_deadline_starts_at_passphrase_authentication_before_enrollment() {
        let elapsed = Arc::new(AtomicU64::new(0));
        let timing = Arc::new(PersistentQuickUnlockTiming::new({
            let elapsed = elapsed.clone();
            move || Some(elapsed.load(Ordering::Relaxed))
        }));
        let mut session =
            MobileVaultSession::new_ios_with_persistent_quick_unlock_timing(timing).unwrap();
        create_committed_vault(&mut session);
        let enrollment_delay = 60_000;
        elapsed.store(enrollment_delay, Ordering::Relaxed);
        let issued = session.issue_persistent_quick_unlock().unwrap();
        let clock = clock(&issued);
        let info = inspect(&session, &issued.metadata, &issued, &clock).unwrap();
        assert_eq!(
            info.remaining_milliseconds,
            FULL_AUTHENTICATION_MILLIS as u64 - enrollment_delay
        );

        elapsed.store(FULL_AUTHENTICATION_MILLIS as u64, Ordering::Relaxed);
        assert!(inspect(&session, &issued.metadata, &issued, &clock).is_err());
        assert_eq!(*clock.persisted_floor.lock().unwrap(), 0);
    }

    #[test]
    fn inspecting_an_expired_enrollment_prevents_restore_in_a_fresh_process() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let session = new_session();
        let metadata = PersistentMetadata::decode(&issued.metadata).unwrap();
        let deadline = metadata.passphrase_at + FULL_AUTHENTICATION_MILLIS;
        let other_vault = MobileDocumentHandle::new("other-vault").unwrap();

        assert!(session
            .inspect_persistent_quick_unlock_at(
                &issued.metadata,
                &issued.enrollment_id,
                &other_vault,
                clock.as_ref(),
                || Ok(deadline),
            )
            .is_err());
        assert!(session
            .inspect_persistent_quick_unlock_at(
                &issued.metadata,
                &issued.enrollment_id,
                &request.document.handle,
                clock.as_ref(),
                || Ok(metadata.last_seen_at - 1),
            )
            .is_err());
        assert!(inspect(&session, &issued.metadata, &issued, &clock).is_ok());
        assert_eq!(
            *clock.persisted_floor.lock().unwrap(),
            issued.clock_floor_milliseconds
        );

        let result = session.inspect_persistent_quick_unlock_at(
            &issued.metadata,
            &issued.enrollment_id,
            &request.document.handle,
            clock.as_ref(),
            || Ok(deadline),
        );
        assert_eq!(
            result.err().unwrap().code,
            ErrorCode::QuickUnlockUnavailable
        );
        assert_eq!(*clock.persisted_floor.lock().unwrap(), 0);
        assert!(inspect(&session, &issued.metadata, &issued, &clock).is_err());

        let mut relaunched = new_session();
        assert!(relaunched
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock,
            )
            .is_err());
        assert_eq!(
            relaunched.status().unwrap().phase,
            MobileSessionPhase::Empty
        );
    }

    #[test]
    fn inspection_retires_an_elapsed_enrollment_even_when_wall_time_rolls_back() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let elapsed = Arc::new(AtomicU64::new(0));
        let timing = Arc::new(PersistentQuickUnlockTiming::new({
            let elapsed = elapsed.clone();
            move || Some(elapsed.load(Ordering::Relaxed))
        }));
        let session =
            MobileVaultSession::new_ios_with_persistent_quick_unlock_timing(timing).unwrap();
        let info = inspect(&session, &issued.metadata, &issued, &clock).unwrap();
        let inspect_rollback = || {
            session.inspect_persistent_quick_unlock_at(
                &issued.metadata,
                &issued.enrollment_id,
                &request.document.handle,
                clock.as_ref(),
                || Ok(issued.clock_floor_milliseconds - 1),
            )
        };

        assert!(inspect_rollback().is_err());
        assert_eq!(
            *clock.persisted_floor.lock().unwrap(),
            issued.clock_floor_milliseconds
        );
        elapsed.store(info.remaining_milliseconds, Ordering::Relaxed);
        assert!(inspect_rollback().is_err());
        assert_eq!(*clock.persisted_floor.lock().unwrap(), 0);

        let mut relaunched = new_session();
        assert!(relaunched
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock,
            )
            .is_err());
        assert_eq!(
            relaunched.status().unwrap().phase,
            MobileSessionPhase::Empty
        );
    }

    #[test]
    fn metadata_update_retires_expired_enrollment_and_keeps_passphrase_access() {
        let (mut session, request, issued) = enrolled();
        let clock = clock(&issued);
        session
            .prepare_save(PrepareMobileVaultSaveRequest {
                observed_revision: request.document.revision,
            })
            .unwrap();
        session
            .commit_write(CommitMobileVaultWriteRequest {
                committed_revision: document("saved").revision,
            })
            .unwrap();
        let deadline = PersistentMetadata::decode(&issued.metadata)
            .unwrap()
            .passphrase_at
            + FULL_AUTHENTICATION_MILLIS;

        let error = session
            .update_persistent_quick_unlock_at(clock.as_ref(), || Ok(deadline))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::QuickUnlockUnavailable);
        assert_eq!(*clock.persisted_floor.lock().unwrap(), 0);
        assert!(session.summary().is_ok());
        assert_eq!(
            session
                .update_persistent_quick_unlock(clock.as_ref())
                .unwrap(),
            None
        );
    }

    #[test]
    fn committed_save_rebinds_the_record_and_rejects_the_past_revision() {
        let (mut original, old_request, issued) = enrolled();
        assert_eq!(
            original
                .issue_quick_unlock(Some(&old_request.document.handle))
                .unwrap_err()
                .code,
            ErrorCode::QuickUnlockUnavailable
        );
        let clock = clock(&issued);
        let save = original
            .prepare_save(PrepareMobileVaultSaveRequest {
                observed_revision: old_request.document.revision.clone(),
            })
            .unwrap();
        assert!(original
            .update_persistent_quick_unlock(clock.as_ref())
            .is_err());
        original
            .commit_write(CommitMobileVaultWriteRequest {
                committed_revision: document("saved").revision,
            })
            .unwrap();
        let metadata = original
            .update_persistent_quick_unlock(clock.as_ref())
            .unwrap()
            .unwrap();
        let mut fresh = new_session();
        assert!(fresh
            .prepare_persistent_quick_unlock(
                &metadata,
                &issued.sealed_record,
                transport(&issued),
                old_request,
                clock.clone(),
            )
            .is_err());
        let metadata = fresh
            .prepare_persistent_quick_unlock(
                &metadata,
                &issued.sealed_record,
                transport(&issued),
                OpenMobileVaultRequest {
                    document: document("saved"),
                    encrypted_vault: save.encrypted_vault,
                },
                clock,
            )
            .unwrap();
        assert!(fresh.commit_persistent_quick_unlock(&metadata).is_ok());
    }

    #[test]
    fn deadline_is_inclusive_and_rejects_restored_or_rolled_back_clock_state() {
        let (_, _, issued) = enrolled();
        let mut metadata = PersistentMetadata::decode(&issued.metadata).unwrap();
        let start = metadata.passphrase_at;
        assert_eq!(
            metadata
                .remaining_at(start + FULL_AUTHENTICATION_MILLIS - 1)
                .unwrap(),
            1
        );
        assert!(metadata
            .remaining_at(start + FULL_AUTHENTICATION_MILLIS)
            .is_err());
        metadata.observe_time(start + 10_000).unwrap();
        assert!(metadata.remaining_at(start + 9_999).is_err());
        metadata.last_seen_at = start - 1;
        assert!(metadata.remaining_at(start + 10_000).is_err());
    }

    #[test]
    fn mismatched_records_documents_and_credentials_stay_sealed() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let mut session = new_session();
        let mut different_document = request.document.clone();
        different_document.handle = MobileDocumentHandle::new("switched-vault").unwrap();
        let original = || OpenMobileVaultRequest {
            document: request.document.clone(),
            encrypted_vault: request.encrypted_vault.clone(),
        };
        let switched = OpenMobileVaultRequest {
            document: different_document,
            encrypted_vault: request.encrypted_vault.clone(),
        };
        assert!(session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                switched,
                clock.clone(),
            )
            .is_err());
        let other_key = QuickUnlockCredential::from_bytes(vec![0; 32]).unwrap();
        assert!(session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                other_key,
                original(),
                clock.clone(),
            )
            .is_err());
        assert!(session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                b"other record",
                transport(&issued),
                original(),
                clock,
            )
            .is_err());
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);
    }

    #[test]
    fn pending_clock_checkpoints_keep_the_staged_payload_and_reject_rollback() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let mut session = new_session();
        let metadata = session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock.clone(),
            )
            .unwrap();
        let observed_at = PersistentMetadata::decode(&metadata).unwrap().last_seen_at + 60_000;
        assert!(!session.persistent_access_expired_at(|| Ok(observed_at)));
        assert_eq!(*clock.persisted_floor.lock().unwrap(), observed_at);
        let MobileVaultSessionState::PendingPersistentQuickUnlock(unlocked) = &session.state else {
            panic!("the staged vault should stay sealed");
        };
        assert_eq!(
            unlocked
                .persistent_enrollment
                .as_ref()
                .unwrap()
                .encode()
                .unwrap(),
            metadata
        );
        assert!(session.commit_persistent_quick_unlock(&metadata).is_err());
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);
    }

    #[test]
    fn pending_clock_checkpoint_rejects_expiry_during_the_write() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let mut session = new_session();
        let metadata = session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock.clone(),
            )
            .unwrap();
        let deadline = PersistentMetadata::decode(&metadata).unwrap().passphrase_at
            + FULL_AUTHENTICATION_MILLIS;
        let mut samples = [deadline - 1, deadline].into_iter();
        assert!(session.persistent_access_expired_at(|| Ok(samples.next().unwrap())));
        assert_eq!(*clock.persisted_floor.lock().unwrap(), 0);
        assert!(session.commit_persistent_quick_unlock(&metadata).is_err());
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);
    }

    #[test]
    fn elapsed_expiry_during_a_slow_clock_write_retires_enrollment_across_restart() {
        let (_, request, issued) = enrolled();
        let mut metadata = PersistentMetadata::decode(&issued.metadata).unwrap();
        metadata.passphrase_at = metadata.last_seen_at - FULL_AUTHENTICATION_MILLIS + 60_000;
        let encoded = metadata.encode().unwrap();

        for write_succeeds in [true, false] {
            let durable_clock = clock(&issued);
            let elapsed = Arc::new(AtomicU64::new(0));
            let timing = PersistentQuickUnlockTiming::new({
                let elapsed = elapsed.clone();
                move || Some(elapsed.load(Ordering::Relaxed))
            });
            let writing_clock = DeadlineWriteClock {
                inner: durable_clock.clone(),
                elapsed,
                write_succeeds,
            };

            assert!(metadata
                .checkpoint(&writing_clock, &timing, || Ok(metadata.last_seen_at))
                .is_err());
            assert_eq!(*durable_clock.persisted_floor.lock().unwrap(), 0);

            let mut relaunched = new_session();
            assert!(inspect(&relaunched, &encoded, &issued, &durable_clock).is_ok());
            assert!(relaunched
                .prepare_persistent_quick_unlock(
                    &encoded,
                    &issued.sealed_record,
                    transport(&issued),
                    OpenMobileVaultRequest {
                        document: request.document.clone(),
                        encrypted_vault: request.encrypted_vault.clone(),
                    },
                    durable_clock,
                )
                .is_err());
            assert_eq!(
                relaunched.status().unwrap().phase,
                MobileSessionPhase::Empty
            );
        }
    }

    #[test]
    fn a_dirty_sessions_clock_floor_survives_restart_without_a_vault_save() {
        let (_, request, issued) = enrolled();
        let restored = OpenMobileVaultRequest {
            document: request.document.clone(),
            encrypted_vault: request.encrypted_vault.clone(),
        };
        let clock = clock(&issued);
        let mut session = new_session();
        let metadata = session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock.clone(),
            )
            .unwrap();
        session.commit_persistent_quick_unlock(&metadata).unwrap();
        session
            .create_entry(CreateEntryRequest {
                title: "Synthetic dirty entry".into(),
                username: String::new(),
                password: SecretString::new(unique_test_secret()),
                collection: None,
                url: None,
                notes: None,
                tags: Vec::new(),
            })
            .unwrap();
        assert!(session
            .update_persistent_quick_unlock(clock.as_ref())
            .is_err());
        let observed_at = PersistentMetadata::decode(&metadata).unwrap().last_seen_at + 60_000;
        assert!(!session.persistent_access_expired_at(|| Ok(observed_at)));
        drop(session);

        let mut fresh = new_session();
        assert!(fresh
            .prepare_persistent_quick_unlock(
                &metadata,
                &issued.sealed_record,
                transport(&issued),
                restored,
                clock,
            )
            .is_err());
        assert_eq!(fresh.status().unwrap().phase, MobileSessionPhase::Empty);
    }

    #[test]
    fn persistent_reads_seal_the_vault_when_clock_storage_is_unavailable() {
        let (_, request, issued) = enrolled();
        let clock = clock(&issued);
        let mut session = new_session();
        let metadata = session
            .prepare_persistent_quick_unlock(
                &issued.metadata,
                &issued.sealed_record,
                transport(&issued),
                request,
                clock.clone(),
            )
            .unwrap();
        session.commit_persistent_quick_unlock(&metadata).unwrap();
        *clock.persisted_floor.lock().unwrap() = 0;
        assert_eq!(session.summary().unwrap_err().code, ErrorCode::VaultLocked);
        assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);
    }

    #[test]
    fn security_scoped_documents_keep_session_only_quick_unlock() {
        let mut session = new_session();
        let mut provider_document = document("new");
        provider_document.kind = MobileDocumentKind::IosSecurityScoped;
        session
            .create(CreateMobileVaultRequest {
                document: provider_document,
                password: SecretString::new(unique_test_secret()),
                name: "Synthetic provider fixture".into(),
            })
            .unwrap();
        session
            .commit_write(CommitMobileVaultWriteRequest {
                committed_revision: document("initial").revision,
            })
            .unwrap();
        assert!(session.issue_persistent_quick_unlock().is_err());
        assert!(session.issue_quick_unlock(None).is_ok());
    }
}
