use serde::Serialize;
use vault_api::desktop_session::DesktopSessionError;
use vault_api::ApiError;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ArcaError {
    pub code: String,
    pub message: String,
}

impl ArcaError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn state_lock() -> Self {
        Self::new("state_lock", "Application state is unavailable")
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }

    pub fn preferences(message: impl Into<String>) -> Self {
        Self::new("preferences_unavailable", message)
    }
}

impl From<ApiError> for ArcaError {
    fn from(error: ApiError) -> Self {
        Self::new(error.code.to_string(), error.message)
    }
}

impl From<DesktopSessionError> for ArcaError {
    fn from(error: DesktopSessionError) -> Self {
        match error {
            DesktopSessionError::StateUnavailable => Self::state_lock(),
            DesktopSessionError::VaultCreatedButNotOpened => {
                Self::new("vault_created_but_not_opened", error.to_string())
            }
            DesktopSessionError::Vault(error) => error.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use vault_api::ErrorCode;

    use super::*;

    #[test]
    fn unavailable_session_keeps_the_desktop_error_envelope() {
        let error = ArcaError::from(DesktopSessionError::StateUnavailable);
        assert_eq!(
            serde_json::to_value(error).expect("serialize IPC error"),
            json!({"code": "state_lock", "message": "Application state is unavailable"})
        );
    }

    #[test]
    fn vault_errors_serialize_with_the_existing_desktop_code_and_message() {
        let error = ArcaError::from(DesktopSessionError::from(ApiError::stable(
            ErrorCode::VaultLocked,
        )));
        assert_eq!(
            serde_json::to_value(error).expect("serialize IPC error"),
            json!({"code": "vault_locked", "message": "Vault is locked"})
        );
    }

    #[test]
    fn cancelled_session_after_create_explains_how_to_open_the_existing_file() {
        let error = ArcaError::from(DesktopSessionError::VaultCreatedButNotOpened);
        assert_eq!(error.code, "vault_created_but_not_opened");
        assert_eq!(
            error.message,
            "The vault was created. Open the existing vault with its master passphrase."
        );
    }
}
