#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;

use super::*;
use crate::desktop_session::{NativeDesktopSessionEvent, PendingWrite};
use crate::{generate_secret, ClientKind, CreateEntryRequest, GeneratorParams};

struct Fixture {
    directory: tempfile::TempDir,
    path: PathBuf,
    passphrase: SecretString,
    session: DesktopVaultSession,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("vault.kdbx");
        let passphrase = fixture_passphrase();
        let session = DesktopVaultSession {
            macos_quick_unlock: std::sync::atomic::AtomicBool::new(true),
            ..DesktopVaultSession::default()
        };
        session
            .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
            .unwrap();
        session
            .create(path.clone(), passphrase.clone(), "Fixture")
            .unwrap();
        Self {
            directory,
            path,
            passphrase,
            session,
        }
    }

    fn authenticate(&self) {
        self.session.lock().unwrap();
        self.session
            .unlock(self.path.clone(), self.passphrase.clone())
            .unwrap();
    }

    fn enroll(&self) -> IssuedQuickUnlock {
        self.authenticate();
        let issued = self.session.issue_quick_unlock().unwrap();
        self.session
            .confirm_quick_unlock(&issued.enrollment_id)
            .unwrap();
        issued
    }

    fn redeem(&self, issued: &IssuedQuickUnlock) -> Result<VaultSummary, DesktopSessionError> {
        let attempt = self.session.prepare_quick_unlock(&self.path)?;
        self.session
            .redeem_quick_unlock(attempt, credential(issued))
    }

    fn replace_with_identical_bytes(&self) {
        let replacement = self.directory.path().join("replacement.kdbx");
        fs::copy(&self.path, &replacement).unwrap();
        fs::rename(replacement, &self.path).unwrap();
    }
}

#[test]
fn status_and_selection_keep_only_the_selected_vaults_enrollment() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    fixture.authenticate();
    assert!(session.quick_unlock_status(None).unwrap().can_enroll);
    let issued = session.issue_quick_unlock().unwrap();
    assert!(!session.quick_unlock_status(None).unwrap().enrolled);
    session.confirm_quick_unlock(&issued.enrollment_id).unwrap();
    session.lock().unwrap();
    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();

    let alias = fixture.directory.path().join("alias.kdbx");
    symlink(&fixture.path, &alias).unwrap();
    assert!(
        session
            .quick_unlock_status(Some(&alias))
            .unwrap()
            .selected_vault_enrolled
    );
    assert_error(
        session.prepare_quick_unlock(&alias),
        ErrorCode::QuickUnlockUnavailable,
    );
    session
        .reconcile_quick_unlock_selection(&alias, false)
        .unwrap();
    let other = fixture.directory.path().join("other.kdbx");
    session
        .reconcile_quick_unlock_selection(&other, true)
        .unwrap();
    assert!(session.quick_unlock_status(None).unwrap().enrolled);
    session
        .reconcile_quick_unlock_selection(&other, false)
        .unwrap();
    assert!(!session.quick_unlock_status(None).unwrap().enrolled);
}

#[test]
fn stale_keychain_results_cannot_retire_a_retained_enrollment() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let issued = fixture.enroll();
    session.lock().unwrap();
    let observed = session.quick_unlock_status(Some(&fixture.path)).unwrap();
    let attempt = session.prepare_quick_unlock(&fixture.path).unwrap();
    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();
    session
        .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
        .unwrap();

    session
        .revoke_missing_quick_unlock(&issued.enrollment_id, &observed)
        .unwrap();
    session.revoke_failed_quick_unlock_attempt(attempt).unwrap();
    assert!(
        session
            .quick_unlock_status(Some(&fixture.path))
            .unwrap()
            .selected_vault_enrolled
    );

    let latest = session.quick_unlock_status(Some(&fixture.path)).unwrap();
    session
        .revoke_missing_quick_unlock(&issued.enrollment_id, &latest)
        .unwrap();
    assert!(
        !session
            .quick_unlock_status(Some(&fixture.path))
            .unwrap()
            .enrolled
    );
}

#[test]
fn forgetting_the_selected_locator_retires_enrollment_even_if_the_file_is_missing() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    fixture.enroll();
    fs::remove_file(&fixture.path).unwrap();
    session
        .reconcile_quick_unlock_selection(&fixture.path, true)
        .unwrap();
    assert!(session.is_locked().unwrap());
    assert!(!session.quick_unlock_status(None).unwrap().enrolled);
}

#[test]
fn forgetting_the_canonical_recent_retires_an_alias_enrollment_when_the_target_is_missing() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let canonical = fixture.path.canonicalize().unwrap();
    let alias = fixture.directory.path().join("alias.kdbx");
    symlink(&fixture.path, &alias).unwrap();
    session.lock().unwrap();
    session.unlock(alias, fixture.passphrase.clone()).unwrap();
    let issued = session.issue_quick_unlock().unwrap();
    session.confirm_quick_unlock(&issued.enrollment_id).unwrap();
    fs::remove_file(&canonical).unwrap();

    let other = fixture.directory.path().join("unrelated-missing.kdbx");
    session
        .reconcile_quick_unlock_selection(&other, true)
        .unwrap();
    assert!(session.quick_unlock_status(None).unwrap().enrolled);

    session
        .reconcile_quick_unlock_selection(&canonical, true)
        .unwrap();
    assert!(session.is_locked().unwrap());
    assert!(!session.quick_unlock_status(None).unwrap().enrolled);
}

#[test]
fn native_suspend_seals_the_vault_and_requires_fresh_input_and_a_fresh_attempt() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let issued = fixture.enroll();
    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();
    assert!(session.is_locked().unwrap());
    assert!(session.take_inactivity_lock_notification().unwrap());
    assert_eq!(
        session.quick_unlock_enrollment_id().unwrap().as_deref(),
        Some(issued.enrollment_id.as_str())
    );
    assert_error(
        session.prepare_quick_unlock(&fixture.path),
        ErrorCode::QuickUnlockUnavailable,
    );

    session
        .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
        .unwrap();
    assert!(session.is_locked().unwrap());
    let (attempt, staged) = stage_unlock(&fixture, &issued);
    // A native lock during the final verification invalidates even authenticated contents.
    assert_error(
        session.finish_quick_unlock(&attempt, Ok(staged), |path, snapshot| {
            session
                .observe_native_session(NativeDesktopSessionEvent::Suspended)
                .unwrap();
            session
                .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
                .unwrap();
            snapshot_matches(path, snapshot)
        }),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(session.is_locked().unwrap());
    fixture.redeem(&issued).unwrap();
}

#[test]
fn unverified_native_session_fully_locks_an_enrolled_passphrase_session() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let issued = fixture.enroll();
    session
        .observe_native_session(NativeDesktopSessionEvent::Unverified)
        .unwrap();
    assert!(session.is_locked().unwrap());
    assert!(session.take_inactivity_lock_notification().unwrap());
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
    session
        .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
        .unwrap();
    assert_error(fixture.redeem(&issued), ErrorCode::QuickUnlockUnavailable);
}

#[test]
fn native_suspend_cancels_pending_enrollment_without_locking_the_passphrase_session() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    fixture.authenticate();
    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();
    assert_error(
        session.issue_quick_unlock(),
        ErrorCode::QuickUnlockUnavailable,
    );
    session
        .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
        .unwrap();
    let issued = session.issue_quick_unlock().unwrap();

    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();
    session
        .observe_native_session(NativeDesktopSessionEvent::VerifiedInput)
        .unwrap();
    assert_error(
        session.confirm_quick_unlock(&issued.enrollment_id),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(!session.is_locked().unwrap());
    assert!(!session.take_inactivity_lock_notification().unwrap());
}

#[test]
fn native_lock_queued_during_a_write_retires_enrollment_before_the_next_session_access() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    fixture.enroll();
    {
        let state = session.state().unwrap();
        let _pending_write = PendingWrite::begin(&session.write_in_progress);
        session
            .observe_native_session(NativeDesktopSessionEvent::Suspended)
            .unwrap();
        assert!(state.vault.is_some());
    }
    // A later routine signal cannot downgrade the queued full lock.
    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();
    assert!(session.is_locked().unwrap());
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
}

#[test]
fn routine_lock_queued_before_the_write_marker_retires_enrollment_and_keeps_the_save() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    fixture.enroll();
    {
        let mut state = session.state().unwrap();
        session
            .observe_native_session(NativeDesktopSessionEvent::Suspended)
            .unwrap();
        let _pending_write = PendingWrite::begin(&session.write_in_progress);
        let entries = state.vault.as_ref().unwrap().stage_entries();
        session.persist_entries(&mut state, entries).unwrap();
        assert!(state.vault.is_none());
        assert!(state.enrollment.is_none());
    }
    assert!(session.is_locked().unwrap());
    assert!(session.take_inactivity_lock_notification().unwrap());
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
}

#[test]
fn desktop_profile_without_the_native_grant_denies_every_quick_unlock_action() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    fixture.session.lock().unwrap();
    let attempt = fixture.session.prepare_quick_unlock(&fixture.path).unwrap();
    let desktop = DesktopVaultSession::default();

    assert_error(desktop.issue_quick_unlock(), ErrorCode::CapabilityDenied);
    assert_error(
        desktop.confirm_quick_unlock(&issued.enrollment_id),
        ErrorCode::CapabilityDenied,
    );
    assert_error(desktop.lock_for_quick_unlock(), ErrorCode::CapabilityDenied);
    assert_error(
        desktop.prepare_quick_unlock(&fixture.path),
        ErrorCode::CapabilityDenied,
    );
    assert_error(
        desktop.redeem_quick_unlock(attempt, issued.credential),
        ErrorCode::CapabilityDenied,
    );
    assert_error(
        desktop.revoke_quick_unlock(&issued.enrollment_id),
        ErrorCode::CapabilityDenied,
    );
    assert_error(
        desktop.quick_unlock_enrollment_id(),
        ErrorCode::CapabilityDenied,
    );
}

#[test]
fn enrollment_requires_passphrase_unlock_and_storage_confirmation() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    assert_error(
        session.issue_quick_unlock(),
        ErrorCode::QuickUnlockUnavailable,
    );
    fixture.authenticate();

    let pending = session.issue_quick_unlock().unwrap();
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
    assert_error(
        session.issue_quick_unlock(),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(session.lock_for_quick_unlock().unwrap().is_none());
    assert_error(fixture.redeem(&pending), ErrorCode::QuickUnlockUnavailable);
    assert_error(
        session.confirm_quick_unlock(&pending.enrollment_id),
        ErrorCode::QuickUnlockUnavailable,
    );

    fixture.authenticate();
    let failed = session.issue_quick_unlock().unwrap();
    session.revoke_quick_unlock(&failed.enrollment_id).unwrap();
    assert_error(
        session.confirm_quick_unlock(&failed.enrollment_id),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(!session.is_locked().unwrap());
    assert_error(
        session.issue_quick_unlock(),
        ErrorCode::QuickUnlockUnavailable,
    );
}

#[test]
fn confirmation_rejects_an_enrollment_whose_file_changed_during_storage() {
    let fixture = Fixture::new();
    fixture.authenticate();
    let session = &fixture.session;
    let pending = session.issue_quick_unlock().unwrap();
    fixture.replace_with_identical_bytes();

    assert_error(
        session.confirm_quick_unlock(&pending.enrollment_id),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
    assert!(!session.is_locked().unwrap());
}

#[test]
fn routine_locks_and_verified_saves_preserve_the_original_window() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let issued = fixture.enroll();
    let (authenticated_at, previous) = {
        let state = session.state().unwrap();
        (
            state
                .quick_unlock_window
                .as_ref()
                .unwrap()
                .authenticated
                .monotonic,
            state.enrollment.as_ref().unwrap().binding.snapshot.clone(),
        )
    };
    session.create_entry(entry_request()).unwrap();
    {
        let mut state = session.state().unwrap();
        let binding = &state.enrollment.as_ref().unwrap().binding;
        let (_, committed) = core_vault::read_vault_snapshot(&fixture.path).unwrap();
        assert_eq!(binding.snapshot, committed);
        assert_ne!(binding.snapshot.digest(), previous.digest());
        assert_ne!(binding.snapshot.unix_identity(), previous.unix_identity());
        let expiry =
            state.vault.as_ref().unwrap().last_native_activity + state.inactivity_timeout.unwrap();
        state.expire_inactivity(expiry);
        assert!(state.vault.is_none());
    }
    assert!(session.take_inactivity_lock_notification().unwrap());
    assert_eq!(fixture.redeem(&issued).unwrap().entry_count, 1);
    let id = session.lock_for_quick_unlock().unwrap().unwrap();
    assert_eq!(id, issued.enrollment_id);
    assert_eq!(fixture.redeem(&issued).unwrap().entry_count, 1);

    let state = session.state().unwrap();
    assert_eq!(
        state
            .quick_unlock_window
            .as_ref()
            .unwrap()
            .authenticated
            .monotonic,
        authenticated_at
    );
}

#[test]
fn failed_passphrase_operations_preserve_the_quick_unlocked_vault() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let issued = fixture.enroll();
    session.lock().unwrap();
    fixture.redeem(&issued).unwrap();
    let activity = session
        .state()
        .unwrap()
        .vault
        .as_ref()
        .unwrap()
        .last_native_activity;

    assert_error(
        session.unlock(fixture.path.clone(), fixture_passphrase()),
        ErrorCode::InvalidPassword,
    );
    assert_error(
        session.create(
            fixture.path.clone(),
            fixture_passphrase(),
            "Existing destination",
        ),
        ErrorCode::IoError,
    );
    assert_eq!(session.current_path().unwrap(), fixture.path);
    {
        let state = session.state().unwrap();
        let vault = state.vault.as_ref().unwrap();
        assert!(vault.opened_with_quick_unlock);
        assert_eq!(vault.last_native_activity, activity);
    }
    assert!(!session.take_inactivity_lock_notification().unwrap());
    assert_eq!(
        session.lock_for_quick_unlock().unwrap(),
        Some(issued.enrollment_id.clone())
    );
    fixture.redeem(&issued).unwrap();

    session
        .unlock(fixture.path.clone(), fixture.passphrase.clone())
        .unwrap();
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
    assert!(!session.is_locked().unwrap());
}

#[test]
fn a_failed_passphrase_operation_invalidates_the_pending_prompt_only() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let issued = fixture.enroll();
    session.lock().unwrap();
    let attempt = session.prepare_quick_unlock(&fixture.path).unwrap();

    assert_error(
        session.unlock(fixture.path.clone(), fixture_passphrase()),
        ErrorCode::InvalidPassword,
    );
    assert_error(
        session.redeem_quick_unlock(attempt, credential(&issued)),
        ErrorCode::QuickUnlockUnavailable,
    );
    fixture.redeem(&issued).unwrap();
}

#[test]
fn different_vault_with_the_same_passphrase_retires_enrollment() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let other_path = fixture.directory.path().join("other.kdbx");
    core_vault::create_vault(&other_path, fixture.passphrase.expose_secret(), "Other").unwrap();
    fixture.session.lock().unwrap();

    assert_error(
        fixture.session.prepare_quick_unlock(&other_path),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert_error(fixture.redeem(&issued), ErrorCode::QuickUnlockUnavailable);
    assert!(fixture.session.is_locked().unwrap());
    assert!(fixture
        .session
        .quick_unlock_enrollment_id()
        .unwrap()
        .is_none());
}

#[test]
fn a_canonical_alias_can_unlock_but_retargeting_it_invalidates_the_attempt() {
    let fixture = Fixture::new();
    let alias = fixture.directory.path().join("alias.kdbx");
    symlink(&fixture.path, &alias).unwrap();
    let session = &fixture.session;
    session.lock().unwrap();
    session
        .unlock(alias.clone(), fixture.passphrase.clone())
        .unwrap();
    let issued = session.issue_quick_unlock().unwrap();
    session.confirm_quick_unlock(&issued.enrollment_id).unwrap();
    session.lock().unwrap();
    fixture.redeem(&issued).unwrap();
    assert_eq!(session.current_path().unwrap(), fixture.path);

    let other_path = fixture.directory.path().join("other.kdbx");
    fs::copy(&fixture.path, &other_path).unwrap();
    session.lock().unwrap();
    let attempt = session.prepare_quick_unlock(&alias).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(other_path, &alias).unwrap();
    assert_error(
        session.redeem_quick_unlock(attempt, credential(&issued)),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
}

#[test]
fn byte_identical_replacement_after_prompt_preparation_retires_enrollment() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    fixture.session.lock().unwrap();
    let attempt = fixture.session.prepare_quick_unlock(&fixture.path).unwrap();
    fixture.replace_with_identical_bytes();

    assert_error(
        fixture
            .session
            .redeem_quick_unlock(attempt, credential(&issued)),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(fixture
        .session
        .quick_unlock_enrollment_id()
        .unwrap()
        .is_none());
    assert!(fixture.session.is_locked().unwrap());
}

#[test]
fn replacement_after_kdbx_authentication_blocks_publication() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    fixture.session.lock().unwrap();
    let (attempt, staged) = stage_unlock(&fixture, &issued);
    fixture.replace_with_identical_bytes();

    assert_error(
        fixture
            .session
            .finish_quick_unlock(&attempt, Ok(staged), snapshot_matches),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(fixture
        .session
        .quick_unlock_enrollment_id()
        .unwrap()
        .is_none());
    assert!(fixture.session.is_locked().unwrap());
}

#[test]
fn in_place_external_edit_retires_enrollment_on_save_conflict() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let mut edited = fs::read(&fixture.path).unwrap();
    edited.push(0);
    fs::write(&fixture.path, &edited).unwrap();

    assert_error(
        fixture.session.create_entry(entry_request()),
        ErrorCode::ExternalFileChanged,
    );
    assert_eq!(fs::read(&fixture.path).unwrap(), edited);
    assert!(!fixture.session.is_locked().unwrap());
    assert!(fixture.session.lock_for_quick_unlock().unwrap().is_none());
    assert_error(fixture.redeem(&issued), ErrorCode::QuickUnlockUnavailable);
}

#[test]
fn locking_during_an_unfinished_save_retires_enrollment() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let session = &fixture.session;
    {
        let _pending_write = PendingWrite::begin(&session.write_in_progress);
        assert!(session.lock_for_quick_unlock().unwrap().is_none());
    }

    assert!(session.is_locked().unwrap());
    assert_error(fixture.redeem(&issued), ErrorCode::QuickUnlockUnavailable);
}

#[test]
fn an_early_staging_failure_clears_the_pending_write_marker() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let session = &fixture.session;
    let result: Result<(), _> = session.with_staged_write(ApiOperation::CreateEntry, |_| {
        assert!(session.write_in_progress.load(Ordering::Acquire));
        Err(ApiError::stable(ErrorCode::InvalidInput).into())
    });
    assert_error(result, ErrorCode::InvalidInput);
    assert!(!session.write_in_progress.load(Ordering::Acquire));
    assert_eq!(
        session.lock_for_quick_unlock().unwrap(),
        Some(issued.enrollment_id)
    );
}

#[test]
fn a_new_prompt_invalidates_the_old_attempt_and_wrong_credential_retires_the_current_one() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let session = &fixture.session;
    session.lock().unwrap();
    let old = session.prepare_quick_unlock(&fixture.path).unwrap();
    let current = session.prepare_quick_unlock(&fixture.path).unwrap();
    assert_eq!(current.enrollment_id(), issued.enrollment_id);

    assert_error(
        session.redeem_quick_unlock(old, credential(&issued)),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert_eq!(
        session.quick_unlock_enrollment_id().unwrap().as_deref(),
        Some(issued.enrollment_id.as_str())
    );
    let (_, wrong) = SealedQuickUnlock::seal(fixture_passphrase().expose_secret()).unwrap();
    assert_error(
        session.redeem_quick_unlock(current, QuickUnlockCredential(wrong)),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
    assert!(session.is_locked().unwrap());
}

#[test]
fn routine_and_full_lock_discard_an_authenticated_but_unpublished_unlock() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let session = &fixture.session;
    session.lock().unwrap();
    let (attempt, staged) = stage_unlock(&fixture, &issued);
    session.lock().unwrap();
    assert_error(
        session.finish_quick_unlock(&attempt, Ok(staged), snapshot_matches),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert_eq!(
        session.quick_unlock_enrollment_id().unwrap().as_deref(),
        Some(issued.enrollment_id.as_str())
    );

    let (attempt, staged) = stage_unlock(&fixture, &issued);
    assert_error(
        session.finish_quick_unlock(&attempt, Ok(staged), |path, snapshot| {
            assert!(session.state.try_lock().is_ok());
            session.require_master_passphrase().unwrap();
            snapshot_matches(path, snapshot)
        }),
        ErrorCode::QuickUnlockUnavailable,
    );
    assert!(session.quick_unlock_enrollment_id().unwrap().is_none());
    assert!(session.is_locked().unwrap());
}

#[test]
fn stale_prompt_and_revocation_cannot_affect_a_new_vault_enrollment() {
    let fixture = Fixture::new();
    let old = fixture.enroll();
    let session = &fixture.session;
    session.lock().unwrap();
    let (attempt, staged) = stage_unlock(&fixture, &old);

    let other_path = fixture.directory.path().join("other.kdbx");
    let mut new = None;
    assert_error(
        session.finish_quick_unlock(&attempt, Ok(staged), |_, _| {
            assert!(session.state.try_lock().is_ok());
            session.revoke_quick_unlock(&old.enrollment_id).unwrap();
            session
                .create(other_path.clone(), fixture.passphrase.clone(), "Other")
                .unwrap();
            session.lock().unwrap();
            session
                .unlock(other_path.clone(), fixture.passphrase.clone())
                .unwrap();
            let issued = session.issue_quick_unlock().unwrap();
            session.confirm_quick_unlock(&issued.enrollment_id).unwrap();
            session.lock().unwrap();
            session.revoke_quick_unlock(&old.enrollment_id).unwrap();
            new = Some(issued);
            false
        }),
        ErrorCode::QuickUnlockUnavailable,
    );

    let new = new.unwrap();
    let next = session.prepare_quick_unlock(&other_path).unwrap();
    session.redeem_quick_unlock(next, credential(&new)).unwrap();
    assert_eq!(session.current_path().unwrap(), other_path);
    session.revoke_quick_unlock(&new.enrollment_id).unwrap();
    assert!(session.is_locked().unwrap());
}

#[test]
fn inactivity_starts_after_final_snapshot_verification() {
    let fixture = Fixture::new();
    let issued = fixture.enroll();
    let session = &fixture.session;
    session.lock().unwrap();
    let (attempt, staged) = stage_unlock(&fixture, &issued);
    let mut verification_finished = None;
    session
        .finish_quick_unlock(&attempt, Ok(staged), |path, snapshot| {
            let matches = snapshot_matches(path, snapshot);
            verification_finished = monotonic_now();
            matches
        })
        .unwrap();
    let state = session.state().unwrap();
    assert!(state.vault.as_ref().unwrap().last_native_activity >= verification_finished.unwrap());
}

#[test]
fn either_clock_can_expire_the_window_and_backward_samples_retire_it() {
    let start = ClockSample {
        monotonic: Duration::from_secs(100),
        wall: UNIX_EPOCH + Duration::from_secs(10_000),
    };
    let near = QUICK_UNLOCK_WINDOW - Duration::from_millis(1);
    for expired in [
        ClockSample {
            monotonic: start.monotonic + QUICK_UNLOCK_WINDOW,
            wall: start.wall + near,
        },
        ClockSample {
            monotonic: start.monotonic + near,
            wall: start.wall + QUICK_UNLOCK_WINDOW,
        },
    ] {
        let mut window = DesktopQuickUnlockWindow {
            authenticated: start,
            last: start,
        };
        assert!(window.check(Some(ClockSample {
            monotonic: start.monotonic + near,
            wall: start.wall + near
        })));
        assert!(!window.check(Some(expired)));
    }

    let later = ClockSample {
        monotonic: start.monotonic + Duration::from_secs(60),
        wall: start.wall + Duration::from_secs(60),
    };
    for regressed in [
        Some(ClockSample {
            monotonic: later.monotonic - Duration::from_millis(1),
            ..later
        }),
        Some(ClockSample {
            wall: later.wall - Duration::from_millis(1),
            ..later
        }),
        None,
    ] {
        let mut window = DesktopQuickUnlockWindow {
            authenticated: start,
            last: start,
        };
        assert!(window.check(Some(later)));
        assert!(!window.check(regressed));
    }
}

#[test]
fn passphrase_publication_keeps_the_authentication_samples_only_if_unexpired() {
    let fixture = Fixture::new();
    fixture.authenticate();
    let session = &fixture.session;
    let current_window = DesktopQuickUnlockWindow::start().unwrap();
    let authenticated = current_window.authenticated;
    let generation = session.begin_passphrase_operation().unwrap();
    {
        let mut state = session.state().unwrap();
        state
            .finish_passphrase_operation(generation, Some(current_window))
            .unwrap();
        let effective = &state.quick_unlock_window.as_ref().unwrap().authenticated;
        assert_eq!(effective.monotonic, authenticated.monotonic);
        assert_eq!(effective.wall, authenticated.wall);
    }

    let expired = ClockSample {
        wall: authenticated.wall - QUICK_UNLOCK_WINDOW,
        ..authenticated
    };
    let expired_window = DesktopQuickUnlockWindow {
        authenticated: expired,
        last: expired,
    };
    let generation = session.begin_passphrase_operation().unwrap();
    {
        let mut state = session.state().unwrap();
        state
            .finish_passphrase_operation(generation, Some(expired_window))
            .unwrap();
        assert!(state.quick_unlock_window.is_none());
        assert!(state.vault.is_some());
    }
    assert_error(
        session.issue_quick_unlock(),
        ErrorCode::QuickUnlockUnavailable,
    );
}

#[test]
fn expiry_fully_locks_only_a_quick_unlock_session_with_inactivity_disabled() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    session
        .apply_settings(super::super::DEFAULT_ENTRY_REVISION_LIMIT, None)
        .unwrap();
    fixture.enroll();
    {
        let mut state = session.state().unwrap();
        let start = state.quick_unlock_window.as_ref().unwrap().authenticated;
        state.expire_quick_unlock(Some(ClockSample {
            monotonic: start.monotonic + QUICK_UNLOCK_WINDOW,
            wall: start.wall,
        }));
        assert!(state.vault.is_some());
        assert!(state.enrollment.is_none());
    }
    assert_error(
        session.issue_quick_unlock(),
        ErrorCode::QuickUnlockUnavailable,
    );

    let issued = fixture.enroll();
    session.lock().unwrap();
    fixture.redeem(&issued).unwrap();
    {
        let mut state = session.state().unwrap();
        let start = state.quick_unlock_window.as_ref().unwrap().authenticated;
        let last = state.quick_unlock_window.as_ref().unwrap().last;
        state.expire_quick_unlock(Some(ClockSample {
            monotonic: start.monotonic + QUICK_UNLOCK_WINDOW,
            wall: last.wall,
        }));
        assert!(state.vault.is_none());
        assert!(state.enrollment.is_none());
    }
    assert!(session.take_inactivity_lock_notification().unwrap());
}

fn stage_unlock(
    fixture: &Fixture,
    issued: &IssuedQuickUnlock,
) -> (DesktopQuickUnlockAttempt, StagedQuickUnlock) {
    let session = &fixture.session;
    let attempt = session.prepare_quick_unlock(&fixture.path).unwrap();
    let staged = session
        .open_quick_unlock(&attempt, credential(issued))
        .unwrap();
    (attempt, staged)
}

fn credential(issued: &IssuedQuickUnlock) -> QuickUnlockCredential {
    QuickUnlockCredential::from_bytes(issued.credential.expose_secret().to_vec()).unwrap()
}

fn fixture_passphrase() -> SecretString {
    SecretString::new(
        generate_secret(ClientKind::DesktopApp, GeneratorParams::default())
            .unwrap()
            .expose_secret()
            .to_owned(),
    )
}

fn entry_request() -> CreateEntryRequest {
    CreateEntryRequest {
        title: "Fixture entry".into(),
        username: "fixture".into(),
        password: fixture_passphrase(),
        collection: None,
        url: None,
        notes: None,
        tags: Vec::new(),
    }
}

fn assert_error<T>(result: Result<T, DesktopSessionError>, code: ErrorCode) {
    assert!(matches!(result, Err(DesktopSessionError::Vault(error)) if error.code == code));
}
