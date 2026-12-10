use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, State};
use vault_api::{
    ClientKind, CreateEntryRequest as CreateEntryDto, EntryMutation as UpdateEntryDto,
    EntryView as EntryDto, GeneratedSecret as GeneratedPassword,
    GeneratorParams as GeneratorConfigDto, RevealedSecret, RevisionView as RevisionDto,
    SecretString, VaultSummary as VaultInfo,
};
use vault_core::entry as core_entry;
use vault_core::types::EntryRevision;
use vault_core::vault as core_vault;
use vault_core::{VaultEntry, VaultMeta};
use zeroize::Zeroizing;

use crate::error::ArcaError;
use crate::preferences::{
    forget_recent_vault as remove_recent_vault, load_recent_vaults, persist_recent_vault,
    preferences_file_path, PreferencesState, RecentVaultDto,
};
use crate::state::{AppState, Settings};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PathSuggestionDto {
    pub name: String,
    pub path: String,
    pub kind: PathSuggestionKind,
    pub vault_candidate: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PathSuggestionKind {
    Directory,
    File,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PathInspectionDto {
    pub path: String,
    pub display_name: String,
    pub kind: PathInspectionKind,
    pub supported_vault: bool,
    pub can_create: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PathInspectionKind {
    Missing,
    Directory,
    File,
}

#[tauri::command]
/// Opens an existing vault and stores the unlocked session in memory.
pub fn unlock_vault(
    path: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<VaultInfo, ArcaError> {
    let password = Zeroizing::new(password);
    unlock_vault_in_state(path, password, state.inner())
}

fn unlock_vault_in_state(
    path: String,
    password: Zeroizing<String>,
    state: &AppState,
) -> Result<VaultInfo, ArcaError> {
    let vault_path = PathBuf::from(&path);
    let (meta, entries, snapshot) = core_vault::open_vault_with_snapshot(&vault_path, &password)?;
    let info = vault_info(&vault_path, &meta, entries.len());
    let mut session = state.session()?;
    session.unlock(vault_path, password, meta, entries);

    session.file_snapshot = Some(snapshot);
    Ok(info)
}

#[tauri::command]
/// Clears the in-memory vault session and any stored master password.
pub fn lock_vault(state: State<'_, AppState>) -> Result<(), ArcaError> {
    state.session()?.lock();
    Ok(())
}

#[tauri::command]
/// Creates a new empty vault and opens it as the active session.
pub fn create_vault(
    path: String,
    password: String,
    name: String,
    state: State<'_, AppState>,
) -> Result<(), ArcaError> {
    let vault_path = PathBuf::from(path);
    let (meta, snapshot) = core_vault::create_vault_with_snapshot(&vault_path, &password, &name)?;
    let mut session = state.session()?;
    session.unlock(vault_path, Zeroizing::new(password), meta, Vec::new());
    session.file_snapshot = Some(snapshot);

    Ok(())
}

#[tauri::command]
/// Returns metadata-only entry views for the unlocked vault.
pub fn list_entries(state: State<'_, AppState>) -> Result<Vec<EntryDto>, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    session.touch();

    Ok(session.entries.iter().map(entry_metadata_dto).collect())
}

#[tauri::command]
/// Returns one metadata-only entry view by id.
pub fn get_entry(id: String, state: State<'_, AppState>) -> Result<EntryDto, ArcaError> {
    get_entry_in_state(&id, state.inner())
}

/// Looks up a metadata-only entry view in application state.
fn get_entry_in_state(id: &str, state: &AppState) -> Result<EntryDto, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    session.touch();

    session
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .map(entry_metadata_dto)
        .ok_or_else(|| ArcaError::not_found("Entry"))
}

#[tauri::command]
/// Reveals the current password for one entry through an explicit secret-bearing call.
pub fn reveal_entry_password(
    id: String,
    state: State<'_, AppState>,
) -> Result<RevealedSecret, ArcaError> {
    reveal_entry_password_in_state(&id, state.inner()).map(RevealedSecret::from)
}

/// Loads an entry password from the unlocked session without logging it.
fn reveal_entry_password_in_state(id: &str, state: &AppState) -> Result<SecretString, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    session.touch();

    session
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| SecretString::new(entry.password.clone()))
        .ok_or_else(|| ArcaError::not_found("Entry"))
}

#[tauri::command]
/// Returns metadata-only revision history for one entry.
pub fn get_entry_revisions(
    id: String,
    state: State<'_, AppState>,
) -> Result<Vec<RevisionDto>, ArcaError> {
    get_entry_revisions_in_state(&id, state.inner())
}

/// Builds revision views and marks whether each revision changed the password.
fn get_entry_revisions_in_state(id: &str, state: &AppState) -> Result<Vec<RevisionDto>, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    session.touch();

    session
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| {
            entry
                .revisions
                .iter()
                .enumerate()
                .map(|(index, revision)| {
                    let newer_password = if index == 0 {
                        entry.password.as_str()
                    } else {
                        entry.revisions[index - 1].password.as_str()
                    };
                    revision_dto_from_revision(
                        revision,
                        revision.password.as_str() != newer_password,
                    )
                })
                .collect()
        })
        .ok_or_else(|| ArcaError::not_found("Entry"))
}

#[tauri::command]
/// Reveals a historical revision password through an explicit secret-bearing call.
pub fn reveal_entry_revision_password(
    id: String,
    index: usize,
    state: State<'_, AppState>,
) -> Result<RevealedSecret, ArcaError> {
    reveal_entry_revision_password_in_state(&id, index, state.inner()).map(RevealedSecret::from)
}

/// Loads one revision password from the unlocked session without logging it.
fn reveal_entry_revision_password_in_state(
    id: &str,
    index: usize,
    state: &AppState,
) -> Result<SecretString, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    session.touch();

    let entry = session
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| ArcaError::not_found("Entry"))?;

    entry
        .revisions
        .get(index)
        .map(|revision| SecretString::new(revision.password.clone()))
        .ok_or_else(|| ArcaError::not_found("Revision"))
}

#[tauri::command]
/// Creates a vault entry from the public request contract and persists it.
pub fn create_entry(
    data: CreateEntryDto,
    state: State<'_, AppState>,
) -> Result<EntryDto, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    validate_entry_password(data.password.expose_secret())?;

    let mut entry =
        core_entry::create_entry(&data.title, &data.username, data.password.expose_secret());
    entry.collection = data.collection;
    entry.url = data.url;
    entry.notes = data.notes;
    entry.tags = data.tags;
    let dto = entry_metadata_dto(&entry);
    let mut entries = stage_entries(&session);
    entries.push(entry);
    persist_entries(&mut session, entries)?;

    Ok(dto)
}

#[tauri::command]
/// Applies an entry mutation from the public contract and persists the vault.
pub fn update_entry(
    id: String,
    data: UpdateEntryDto,
    state: State<'_, AppState>,
) -> Result<EntryDto, ArcaError> {
    let revision_limit = state.settings()?.entry_revision_limit;
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    validate_optional_entry_password(data.password.as_ref().map(SecretString::expose_secret))?;

    let mut entries = stage_entries(&session);
    let entry = entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or_else(|| ArcaError::not_found("Entry"))?;
    core_entry::update_entry_with_revision_limit(entry, entry_patch_from_dto(data), revision_limit);
    let dto = entry_metadata_dto(entry);
    persist_entries(&mut session, entries)?;

    Ok(dto)
}

#[tauri::command]
/// Deletes one entry from the active vault and persists the change.
pub fn delete_entry(id: String, state: State<'_, AppState>) -> Result<(), ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;

    let mut entries = stage_entries(&session);
    let original_len = entries.len();
    entries.retain(|entry| entry.id != id);

    if entries.len() == original_len {
        return Err(ArcaError::not_found("Entry"));
    }

    persist_entries(&mut session, entries)?;

    Ok(())
}

#[tauri::command]
/// Searches unlocked entries and returns metadata-only views.
pub fn search_entries(
    query: String,
    state: State<'_, AppState>,
) -> Result<Vec<EntryDto>, ArcaError> {
    let mut session = state.session()?;
    ensure_unlocked(&session)?;
    session.touch();

    Ok(core_entry::search_entries(&session.entries, &query)
        .into_iter()
        .map(entry_metadata_dto)
        .collect())
}

#[tauri::command]
/// Generates a password from public generator parameters.
pub fn generate_password(config: GeneratorConfigDto) -> Result<GeneratedPassword, ArcaError> {
    vault_api::generate_secret(ClientKind::DesktopApp, config)
        .map_err(|error| ArcaError::new(error.code.to_string(), error.message))
}

#[tauri::command]
/// Suggests filesystem paths for the unlock/create vault picker.
pub fn suggest_paths(partial: String) -> Result<Vec<PathSuggestionDto>, ArcaError> {
    if partial.len() > 4096 {
        return Err(ArcaError::invalid_input("Path query is too long"));
    }

    Ok(suggest_paths_for(&partial))
}

#[tauri::command]
/// Classifies one deliberate path query for open/create eligibility.
pub fn inspect_vault_path(path: String) -> Result<PathInspectionDto, ArcaError> {
    if path.len() > 4096 {
        return Err(ArcaError::invalid_input("Path query is too long"));
    }

    Ok(inspect_vault_path_for(&path))
}

#[tauri::command]
/// Loads recent vault locators without opening their vaults.
pub fn get_recent_vaults(
    app: AppHandle,
    preferences: State<'_, PreferencesState>,
) -> Result<Vec<RecentVaultDto>, ArcaError> {
    let _operation = preferences.operation()?;
    load_recent_vaults(&preferences_file_path(&app)?)
}

#[tauri::command]
/// Persists only the normalized path of the currently unlocked vault.
pub fn remember_current_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    preferences: State<'_, PreferencesState>,
) -> Result<RecentVaultDto, ArcaError> {
    remember_current_vault_in_state(
        &preferences_file_path(&app)?,
        state.inner(),
        preferences.inner(),
    )
}

/// Persists the active locator only after the session has been authenticated.
fn remember_current_vault_in_state(
    preferences_path: &Path,
    state: &AppState,
    preferences: &PreferencesState,
) -> Result<RecentVaultDto, ArcaError> {
    let _operation = preferences.operation()?;
    let vault_path = {
        let session = state.session()?;
        ensure_unlocked(&session)?;
        session.vault_path.clone().ok_or_else(ArcaError::locked)?
    };

    persist_recent_vault(preferences_path, &vault_path)
}

#[tauri::command]
/// Removes the persisted vault locator without touching the encrypted vault file.
pub fn forget_recent_vault(
    path: String,
    app: AppHandle,
    preferences: State<'_, PreferencesState>,
) -> Result<(), ArcaError> {
    let _operation = preferences.operation()?;
    remove_recent_vault(&preferences_file_path(&app)?, Path::new(&path))
}

#[tauri::command]
/// Returns persisted desktop settings.
pub fn get_settings(state: State<'_, AppState>) -> Result<Settings, ArcaError> {
    Ok(state.settings()?.clone())
}

#[tauri::command]
/// Updates desktop settings and trims persisted revision history when needed.
pub fn update_settings(settings: Settings, state: State<'_, AppState>) -> Result<(), ArcaError> {
    update_settings_in_state(settings, state.inner())
}

/// Applies settings to state and persists any revision-retention changes atomically.
fn update_settings_in_state(mut settings: Settings, state: &AppState) -> Result<(), ArcaError> {
    settings.entry_revision_limit = settings
        .entry_revision_limit
        .min(core_entry::MAX_ENTRY_REVISION_LIMIT);

    {
        let mut session = state.session()?;
        if ensure_unlocked(&session).is_ok() {
            let mut staged_entries = stage_entries(&session);
            let mut trimmed = false;

            for entry in staged_entries.iter_mut() {
                trimmed |= core_entry::trim_entry_revisions(entry, settings.entry_revision_limit);
            }

            if trimmed {
                persist_entries(&mut session, staged_entries)?;
            }
        }
    }

    *state.settings()? = settings;
    Ok(())
}

/// Converts a core entry into the metadata-only public entry contract.
fn entry_metadata_dto(entry: &VaultEntry) -> EntryDto {
    EntryDto {
        id: entry.id.clone(),
        title: entry.title.clone(),
        username: entry.username.clone(),
        collection: entry.collection.clone(),
        url: entry.url.clone(),
        notes: entry.notes.clone(),
        tags: entry.tags.clone(),
        created_at: entry.created_at.clone(),
        updated_at: entry.updated_at.clone(),
        revision_count: entry.revisions.len(),
    }
}

/// Converts a core revision into the metadata-only public revision contract.
fn revision_dto_from_revision(revision: &EntryRevision, password_changed: bool) -> RevisionDto {
    RevisionDto {
        captured_at: revision.captured_at.clone(),
        updated_at: revision.updated_at.clone(),
        title: revision.title.clone(),
        username: revision.username.clone(),
        collection: revision.collection.clone(),
        url: revision.url.clone(),
        notes: revision.notes.clone(),
        tags: revision.tags.clone(),
        password_changed,
    }
}

/// Converts a public entry mutation into the core patch model.
fn entry_patch_from_dto(value: UpdateEntryDto) -> core_entry::EntryPatch {
    core_entry::EntryPatch {
        title: value.title,
        username: value.username,
        password: value.password.map(SecretString::into_inner),
        collection: value.collection,
        url: value.url,
        notes: value.notes,
        tags: value.tags,
    }
}

/// Ensures a command is operating on an unlocked session.
fn ensure_unlocked(session: &crate::state::SessionState) -> Result<(), ArcaError> {
    if session.meta.is_some() && session.vault_path.is_some() && session.master_password.is_some() {
        Ok(())
    } else {
        Err(ArcaError::locked())
    }
}

/// Validates an optional replacement entry password.
fn validate_optional_entry_password(password: Option<&str>) -> Result<(), ArcaError> {
    if let Some(password) = password {
        validate_entry_password(password)?;
    }

    Ok(())
}

/// Rejects empty entry passwords at the desktop command boundary.
fn validate_entry_password(password: &str) -> Result<(), ArcaError> {
    if password.is_empty() {
        Err(ArcaError::invalid_input(
            "Entry passwords cannot be empty; passwordless entries are unsupported",
        ))
    } else {
        Ok(())
    }
}

/// Copy the entries briefly so a rejected save leaves the open session unchanged.
fn stage_entries(session: &crate::state::SessionState) -> Zeroizing<Vec<VaultEntry>> {
    Zeroizing::new(session.entries.clone())
}

/// Publish entries only after the save returns a verified snapshot.
fn persist_entries(
    session: &mut crate::state::SessionState,
    mut entries: Zeroizing<Vec<VaultEntry>>,
) -> Result<(), ArcaError> {
    let path = session
        .vault_path
        .as_deref()
        .ok_or_else(ArcaError::locked)?;
    let meta = session.meta.as_ref().ok_or_else(ArcaError::locked)?;
    let password = session
        .master_password
        .as_ref()
        .ok_or_else(ArcaError::locked)?;

    let previous = session
        .file_snapshot
        .as_ref()
        .ok_or_else(|| ArcaError::new("save_failed", "Reopen the vault before saving again."))?;
    match core_vault::save_vault_if_unchanged(path, previous, password.as_str(), meta, &entries) {
        Ok(snapshot) => {
            session.file_snapshot = Some(snapshot);
            session.entries = std::mem::take(entries.as_mut());
            session.touch();
        }
        Err(
            error @ (vault_core::VaultError::SaveCommitUncertain
            | vault_core::VaultError::ExternalFileChanged),
        ) => {
            session.file_snapshot = None;
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    }

    Ok(())
}

/// Builds the public vault summary returned to the frontend.
fn vault_info(path: &Path, meta: &VaultMeta, entry_count: usize) -> VaultInfo {
    VaultInfo::new(
        meta.name.clone(),
        path.display().to_string(),
        entry_count,
        meta.modified_at.clone(),
    )
}

/// Expands and ranks path suggestions from a partial user input.
fn suggest_paths_for(partial: &str) -> Vec<PathSuggestionDto> {
    let trimmed = partial.trim_start();
    let expanded = expand_path(trimmed);
    let trailing_separator = trimmed.ends_with('/') || trimmed.ends_with('\\');
    let home = home_dir();

    let (search_dir, prefix) = if trimmed.is_empty() {
        (home.unwrap_or_else(|| PathBuf::from("/")), String::new())
    } else if trimmed == "~" || trailing_separator {
        (expanded, String::new())
    } else {
        let parent = expanded
            .parent()
            .map(Path::to_path_buf)
            .filter(|path| !path.as_os_str().is_empty())
            .or_else(|| {
                if expanded.is_absolute() {
                    Some(PathBuf::from("/"))
                } else {
                    home
                }
            })
            .unwrap_or_else(|| PathBuf::from("."));
        let prefix = expanded
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_lowercase();

        (parent, prefix)
    };

    let mut suggestions = match fs::read_dir(search_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter_map(|entry| path_suggestion(entry.path(), &prefix, prefix.starts_with('.')))
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };

    suggestions.sort_by(|left, right| {
        let left_rank = suggestion_rank(left);
        let right_rank = suggestion_rank(right);

        left_rank
            .cmp(&right_rank)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    suggestions.truncate(8);

    suggestions
}

/// Reports only the path facts required by the lock-screen create/open flow.
fn inspect_vault_path_for(value: &str) -> PathInspectionDto {
    let expanded = expand_path(value.trim());
    let metadata = fs::metadata(&expanded).ok();
    let kind = match metadata.as_ref() {
        Some(metadata) if metadata.is_dir() => PathInspectionKind::Directory,
        Some(metadata) if metadata.is_file() => PathInspectionKind::File,
        _ => PathInspectionKind::Missing,
    };
    let display_name = expanded
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("vault.arca")
        .to_string();
    let supported_vault = kind == PathInspectionKind::File && is_vault_candidate(&display_name);
    let can_create = kind == PathInspectionKind::Missing
        && display_name.to_lowercase().ends_with(".arca")
        && expanded.parent().is_some_and(Path::is_dir);

    PathInspectionDto {
        path: expanded.display().to_string(),
        display_name,
        kind,
        supported_vault,
        can_create,
    }
}

/// Converts one filesystem path into a path suggestion when possible.
fn path_suggestion(path: PathBuf, prefix: &str, show_hidden: bool) -> Option<PathSuggestionDto> {
    let metadata = fs::metadata(&path).ok()?;

    if !metadata.is_dir() && !metadata.is_file() {
        return None;
    }

    let raw_name = path.file_name()?.to_str()?;

    if raw_name.starts_with('.') && !show_hidden {
        return None;
    }

    if !prefix.is_empty() && !raw_name.to_lowercase().starts_with(prefix) {
        return None;
    }

    let is_dir = metadata.is_dir();
    let name = if is_dir {
        format!("{raw_name}/")
    } else {
        raw_name.to_string()
    };
    let mut display_path = path.display().to_string();

    if is_dir && !display_path.ends_with(std::path::MAIN_SEPARATOR) {
        display_path.push(std::path::MAIN_SEPARATOR);
    }

    Some(PathSuggestionDto {
        vault_candidate: !is_dir && is_vault_candidate(raw_name),
        kind: if is_dir {
            PathSuggestionKind::Directory
        } else {
            PathSuggestionKind::File
        },
        name,
        path: display_path,
    })
}

/// Orders likely vault files before directories and other files.
fn suggestion_rank(suggestion: &PathSuggestionDto) -> u8 {
    match (&suggestion.kind, suggestion.vault_candidate) {
        (PathSuggestionKind::File, true) => 0,
        (PathSuggestionKind::Directory, _) => 1,
        (PathSuggestionKind::File, false) => 2,
    }
}

/// Checks whether a path basename looks like a supported vault file.
fn is_vault_candidate(name: &str) -> bool {
    let lower = name.to_lowercase();

    lower.ends_with(".arca") || lower.ends_with(".kdbx")
}

/// Expands `~` prefixes in user-provided paths.
fn expand_path(value: &str) -> PathBuf {
    if value == "~" {
        return home_dir().unwrap_or_else(|| PathBuf::from(value));
    }

    if let Some(rest) = value.strip_prefix("~/") {
        return home_dir()
            .map(|home| home.join(rest))
            .unwrap_or_else(|| PathBuf::from(value));
    }

    let path = PathBuf::from(value);

    if path.is_absolute() {
        path
    } else {
        home_dir()
            .map(|home| home.join(path))
            .unwrap_or_else(|| PathBuf::from(value))
    }
}

/// Returns the current user's home directory when the process can resolve it.
fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::{
        entry_metadata_dto, entry_patch_from_dto, generate_password, get_entry_in_state,
        get_entry_revisions_in_state, inspect_vault_path_for, remember_current_vault_in_state,
        reveal_entry_password_in_state, reveal_entry_revision_password_in_state,
        revision_dto_from_revision, suggest_paths_for, unlock_vault_in_state,
        update_settings_in_state, validate_entry_password, validate_optional_entry_password,
        CreateEntryDto, GeneratorConfigDto, PathInspectionKind, UpdateEntryDto,
    };
    use crate::error::ArcaError;
    use crate::preferences::PreferencesState;
    use crate::state::{AppState, Settings};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use vault_api::SecretString;
    use vault_core::entry::{create_entry, update_entry};
    use vault_core::entry::{EntryPatch, DEFAULT_ENTRY_REVISION_LIMIT};
    use vault_core::types::VaultMeta;
    use vault_core::vault as core_vault;
    use zeroize::Zeroizing;

    #[test]
    fn desktop_unlock_rejects_an_incorrect_passphrase_without_retaining_a_session() {
        let state = AppState::default();
        let directory = unique_temp_dir();
        let vault_path = directory.join("fixture.arca");
        let passphrase = synthetic_unlock_passphrase();
        core_vault::create_vault(&vault_path, &passphrase, "Unlock fixture")
            .expect("create synthetic vault");

        let error = unlock_vault_in_state(
            vault_path.display().to_string(),
            synthetic_unlock_passphrase(),
            &state,
        )
        .expect_err("wrong passphrase must fail");

        assert_eq!(error.code, "invalid_password");
        let session = state.session().expect("read vault session");
        assert!(session.master_password.is_none());
        assert!(session.vault_path.is_none());
        assert!(session.meta.is_none());
        assert!(session.last_active.is_none());
        assert!(session.entries.is_empty());

        fs::remove_dir_all(directory).expect("remove unlock fixture");
    }

    #[test]
    fn desktop_unlock_moves_the_passphrase_and_preserves_it_when_another_vault_cannot_open() {
        let state = AppState::default();
        let directory = unique_temp_dir();
        let vault_path = directory.join("fixture.arca");
        let passphrase = synthetic_unlock_passphrase();
        core_vault::create_vault(&vault_path, &passphrase, "Unlock fixture")
            .expect("create synthetic vault");
        let original_buffer = passphrase.as_ptr();

        unlock_vault_in_state(vault_path.display().to_string(), passphrase, &state)
            .expect("open synthetic vault");
        let original_activity = state.session().expect("read activity").last_active;
        assert!(original_activity.is_some());

        let missing_path = directory.join("missing.arca");
        let error = unlock_vault_in_state(
            missing_path.display().to_string(),
            synthetic_unlock_passphrase(),
            &state,
        )
        .expect_err("a missing vault must fail");

        assert_eq!(error.code, "file_not_found");
        let session = state.session().expect("read vault session");
        assert_eq!(session.vault_path.as_deref(), Some(vault_path.as_path()));
        assert_eq!(session.last_active, original_activity);
        let retained_passphrase = session
            .master_password
            .as_ref()
            .expect("retain original passphrase");
        // Compare allocation identity without reading the passphrase bytes.
        assert!(std::ptr::eq(retained_passphrase.as_ptr(), original_buffer));

        fs::remove_dir_all(directory).expect("remove unlock fixture");
    }

    fn synthetic_unlock_passphrase() -> Zeroizing<String> {
        Zeroizing::new(
            generate_password(GeneratorConfigDto::default())
                .expect("generate synthetic passphrase")
                .expose_secret()
                .to_owned(),
        )
    }

    #[test]
    fn entry_dto_masks_password_for_list_views() {
        let credential = test_credential("current");
        let previous_credential = test_credential("previous");
        let mut entry = create_entry("GitHub", "arca", &credential);
        entry.revisions.push(vault_core::types::EntryRevision {
            captured_at: "2026-06-11T00:00:00+00:00".to_string(),
            title: "GitHub".to_string(),
            username: "arca".to_string(),
            password: previous_credential,
            collection: None,
            url: None,
            notes: None,
            tags: Vec::new(),
            updated_at: "2026-06-11T00:00:00+00:00".to_string(),
        });

        let masked = entry_metadata_dto(&entry);
        let json = serde_json::to_string(&masked).expect("entry dto should serialize");

        assert!(!json.contains("\"password\""));
        assert!(!json.contains(credential.as_str()));
        assert_eq!(masked.revision_count, 1);
    }

    #[test]
    fn entry_metadata_dto_never_serializes_password() {
        let credential = test_credential("current");
        let entry = create_entry("GitHub", "arca", &credential);

        let dto = entry_metadata_dto(&entry);
        let json = serde_json::to_string(&dto).expect("entry dto should serialize");

        assert!(!json.contains("\"password\""));
        assert!(!json.contains(credential.as_str()));
    }

    #[test]
    fn get_entry_returns_metadata_without_password() {
        let state = AppState::default();
        let credential = test_credential("current");
        let entry = create_entry("GitHub", "arca", &credential);
        let entry_id = entry.id.clone();
        unlock_with_entry(&state, entry);

        let dto = get_entry_in_state(&entry_id, &state)
            .expect("entry metadata should be returned for an unlocked entry");

        let json = serde_json::to_string(&dto).expect("entry dto should serialize");
        assert!(!json.contains("\"password\""));
        assert!(!json.contains(credential.as_str()));
    }

    #[test]
    fn reveal_entry_password_returns_plaintext_for_unlocked_entry() {
        let state = AppState::default();
        let credential = test_credential("current");
        let entry = create_entry("GitHub", "arca", &credential);
        let entry_id = entry.id.clone();
        unlock_with_entry(&state, entry);

        let password = reveal_entry_password_in_state(&entry_id, &state)
            .expect("entry password should be revealed for an unlocked entry");

        assert_eq!(password.expose_secret(), credential);
    }

    #[test]
    fn reveal_entry_password_rejects_missing_entry() {
        let state = AppState::default();
        unlock_with_entry(
            &state,
            create_entry("GitHub", "arca", &test_credential("current")),
        );

        let error = expect_error(
            reveal_entry_password_in_state("missing", &state),
            "a missing entry should not reveal a password",
        );

        assert_eq!(error.code, "not_found");
    }

    #[test]
    fn get_entry_revisions_returns_metadata_for_unlocked_entry() {
        let state = AppState::default();
        let entry = create_entry_with_revisions(3);
        let entry_id = entry.id.clone();
        let expected_titles: Vec<String> = entry
            .revisions
            .iter()
            .map(|revision| revision.title.clone())
            .collect();
        unlock_with_entry(&state, entry);

        let revisions = get_entry_revisions_in_state(&entry_id, &state)
            .expect("revisions should be returned for an unlocked entry");

        assert_eq!(revisions.len(), 3);
        let titles: Vec<String> = revisions
            .iter()
            .map(|revision| revision.title.clone())
            .collect();
        assert_eq!(titles, expected_titles);
    }

    #[test]
    fn get_entry_revisions_flags_password_changes() {
        let state = AppState::default();
        let mut entry = create_entry("GitHub", "arca", &test_credential("current"));
        update_entry(
            &mut entry,
            EntryPatch {
                password: Some(test_credential("rotated")),
                ..EntryPatch::default()
            },
        );
        update_entry(
            &mut entry,
            EntryPatch {
                title: Some("GitHub Enterprise".to_string()),
                ..EntryPatch::default()
            },
        );
        let entry_id = entry.id.clone();
        unlock_with_entry(&state, entry);

        let revisions = get_entry_revisions_in_state(&entry_id, &state)
            .expect("revisions should be returned for an unlocked entry");

        assert_eq!(revisions.len(), 2);
        assert!(!revisions[0].password_changed);
        assert!(revisions[1].password_changed);
    }

    #[test]
    fn revision_dto_serialization_excludes_password() {
        let entry = create_entry_with_revisions(1);
        let revision = &entry.revisions[0];
        let dto = revision_dto_from_revision(revision, true);

        let json = serde_json::to_string(&dto).expect("revision dto should serialize");

        assert!(!json.contains("\"password\""));
        assert!(!json.contains(revision.password.as_str()));
    }

    #[test]
    fn reveal_entry_revision_password_returns_plaintext_for_unlocked_entry() {
        let state = AppState::default();
        let entry = create_entry_with_revisions(3);
        let entry_id = entry.id.clone();
        let expected = entry.revisions[0].password.clone();
        unlock_with_entry(&state, entry);

        let password = reveal_entry_revision_password_in_state(&entry_id, 0, &state)
            .expect("revision password should be revealed for an unlocked entry");

        assert_eq!(password.expose_secret(), expected);
    }

    #[test]
    fn reveal_entry_revision_password_rejects_out_of_range_index() {
        let state = AppState::default();
        let entry = create_entry_with_revisions(2);
        let entry_id = entry.id.clone();
        unlock_with_entry(&state, entry);

        let error = expect_error(
            reveal_entry_revision_password_in_state(&entry_id, 99, &state),
            "an out-of-range revision index should error",
        );

        assert_eq!(error.code, "not_found");
    }

    #[test]
    fn revision_commands_require_unlocked_vault() {
        let state = AppState::default();

        let current_reveal_error = expect_error(
            reveal_entry_password_in_state("missing", &state),
            "a locked vault should not reveal an entry password",
        );
        let list_error = expect_error(
            get_entry_revisions_in_state("missing", &state),
            "a locked vault should not return revisions",
        );
        let reveal_error = expect_error(
            reveal_entry_revision_password_in_state("missing", 0, &state),
            "a locked vault should not reveal a revision password",
        );

        assert_eq!(current_reveal_error.code, "vault_locked");
        assert_eq!(list_error.code, "vault_locked");
        assert_eq!(reveal_error.code, "vault_locked");
    }

    #[test]
    fn remembering_vault_requires_an_authenticated_session() {
        let state = AppState::default();
        let preferences = PreferencesState::default();
        let root = unique_temp_dir();
        let preferences_path = root.join("config").join("preferences.json");

        let error = remember_current_vault_in_state(&preferences_path, &state, &preferences)
            .expect_err("a locked session must not create a remembered vault locator");

        assert_eq!(error.code, "vault_locked");
        assert!(!preferences_path.exists());
    }

    #[test]
    fn remembering_vault_uses_the_authenticated_session_path() {
        let state = AppState::default();
        let preferences = PreferencesState::default();
        let root = unique_temp_dir();
        let vault_path = root.join("primary.arca");
        let preferences_path = root.join("config").join("preferences.json");
        fs::create_dir_all(&root).expect("create fixture root");
        fs::write(&vault_path, b"synthetic encrypted vault").expect("create vault fixture");
        state
            .session()
            .expect("session lock should be available")
            .unlock(
                vault_path.clone(),
                Zeroizing::new(test_credential("vault")),
                test_meta(),
                Vec::new(),
            );

        remember_current_vault_in_state(&preferences_path, &state, &preferences)
            .expect("an unlocked session should persist its locator");

        let contents = fs::read_to_string(&preferences_path).expect("read preferences fixture");
        assert!(contents.contains(
            &vault_path
                .canonicalize()
                .expect("canonicalize vault fixture")
                .display()
                .to_string()
        ));

        fs::remove_dir_all(root).expect("remove preference fixture");
    }

    #[test]
    fn generator_command_uses_the_shared_contract() {
        let random =
            generate_password(GeneratorConfigDto::default()).expect("generate default password");
        assert_eq!(random.expose_secret().len(), 24);

        let pin = generate_password(GeneratorConfigDto {
            length: Some(4),
            mode: Some(vault_api::GeneratorMode::Pin),
            ..GeneratorConfigDto::default()
        })
        .expect("generate PIN through desktop command");
        assert_eq!(pin.expose_secret().len(), 4);
        assert!(pin
            .expose_secret()
            .bytes()
            .all(|byte| byte.is_ascii_digit()));

        let bad = generate_password(GeneratorConfigDto {
            length: Some(3),
            mode: Some(vault_api::GeneratorMode::Pin),
            ..GeneratorConfigDto::default()
        })
        .expect_err("reject invalid PIN through desktop command");
        assert_eq!(bad.code, "invalid_input");
    }

    #[test]
    fn create_entry_dto_accepts_missing_tags() {
        let json = serde_json::json!({
            "title": "GitHub",
            "username": "arca",
            "password": test_credential("current"),
        })
        .to_string();
        let dto: CreateEntryDto =
            serde_json::from_str(&json).expect("create entry dto should deserialize");

        assert!(dto.collection.is_none());
        assert!(dto.tags.is_empty());
    }

    #[test]
    fn entry_password_policy_rejects_empty_create_passwords() {
        let error = validate_entry_password("").expect_err("empty passwords should be rejected");

        assert_eq!(error.code, "invalid_input");
        assert!(validate_entry_password(&test_credential("valid")).is_ok());
    }

    #[test]
    fn update_entry_dto_omitted_password_means_unchanged() {
        let dto: UpdateEntryDto =
            serde_json::from_str(r#"{"title":"GitHub"}"#).expect("update dto should deserialize");
        let patch = entry_patch_from_dto(dto);

        assert!(patch.password.is_none());
        assert!(validate_optional_entry_password(patch.password.as_deref()).is_ok());
    }

    #[test]
    fn entry_password_policy_rejects_empty_update_passwords() {
        let dto = UpdateEntryDto {
            password: Some(SecretString::new(String::new())),
            ..UpdateEntryDto::default()
        };
        let error = validate_optional_entry_password(
            dto.password.as_ref().map(SecretString::expose_secret),
        )
        .expect_err("empty update passwords should be rejected");

        assert_eq!(error.code, "invalid_input");
    }

    #[test]
    fn update_settings_persistence_failure_leaves_session_and_settings_unchanged() {
        let state = AppState::default();
        let password = test_vault_passphrase();
        let entry = create_entry_with_revisions(3);
        let entry_id = entry.id.clone();
        let root = unique_temp_dir();
        fs::create_dir_all(&root).expect("create fixture directory");
        let vault_path = root.join("vault.arca");
        let (meta, snapshot) =
            core_vault::create_vault_with_snapshot(&vault_path, &password, "Fixture")
                .expect("create vault fixture");
        let original_settings = Settings {
            entry_revision_limit: DEFAULT_ENTRY_REVISION_LIMIT,
            ..Settings::default()
        };

        *state.settings().expect("settings lock should be available") = original_settings.clone();
        {
            let mut session = state.session().expect("session lock should be available");
            session.unlock(vault_path.clone(), password, meta, vec![entry.clone()]);
            session.file_snapshot = Some(snapshot);
        }
        fs::write(&vault_path, b"external test edit").expect("write external fixture");

        let error = update_settings_in_state(
            Settings {
                entry_revision_limit: 1,
                ..Settings::default()
            },
            &state,
        )
        .expect_err("saving over an external edit should fail");

        assert_eq!(error.code, "external_file_changed");
        assert!(fs::read(&vault_path).is_ok_and(|bytes| bytes == b"external test edit"));
        let session = state.session().expect("session lock should be available");
        let stored_entry = session
            .entries
            .iter()
            .find(|stored| stored.id == entry_id)
            .expect("entry should remain in memory");
        assert_eq!(stored_entry.revisions.len(), entry.revisions.len());
        drop(session);
        assert_eq!(
            *state.settings().expect("settings lock should be available"),
            original_settings
        );
        fs::remove_dir_all(root).expect("remove failed persistence fixture");
    }

    #[test]
    fn update_settings_lowering_revision_limit_persists_trimmed_revisions() {
        let state = AppState::default();
        let root = unique_temp_dir();
        let vault_path = root.join("revision-retention.arca");
        let password = test_vault_passphrase();
        let (meta, snapshot) =
            core_vault::create_vault_with_snapshot(&vault_path, &password, "Revision Retention")
                .expect("create vault");
        let entry = create_entry_with_revisions(4);

        {
            let mut session = state.session().expect("session lock should be available");
            session.unlock(vault_path.clone(), password.clone(), meta, vec![entry]);
            session.file_snapshot = Some(snapshot);
        }

        update_settings_in_state(
            Settings {
                entry_revision_limit: 2,
                ..Settings::default()
            },
            &state,
        )
        .expect("settings update should persist trimmed revisions");

        assert_eq!(
            state
                .session()
                .expect("session lock should be available")
                .entries[0]
                .revisions
                .len(),
            2
        );
        assert_eq!(
            state
                .settings()
                .expect("settings lock should be available")
                .entry_revision_limit,
            2
        );

        let (_meta, persisted_entries) =
            core_vault::open_vault(&vault_path, &password).expect("open persisted vault");
        assert_eq!(persisted_entries[0].revisions.len(), 2);

        fs::remove_dir_all(root).expect("remove revision retention fixture");
    }

    fn test_vault_passphrase() -> Zeroizing<String> {
        Zeroizing::new(
            generate_password(GeneratorConfigDto::default())
                .expect("generate fixture passphrase")
                .expose_secret()
                .to_owned(),
        )
    }

    fn test_credential(label: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();

        format!("test-credential-{label}-{nanos}")
    }

    fn create_entry_with_revisions(count: usize) -> vault_core::VaultEntry {
        let mut entry = create_entry("GitHub", "arca", &test_credential("current"));

        for index in 0..count {
            update_entry(
                &mut entry,
                EntryPatch {
                    title: Some(format!("GitHub {index}")),
                    password: Some(test_credential(&format!("revision-{index}"))),
                    ..EntryPatch::default()
                },
            );
        }

        entry
    }

    fn test_meta() -> VaultMeta {
        VaultMeta {
            name: "Test Vault".to_string(),
            created_at: "2026-08-19T00:00:00+00:00".to_string(),
            modified_at: "2026-08-19T00:00:00+00:00".to_string(),
        }
    }

    fn unlock_with_entry(state: &AppState, entry: vault_core::VaultEntry) {
        state
            .session()
            .expect("session lock should be available")
            .unlock(
                PathBuf::from("in-memory.arca"),
                Zeroizing::new(test_credential("vault")),
                test_meta(),
                vec![entry],
            );
    }

    fn expect_error<T>(result: Result<T, ArcaError>, message: &str) -> ArcaError {
        match result {
            Ok(_) => panic!("{message}"),
            Err(error) => error,
        }
    }

    #[test]
    fn path_suggestions_prioritize_vault_files_then_directories() {
        let root = unique_temp_dir();
        fs::create_dir_all(root.join("apps")).expect("create directory fixture");
        fs::write(root.join("alpha.arca"), "").expect("create vault fixture");
        fs::write(root.join("alpha.txt"), "").expect("create file fixture");

        let partial = root.join("a").display().to_string();
        let suggestions = suggest_paths_for(&partial);
        let names = suggestions
            .iter()
            .map(|suggestion| suggestion.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["alpha.arca", "apps/", "alpha.txt"]);
        assert!(suggestions[0].vault_candidate);

        fs::remove_dir_all(root).expect("remove suggestion fixture");
    }

    #[test]
    fn path_suggestions_complete_inside_trailing_directory() {
        let root = unique_temp_dir();
        let vaults = root.join("vaults");
        fs::create_dir_all(&vaults).expect("create directory fixture");
        fs::write(vaults.join("primary.kdbx"), "").expect("create vault fixture");

        let partial = format!("{}{}", vaults.display(), std::path::MAIN_SEPARATOR);
        let suggestions = suggest_paths_for(&partial);

        assert_eq!(suggestions[0].name, "primary.kdbx");
        assert!(suggestions[0].vault_candidate);

        fs::remove_dir_all(root).expect("remove suggestion fixture");
    }

    #[test]
    fn path_suggestions_hide_dotfiles_until_the_prefix_is_explicit() {
        let root = unique_temp_dir();
        fs::write(root.join(".private.arca"), "").expect("create hidden vault fixture");
        fs::write(root.join("public.arca"), "").expect("create visible vault fixture");

        let all = suggest_paths_for(&format!("{}{}", root.display(), std::path::MAIN_SEPARATOR));
        let hidden = suggest_paths_for(&root.join(".p").display().to_string());

        assert!(all
            .iter()
            .all(|suggestion| suggestion.name != ".private.arca"));
        assert!(hidden
            .iter()
            .any(|suggestion| suggestion.name == ".private.arca"));

        fs::remove_dir_all(root).expect("remove suggestion fixture");
    }

    #[test]
    fn path_inspection_only_allows_new_arca_files_in_existing_directories() {
        let root = unique_temp_dir();
        let candidate = root.join("family.arca");
        let wrong_extension = root.join("family.kdbx");
        let missing_parent = root.join("missing").join("family.arca");

        let eligible = inspect_vault_path_for(&candidate.display().to_string());
        let unsupported = inspect_vault_path_for(&wrong_extension.display().to_string());
        let unavailable_parent = inspect_vault_path_for(&missing_parent.display().to_string());

        assert_eq!(eligible.kind, PathInspectionKind::Missing);
        assert!(eligible.can_create);
        assert!(!unsupported.can_create);
        assert!(!unavailable_parent.can_create);

        fs::remove_dir_all(root).expect("remove inspection fixture");
    }

    fn unique_temp_dir() -> std::path::PathBuf {
        static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be after unix epoch")
            .as_nanos();
        let sequence = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "arca-path-suggest-{}-{nanos}-{sequence}",
            std::process::id()
        ));

        fs::create_dir_all(&dir).expect("create temp suggestion dir");
        dir
    }
}
