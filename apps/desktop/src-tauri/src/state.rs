use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use vault_api::desktop_session::{
    DesktopVaultSession, DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES, DEFAULT_ENTRY_REVISION_LIMIT,
};

use crate::error::ArcaError;

#[derive(Default)]
pub struct AppState {
    session: DesktopVaultSession,
    settings: Mutex<Settings>,
}

impl AppState {
    pub fn session(&self) -> &DesktopVaultSession {
        &self.session
    }

    pub fn settings(&self) -> Result<MutexGuard<'_, Settings>, ArcaError> {
        self.settings.lock().map_err(|_| ArcaError::state_lock())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default = "default_auto_lock_timeout")]
    pub auto_lock_timeout_minutes: Option<u64>,
    pub clipboard_clear_seconds: Option<u64>,
    #[serde(default = "default_entry_revision_limit")]
    pub entry_revision_limit: usize,
    pub theme: Theme,
    pub font_size: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_lock_timeout_minutes: default_auto_lock_timeout(),
            clipboard_clear_seconds: Some(30),
            entry_revision_limit: DEFAULT_ENTRY_REVISION_LIMIT,
            theme: Theme::Paper,
            font_size: 13,
        }
    }
}

fn default_auto_lock_timeout() -> Option<u64> {
    Some(DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES)
}

fn default_entry_revision_limit() -> usize {
    DEFAULT_ENTRY_REVISION_LIMIT
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[serde(alias = "terminal")]
    Paper,
    #[serde(alias = "amber")]
    Ink,
}

#[cfg(test)]
mod tests {
    use super::{Settings, Theme};

    #[test]
    fn settings_serialize_v2_theme_names() {
        let settings = Settings {
            theme: Theme::Ink,
            ..Settings::default()
        };

        let json = serde_json::to_value(settings).expect("settings should serialize");

        assert_eq!(json["theme"], "ink");
    }

    #[test]
    fn settings_deserialize_legacy_theme_names() {
        let terminal: Settings = serde_json::from_str(
            r#"{
                "autoLockTimeoutMinutes": 15,
                "clipboardClearSeconds": 30,
                "theme": "terminal",
                "fontSize": 13
            }"#,
        )
        .expect("legacy terminal theme should deserialize");
        let amber: Settings = serde_json::from_str(
            r#"{
                "autoLockTimeoutMinutes": 15,
                "clipboardClearSeconds": 30,
                "theme": "amber",
                "fontSize": 13
            }"#,
        )
        .expect("legacy amber theme should deserialize");

        assert_eq!(terminal.theme, Theme::Paper);
        assert_eq!(amber.theme, Theme::Ink);
        assert_eq!(terminal.entry_revision_limit, 5);
        assert_eq!(amber.entry_revision_limit, 5);
    }

    #[test]
    fn omitted_timeout_uses_the_default_and_null_disables_it() {
        let input = r#"{"clipboardClearSeconds":30,"theme":"paper","fontSize":13}"#;
        let default: Settings = serde_json::from_str(input).expect("deserialize legacy settings");
        assert_eq!(
            default.auto_lock_timeout_minutes,
            Settings::default().auto_lock_timeout_minutes
        );

        let input = r#"{"autoLockTimeoutMinutes":null,"clipboardClearSeconds":30,"theme":"paper","fontSize":13}"#;
        let disabled: Settings = serde_json::from_str(input).expect("deserialize disabled timeout");
        assert_eq!(disabled.auto_lock_timeout_minutes, None);
    }
}
