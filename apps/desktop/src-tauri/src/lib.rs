pub mod commands;
pub mod error;
mod inactivity;
#[cfg(target_os = "macos")]
mod macos_session;
pub mod preferences;
pub mod state;
#[cfg(target_os = "macos")]
pub mod touch_id;
mod touch_id_commands;

use commands::{
    audit_vault, create_entry, create_vault, delete_entry, forget_recent_vault, generate_password,
    get_entry, get_entry_password_strength, get_entry_revisions, get_recent_vaults, get_settings,
    inspect_vault_path, is_vault_locked, list_entries, lock_vault, remember_current_vault,
    reveal_entry_password, reveal_entry_revision_password, search_entries, suggest_paths,
    unlock_vault, update_entry, update_settings,
};
use preferences::{settings_file_path, PreferencesState};
use state::AppState;
use tauri::Manager;

pub fn run() -> tauri::Result<()> {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .manage(PreferencesState::default())
        .setup(|app| {
            if let Ok(path) = settings_file_path(app.handle()) {
                app.state::<AppState>().restore_settings(&path);
            }
            inactivity::start(app.handle())?;
            #[cfg(target_os = "macos")]
            if macos_session::start(app.handle()) {
                touch_id::start(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            unlock_vault,
            lock_vault,
            is_vault_locked,
            create_vault,
            get_recent_vaults,
            remember_current_vault,
            forget_recent_vault,
            list_entries,
            get_entry,
            reveal_entry_password,
            get_entry_password_strength,
            get_entry_revisions,
            reveal_entry_revision_password,
            create_entry,
            update_entry,
            delete_entry,
            search_entries,
            audit_vault,
            suggest_paths,
            inspect_vault_path,
            touch_id_commands::get_touch_id_status,
            touch_id_commands::set_touch_id_enabled,
            touch_id_commands::unlock_with_touch_id,
            touch_id_commands::require_master_passphrase,
            touch_id_commands::select_unlock_vault,
            generate_password,
            get_settings,
            update_settings
        ])
        .build(tauri::generate_context!())?
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                #[cfg(target_os = "macos")]
                macos_session::stop();
                inactivity::stop();
            }
        });
    Ok(())
}
