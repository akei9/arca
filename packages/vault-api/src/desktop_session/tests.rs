use std::fs;
use std::io;
use std::path::Path;

use super::*;
use crate::{generate_secret, GeneratorParams};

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
    assert!(session.state().expect("read state").is_none());

    let buffer = passphrase.expose_secret().as_ptr();
    session
        .unlock(path.clone(), passphrase)
        .expect("authenticate fixture");
    let error = session
        .unlock(directory.path().join("missing.kdbx"), fixture_passphrase())
        .expect_err("reject missing vault");
    assert_eq!(vault_error(error).code, ErrorCode::FileNotFound);
    let state = session.state().expect("read state");
    let vault = state.as_ref().expect("retain authenticated session");
    assert_eq!(vault.path, path);
    assert!(std::ptr::eq(
        vault.passphrase.expose_secret().as_ptr(),
        buffer
    ));
    assert!(vault.snapshot.is_some());
    drop(state);

    session.lock().expect("lock active session");
    assert!(session.state().expect("read state").is_none());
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
            5,
        )
        .expect("rotate entry password");
    session
        .update_entry(
            id,
            EntryMutation {
                title: Some("Renamed fixture".into()),
                ..EntryMutation::default()
            },
            5,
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
        5,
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
            5,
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
        DesktopSessionError::StateUnavailable => panic!("expected a vault error"),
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
