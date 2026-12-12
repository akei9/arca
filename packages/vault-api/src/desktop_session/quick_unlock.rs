use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use vault_core::quick_unlock::SealedQuickUnlock;
use vault_core::{VaultEntry, VaultMeta};

use super::{
    core_vault, monotonic_now, ApiError, ApiOperation, DesktopSessionError, DesktopSessionState,
    DesktopVaultSession, ErrorCode, SecretString, UnlockedDesktopVault, VaultFileSnapshot,
    VaultSummary,
};
pub use crate::quick_unlock::{IssuedQuickUnlock, QuickUnlockCredential};

const QUICK_UNLOCK_WINDOW: Duration = Duration::from_secs(8 * 60 * 60);

#[derive(Clone, Copy)]
pub(super) struct ClockSample {
    monotonic: Duration,
    wall: SystemTime,
}

impl ClockSample {
    fn read() -> Option<Self> {
        Some(Self {
            monotonic: monotonic_now()?,
            wall: SystemTime::now(),
        })
    }
}

pub(super) struct DesktopQuickUnlockWindow {
    authenticated: ClockSample,
    last: ClockSample,
}

impl DesktopQuickUnlockWindow {
    pub(super) fn start() -> Option<Self> {
        let authenticated = ClockSample::read()?;
        Some(Self {
            authenticated,
            last: authenticated,
        })
    }

    pub(super) fn validate_at_publication(mut self) -> Option<Self> {
        self.check(ClockSample::read()).then_some(self)
    }

    fn check(&mut self, now: Option<ClockSample>) -> bool {
        let Some(now) = now else { return false };
        if now.monotonic < self.last.monotonic
            || now.wall < self.last.wall
            || now.monotonic - self.authenticated.monotonic >= QUICK_UNLOCK_WINDOW
            || now
                .wall
                .duration_since(self.authenticated.wall)
                .is_ok_and(|elapsed| elapsed >= QUICK_UNLOCK_WINDOW)
        {
            return false;
        }
        self.last = now;
        true
    }
}

#[derive(Clone, PartialEq, Eq)]
struct DesktopVaultBinding {
    // The verified snapshot includes the canonical path, file identity, and encrypted digest.
    snapshot: VaultFileSnapshot,
    locator: PathBuf,
    registration: u64,
}

pub(super) struct DesktopQuickUnlockEnrollment {
    sealed: SealedQuickUnlock,
    binding: DesktopVaultBinding,
    active: bool,
}

/// A native-only ticket for one biometric prompt. It contains no wrapping key.
pub struct DesktopQuickUnlockAttempt {
    enrollment_id: String,
    generation: u64,
    path: PathBuf,
    binding: DesktopVaultBinding,
}

impl fmt::Debug for DesktopQuickUnlockAttempt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DesktopQuickUnlockAttempt")
            .finish_non_exhaustive()
    }
}

impl DesktopQuickUnlockAttempt {
    pub fn enrollment_id(&self) -> &str {
        &self.enrollment_id
    }
}

struct StagedQuickUnlock {
    passphrase: SecretString,
    meta: VaultMeta,
    entries: Vec<VaultEntry>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DesktopQuickUnlockStatus {
    pub enrolled: bool,
    pub can_enroll: bool,
    pub selected_vault_enrolled: bool,
    generation: u64,
}

impl DesktopVaultSession {
    /// Read eligibility without creating an attempt or touching inactivity.
    pub fn quick_unlock_status(
        &self,
        path: Option<&Path>,
    ) -> Result<DesktopQuickUnlockStatus, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RedeemQuickUnlock)?;
        let canonical = path.and_then(|path| path.canonicalize().ok());
        let mut state = self.state()?;
        state.check_deadlines();
        let enrollment = state
            .enrollment
            .as_ref()
            .filter(|enrollment| enrollment.active);
        Ok(DesktopQuickUnlockStatus {
            enrolled: enrollment.is_some(),
            generation: state.generation,
            can_enroll: state.native_session_verified
                && state.quick_unlock_window.is_some()
                && state.enrollment.is_none()
                && state.vault.as_ref().is_some_and(|vault| {
                    vault
                        .snapshot
                        .as_ref()
                        .and_then(VaultFileSnapshot::unix_identity)
                        .is_some()
                }),
            selected_vault_enrolled: state.vault.is_none()
                && enrollment.is_some_and(|enrollment| {
                    canonical.as_deref() == Some(enrollment.binding.snapshot.canonical_path())
                }),
        })
    }

    /// Retire a missing credential only if the attributes check belongs to this verified session.
    pub fn revoke_missing_quick_unlock(
        &self,
        enrollment_id: &str,
        observed: &DesktopQuickUnlockStatus,
    ) -> Result<(), DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RevokeQuickUnlock)?;
        let mut state = self.state()?;
        state.check_deadlines();
        if state.native_session_verified
            && state.generation == observed.generation
            && state.active_enrollment_id() == Some(enrollment_id)
        {
            state.retire_quick_unlock();
        }
        Ok(())
    }

    /// Retire an invalid credential only if its native redemption attempt is still current.
    pub fn revoke_failed_quick_unlock_attempt(
        &self,
        attempt: DesktopQuickUnlockAttempt,
    ) -> Result<(), DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RevokeQuickUnlock)?;
        let mut state = self.state()?;
        state.check_deadlines();
        if state.current_attempt(&attempt).is_ok() {
            state.retire_quick_unlock();
        }
        Ok(())
    }

    /// Retire the bound enrollment when selecting a different vault or forgetting this one.
    pub fn reconcile_quick_unlock_selection(
        &self,
        path: &Path,
        forgetting: bool,
    ) -> Result<(), DesktopSessionError> {
        if !self.supports_native_quick_unlock() {
            return Ok(());
        }
        let canonical = path.canonicalize().ok();
        let mut state = self.state()?;
        state.check_deadlines();
        if let Some(enrollment) = &state.enrollment {
            let bound_path = enrollment.binding.snapshot.canonical_path();
            let same_vault = canonical.as_deref() == Some(bound_path)
                || (forgetting && (path == bound_path || path == enrollment.binding.locator));
            if same_vault == forgetting {
                state.lock_enrolled_vault(true);
            }
        }
        Ok(())
    }

    /// Begin opt-in after a verified passphrase unlock. The record stays inactive
    /// until the native adapter confirms that it stored the wrapping credential.
    pub fn issue_quick_unlock(&self) -> Result<IssuedQuickUnlock, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::IssueQuickUnlock)?;
        let mut state = self.state()?;
        state.check_deadlines();
        if !state.native_session_verified
            || state.quick_unlock_window.is_none()
            || state.enrollment.is_some()
        {
            return Err(unavailable());
        }
        let vault = state.vault.as_ref().ok_or_else(unavailable)?;
        let snapshot = vault.snapshot.as_ref().ok_or_else(unavailable)?;
        if snapshot.unix_identity().is_none() {
            return Err(unavailable());
        }
        let (sealed, credential) =
            SealedQuickUnlock::seal(vault.passphrase.expose_secret()).ok_or_else(unavailable)?;
        let enrollment_id = sealed.enrollment_id().to_owned();
        let binding = DesktopVaultBinding {
            snapshot: snapshot.clone(),
            locator: vault.path.clone(),
            registration: vault.registration,
        };
        state.check_deadlines();
        self.apply_pending_native_lock(&mut state);
        if !state.native_session_verified
            || state.quick_unlock_window.is_none()
            || state.vault.is_none()
        {
            return Err(unavailable());
        }
        state.enrollment = Some(DesktopQuickUnlockEnrollment {
            sealed,
            binding,
            active: false,
        });
        Ok(IssuedQuickUnlock {
            enrollment_id,
            credential: QuickUnlockCredential(credential),
        })
    }

    /// Finish enrollment only after protected storage succeeds for this exact ID.
    pub fn confirm_quick_unlock(&self, enrollment_id: &str) -> Result<(), DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::IssueQuickUnlock)?;
        let (path, binding) = {
            let mut state = self.state()?;
            state.check_deadlines();
            let (vault, enrollment) = state.confirmation_state(enrollment_id)?;
            (vault.path.clone(), enrollment.binding.clone())
        };
        let verified = snapshot_matches(&path, &binding.snapshot);
        let mut state = self.state()?;
        state.check_deadlines();
        let (_, enrollment) = state.confirmation_state(enrollment_id)?;
        if enrollment.binding != binding {
            return Err(unavailable());
        }
        if !verified {
            state.retire_quick_unlock();
            return Err(unavailable());
        }
        state.enrollment.as_mut().ok_or_else(unavailable)?.active = true;
        Ok(())
    }

    /// Lock without retaining plaintext. An active enrollment can survive this lock.
    pub fn lock_for_quick_unlock(&self) -> Result<Option<String>, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::LockForQuickUnlock)?;
        let state = self.lock_state()?;
        Ok(state.active_enrollment_id().map(str::to_owned))
    }

    /// Determine eligibility before starting any native biometric interaction.
    pub fn prepare_quick_unlock(
        &self,
        path: &Path,
    ) -> Result<DesktopQuickUnlockAttempt, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RedeemQuickUnlock)?;
        let attempt = {
            let mut state = self.state()?;
            state.check_deadlines();
            if !state.native_session_verified || state.vault.is_some() {
                return Err(unavailable());
            }
            let enrollment = state
                .enrollment
                .as_ref()
                .filter(|enrollment| enrollment.active)
                .ok_or_else(unavailable)?;
            let enrollment_id = enrollment.sealed.enrollment_id().to_owned();
            let binding = enrollment.binding.clone();
            state.advance_generation();
            DesktopQuickUnlockAttempt {
                enrollment_id,
                generation: state.generation,
                path: path.to_owned(),
                binding,
            }
        };
        let canonical_matches = path
            .canonicalize()
            .is_ok_and(|canonical| canonical == attempt.binding.snapshot.canonical_path());
        let mut state = self.state()?;
        state.check_deadlines();
        state.current_attempt(&attempt)?;
        if !canonical_matches {
            state.retire_quick_unlock();
            return Err(unavailable());
        }
        Ok(attempt)
    }

    /// Redeem a previously prepared native attempt with a credential read from protected storage.
    pub fn redeem_quick_unlock(
        &self,
        attempt: DesktopQuickUnlockAttempt,
        credential: QuickUnlockCredential,
    ) -> Result<VaultSummary, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RedeemQuickUnlock)?;
        {
            let mut state = self.state()?;
            state.check_deadlines();
            state.current_attempt(&attempt)?;
        }
        let result = self.open_quick_unlock(&attempt, credential);
        self.finish_quick_unlock(&attempt, result, snapshot_matches)
    }

    fn open_quick_unlock(
        &self,
        attempt: &DesktopQuickUnlockAttempt,
        credential: QuickUnlockCredential,
    ) -> Result<StagedQuickUnlock, DesktopSessionError> {
        let (encrypted, snapshot) =
            core_vault::read_vault_snapshot(&attempt.path).map_err(|_| unavailable())?;
        if snapshot != attempt.binding.snapshot {
            return Err(unavailable());
        }
        let passphrase = {
            let mut state = self.state()?;
            state.check_deadlines();
            state
                .current_attempt(attempt)?
                .sealed
                .unseal(&credential.0)
                .ok_or_else(unavailable)?
        };
        drop(credential);
        let (meta, entries) =
            core_vault::open_vault_bytes(&encrypted, &passphrase).map_err(|_| unavailable())?;
        Ok(StagedQuickUnlock {
            passphrase: SecretString(passphrase),
            meta,
            entries,
        })
    }

    fn finish_quick_unlock(
        &self,
        attempt: &DesktopQuickUnlockAttempt,
        result: Result<StagedQuickUnlock, DesktopSessionError>,
        verify_snapshot: impl FnOnce(&Path, &VaultFileSnapshot) -> bool,
    ) -> Result<VaultSummary, DesktopSessionError> {
        // Check the path again after KDBX authentication, just before publishing the session.
        let result = result.and_then(|staged| {
            {
                let mut state = self.state()?;
                state.check_deadlines();
                state.current_attempt(attempt)?;
            }
            verify_snapshot(&attempt.path, &attempt.binding.snapshot)
                .then_some(staged)
                .ok_or_else(unavailable)
        });
        let mut state = self.state()?;
        let now = monotonic_now();
        state.check_deadlines_at(now);
        state.current_attempt(attempt)?;
        match result {
            Ok(staged) => {
                let vault = UnlockedDesktopVault {
                    path: attempt.path.clone(),
                    passphrase: staged.passphrase,
                    meta: staged.meta,
                    entries: staged.entries,
                    snapshot: Some(attempt.binding.snapshot.clone()),
                    last_native_activity: now.ok_or_else(unavailable)?,
                    registration: attempt.binding.registration,
                    opened_with_quick_unlock: true,
                };
                let summary = vault.summary();
                self.apply_pending_native_lock(&mut state);
                state.current_attempt(attempt)?;
                if let Some(enrollment) = state.enrollment.as_mut() {
                    enrollment.binding.locator = attempt.path.clone();
                }
                state.advance_generation();
                state.inactivity_lock_pending = false;
                state.vault = Some(vault);
                Ok(summary)
            }
            Err(error) => {
                state.retire_quick_unlock();
                Err(error)
            }
        }
    }

    /// Revoke the current enrollment before removing its platform credential. Stale IDs are ignored.
    pub fn revoke_quick_unlock(&self, enrollment_id: &str) -> Result<(), DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RevokeQuickUnlock)?;
        let mut state = self.state()?;
        state.check_deadlines();
        if state
            .enrollment
            .as_ref()
            .is_some_and(|enrollment| enrollment.sealed.enrollment_id() == enrollment_id)
        {
            state.retire_quick_unlock();
        }
        Ok(())
    }

    /// Report the active enrollment ID for native status and stale-item reconciliation.
    pub fn quick_unlock_enrollment_id(&self) -> Result<Option<String>, DesktopSessionError> {
        self.client()
            .require_operation(ApiOperation::RedeemQuickUnlock)?;
        let mut state = self.state()?;
        state.check_deadlines();
        Ok(state.active_enrollment_id().map(str::to_owned))
    }
}

impl DesktopSessionState {
    pub(super) fn advance_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn retire_quick_unlock(&mut self) {
        self.enrollment = None;
        self.quick_unlock_window = None;
        self.advance_generation();
        if self
            .vault
            .as_ref()
            .is_some_and(|vault| vault.opened_with_quick_unlock)
        {
            self.vault = None;
            self.inactivity_lock_pending = true;
        }
    }

    pub(super) fn routine_lock(&mut self) {
        self.vault = None;
        if self.active_enrollment_id().is_none() {
            self.retire_quick_unlock();
        } else {
            self.advance_generation();
        }
    }

    pub(super) fn lock_enrolled_vault(&mut self, full: bool) {
        let Some(enrollment) = &self.enrollment else {
            return;
        };
        if !enrollment.active {
            self.retire_quick_unlock();
            return;
        }
        let was_open = self.vault.is_some();
        if full {
            self.retire_quick_unlock();
            self.vault = None;
        } else {
            self.routine_lock();
        }
        self.inactivity_lock_pending |= was_open;
    }

    pub(super) fn expire_quick_unlock(&mut self, now: Option<ClockSample>) {
        if self
            .quick_unlock_window
            .as_mut()
            .is_some_and(|window| !window.check(now))
        {
            self.retire_quick_unlock();
        }
    }

    pub(super) fn check_deadlines(&mut self) {
        self.check_deadlines_at(monotonic_now());
    }

    pub(super) fn check_deadlines_at(&mut self, now: Option<Duration>) {
        if self.quick_unlock_window.is_some() {
            self.expire_quick_unlock(now.map(|monotonic| ClockSample {
                monotonic,
                wall: SystemTime::now(),
            }));
        }
        if let Some(now) = now {
            self.expire_inactivity(now);
        } else if self.vault.is_some() && self.inactivity_timeout.is_some() {
            self.routine_lock();
            self.inactivity_lock_pending = true;
        }
    }

    fn active_enrollment_id(&self) -> Option<&str> {
        self.enrollment
            .as_ref()
            .filter(|enrollment| enrollment.active)
            .map(|enrollment| enrollment.sealed.enrollment_id())
    }

    fn confirmation_state(
        &self,
        enrollment_id: &str,
    ) -> Result<(&UnlockedDesktopVault, &DesktopQuickUnlockEnrollment), DesktopSessionError> {
        if !self.native_session_verified {
            return Err(unavailable());
        }
        let vault = self.vault.as_ref().ok_or_else(unavailable)?;
        let enrollment = self
            .enrollment
            .as_ref()
            .filter(|enrollment| {
                enrollment.sealed.enrollment_id() == enrollment_id
                    && enrollment.binding.registration == vault.registration
            })
            .ok_or_else(unavailable)?;
        Ok((vault, enrollment))
    }

    fn current_attempt(
        &self,
        attempt: &DesktopQuickUnlockAttempt,
    ) -> Result<&DesktopQuickUnlockEnrollment, DesktopSessionError> {
        if !self.native_session_verified
            || self.vault.is_some()
            || self.generation != attempt.generation
        {
            return Err(unavailable());
        }
        self.enrollment
            .as_ref()
            .filter(|enrollment| {
                enrollment.active
                    && enrollment.sealed.enrollment_id() == attempt.enrollment_id
                    && enrollment.binding == attempt.binding
            })
            .ok_or_else(unavailable)
    }

    pub(super) fn update_enrollment_binding(&mut self) {
        if let (Some(vault), Some(enrollment)) = (&self.vault, self.enrollment.as_mut()) {
            if vault.registration == enrollment.binding.registration {
                if let Some(snapshot) = vault
                    .snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.unix_identity().is_some())
                {
                    enrollment.binding.snapshot = snapshot.clone();
                    return;
                }
            }
            self.retire_quick_unlock();
        }
    }
}

fn snapshot_matches(path: &Path, expected: &VaultFileSnapshot) -> bool {
    core_vault::read_vault_snapshot(path).is_ok_and(|(_, current)| &current == expected)
}

fn unavailable() -> DesktopSessionError {
    ApiError::stable(ErrorCode::QuickUnlockUnavailable).into()
}

#[cfg(test)]
mod tests;
