use core::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use vault_core::quick_unlock::{QuickUnlockCredential as CoreCredential, SealedQuickUnlock};

use super::{
    core_vault, encrypted_vault_digest, mobile_summary, ApiError, ApiOperation, ErrorCode,
    MobileDocument, MobileDocumentHandle, MobileDocumentKind, MobileVaultSession,
    MobileVaultSessionState, MobileVaultSummary, OpenMobileVaultRequest,
    PersistentQuickUnlockClock, PersistentQuickUnlockTiming, UnlockedMobileVault,
};

const QUICK_UNLOCK_WINDOW: Duration = Duration::from_secs(10 * 60);

// Some monotonic clocks stop during suspend. Wall time is a secondary bound,
// and the native client must also enforce its OS suspend-aware deadline.
#[derive(Clone, Copy)]
pub(super) struct QuickUnlockWindow {
    monotonic_start: Instant,
    pub(super) wall_start: SystemTime,
}

impl QuickUnlockWindow {
    pub(super) fn start() -> Self {
        Self {
            monotonic_start: Instant::now(),
            wall_start: SystemTime::now(),
        }
    }

    pub(super) fn expired(self) -> bool {
        self.expired_at(Instant::now(), SystemTime::now())
    }

    fn expired_at(self, monotonic: Instant, wall: SystemTime) -> bool {
        monotonic
            .checked_duration_since(self.monotonic_start)
            .is_none_or(|elapsed| elapsed >= QUICK_UNLOCK_WINDOW)
            || wall
                .duration_since(self.wall_start)
                .map_or(true, |elapsed| elapsed >= QUICK_UNLOCK_WINDOW)
    }
}

pub(super) enum Authentication {
    Creating,
    Passphrase(QuickUnlockWindow, Option<u64>),
    QuickUnlock(QuickUnlockWindow),
    PersistentQuickUnlock(QuickUnlockWindow, Arc<dyn PersistentQuickUnlockClock>),
}

impl Authentication {
    pub(super) fn passphrase(timing: Option<&PersistentQuickUnlockTiming>) -> Self {
        let elapsed_at = timing.and_then(|timing| timing.sample().ok());
        Self::Passphrase(QuickUnlockWindow::start(), elapsed_at)
    }
}

pub(super) struct QuickUnlockEnrollment {
    sealed: SealedQuickUnlock,
    window: QuickUnlockWindow,
}

pub(super) struct QuickUnlockBinding {
    document: MobileDocument,
    digest: [u8; 32],
}

/// A secret transported by the native adapter only to and from protected storage.
pub struct QuickUnlockCredential(pub(super) CoreCredential);

impl QuickUnlockCredential {
    /// Validate the length and erase the incoming transport buffer.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        CoreCredential::from_bytes(bytes).map(Self)
    }

    /// Borrow the wrapping key only for transfer to platform secure storage.
    pub fn expose_secret(&self) -> &[u8; 32] {
        self.0.expose_secret()
    }
}

impl zeroize::ZeroizeOnDrop for QuickUnlockCredential {}

impl fmt::Debug for QuickUnlockCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl fmt::Display for QuickUnlockCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

#[derive(Debug)]
pub struct IssuedQuickUnlock {
    pub enrollment_id: String,
    pub credential: QuickUnlockCredential,
}

impl MobileVaultSession {
    /// Issue a session-only credential after passphrase authentication.
    /// For an app-scoped iOS vault, the adapter must supply the document handle
    /// from a fresh check for absence of an active enrollment in Keychain.
    pub fn issue_quick_unlock(
        &mut self,
        no_persistent_enrollment_for: Option<&MobileDocumentHandle>,
    ) -> Result<IssuedQuickUnlock, ApiError> {
        self.client.authorize(ApiOperation::IssueQuickUnlock)?;
        let unlocked = self.unlocked()?;
        let Authentication::Passphrase(window, _) = unlocked.authentication else {
            return Err(unavailable());
        };
        if unlocked.persistent_enrollment.is_some()
            || (unlocked.document.kind == MobileDocumentKind::IosAppScoped
                && no_persistent_enrollment_for != Some(&unlocked.document.handle))
        {
            return Err(unavailable());
        }
        if window.expired() {
            self.clear();
            return Err(unavailable());
        }
        if unlocked.dirty || unlocked.committed_digest.is_none() {
            return Err(unavailable());
        }

        let (sealed, credential) =
            SealedQuickUnlock::seal(unlocked.master_password.as_str()).ok_or_else(unavailable)?;
        if window.expired() {
            self.clear();
            return Err(unavailable());
        }
        let enrollment_id = sealed.enrollment_id().to_owned();
        self.quick_unlock = Some(QuickUnlockEnrollment { sealed, window });
        Ok(IssuedQuickUnlock {
            enrollment_id,
            credential: QuickUnlockCredential(credential),
        })
    }

    /// Seal routine access. Ineligible sessions fall back to a full lock.
    pub fn lock_for_quick_unlock(&mut self) -> Result<Option<String>, ApiError> {
        self.client.authorize(ApiOperation::LockForQuickUnlock)?;
        self.clear_expired_quick_unlock();
        let Some(enrollment) = &self.quick_unlock else {
            self.clear();
            return Ok(None);
        };
        let enrollment_id = enrollment.sealed.enrollment_id().to_owned();
        if matches!(&self.state, MobileVaultSessionState::QuickUnlockLocked(_)) {
            return Ok(Some(enrollment_id));
        }
        if let MobileVaultSessionState::Unlocked(unlocked) = &self.state {
            if let Some(digest) = unlocked.committed_digest.filter(|_| !unlocked.dirty) {
                self.state = MobileVaultSessionState::QuickUnlockLocked(QuickUnlockBinding {
                    document: unlocked.document.clone(),
                    digest,
                });
                return Ok(Some(enrollment_id));
            }
        }
        self.clear();
        Ok(None)
    }

    /// Re-enter with a protected credential and freshly coordinated encrypted bytes.
    pub fn redeem_quick_unlock(
        &mut self,
        enrollment_id: &str,
        credential: QuickUnlockCredential,
        request: OpenMobileVaultRequest,
    ) -> Result<MobileVaultSummary, ApiError> {
        self.client.authorize(ApiOperation::RedeemQuickUnlock)?;
        self.clear_expired_quick_unlock();
        let MobileVaultSessionState::QuickUnlockLocked(binding) = &self.state else {
            return Err(unavailable());
        };
        let Some(enrollment) = self.quick_unlock.as_ref() else {
            return Err(unavailable());
        };
        if enrollment.sealed.enrollment_id() != enrollment_id {
            return Err(unavailable());
        }

        let result = Self::open_from_enrollment(binding, enrollment, credential, &request);
        match result {
            Ok(unlocked) => {
                let summary = mobile_summary(&unlocked.meta, unlocked.entries.len());
                self.state = MobileVaultSessionState::Unlocked(unlocked);
                Ok(summary)
            }
            Err(error) => {
                self.clear();
                Err(error)
            }
        }
    }

    fn open_from_enrollment(
        binding: &QuickUnlockBinding,
        enrollment: &QuickUnlockEnrollment,
        credential: QuickUnlockCredential,
        request: &OpenMobileVaultRequest,
    ) -> Result<UnlockedMobileVault, ApiError> {
        let window = enrollment.window;
        let encrypted_vault = request.encrypted_vault.as_bytes();
        // Equality checks include the previously authorized platform, access level and revision.
        if window.expired()
            || binding.document != request.document
            || binding.digest != encrypted_vault_digest(encrypted_vault)
        {
            return Err(unavailable());
        }
        let passphrase = enrollment
            .sealed
            .unseal(&credential.0)
            .ok_or_else(unavailable)?;
        drop(credential);
        let (meta, entries) = core_vault::open_vault_bytes(encrypted_vault, &passphrase)
            .map_err(|_| unavailable())?;
        if window.expired() {
            return Err(unavailable());
        }
        Ok(UnlockedMobileVault {
            document: request.document.clone(),
            master_password: passphrase,
            authentication: Authentication::QuickUnlock(window),
            persistent_enrollment: None,
            committed_digest: Some(binding.digest),
            pending_digest: None,
            meta,
            entries,
            dirty: false,
        })
    }

    /// Revoke this enrollment before deleting the platform item. Ignore stale IDs.
    pub fn revoke_quick_unlock(&mut self, enrollment_id: &str) -> Result<(), ApiError> {
        self.client.authorize(ApiOperation::RevokeQuickUnlock)?;
        self.clear_expired_quick_unlock();
        if self
            .quick_unlock
            .as_ref()
            .is_some_and(|enrollment| enrollment.sealed.enrollment_id() == enrollment_id)
        {
            if matches!(
                &self.state,
                MobileVaultSessionState::QuickUnlockLocked(_)
                    | MobileVaultSessionState::Unlocked(UnlockedMobileVault {
                        authentication: Authentication::QuickUnlock(_),
                        ..
                    })
            ) {
                self.clear();
            } else {
                self.quick_unlock = None;
            }
        }
        Ok(())
    }

    pub(super) fn clear_expired_quick_unlock(&mut self) {
        if self.persistent_access_expired() {
            self.clear();
            return;
        }
        if self
            .quick_unlock
            .as_ref()
            .is_some_and(|grant| grant.window.expired())
            || matches!(&self.state, MobileVaultSessionState::Unlocked(UnlockedMobileVault {
                authentication: Authentication::QuickUnlock(window), ..
            }) if window.expired())
        {
            self.clear();
        }
    }
}

pub(super) fn unavailable() -> ApiError {
    ApiError::stable(ErrorCode::QuickUnlockUnavailable)
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use super::*;
    use crate::mobile_session::tests::unique_test_secret;
    use crate::mobile_session::{
        CommitMobileVaultWriteRequest, CreateMobileVaultRequest, DocumentRevision,
        EncryptedVaultBytes, MobileDocumentAccess, MobileDocumentHandle, MobileDocumentKind,
        MobileSessionPhase, PrepareMobileVaultSaveRequest, UnlockMobileVaultRequest,
    };
    use crate::{ClientKind, CreateEntryRequest, SecretString};

    fn fixture_passphrase() -> &'static SecretString {
        static PASSPHRASE: OnceLock<SecretString> = OnceLock::new();
        PASSPHRASE.get_or_init(|| SecretString::new(unique_test_secret()))
    }

    fn document(revision: &str) -> MobileDocument {
        MobileDocument {
            handle: MobileDocumentHandle::new("test-handle").unwrap(),
            kind: MobileDocumentKind::IosAppScoped,
            access: MobileDocumentAccess::ReadWrite,
            revision: DocumentRevision::new(revision).unwrap(),
        }
    }

    fn snapshot() -> OpenMobileVaultRequest {
        static VAULT: OnceLock<EncryptedVaultBytes> = OnceLock::new();
        OpenMobileVaultRequest {
            document: document("initial"),
            encrypted_vault: VAULT
                .get_or_init(|| {
                    let (_, bytes) = core_vault::create_vault_bytes(
                        fixture_passphrase().expose_secret(),
                        "Quick Unlock Fixture",
                    )
                    .unwrap();
                    EncryptedVaultBytes::new(bytes)
                })
                .clone(),
        }
    }

    fn unlock(session: &mut MobileVaultSession) {
        session
            .unlock(UnlockMobileVaultRequest {
                password: fixture_passphrase().clone(),
            })
            .unwrap();
    }

    fn enrolled() -> (MobileVaultSession, IssuedQuickUnlock) {
        let mut session = MobileVaultSession::new(ClientKind::IosApp).unwrap();
        session.open(snapshot()).unwrap();
        unlock(&mut session);
        let issued = session
            .issue_quick_unlock(Some(&document("initial").handle))
            .unwrap();
        (session, issued)
    }

    fn transport(issued: &IssuedQuickUnlock) -> QuickUnlockCredential {
        QuickUnlockCredential::from_bytes(issued.credential.expose_secret().to_vec()).unwrap()
    }

    #[test]
    fn enrollment_requires_password_and_a_committed_vault() {
        let mut session = MobileVaultSession::new(ClientKind::IosApp).unwrap();
        let handle = document("initial").handle;
        session.open(snapshot()).unwrap();
        assert_eq!(
            session.issue_quick_unlock(Some(&handle)).unwrap_err().code,
            ErrorCode::VaultLocked
        );
        assert!(session
            .unlock(UnlockMobileVaultRequest {
                password: SecretString::new(format!("{}-wrong", unique_test_secret()))
            })
            .is_err());
        assert!(session.issue_quick_unlock(Some(&handle)).is_err());
        session.lock().unwrap();

        session
            .create(CreateMobileVaultRequest {
                document: document("new"),
                name: "Fixture".to_owned(),
                password: fixture_passphrase().clone(),
            })
            .unwrap();
        assert_eq!(
            session.issue_quick_unlock(Some(&handle)).unwrap_err().code,
            ErrorCode::QuickUnlockUnavailable
        );
        session
            .commit_write(CommitMobileVaultWriteRequest {
                committed_revision: DocumentRevision::new("created").unwrap(),
            })
            .unwrap();
        assert!(session.issue_quick_unlock(Some(&handle)).is_ok());
    }

    #[test]
    fn app_scoped_session_issuance_requires_a_matching_keychain_check_after_passphrase_unlock() {
        let timing = Arc::new(PersistentQuickUnlockTiming::new(|| Some(0)));
        let mut session =
            MobileVaultSession::new_ios_with_persistent_quick_unlock_timing(timing).unwrap();
        session.open(snapshot()).unwrap();
        unlock(&mut session);
        session.issue_persistent_quick_unlock().unwrap();
        session.lock().unwrap();
        session.open(snapshot()).unwrap();
        unlock(&mut session);

        let other_vault = MobileDocumentHandle::new("other-vault").unwrap();
        for confirmation in [None, Some(&other_vault)] {
            assert_eq!(
                session.issue_quick_unlock(confirmation).unwrap_err().code,
                ErrorCode::QuickUnlockUnavailable
            );
        }
        assert!(session.summary().is_ok());

        let checked_vault = document("initial").handle;
        assert!(session.issue_quick_unlock(Some(&checked_vault)).is_ok());
    }

    #[test]
    fn reentry_preserves_enrollment_and_save_behavior() {
        let (mut session, issued) = enrolled();
        let original_start = session
            .quick_unlock
            .as_ref()
            .unwrap()
            .window
            .monotonic_start;
        assert_eq!(
            session.lock_for_quick_unlock().unwrap().as_deref(),
            Some(issued.enrollment_id.as_str())
        );
        assert!(session.status().unwrap().summary.is_none());
        assert!(session.list_entries().is_err());
        session
            .redeem_quick_unlock(&issued.enrollment_id, transport(&issued), snapshot())
            .unwrap();
        assert_eq!(
            session
                .issue_quick_unlock(Some(&document("initial").handle))
                .unwrap_err()
                .code,
            ErrorCode::QuickUnlockUnavailable
        );
        assert_eq!(
            session
                .quick_unlock
                .as_ref()
                .unwrap()
                .window
                .monotonic_start,
            original_start
        );

        session
            .create_entry(CreateEntryRequest {
                title: "Synthetic entry".to_owned(),
                username: String::new(),
                password: SecretString::new(unique_test_secret()),
                collection: None,
                url: None,
                notes: None,
                tags: Vec::new(),
            })
            .unwrap();
        let saved = session
            .prepare_save(PrepareMobileVaultSaveRequest {
                observed_revision: DocumentRevision::new("initial").unwrap(),
            })
            .unwrap();
        session
            .commit_write(CommitMobileVaultWriteRequest {
                committed_revision: DocumentRevision::new("saved").unwrap(),
            })
            .unwrap();
        assert_eq!(
            session.lock_for_quick_unlock().unwrap().as_deref(),
            Some(issued.enrollment_id.as_str())
        );
        let summary = session
            .redeem_quick_unlock(
                &issued.enrollment_id,
                transport(&issued),
                OpenMobileVaultRequest {
                    document: document("saved"),
                    encrypted_vault: saved.encrypted_vault,
                },
            )
            .unwrap();
        assert_eq!(summary.entry_count, 1);
        // Revocation racing just after redemption must seal the biometric session too.
        session.revoke_quick_unlock(&issued.enrollment_id).unwrap();
        assert!(session.summary().is_err());
    }

    #[test]
    fn mismatches_stay_locked_and_discard_the_enrollment() {
        for mismatch in [
            "handle",
            "revision",
            "access",
            "tampered",
            "rekeyed",
            "credential",
        ] {
            let (mut session, issued) = enrolled();
            session.lock_for_quick_unlock().unwrap();
            let mut request = snapshot();
            let credential = if mismatch == "credential" {
                QuickUnlockCredential::from_bytes(vec![0; 32]).unwrap()
            } else {
                transport(&issued)
            };
            match mismatch {
                "handle" => {
                    request.document.handle = MobileDocumentHandle::new("different").unwrap()
                }
                "revision" => request.document.revision = DocumentRevision::new("changed").unwrap(),
                "access" => request.document.access = MobileDocumentAccess::ReadOnly,
                "tampered" => {
                    let mut bytes = request.encrypted_vault.as_bytes().to_vec();
                    let last = bytes.last_mut().unwrap();
                    *last ^= 1;
                    request.encrypted_vault = EncryptedVaultBytes::new(bytes);
                }
                "rekeyed" => {
                    let (meta, entries) = core_vault::open_vault_bytes(
                        request.encrypted_vault.as_bytes(),
                        fixture_passphrase().expose_secret(),
                    )
                    .unwrap();
                    let replacement =
                        SecretString::new(format!("{}-rekeyed", unique_test_secret()));
                    request.encrypted_vault = EncryptedVaultBytes::new(
                        core_vault::save_vault_bytes(replacement.expose_secret(), &meta, &entries)
                            .unwrap(),
                    );
                }
                _ => {}
            }
            let error = session
                .redeem_quick_unlock(&issued.enrollment_id, credential, request)
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::QuickUnlockUnavailable, "{mismatch}");
            assert!(session.status().unwrap().summary.is_none());
            assert!(session.quick_unlock.is_none());
            session.open(snapshot()).unwrap();
            unlock(&mut session);
        }
    }

    #[test]
    fn expiry_revocation_and_hard_lock_reject_delayed_credentials() {
        for invalidate in ["expired", "revoked", "hard-lock", "process-exit"] {
            let (mut session, issued) = enrolled();
            session.lock_for_quick_unlock().unwrap();
            match invalidate {
                "expired" => {
                    session.quick_unlock.as_mut().unwrap().window.wall_start -= QUICK_UNLOCK_WINDOW
                }
                "revoked" => session.revoke_quick_unlock(&issued.enrollment_id).unwrap(),
                "hard-lock" => {
                    session.lock().unwrap();
                }
                _ => session = MobileVaultSession::new(ClientKind::IosApp).unwrap(),
            }
            let error = session
                .redeem_quick_unlock(&issued.enrollment_id, transport(&issued), snapshot())
                .unwrap_err();
            assert_eq!(
                error.code,
                ErrorCode::QuickUnlockUnavailable,
                "{invalidate}"
            );
            assert_eq!(session.status().unwrap().phase, MobileSessionPhase::Empty);
        }
    }

    #[test]
    fn status_discards_expired_vault_state_and_enrollment() {
        for routine_lock in [false, true] {
            let (mut session, issued) = enrolled();
            if routine_lock {
                session.lock_for_quick_unlock().unwrap();
            }
            session.quick_unlock.as_mut().unwrap().window.wall_start -= QUICK_UNLOCK_WINDOW;

            let status = session.status().unwrap();
            assert_eq!(status.phase, MobileSessionPhase::Empty);
            assert!(status.summary.is_none());
            assert!(matches!(session.state, MobileVaultSessionState::Empty));
            assert!(session.quick_unlock.is_none());
            assert_eq!(
                session
                    .redeem_quick_unlock(&issued.enrollment_id, transport(&issued), snapshot())
                    .unwrap_err()
                    .code,
                ErrorCode::QuickUnlockUnavailable
            );

            session.open(snapshot()).unwrap();
            unlock(&mut session);
            assert!(session.summary().is_ok());
        }
    }

    #[test]
    fn secret_read_discards_expired_redeemed_session_without_status_poll() {
        let (mut session, issued) = enrolled();
        session.lock_for_quick_unlock().unwrap();
        session
            .redeem_quick_unlock(&issued.enrollment_id, transport(&issued), snapshot())
            .unwrap();
        session.quick_unlock.as_mut().unwrap().window.wall_start -= QUICK_UNLOCK_WINDOW;

        assert_eq!(
            session.reveal_secret("entry-id").unwrap_err().code,
            ErrorCode::VaultLocked
        );
        assert!(matches!(session.state, MobileVaultSessionState::Empty));
        assert!(session.quick_unlock.is_none());
    }

    #[test]
    fn failed_save_discards_quick_unlock_on_routine_lock() {
        let (mut session, issued) = enrolled();
        session
            .prepare_save(PrepareMobileVaultSaveRequest {
                observed_revision: DocumentRevision::new("initial").unwrap(),
            })
            .unwrap();
        assert_eq!(
            session.report_save_failure().unwrap_err().code,
            ErrorCode::SaveFailed
        );
        assert!(session.lock_for_quick_unlock().unwrap().is_none());
        assert!(session
            .redeem_quick_unlock(&issued.enrollment_id, transport(&issued), snapshot())
            .is_err());
    }

    #[test]
    fn deadline_is_inclusive_and_clock_rollback_fails_closed() {
        let window = QuickUnlockWindow::start();
        assert!(!window.expired_at(window.monotonic_start, window.wall_start));
        assert!(window.expired_at(
            window.monotonic_start + QUICK_UNLOCK_WINDOW,
            window.wall_start
        ));
        assert!(window.expired_at(
            window.monotonic_start,
            window.wall_start + QUICK_UNLOCK_WINDOW
        ));
        assert!(window.expired_at(
            window.monotonic_start,
            window.wall_start - Duration::from_secs(1)
        ));
    }
}
