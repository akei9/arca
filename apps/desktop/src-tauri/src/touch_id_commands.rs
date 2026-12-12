use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, State};
use vault_api::VaultSummary;

use crate::error::ArcaError;
use crate::state::AppState;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TouchIdStatus {
    pub(crate) available: bool,
    pub(crate) enrolled: bool,
    pub(crate) can_enroll: bool,
    pub(crate) can_unlock: bool,
}

pub(crate) fn unavailable() -> ArcaError {
    ArcaError::new(
        "quick_unlock_unavailable",
        "Touch ID is unavailable. Use your master passphrase.",
    )
}

#[tauri::command]
pub(crate) async fn get_touch_id_status(
    app: AppHandle,
    path: Option<String>,
) -> Result<TouchIdStatus, ArcaError> {
    #[cfg(target_os = "macos")]
    {
        on_worker(app, move |app| {
            use tauri::Manager;
            let Some(touch_id) = app.try_state::<crate::touch_id::TouchId>() else {
                return Ok(TouchIdStatus::default());
            };
            let path = path.map(PathBuf::from);
            touch_id.status(app.state::<AppState>().session(), path.as_deref())
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, path);
        Ok(TouchIdStatus::default())
    }
}

#[tauri::command]
pub(crate) async fn set_touch_id_enabled(app: AppHandle, enabled: bool) -> Result<(), ArcaError> {
    #[cfg(target_os = "macos")]
    {
        on_worker(app, move |app| {
            use tauri::Manager;
            let touch_id = app
                .try_state::<crate::touch_id::TouchId>()
                .ok_or_else(unavailable)?;
            touch_id.set_enabled(app.state::<AppState>().session(), enabled)
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, enabled);
        Err(unavailable())
    }
}

#[tauri::command]
pub(crate) async fn unlock_with_touch_id(
    app: AppHandle,
    path: String,
) -> Result<VaultSummary, ArcaError> {
    #[cfg(target_os = "macos")]
    {
        on_worker(app, move |app| {
            use tauri::Manager;
            let touch_id = app
                .try_state::<crate::touch_id::TouchId>()
                .ok_or_else(unavailable)?;
            touch_id.unlock(app.state::<AppState>().session(), &PathBuf::from(path))
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, path);
        Err(unavailable())
    }
}

#[tauri::command]
pub(crate) fn require_master_passphrase(state: State<'_, AppState>) -> Result<(), ArcaError> {
    state
        .session()
        .require_master_passphrase()
        .map_err(Into::into)
}

#[tauri::command]
pub(crate) async fn select_unlock_vault(app: AppHandle, path: String) -> Result<(), ArcaError> {
    on_worker(app, move |app| {
        use tauri::Manager;
        app.state::<AppState>()
            .session()
            .reconcile_quick_unlock_selection(&PathBuf::from(path), false)?;
        Ok(())
    })
    .await
}

async fn on_worker<T: Send + 'static>(
    app: AppHandle,
    operation: impl FnOnce(&AppHandle) -> Result<T, ArcaError> + Send + 'static,
) -> Result<T, ArcaError> {
    tauri::async_runtime::spawn_blocking(move || operation(&app))
        .await
        .map_err(|_| ArcaError::state_lock())?
}
