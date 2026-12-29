use std::fs::File;
use std::io::{Cursor, ErrorKind};
use std::path::Path;

use jiff::{fmt::temporal::Pieces, SignedDuration};
use keepass::config::{DatabaseConfig, InnerCipherConfig, KdfConfig, OuterCipherConfig};
use keepass::db::{Entry as KeepassEntry, EntryId, EntryMut};
use keepass::error::{DatabaseKeyError, DatabaseOpenError, DatabaseSaveError};
use keepass::{Database, DatabaseKey};
use uuid::Uuid;

use crate::error::VaultError;
use crate::types::{now_rfc3339, EntryRevision, VaultEntry, VaultMeta};

mod file;
pub use file::VaultFileSnapshot;

/// Read a checked encrypted snapshot without authenticating or decrypting it.
pub fn read_vault_snapshot(path: &Path) -> Result<(Vec<u8>, VaultFileSnapshot), VaultError> {
    file::read_snapshot(path)
}

const FIELD_TITLE: &str = "Title";
const FIELD_USERNAME: &str = "UserName";
const FIELD_PASSWORD: &str = "Password";
const FIELD_COLLECTION: &str = "ArcaCollection";
const FIELD_URL: &str = "URL";
const FIELD_NOTES: &str = "Notes";
const FIELD_REVISIONS: &str = "ArcaRevisions";

const ARGON2_ITERATIONS: u64 = 3;
const ARGON2_MEMORY_BYTES: u64 = 128 * 1024 * 1024;
const ARGON2_PARALLELISM: u32 = 4;

fn arca_database_config() -> DatabaseConfig {
    let mut config = DatabaseConfig::default();

    config.outer_cipher_config = OuterCipherConfig::ChaCha20;
    config.inner_cipher_config = InnerCipherConfig::ChaCha20;

    if let KdfConfig::Argon2 { version, .. } | KdfConfig::Argon2id { version, .. } =
        &config.kdf_config
    {
        config.kdf_config = KdfConfig::Argon2id {
            iterations: ARGON2_ITERATIONS,
            memory: ARGON2_MEMORY_BYTES,
            parallelism: ARGON2_PARALLELISM,
            version: *version,
        };
    }

    config
}

/// Open and decrypt a KDBX file.
///
/// Maps KDBX entries to VaultEntry structs.
pub fn open_vault(path: &Path, password: &str) -> Result<(VaultMeta, Vec<VaultEntry>), VaultError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(VaultError::FileNotFound(path.display().to_string()));
        }
        Err(error) => return Err(VaultError::IoError(error)),
    };

    open_vault_reader(&mut file, password)
}

/// Open the exact encrypted bytes represented by the returned file snapshot.
pub fn open_vault_with_snapshot(
    path: &Path,
    password: &str,
) -> Result<(VaultMeta, Vec<VaultEntry>, VaultFileSnapshot), VaultError> {
    let (encrypted, snapshot) = read_vault_snapshot(path).map_err(|error| match error {
        VaultError::IoError(ref io_error) if io_error.kind() == ErrorKind::NotFound => {
            VaultError::FileNotFound(path.display().to_string())
        }
        _ => error,
    })?;
    let (meta, entries) = open_vault_bytes(&encrypted, password)?;
    Ok((meta, entries, snapshot))
}

pub fn open_vault_bytes(
    encrypted_vault: &[u8],
    password: &str,
) -> Result<(VaultMeta, Vec<VaultEntry>), VaultError> {
    let mut reader = Cursor::new(encrypted_vault);
    open_vault_reader(&mut reader, password)
}

fn open_vault_reader(
    reader: &mut dyn std::io::Read,
    password: &str,
) -> Result<(VaultMeta, Vec<VaultEntry>), VaultError> {
    let key = DatabaseKey::new().with_password(password);
    let database = Database::open(reader, key).map_err(map_open_error)?;
    let meta = meta_from_database(&database);
    let entries = entries_from_database(&database)?;

    Ok((meta, entries))
}

/// Save a KDBX atomically, detecting changes during this save attempt.
///
/// Callers holding an earlier snapshot should use [save_vault_if_unchanged].
pub fn save_vault(
    path: &Path,
    password: &str,
    meta: &VaultMeta,
    entries: &[VaultEntry],
) -> Result<(), VaultError> {
    let previous = match file::read_snapshot(path) {
        Ok((_, snapshot)) => Some(snapshot),
        Err(VaultError::IoError(error)) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let encrypted = save_vault_bytes(password, meta, entries)?;
    file::commit(path, &encrypted, previous.as_ref())?;
    Ok(())
}

/// Replace a previously read or saved vault only if its snapshot is unchanged.
pub fn save_vault_if_unchanged(
    path: &Path,
    previous: &VaultFileSnapshot,
    password: &str,
    meta: &VaultMeta,
    entries: &[VaultEntry],
) -> Result<VaultFileSnapshot, VaultError> {
    let encrypted = save_vault_bytes(password, meta, entries)?;
    file::commit(path, &encrypted, Some(previous))
}

/// Create a new empty KDBX vault at path.
pub fn create_vault(path: &Path, password: &str, name: &str) -> Result<VaultMeta, VaultError> {
    create_vault_with_snapshot(path, password, name).map(|(meta, _)| meta)
}

/// Create a vault without replacing an existing file and return its committed snapshot.
pub fn create_vault_with_snapshot(
    path: &Path,
    password: &str,
    name: &str,
) -> Result<(VaultMeta, VaultFileSnapshot), VaultError> {
    let (meta, encrypted) = create_vault_bytes(password, name)?;
    let snapshot = file::commit(path, &encrypted, None)?;
    Ok((meta, snapshot))
}

pub fn create_vault_bytes(password: &str, name: &str) -> Result<(VaultMeta, Vec<u8>), VaultError> {
    let meta = new_vault_meta(name);
    let encrypted_vault = save_vault_bytes(password, &meta, &[])?;

    Ok((meta, encrypted_vault))
}

pub fn save_vault_bytes(
    password: &str,
    meta: &VaultMeta,
    entries: &[VaultEntry],
) -> Result<Vec<u8>, VaultError> {
    let database = database_from_entries(meta, entries)?;
    let key = DatabaseKey::new().with_password(password);
    let mut encrypted_vault = Vec::new();

    database
        .save(&mut encrypted_vault, key)
        .map_err(map_save_error)?;

    Ok(encrypted_vault)
}

fn new_vault_meta(name: &str) -> VaultMeta {
    let now = now_rfc3339();

    VaultMeta {
        name: name.to_string(),
        created_at: now.clone(),
        modified_at: now,
    }
}

fn database_from_entries(meta: &VaultMeta, entries: &[VaultEntry]) -> Result<Database, VaultError> {
    let mut database = Database::with_config(arca_database_config());
    database.meta.generator = Some("Arca vault-core".to_string());
    database.meta.database_name = Some(meta.name.clone());
    database.meta.database_name_changed = Some(to_keepass_time(&meta.modified_at)?);
    database.meta.settings_changed = Some(to_keepass_time(&meta.modified_at)?);

    {
        let mut root = database.root_mut();
        root.name = meta.name.clone();
        root.times.creation = Some(to_keepass_time(&meta.created_at)?);
        root.times.last_modification = Some(to_keepass_time(&meta.modified_at)?);

        for entry in entries {
            let id = EntryId::from_uuid(
                Uuid::parse_str(&entry.id)
                    .map_err(|error| VaultError::SerializationError(error.to_string()))?,
            );
            let mut keepass_entry = root
                .add_entry_with_id(id)
                .map_err(|error| VaultError::SerializationError(error.to_string()))?;
            populate_keepass_entry(&mut keepass_entry, entry)?;
        }
    }

    Ok(database)
}

fn populate_keepass_entry(
    keepass_entry: &mut EntryMut<'_>,
    entry: &VaultEntry,
) -> Result<(), VaultError> {
    keepass_entry.set_unprotected(FIELD_TITLE, entry.title.clone());
    keepass_entry.set_unprotected(FIELD_USERNAME, entry.username.clone());
    keepass_entry.set_protected(FIELD_PASSWORD, entry.password.as_str());

    if let Some(collection) = &entry.collection {
        keepass_entry.set_unprotected(FIELD_COLLECTION, collection.clone());
    }
    if let Some(url) = &entry.url {
        keepass_entry.set_unprotected(FIELD_URL, url.clone());
    }
    if let Some(notes) = &entry.notes {
        keepass_entry.set_unprotected(FIELD_NOTES, notes.clone());
    }
    if !entry.revisions.is_empty() {
        let revisions = serde_json::to_string(&entry.revisions)
            .map_err(|error| VaultError::SerializationError(error.to_string()))?;
        keepass_entry.set_protected(FIELD_REVISIONS, revisions);
    }

    keepass_entry.tags = entry.tags.clone();
    keepass_entry.times.creation = Some(to_keepass_time(&entry.created_at)?);
    keepass_entry.times.last_modification = Some(to_keepass_time(&entry.updated_at)?);
    keepass_entry.times.last_access = Some(to_keepass_time(&entry.updated_at)?);
    keepass_entry.times.location_changed = Some(to_keepass_time(&entry.created_at)?);

    Ok(())
}

fn meta_from_database(database: &Database) -> VaultMeta {
    let now = now_rfc3339();
    let root = database.root();
    let created_at = root
        .times
        .creation
        .as_ref()
        .map(from_keepass_time)
        .unwrap_or_else(|| now.clone());
    let modified_at = root
        .times
        .last_modification
        .as_ref()
        .map(from_keepass_time)
        .unwrap_or(now);

    VaultMeta {
        name: database
            .meta
            .database_name
            .clone()
            .unwrap_or_else(|| root.name.clone()),
        created_at,
        modified_at,
    }
}

fn entries_from_database(database: &Database) -> Result<Vec<VaultEntry>, VaultError> {
    database
        .iter_all_entries()
        .map(|entry| vault_entry_from_keepass_entry(&entry))
        .collect()
}

fn vault_entry_from_keepass_entry(entry: &KeepassEntry) -> Result<VaultEntry, VaultError> {
    let now = now_rfc3339();
    let created_at = entry
        .times
        .creation
        .as_ref()
        .map(from_keepass_time)
        .unwrap_or_else(|| now.clone());
    let updated_at = entry
        .times
        .last_modification
        .as_ref()
        .map(from_keepass_time)
        .unwrap_or(now);

    Ok(VaultEntry {
        id: entry.id().to_string(),
        title: entry.get_title().unwrap_or_default().to_string(),
        username: entry.get_username().unwrap_or_default().to_string(),
        password: entry.get_password().unwrap_or_default().to_string(),
        collection: optional_string(entry.get(FIELD_COLLECTION)),
        url: optional_string(entry.get_url()),
        notes: optional_string(entry.get(FIELD_NOTES)),
        tags: entry.tags.clone(),
        created_at,
        updated_at,
        revisions: entry_revisions_from_keepass_entry(entry)?,
    })
}

fn entry_revisions_from_keepass_entry(
    entry: &KeepassEntry,
) -> Result<Vec<EntryRevision>, VaultError> {
    let Some(value) = entry.get(FIELD_REVISIONS) else {
        return Ok(Vec::new());
    };

    serde_json::from_str(value)
        .map_err(|_| VaultError::SerializationError("Malformed ArcaRevisions field".to_string()))
}

fn optional_string(value: Option<&str>) -> Option<String> {
    value
        .filter(|text| !text.is_empty())
        .map(std::string::ToString::to_string)
}

// KeePass 0.17 exposes UTC civil times without re-exporting their type.
// Apply the offset directly to the civil time. Jiff's Timestamp reserves
// space for every possible offset and cannot represent the end of year 9999.
fn to_keepass_time<T: std::str::FromStr>(value: &str) -> Result<T, VaultError> {
    let parts = Pieces::parse(value).map_err(|_| invalid_timestamp())?;
    let time = parts.time().ok_or_else(invalid_timestamp)?;
    let offset = parts.to_numeric_offset().ok_or_else(invalid_timestamp)?;
    if offset.seconds() % 60 != 0 {
        return Err(invalid_timestamp());
    }
    let utc = parts
        .date()
        .to_datetime(time)
        .checked_sub(SignedDuration::from_secs(i64::from(offset.seconds())))
        .map_err(|_| invalid_timestamp())?;

    // Jiff reads RFC 3339 leap seconds as :59. The minute-aligned offset
    // changes the date and minute, but preserves the original seconds field.
    let civil = if value.get(16..19) == Some(":60") {
        utc.strftime("%FT%H:%M:60%.f").to_string()
    } else {
        utc.to_string()
    };
    civil.parse().map_err(|_| invalid_timestamp())
}

fn from_keepass_time(value: &impl std::fmt::Display) -> String {
    // KeePass civil times are already UTC. Preserve the seconds verbatim,
    // including KDBX3 leap seconds, when converting the separator to RFC 3339.
    format!("{value}+00:00").replacen(' ', "T", 1)
}

fn invalid_timestamp() -> VaultError {
    VaultError::SerializationError("Invalid vault timestamp".to_string())
}

fn map_open_error(error: DatabaseOpenError) -> VaultError {
    match error {
        DatabaseOpenError::Key(DatabaseKeyError::IncorrectKey) => VaultError::InvalidPassword,
        DatabaseOpenError::Io(error) => VaultError::IoError(error),
        DatabaseOpenError::Cryptography(error) => VaultError::DecryptionError(error.to_string()),
        DatabaseOpenError::UnexpectedEof
        | DatabaseOpenError::VersionParse(_)
        | DatabaseOpenError::UnsupportedVersion
        | DatabaseOpenError::Format(_) => VaultError::CorruptedVault,
        DatabaseOpenError::Key(error) => VaultError::DecryptionError(error.to_string()),
        _ => VaultError::CorruptedVault,
    }
}

fn map_save_error(error: DatabaseSaveError) -> VaultError {
    match error {
        DatabaseSaveError::Io(error) => VaultError::IoError(error),
        DatabaseSaveError::Cryptography(error) => VaultError::EncryptionError(error.to_string()),
        DatabaseSaveError::Key(error) => VaultError::EncryptionError(error.to_string()),
        DatabaseSaveError::Random(error) => VaultError::EncryptionError(error.to_string()),
        DatabaseSaveError::UnsupportedVersion | DatabaseSaveError::Serialization(_) => {
            VaultError::SerializationError(error.to_string())
        }
        _ => VaultError::SerializationError(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::BufWriter;
    use std::path::Path;

    use keepass::config::{InnerCipherConfig, KdfConfig, OuterCipherConfig};
    use keepass::{Database, DatabaseKey};
    use uuid::Uuid;

    use super::{
        create_vault, create_vault_bytes, create_vault_with_snapshot, open_vault, open_vault_bytes,
        open_vault_with_snapshot, read_vault_snapshot, save_vault, save_vault_bytes,
        save_vault_if_unchanged, FIELD_REVISIONS,
    };
    use crate::entry::{create_entry, update_entry, EntryPatch};
    use crate::error::VaultError;
    use crate::types::VaultMeta;

    #[test]
    fn save_returns_a_snapshot_that_matches_the_next_authenticated_open() {
        let directory = tempfile::tempdir().expect("create fixture directory");
        let path = directory.path().join("vault.kdbx");
        let password = test_vault_password();
        let (meta, original) =
            create_vault_with_snapshot(&path, &password, "Fixture").expect("create vault");
        let new =
            save_vault_if_unchanged(&path, &original, &password, &meta, &[]).expect("save vault");
        let (_, _, reopened) =
            open_vault_with_snapshot(&path, &password).expect("open saved vault");
        let (bytes, verified) = read_vault_snapshot(&path).expect("verify encrypted vault bytes");
        assert_eq!(
            bytes,
            std::fs::read(&path).expect("read encrypted vault bytes")
        );

        assert_ne!(original.digest(), new.digest());
        assert_eq!(
            new.digest(),
            crate::quick_unlock::encrypted_vault_digest(&bytes)
        );
        assert_eq!(new, reopened);
        assert_eq!(new, verified);
    }

    #[test]
    fn create_vault_returns_named_meta() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let path = dir.path().join("empty.kdbx");
        let vault_password = test_vault_password();

        let meta =
            create_vault(&path, &vault_password, "TEST_VAULT").expect("vault should be created");

        assert_eq!(meta.name, "TEST_VAULT");
        assert!(path.exists());
    }

    #[test]
    fn create_vault_does_not_replace_an_existing_destination() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let path = dir.path().join("existing.arca");
        let original_contents = b"existing vault data";
        std::fs::write(&path, original_contents).expect("fixture should be written");

        let error = create_vault(&path, &test_vault_password(), "NEW_VAULT")
            .expect_err("existing destination must not be replaced");

        assert!(matches!(error, VaultError::IoError(_)));
        assert_eq!(
            std::fs::read(&path).expect("fixture should remain readable"),
            original_contents
        );
    }

    #[test]
    fn keepass_time_requires_an_explicit_minute_aligned_offset() {
        for value in ["2024-01-01T12:00:00", "2024-01-01T12:00:00+01:00:30"] {
            let mut meta = super::new_vault_meta("Invalid timestamp");
            meta.created_at = value.to_string();
            assert!(matches!(
                super::database_from_entries(&meta, &[]),
                Err(VaultError::SerializationError(_))
            ));
        }
    }

    #[test]
    fn keepass_leap_second_survives_import_and_export() {
        // KDBX3 uses ISO timestamps. Exercise the exact civil type supplied by
        // KeePass before KDBX4 encodes timestamps as whole seconds.
        let mut database = Database::with_config(super::arca_database_config());
        database.root_mut().times.creation = Some(
            "2016-12-31T23:59:60"
                .parse()
                .expect("valid KeePass leap second"),
        );
        let mut meta = super::meta_from_database(&database);
        assert_eq!(meta.created_at, "2016-12-31T23:59:60+00:00");

        meta.modified_at = "2017-01-01T00:59:60+01:00".to_string();
        let exported = super::database_from_entries(&meta, &[]).expect("export leap second");
        let leap = database.root().times.creation;
        assert_eq!(exported.root().times.creation, leap);
        assert_eq!(exported.root().times.last_modification, leap);

        // KDBX4 stores elapsed whole seconds. Its wire representation maps
        // :60 to the next minute, just as the original KeePass writer did.
        let vault_password = test_vault_password();
        let bytes = save_vault_bytes(&vault_password, &meta, &[]).expect("save leap second");
        let (reopened, _) = open_vault_bytes(&bytes, &vault_password).expect("open leap second");
        assert_eq!(reopened.created_at, "2017-01-01T00:00:00+00:00");
        assert_eq!(reopened.modified_at, reopened.created_at);
    }

    #[test]
    fn keepass_final_second_of_year_9999_survives_open_save_and_reopen() {
        let vault_password = test_vault_password();
        let mut meta = super::new_vault_meta("Timestamp compatibility");
        meta.modified_at = "9999-12-31T23:59:59Z".to_string();
        let mut entry = create_entry("Timestamp test", "", &test_entry_credential());
        entry.updated_at = "9999-12-31T22:59:59-01:00".to_string();

        let bytes = save_vault_bytes(&vault_password, &meta, &[entry]).expect("write vault");
        let (opened, entries) = open_vault_bytes(&bytes, &vault_password).expect("read vault");
        let expected = "9999-12-31T23:59:59+00:00";
        assert_eq!(opened.modified_at, expected);
        assert_eq!(entries[0].updated_at, expected);

        let saved = save_vault_bytes(&vault_password, &opened, &entries).expect("save again");
        let (reopened, entries) = open_vault_bytes(&saved, &vault_password).expect("reopen vault");
        assert_eq!(reopened.modified_at, expected);
        assert_eq!(entries[0].updated_at, expected);
    }

    #[test]
    fn byte_vault_round_trip_uses_the_existing_kdbx_contract() {
        let vault_password = test_vault_password();
        let entry_password = test_entry_credential();
        let (mut meta, empty_vault) =
            create_vault_bytes(&vault_password, "TEST_VAULT").expect("vault should be created");

        let (opened_meta, entries) =
            open_vault_bytes(&empty_vault, &vault_password).expect("byte vault should decrypt");
        assert_eq!(opened_meta.name, "TEST_VAULT");
        assert!(entries.is_empty());

        meta.modified_at = "2026-09-16T01:30:00+01:30".to_string();
        let mut entry = create_entry("GitHub", "arca", &entry_password);
        entry.created_at = "1969-12-31T23:59:59Z".to_string();
        entry.updated_at = "2024-02-29T23:30:00-03:00".to_string();
        let saved_vault = save_vault_bytes(&vault_password, &meta, std::slice::from_ref(&entry))
            .expect("byte vault should save");
        let (saved_meta, saved_entries) = open_vault_bytes(&saved_vault, &vault_password)
            .expect("saved byte vault should decrypt");

        assert_eq!(saved_meta.name, meta.name);
        assert_eq!(saved_meta.modified_at, "2026-09-16T00:00:00+00:00");
        assert_eq!(saved_entries.len(), 1);
        assert_eq!(saved_entries[0].created_at, "1969-12-31T23:59:59+00:00");
        assert_eq!(saved_entries[0].updated_at, "2024-03-01T02:30:00+00:00");
        assert_eq!(saved_entries[0].id, entry.id);
        assert_eq!(saved_entries[0].title, entry.title);
        assert_eq!(saved_entries[0].username, entry.username);
        assert!(saved_entries[0].password == entry.password);
    }

    #[test]
    fn open_vault_rejects_malformed_revision_history_without_rewriting_it() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let path = dir.path().join("malformed-revisions.kdbx");
        let vault_password = test_vault_password();
        let malformed_revisions = format!("not-json-{}", Uuid::new_v4());
        save_revision_vault(&path, &vault_password);
        overwrite_revision_field(&path, &vault_password, &malformed_revisions);

        let error =
            open_vault(&path, &vault_password).expect_err("malformed revisions should fail");
        assert!(matches!(error, VaultError::SerializationError(_)));
        assert_eq!(
            read_revision_field(&path, &vault_password).as_deref(),
            Some(malformed_revisions.as_str()),
        );
    }

    #[test]
    fn open_vault_rejects_structurally_invalid_revision_history() {
        let invalid_revisions = [
            (
                "object-instead-of-array",
                r#"{"captured_at":"2026-06-11T00:00:00+00:00"}"#,
            ),
            (
                "missing-required-password",
                r#"[{"captured_at":"2026-06-11T00:00:00+00:00","title":"GitHub","username":"arca","collection":null,"url":null,"notes":null,"tags":[],"updated_at":"2026-06-11T00:00:00+00:00"}]"#,
            ),
            (
                "wrong-tags-type",
                r#"[{"captured_at":"2026-06-11T00:00:00+00:00","title":"GitHub","username":"arca","password":"fixture-revision-password","collection":null,"url":null,"notes":null,"tags":"not-an-array","updated_at":"2026-06-11T00:00:00+00:00"}]"#,
            ),
        ];

        for (case, malformed_revisions) in invalid_revisions {
            let dir = tempfile::tempdir().expect("tempdir should be created");
            let path = dir.path().join(format!("{case}.kdbx"));
            let vault_password = test_vault_password();
            save_revision_vault(&path, &vault_password);
            overwrite_revision_field(&path, &vault_password, malformed_revisions);

            let error = open_vault(&path, &vault_password)
                .expect_err("structurally invalid revisions should fail");

            assert!(
                matches!(error, VaultError::SerializationError(_)),
                "{case} should return a serialization error",
            );
            assert_eq!(
                read_revision_field(&path, &vault_password).as_deref(),
                Some(malformed_revisions),
                "{case} should not be rewritten while opening",
            );
        }
    }

    #[test]
    fn save_vault_rejects_invalid_metadata_timestamps_without_partial_file() {
        let cases = [
            (
                "created-at",
                VaultMeta {
                    name: "INVALID_CREATED_AT".to_string(),
                    created_at: "not-rfc3339".to_string(),
                    modified_at: "2026-06-11T00:00:00+00:00".to_string(),
                },
            ),
            (
                "modified-at",
                VaultMeta {
                    name: "INVALID_MODIFIED_AT".to_string(),
                    created_at: "2026-06-11T00:00:00+00:00".to_string(),
                    modified_at: "not-rfc3339".to_string(),
                },
            ),
        ];

        for (case, meta) in cases {
            let dir = tempfile::tempdir().expect("tempdir should be created");
            let path = dir.path().join(format!("{case}.kdbx"));
            let vault_password = test_vault_password();
            let entry = create_entry("GitHub", "arca", &test_entry_credential());

            let error = save_vault(&path, &vault_password, &meta, &[entry])
                .expect_err("invalid metadata timestamps should fail");

            assert!(
                matches!(error, VaultError::SerializationError(_)),
                "{case} should return a serialization error",
            );
            assert!(!path.exists(), "{case} should not write the target vault");
            assert_eq!(
                dir.path()
                    .read_dir()
                    .expect("list staging directory")
                    .count(),
                0
            );
        }
    }

    #[test]
    fn save_vault_pins_argon2id_and_chacha20_config() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let path = dir.path().join("pinned-config.kdbx");
        let vault_password = test_vault_password();

        create_vault(&path, &vault_password, "TEST_VAULT").expect("vault should be created");

        let mut file = File::open(&path).expect("vault should open");
        let database = Database::open(&mut file, DatabaseKey::new().with_password(&vault_password))
            .expect("vault should decrypt");

        assert_eq!(
            database.config.outer_cipher_config,
            OuterCipherConfig::ChaCha20
        );
        assert_eq!(
            database.config.inner_cipher_config,
            InnerCipherConfig::ChaCha20
        );

        match database.config.kdf_config {
            KdfConfig::Argon2id {
                iterations,
                memory,
                parallelism,
                ..
            } => {
                assert_eq!(iterations, 3);
                assert_eq!(memory, 128 * 1024 * 1024);
                assert_eq!(parallelism, 4);
            }
            _ => panic!("expected an Argon2id KDF"),
        }
    }

    fn save_revision_vault(path: &Path, vault_password: &str) {
        let meta = VaultMeta {
            name: "TEST_VAULT".to_string(),
            created_at: "2026-06-11T00:00:00+00:00".to_string(),
            modified_at: "2026-06-11T00:00:00+00:00".to_string(),
        };
        let mut entry = create_entry("GitHub", "arca", &test_entry_credential());

        update_entry(
            &mut entry,
            EntryPatch {
                title: Some("GitHub Enterprise".to_string()),
                ..EntryPatch::default()
            },
        );

        save_vault(path, vault_password, &meta, &[entry]).expect("revision vault should save");
    }

    fn overwrite_revision_field(path: &Path, vault_password: &str, value: &str) {
        let mut file = File::open(path).expect("vault should open");
        let mut database =
            Database::open(&mut file, DatabaseKey::new().with_password(vault_password))
                .expect("vault should decrypt");
        database.foreach_entry_mut(|mut entry| {
            entry.set_protected(FIELD_REVISIONS, value);
        });

        let file = File::create(path).expect("vault should be writable");
        let mut writer = BufWriter::new(file);
        database
            .save(
                &mut writer,
                DatabaseKey::new().with_password(vault_password),
            )
            .expect("vault should save with malformed revisions");
    }

    fn read_revision_field(path: &Path, vault_password: &str) -> Option<String> {
        let mut file = File::open(path).expect("vault should open");
        let database = Database::open(&mut file, DatabaseKey::new().with_password(vault_password))
            .expect("vault should decrypt");

        let revisions = database
            .iter_all_entries()
            .next()
            .and_then(|entry| entry.get(FIELD_REVISIONS).map(str::to_string));

        revisions
    }

    fn test_vault_password() -> String {
        Uuid::new_v4().to_string()
    }

    fn test_entry_credential() -> String {
        Uuid::new_v4().to_string()
    }
}
