use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use vault_api::desktop_session::{DesktopVaultSession, DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES};

use crate::error::ArcaError;
use crate::preferences::load_settings;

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

    /// Adopts the settings of an earlier run. The defaults stay if there are none to use.
    pub fn restore_settings(&self, path: &Path) {
        let Some(saved) = load_settings(path) else {
            return;
        };
        let Ok(mut current) = self.settings() else {
            return;
        };
        if self
            .session
            .apply_settings(saved.entry_revision_limit, saved.auto_lock_timeout_minutes)
            .is_ok()
        {
            *current = saved;
        }
    }
}

/// Settings as the webview and the settings file see them. A missing field takes its default,
/// so that a timer is off only when it says `null`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub auto_lock_timeout_minutes: Option<u64>,
    pub clipboard_clear_seconds: Option<u64>,
    /// `None` until someone chooses a limit, because a default must not delete old passwords.
    pub entry_revision_limit: Option<usize>,
    pub theme: Theme,
    pub font_size: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_lock_timeout_minutes: Some(DEFAULT_AUTO_LOCK_TIMEOUT_MINUTES),
            clipboard_clear_seconds: Some(30),
            entry_revision_limit: None,
            theme: Theme::Paper,
            font_size: 13,
        }
    }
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
        assert_eq!(terminal.entry_revision_limit, None);
        assert_eq!(amber.entry_revision_limit, None);
    }

    #[test]
    fn omitted_timers_use_their_defaults_and_null_disables_them() {
        let omitted: Settings = serde_json::from_str("{}").expect("deserialize empty settings");
        assert_eq!(omitted, Settings::default());

        let input = r#"{"autoLockTimeoutMinutes":null,"clipboardClearSeconds":null}"#;
        let disabled: Settings = serde_json::from_str(input).expect("deserialize disabled timers");
        assert_eq!(disabled.auto_lock_timeout_minutes, None);
        assert_eq!(disabled.clipboard_clear_seconds, None);
    }
}
