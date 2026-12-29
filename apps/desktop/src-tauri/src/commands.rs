use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, State};
use vault_api::desktop_session::{DEFAULT_ENTRY_REVISION_LIMIT, MAX_ENTRY_REVISION_LIMIT};
use vault_api::{
    AuditFinding, ClientKind, CreateEntryRequest as CreateEntryDto,
    EntryMutation as UpdateEntryDto, EntryView as EntryDto, GeneratedSecret as GeneratedPassword,
    GeneratorParams as GeneratorConfigDto, PasswordStrength, RevealedSecret,
    RevisionView as RevisionDto, SecretString, VaultSummary as VaultInfo,
};

use crate::error::ArcaError;
use crate::preferences::{
    forget_recent_vault as remove_recent_vault, load_recent_vaults, persist_recent_vault,
    preferences_file_path, settings_file_path, stage_settings, PreferencesState, RecentVaultDto,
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
    let password = SecretString::new(password);
    unlock_vault_in_state(path, password, state.inner())
}

fn unlock_vault_in_state(
    path: String,
    password: SecretString,
    state: &AppState,
) -> Result<VaultInfo, ArcaError> {
    state
        .session()
        .unlock(PathBuf::from(path), password)
        .map_err(Into::into)
}

#[tauri::command]
/// Clears the in-memory vault session and any stored master password.
pub fn lock_vault(state: State<'_, AppState>) -> Result<(), ArcaError> {
    state.session().lock().map_err(Into::into)
}

#[tauri::command]
/// Reads native lock state without recording activity.
pub fn is_vault_locked(state: State<'_, AppState>) -> Result<bool, ArcaError> {
    state.session().is_locked().map_err(Into::into)
}

#[tauri::command]
/// Creates a new empty vault and opens it as the active session.
pub fn create_vault(
    path: String,
    password: String,
    name: String,
    state: State<'_, AppState>,
) -> Result<(), ArcaError> {
    let password = SecretString::new(password);
    state
        .session()
        .create(PathBuf::from(path), password, &name)
        .map_err(Into::into)
}

#[tauri::command]
/// Returns metadata-only entry views for the unlocked vault.
pub fn list_entries(state: State<'_, AppState>) -> Result<Vec<EntryDto>, ArcaError> {
    state.session().list_entries().map_err(Into::into)
}

#[tauri::command]
/// Returns one metadata-only entry view by id.
pub fn get_entry(id: String, state: State<'_, AppState>) -> Result<EntryDto, ArcaError> {
    state.session().get_entry(&id).map_err(Into::into)
}

#[tauri::command]
/// Reveals the current password for one entry through an explicit secret-bearing call.
pub fn reveal_entry_password(
    id: String,
    state: State<'_, AppState>,
) -> Result<RevealedSecret, ArcaError> {
    state
        .session()
        .reveal_entry_password(&id)
        .map_err(Into::into)
}

#[tauri::command]
/// Rates the current password for one entry without returning it.
pub fn get_entry_password_strength(
    id: String,
    state: State<'_, AppState>,
) -> Result<PasswordStrength, ArcaError> {
    state
        .session()
        .entry_password_strength(&id)
        .map_err(Into::into)
}

#[tauri::command]
/// Returns metadata-only revision history for one entry.
pub fn get_entry_revisions(
    id: String,
    state: State<'_, AppState>,
) -> Result<Vec<RevisionDto>, ArcaError> {
    state.session().get_entry_revisions(&id).map_err(Into::into)
}

#[tauri::command]
/// Reveals a historical revision password through an explicit secret-bearing call.
pub fn reveal_entry_revision_password(
    id: String,
    index: usize,
    state: State<'_, AppState>,
) -> Result<RevealedSecret, ArcaError> {
    state
        .session()
        .reveal_entry_revision_password(&id, index)
        .map_err(Into::into)
}

#[tauri::command]
/// Creates a vault entry from the public request contract and persists it.
pub fn create_entry(
    data: CreateEntryDto,
    state: State<'_, AppState>,
) -> Result<EntryDto, ArcaError> {
    state.session().create_entry(data).map_err(Into::into)
}

#[tauri::command]
/// Applies an entry mutation from the public contract and persists the vault.
pub fn update_entry(
    id: String,
    data: UpdateEntryDto,
    state: State<'_, AppState>,
) -> Result<EntryDto, ArcaError> {
    update_entry_in_state(id, data, state.inner())
}

fn update_entry_in_state(
    id: String,
    data: UpdateEntryDto,
    state: &AppState,
) -> Result<EntryDto, ArcaError> {
    let revision_limit = state.settings()?.entry_revision_limit;
    state
        .session()
        .update_entry(&id, data, revision_limit)
        .map_err(Into::into)
}

#[tauri::command]
/// Deletes one entry from the active vault and persists the change.
pub fn delete_entry(id: String, state: State<'_, AppState>) -> Result<(), ArcaError> {
    state.session().delete_entry(&id).map_err(Into::into)
}

#[tauri::command]
/// Searches unlocked entries and returns metadata-only views.
pub fn search_entries(
    query: String,
    state: State<'_, AppState>,
) -> Result<Vec<EntryDto>, ArcaError> {
    state.session().search_entries(&query).map_err(Into::into)
}

#[tauri::command]
/// Audits the unlocked vault. Findings name entries and rules, never passwords.
pub fn audit_vault(state: State<'_, AppState>) -> Result<Vec<AuditFinding>, ArcaError> {
    state.session().audit_findings().map_err(Into::into)
}

#[tauri::command]
/// Generates a password from public generator parameters.
pub fn generate_password(config: GeneratorConfigDto) -> Result<GeneratedPassword, ArcaError> {
    vault_api::generate_secret(ClientKind::DesktopApp, config).map_err(Into::into)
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
    let vault_path = state.session().current_path()?;
    persist_recent_vault(preferences_path, &vault_path)
}

#[tauri::command]
/// Removes the persisted vault locator without touching the encrypted vault file.
pub fn forget_recent_vault(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
    preferences: State<'_, PreferencesState>,
) -> Result<(), ArcaError> {
    let _operation = preferences.operation()?;
    state
        .session()
        .reconcile_quick_unlock_selection(Path::new(&path), true)?;
    remove_recent_vault(&preferences_file_path(&app)?, Path::new(&path))
}

#[tauri::command]
/// Returns persisted desktop settings.
pub fn get_settings(state: State<'_, AppState>) -> Result<Settings, ArcaError> {
    Ok(state.settings()?.clone())
}

#[tauri::command]
/// Saves desktop settings and trims persisted revision history when needed.
pub fn update_settings(
    settings: Settings,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), ArcaError> {
    update_settings_in_state(settings, state.inner(), &settings_file_path(&app)?)
}

/// Writes the new settings beside the old ones, trims history, then swaps the files.
/// A full disk or a rejected vault save therefore changes nothing.
fn update_settings_in_state(
    mut settings: Settings,
    state: &AppState,
    settings_path: &Path,
) -> Result<(), ArcaError> {
    let mut current = state.settings()?;
    settings.entry_revision_limit = match settings.entry_revision_limit {
        // The webview shows the default until someone chooses, and sends it back with other changes.
        Some(DEFAULT_ENTRY_REVISION_LIMIT) if current.entry_revision_limit.is_none() => None,
        chosen => chosen.map(|limit| limit.min(MAX_ENTRY_REVISION_LIMIT)),
    };
    let staged = stage_settings(settings_path, &settings)?;
    state.session().apply_settings(
        settings.entry_revision_limit,
        settings.auto_lock_timeout_minutes,
    )?;
    *current = settings;
    staged.commit()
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
    use super::*;
    use crate::state::Theme;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn desktop_unlock_preserves_the_summary_and_existing_ipc_errors() {
        let state = AppState::default();
        let directory = unique_temp_dir();
        let path = directory.join("fixture.arca");
        let path_arg = path.display().to_string();
        let password = synthetic_password();
        state
            .session()
            .create(path.clone(), password.clone(), "Unlock fixture")
            .expect("create synthetic vault");
        state.session().lock().expect("lock fixture");

        let wrong = unlock_vault_in_state(path_arg.clone(), synthetic_password(), &state)
            .expect_err("wrong passphrase must fail");
        assert_eq!(
            serde_json::to_value(wrong).expect("serialize IPC error"),
            json!({"code": "invalid_password", "message": "Invalid password"})
        );
        assert!(state.session().current_path().is_err());

        let summary =
            unlock_vault_in_state(path_arg.clone(), password, &state).expect("open fixture");
        let modified_at = summary.modified_at.clone();
        assert_eq!(
            serde_json::to_value(summary).expect("serialize IPC summary"),
            json!({"name": "Unlock fixture", "path": path_arg, "entryCount": 0, "modifiedAt": modified_at})
        );

        let missing = directory.join("missing.arca");
        let error =
            unlock_vault_in_state(missing.display().to_string(), synthetic_password(), &state)
                .expect_err("missing vault must fail");
        assert_eq!(
            serde_json::to_value(error).expect("serialize IPC error"),
            json!({"code": "file_not_found", "message": "Vault file not found"})
        );
        assert_eq!(
            state
                .session()
                .current_path()
                .expect("keep previous session"),
            path
        );
        fs::remove_dir_all(directory).expect("remove fixture");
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
        state
            .session()
            .create(vault_path.clone(), synthetic_password(), "Recent fixture")
            .expect("create authenticated vault");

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
            "password": synthetic_password().expose_secret(),
        })
        .to_string();
        let dto: CreateEntryDto =
            serde_json::from_str(&json).expect("create entry dto should deserialize");

        assert!(dto.collection.is_none());
        assert!(dto.tags.is_empty());
    }

    #[test]
    fn update_settings_persistence_failure_leaves_session_and_settings_unchanged() {
        let state = AppState::default();
        let root = unique_temp_dir();
        let path = root.join("vault.arca");
        let (_, entry) = create_revision_fixture(&state, &path, 2);
        let original_settings = state.settings().expect("read settings").clone();
        let settings_path = root.join("config").join("settings.json");
        fs::write(&path, b"external test edit").expect("write external fixture");

        let error = update_settings_in_state(
            Settings {
                entry_revision_limit: Some(1),
                ..Settings::default()
            },
            &state,
            &settings_path,
        )
        .expect_err("must reject saving over an external edit");

        assert_eq!(error.code, "external_file_changed");
        assert_eq!(
            error.message,
            "Vault file changed outside Arca. Reopen the vault before saving."
        );
        assert!(fs::read(&path).is_ok_and(|bytes| bytes == b"external test edit"));
        assert_eq!(
            state
                .session()
                .get_entry_revisions(&entry)
                .expect("retain revisions")
                .len(),
            2
        );
        assert_eq!(*state.settings().expect("read settings"), original_settings);
        assert!(fs::read_dir(root.join("config"))
            .expect("list settings directory")
            .next()
            .is_none());
        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn settings_that_cannot_be_saved_never_trim_the_vault() {
        let state = AppState::default();
        let root = unique_temp_dir();
        let (_, entry) = create_revision_fixture(&state, &root.join("vault.arca"), 2);
        fs::write(root.join("blocked"), b"").expect("block the settings directory");

        let error = update_settings_in_state(
            Settings {
                entry_revision_limit: Some(1),
                ..Settings::default()
            },
            &state,
            &root.join("blocked").join("settings.json"),
        )
        .expect_err("report settings that were not saved");

        assert_eq!(error.code, "preferences_unavailable");
        assert_eq!(error.message, "Unable to save settings");
        assert_eq!(revision_count(&state, &entry), 2);
        assert_eq!(
            *state.settings().expect("read settings"),
            Settings::default()
        );
        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn settings_and_password_history_survive_a_restart() {
        let root = unique_temp_dir();
        let vault_path = root.join("vault.arca");
        let settings_path = root.join("config").join("settings.json");
        let chosen = Settings {
            auto_lock_timeout_minutes: None,
            clipboard_clear_seconds: Some(120),
            entry_revision_limit: Some(MAX_ENTRY_REVISION_LIMIT),
            theme: Theme::Ink,
            font_size: 15,
        };

        let first_run = AppState::default();
        let (password, entry) = create_revision_fixture(&first_run, &vault_path, 6);
        update_settings_in_state(chosen.clone(), &first_run, &settings_path)
            .expect("save settings");
        drop(first_run);

        let second_run = AppState::default();
        second_run.restore_settings(&settings_path);
        assert_eq!(*second_run.settings().expect("read settings"), chosen);
        second_run
            .session()
            .unlock(vault_path, password)
            .expect("reopen fixture");
        rename_entry(&second_run, &entry);
        assert_eq!(revision_count(&second_run, &entry), 7);
        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn a_default_that_nobody_chose_never_shortens_history() {
        // Earlier versions forgot the limit on exit, so the first run of this one finds no file.
        let state = AppState::default();
        let root = unique_temp_dir();
        let settings_path = root.join("settings.json");
        let (_, entry) = create_revision_fixture(&state, &root.join("vault.arca"), 6);
        state.restore_settings(&settings_path);

        // The webview sends the default it shows along with an unrelated change.
        let mut shown = Settings {
            entry_revision_limit: Some(DEFAULT_ENTRY_REVISION_LIMIT),
            theme: Theme::Ink,
            ..Settings::default()
        };
        update_settings_in_state(shown.clone(), &state, &settings_path).expect("change theme");
        rename_entry(&state, &entry);
        assert_eq!(revision_count(&state, &entry), 6);

        shown.entry_revision_limit = Some(3);
        update_settings_in_state(shown.clone(), &state, &settings_path).expect("choose 3");
        assert_eq!(revision_count(&state, &entry), 3);
        shown.entry_revision_limit = Some(DEFAULT_ENTRY_REVISION_LIMIT);
        update_settings_in_state(shown.clone(), &state, &settings_path).expect("choose 5");
        assert_eq!(*state.settings().expect("read settings"), shown);
        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn unusable_saved_settings_leave_the_defaults() {
        let root = unique_temp_dir();
        let settings_path = root.join("settings.json");
        for contents in [
            r#"{"entryRevisionLimit":2"#,
            r#"{"theme":"unknown"}"#,
            r#"{"autoLockTimeoutMinutes":100000}"#,
        ] {
            fs::write(&settings_path, contents).expect("write unusable settings");
            let state = AppState::default();
            state.restore_settings(&settings_path);
            assert_eq!(
                *state.settings().expect("read settings"),
                Settings::default()
            );
        }
        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn update_settings_lowering_revision_limit_persists_trimmed_revisions() {
        let state = AppState::default();
        let root = unique_temp_dir();
        let path = root.join("vault.arca");
        let (password, entry) = create_revision_fixture(&state, &path, 2);

        update_settings_in_state(
            Settings {
                entry_revision_limit: Some(1),
                ..Settings::default()
            },
            &state,
            &root.join("settings.json"),
        )
        .expect("persist trimmed revisions");
        assert_eq!(
            state
                .settings()
                .expect("read settings")
                .entry_revision_limit,
            Some(1)
        );

        state.session().lock().expect("lock fixture");
        state
            .session()
            .unlock(path, password)
            .expect("reopen fixture");
        assert_eq!(
            state
                .session()
                .get_entry_revisions(&entry)
                .expect("load revisions")
                .len(),
            1
        );
        fs::remove_dir_all(root).expect("remove fixture");
    }

    fn create_revision_fixture(
        state: &AppState,
        path: &Path,
        revisions: usize,
    ) -> (SecretString, String) {
        let session = state.session();
        let password = synthetic_password();
        session
            .create(path.to_path_buf(), password.clone(), "Revision fixture")
            .expect("create fixture");
        let entry = session
            .create_entry(CreateEntryDto {
                title: "Work".into(),
                username: "fixture".into(),
                password: synthetic_password(),
                collection: None,
                url: None,
                notes: None,
                tags: Vec::new(),
            })
            .expect("create fixture entry");
        for _ in 0..revisions {
            session
                .update_entry(
                    &entry.id,
                    UpdateEntryDto {
                        password: Some(synthetic_password()),
                        ..UpdateEntryDto::default()
                    },
                    Some(MAX_ENTRY_REVISION_LIMIT),
                )
                .expect("save fixture revision");
        }
        (password, entry.id)
    }

    /// Edits an entry the way the webview does, under the settings that apply right now.
    fn rename_entry(state: &AppState, id: &str) {
        let title = state.session().get_entry(id).expect("read entry").title;
        let edit = UpdateEntryDto {
            title: Some(format!("{title}, renamed")),
            ..UpdateEntryDto::default()
        };
        update_entry_in_state(id.to_string(), edit, state).expect("rename entry");
    }

    fn revision_count(state: &AppState, id: &str) -> usize {
        state
            .session()
            .get_entry(id)
            .expect("read entry")
            .revision_count
    }

    fn synthetic_password() -> SecretString {
        SecretString::new(
            generate_password(GeneratorConfigDto::default())
                .expect("generate fixture passphrase")
                .expose_secret()
                .to_owned(),
        )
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
