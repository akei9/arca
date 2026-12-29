use std::fs;
use std::io;
use std::path::Path;

use super::*;
use crate::{generate_secret, AuditFindingKind, GeneratorParams, StrengthLevel};

#[test]
fn native_session_signals_leave_passphrase_only_vaults_on_their_inactivity_policy() {
    let (_directory, session) = inactivity_fixture();
    session.apply_settings(None, None).unwrap();
    for event in [
        NativeDesktopSessionEvent::Suspended,
        NativeDesktopSessionEvent::Unverified,
    ] {
        session.observe_native_session(event).unwrap();
        assert!(!session.is_locked().unwrap());
        assert!(!session.take_inactivity_lock_notification().unwrap());
    }
    session.state().unwrap().inactivity_timeout = Some(Duration::ZERO);
    session
        .observe_native_session(NativeDesktopSessionEvent::Suspended)
        .unwrap();
    assert!(session.is_locked().unwrap());
    assert!(session.take_inactivity_lock_notification().unwrap());
}

#[test]
fn vault_reads_never_advance_the_activity_clock_and_expired_access_locks() {
    let (_directory, session) = inactivity_fixture();
    let last_native_activity = session
        .state()
        .unwrap()
        .vault
        .as_ref()
        .unwrap()
        .last_native_activity;
    for _ in 0..3 {
        assert!(!session.is_locked().expect("read lock status"));
        session.list_entries().expect("read entries");
        session.search_entries("fixture").expect("search entries");
    }
    let mut state = session.state().expect("read state");
    assert_eq!(
        state.vault.as_ref().unwrap().last_native_activity,
        last_native_activity
    );
    // Let the next vault operation observe an elapsed deadline without real sleeping.
    state.inactivity_timeout = Some(Duration::ZERO);
    drop(state);

    let error = session
        .list_entries()
        .expect_err("expired vault must reject IPC reads");
    assert_eq!(vault_error(error).code, ErrorCode::VaultLocked);
    assert!(session.is_locked().expect("read lock status"));
    assert!(session
        .take_inactivity_lock_notification()
        .expect("take notification"));
    assert!(!session
        .take_inactivity_lock_notification()
        .expect("already reported"));
}

#[test]
fn only_timely_native_input_extends_the_deadline() {
    let (_directory, session) = inactivity_fixture();
    let mut state = session.state().expect("read state");
    let start = state.vault.as_ref().unwrap().last_native_activity;
    let timeout = Duration::from_secs(DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES * 60);
    let input = start + Duration::from_secs(5);
    state.record_native_activity(input);
    state.expire_inactivity(start + timeout);
    assert!(state.vault.is_some());
    state.record_native_activity(input + timeout);
    assert!(state.vault.is_none());
    assert!(state.inactivity_lock_pending);
}

#[test]
fn disabled_inactivity_leaves_the_vault_open_and_rejects_invalid_timeouts() {
    let (_directory, session) = inactivity_fixture();
    session.apply_settings(None, None).expect("disable timer");
    for timeout in [0, 241, u64::MAX] {
        let error = session
            .apply_settings(None, Some(timeout))
            .expect_err("invalid timer");
        assert_eq!(vault_error(error).code, ErrorCode::InvalidInput);
    }
    let mut state = session.state().expect("read state");
    let last_native_activity = state.vault.as_ref().unwrap().last_native_activity;
    state.expire_inactivity(last_native_activity + Duration::from_secs(86_400));
    assert!(state.vault.is_some());
    assert!(!state.inactivity_lock_pending);
}

#[test]
fn shortening_the_timeout_does_not_restart_the_activity_clock() {
    let (_directory, session) = inactivity_fixture();
    let mut state = session.state().expect("read state");
    let start = state.vault.as_ref().unwrap().last_native_activity;
    state.set_inactivity_timeout(
        Some(Duration::from_secs(60)),
        start + Duration::from_secs(60),
    );
    assert!(state.vault.is_none());
    assert!(state.inactivity_lock_pending);
}

#[test]
fn full_lock_rejects_an_earlier_passphrase_operation_on_the_default_profile() {
    let (_directory, session) = inactivity_fixture();
    let generation = session.begin_passphrase_operation().unwrap();
    session.require_master_passphrase().unwrap();

    let mut state = session.state().unwrap();
    assert!(state.vault.is_none());
    assert_eq!(
        state
            .finish_passphrase_operation(generation, None)
            .unwrap_err()
            .code,
        ErrorCode::VaultLocked
    );
}

#[test]
fn a_committed_create_reports_that_the_vault_can_be_reopened_after_full_lock() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vault.kdbx");
    let passphrase = fixture_passphrase();
    let session = DesktopVaultSession::default();
    let generation = session.begin_passphrase_operation().unwrap();
    let (meta, snapshot) =
        core_vault::create_vault_with_snapshot(&path, passphrase.expose_secret(), "Fixture")
            .unwrap();
    session.require_master_passphrase().unwrap();

    assert!(matches!(
        session.finish_create(generation, path.clone(), passphrase.clone(), meta, snapshot),
        Err(DesktopSessionError::VaultCreatedButNotOpened)
    ));
    assert!(session.is_locked().unwrap());
    assert_eq!(session.unlock(path, passphrase).unwrap().name, "Fixture");
}

fn inactivity_fixture() -> (tempfile::TempDir, DesktopVaultSession) {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let session = DesktopVaultSession::default();
    session
        .create(
            directory.path().join("vault.kdbx"),
            fixture_passphrase(),
            "Inactivity fixture",
        )
        .expect("create fixture");
    (directory, session)
}

#[test]
fn unlock_moves_the_passphrase_and_failed_open_preserves_the_active_vault() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let path = directory.path().join("vault.kdbx");
    let passphrase = fixture_passphrase();
    let session = DesktopVaultSession::default();
    session
        .create(path.clone(), passphrase.clone(), "Fixture")
        .expect("create fixture");
    session.lock().expect("lock fixture");

    let error = session
        .unlock(path.clone(), fixture_passphrase())
        .expect_err("reject wrong passphrase");
    assert_eq!(vault_error(error).code, ErrorCode::InvalidPassword);
    assert!(session.state().expect("read state").vault.is_none());

    let buffer = passphrase.expose_secret().as_ptr();
    session
        .unlock(path.clone(), passphrase)
        .expect("authenticate fixture");
    let error = session
        .unlock(directory.path().join("missing.kdbx"), fixture_passphrase())
        .expect_err("reject missing vault");
    assert_eq!(vault_error(error).code, ErrorCode::FileNotFound);
    let state = session.state().expect("read state");
    let vault = state.vault.as_ref().expect("retain authenticated session");
    assert_eq!(vault.path, path);
    assert!(std::ptr::eq(
        vault.passphrase.expose_secret().as_ptr(),
        buffer
    ));
    assert!(vault.snapshot.is_some());
    drop(state);

    session.lock().expect("lock active session");
    assert!(session.state().expect("read state").vault.is_none());
    assert_eq!(
        vault_error(session.current_path().expect_err("require unlock")).code,
        ErrorCode::VaultLocked
    );
}

#[test]
fn entries_are_saved_and_only_explicit_reveal_returns_passwords() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let path = directory.path().join("vault.kdbx");
    let passphrase = fixture_passphrase();
    let session = DesktopVaultSession::default();
    session
        .create(path.clone(), passphrase.clone(), "Fixture")
        .expect("create fixture");
    let original = fixture_passphrase();
    let current = fixture_passphrase();
    let entry = session
        .create_entry(request(original.clone()))
        .expect("add entry");
    let id = &entry.id;

    session
        .update_entry(
            id,
            EntryMutation {
                password: Some(current.clone()),
                ..EntryMutation::default()
            },
            Some(5),
        )
        .expect("rotate entry password");
    session
        .update_entry(
            id,
            EntryMutation {
                title: Some("Renamed fixture".into()),
                ..EntryMutation::default()
            },
            Some(5),
        )
        .expect("update metadata without changing password");

    session.lock().expect("lock fixture");
    let locked_errors = [
        session
            .get_entry_revisions(id)
            .expect_err("deny history while locked"),
        session
            .reveal_entry_password(id)
            .expect_err("deny reveal while locked"),
        session
            .reveal_entry_revision_password(id, 0)
            .expect_err("deny revision reveal while locked"),
    ];
    for error in locked_errors {
        assert_eq!(vault_error(error), ApiError::stable(ErrorCode::VaultLocked));
    }
    let summary = session
        .unlock(path.clone(), passphrase.clone())
        .expect("reopen fixture");
    assert_eq!(summary.entry_count, 1);
    let view = session.get_entry(id).expect("read entry metadata");
    assert_eq!(
        session.list_entries().expect("list entries"),
        vec![view.clone()]
    );
    assert_eq!(
        session.search_entries("Renamed").expect("search entries"),
        vec![view.clone()]
    );

    let revisions = session.get_entry_revisions(id).expect("read revisions");
    assert_eq!(view.revision_count, 2);
    assert_eq!(revisions[0].title, "Fixture entry");
    assert!(!revisions[0].password_changed);
    assert!(revisions[1].password_changed);
    let json = serde_json::to_string(&(view, revisions)).expect("serialize metadata");
    assert!(!json.contains("\"password\""));
    assert!(!json.contains(current.expose_secret()) && !json.contains(original.expose_secret()));

    let revealed = session
        .reveal_entry_password(id)
        .expect("reveal current password");
    assert!(revealed.expose_secret() == current.expose_secret());
    let previous = session
        .reveal_entry_revision_password(id, 1)
        .expect("reveal historical password");
    assert!(previous.expose_secret() == original.expose_secret());
    let missing = vault_error(
        session
            .reveal_entry_revision_password(id, 2)
            .expect_err("reject missing revision"),
    );
    assert_eq!(
        missing,
        ApiError::new(ErrorCode::NotFound, "Revision not found")
    );
    let missing = vault_error(
        session
            .reveal_entry_password("missing")
            .expect_err("reject missing entry"),
    );
    assert_eq!(missing, entry_not_found());

    session.delete_entry(id).expect("delete entry");
    session.lock().expect("lock fixture");
    let summary = session.unlock(path, passphrase).expect("reopen fixture");
    assert_eq!(summary.entry_count, 0);
}

#[test]
fn entry_password_validation_keeps_the_desktop_error() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let path = directory.path().join("vault.kdbx");
    let session = DesktopVaultSession::default();
    session
        .create(path, fixture_passphrase(), "Fixture")
        .expect("create fixture");
    let create = session.create_entry(request(SecretString::new(String::new())));
    let update = session.update_entry(
        "missing",
        EntryMutation {
            password: Some(SecretString::new(String::new())),
            ..EntryMutation::default()
        },
        Some(5),
    );

    for result in [create, update] {
        assert_eq!(
            vault_error(result.expect_err("reject empty entry password")),
            ApiError::new(
                ErrorCode::InvalidInput,
                "Entry passwords cannot be empty; passwordless entries are unsupported",
            )
        );
    }
    assert!(session.list_entries().expect("list entries").is_empty());
}

#[test]
fn external_edit_preserves_in_memory_entries_and_disables_saving_until_reopen() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let path = directory.path().join("vault.kdbx");
    let session = DesktopVaultSession::default();
    session
        .create(path.clone(), fixture_passphrase(), "Fixture")
        .expect("create fixture");
    let entry = session
        .create_entry(request(fixture_passphrase()))
        .expect("save entry");
    fs::write(&path, b"external fixture").expect("replace encrypted fixture bytes");

    let error = session
        .update_entry(
            &entry.id,
            EntryMutation {
                title: Some("New title".into()),
                ..EntryMutation::default()
            },
            Some(5),
        )
        .expect_err("reject conflicting save");
    assert_eq!(vault_error(error).code, ErrorCode::ExternalFileChanged);
    assert_eq!(session.get_entry(&entry.id).expect("read entry"), entry);
    let error = session
        .delete_entry(&entry.id)
        .expect_err("require reopening before save");
    assert_eq!(
        vault_error(error),
        ApiError::new(
            ErrorCode::SaveFailed,
            "Reopen the vault before saving again."
        )
    );
    assert!(fs::read(path).is_ok_and(|bytes| bytes == b"external fixture"));
}

#[test]
fn mapped_vault_errors_keep_filesystem_and_parser_payloads_private() {
    let detail = Path::new("/fixture/private/vault.kdbx")
        .display()
        .to_string();
    let errors = [
        (
            VaultError::FileNotFound(detail.clone()),
            ErrorCode::FileNotFound,
        ),
        (
            VaultError::EncryptionError(detail.clone()),
            ErrorCode::EncryptionError,
        ),
        (
            VaultError::DecryptionError(detail.clone()),
            ErrorCode::DecryptionError,
        ),
        (
            VaultError::IoError(io::Error::new(io::ErrorKind::PermissionDenied, &*detail)),
            ErrorCode::IoError,
        ),
        (
            VaultError::SerializationError(detail),
            ErrorCode::SerializationError,
        ),
    ];
    for (error, code) in errors {
        assert_eq!(vault_error(error.into()), ApiError::stable(code));
    }
}

fn vault_error(error: DesktopSessionError) -> ApiError {
    match error {
        DesktopSessionError::Vault(error) => error,
        error => panic!("expected a vault error, got {error}"),
    }
}

fn fixture_passphrase() -> SecretString {
    SecretString::new(
        generate_secret(ClientKind::DesktopApp, GeneratorParams::default())
            .expect("generate fixture passphrase")
            .expose_secret()
            .to_owned(),
    )
}

fn request(password: SecretString) -> CreateEntryRequest {
    CreateEntryRequest {
        title: "Fixture entry".into(),
        username: "fixture".into(),
        password,
        collection: None,
        url: None,
        notes: None,
        tags: Vec::new(),
    }
}

#[test]
fn only_a_chosen_limit_shortens_an_existing_history() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let session = DesktopVaultSession::default();
    session
        .create(
            directory.path().join("vault.kdbx"),
            fixture_passphrase(),
            "Fixture",
        )
        .expect("create fixture");
    let id = session
        .create_entry(request(fixture_passphrase()))
        .expect("save entry")
        .id;
    let rotate = |limit| {
        session
            .update_entry(
                &id,
                EntryMutation {
                    password: Some(fixture_passphrase()),
                    ..EntryMutation::default()
                },
                limit,
            )
            .expect("rotate password")
            .revision_count
    };

    for count in [1, 2, 3, 4, 5, 5] {
        assert_eq!(rotate(None), count);
    }
    for count in [6, 7] {
        assert_eq!(rotate(Some(MAX_ENTRY_REVISION_LIMIT)), count);
    }
    session.apply_settings(None, None).expect("apply defaults");
    assert_eq!(rotate(None), 7);
    assert_eq!(rotate(Some(3)), 3);
}

#[test]
fn audit_reports_findings_without_passwords_and_only_while_unlocked() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let session = DesktopVaultSession::default();
    session
        .create(
            directory.path().join("vault.kdbx"),
            fixture_passphrase(),
            "Fixture",
        )
        .expect("create fixture");
    let shared = fixture_passphrase();
    let ids = [shared.clone(), shared.clone()].map(|password| {
        session
            .create_entry(request(password))
            .expect("save entry")
            .id
    });

    let findings = session.audit_findings().expect("audit fixture");
    for id in ids {
        assert!(findings.iter().any(|finding| {
            finding.entry_id == id && finding.kind == AuditFindingKind::ReusedPassword
        }));
    }
    assert!(!serde_json::to_string(&findings)
        .expect("serialize findings")
        .contains(shared.expose_secret()));

    session.lock().expect("lock fixture");
    let error = session.audit_findings().expect_err("deny a locked audit");
    assert_eq!(vault_error(error), ApiError::stable(ErrorCode::VaultLocked));
}

#[test]
fn strength_follows_the_password_and_is_denied_while_locked() {
    let directory = tempfile::tempdir().expect("create fixture directory");
    let session = DesktopVaultSession::default();
    session
        .create(
            directory.path().join("vault.kdbx"),
            fixture_passphrase(),
            "Fixture",
        )
        .expect("create fixture");
    let id = session
        .create_entry(request(SecretString::new("admin1234")))
        .expect("save entry")
        .id;
    let level = || {
        session
            .entry_password_strength(&id)
            .map(|rating| rating.level)
    };
    assert_eq!(level().expect("rate password"), StrengthLevel::Weak);

    session
        .update_entry(
            &id,
            EntryMutation {
                password: Some(fixture_passphrase()),
                ..EntryMutation::default()
            },
            None,
        )
        .expect("rotate password");
    assert_eq!(level().expect("rate password"), StrengthLevel::Excellent);
    let missing = session
        .entry_password_strength("missing")
        .expect_err("reject an unknown entry");
    assert_eq!(vault_error(missing).code, ErrorCode::NotFound);

    session.lock().expect("lock fixture");
    let locked = level().expect_err("deny a locked rating");
    assert_eq!(
        vault_error(locked),
        ApiError::stable(ErrorCode::VaultLocked)
    );
}
