use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use tauri::{AppHandle, Manager};
use vault_api::desktop_session::DesktopVaultSession;
use vault_api::VaultSummary;

use super::{KeychainError, TouchIdKeychain};
use crate::error::ArcaError;
use crate::state::AppState;
use crate::touch_id_commands::{unavailable, TouchIdStatus};

pub(crate) struct TouchId {
    keychain: TouchIdKeychain,
    stored_id: Mutex<Option<String>>,
    prompt: Mutex<()>,
}

pub(crate) fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(Ok(keychain)) = tauri::async_runtime::spawn_blocking(TouchIdKeychain::open).await
        else {
            return;
        };
        if !app.manage(TouchId {
            keychain,
            stored_id: Mutex::default(),
            prompt: Mutex::default(),
        }) {
            return;
        }
        app.state::<AppState>()
            .session()
            .enable_macos_quick_unlock();

        let mut timer = tokio::time::interval(Duration::from_secs(2));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            let app = app.clone();
            let cleanup = tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<AppState>();
                let touch_id = app.state::<TouchId>();
                touch_id.reconcile(state.session())
            })
            .await;
            if cleanup.is_err() {
                break;
            }
        }
    });
}

impl TouchId {
    pub(crate) fn status(
        &self,
        session: &DesktopVaultSession,
        path: Option<&Path>,
    ) -> Result<TouchIdStatus, ArcaError> {
        let mut status = session.quick_unlock_status(path)?;
        let mut credential_present = false;
        if let Some(id) = session.quick_unlock_enrollment_id()? {
            match self.keychain.contains(&id) {
                Ok(true) => credential_present = true,
                Ok(false) => {
                    session.revoke_missing_quick_unlock(&id, &status)?;
                    self.reconcile(session)?;
                    status = session.quick_unlock_status(path)?;
                }
                Err(_) => {}
            }
        }
        let available = self.keychain.biometry_available();
        Ok(TouchIdStatus {
            available,
            enrolled: status.enrolled,
            can_enroll: available && status.can_enroll,
            // A click or key press on the control can supply fresh native input.
            // Rust checks that proof when the caller tries to prepare a prompt.
            can_unlock: available && credential_present && status.selected_vault_enrolled,
        })
    }

    pub(crate) fn set_enabled(
        &self,
        session: &DesktopVaultSession,
        enabled: bool,
    ) -> Result<(), ArcaError> {
        let mut stored_id = self.stored_id()?;
        if enabled {
            self.remove_retired(session, &mut stored_id)?;
            if !self.keychain.biometry_available() {
                return Err(unavailable());
            }
            let issued = session.issue_quick_unlock()?;
            let id = issued.enrollment_id.clone();
            *stored_id = Some(id.clone());
            let result = self
                .keychain
                .store(&issued)
                .map_err(|_| unavailable())
                .and_then(|()| session.confirm_quick_unlock(&id).map_err(Into::into));
            drop(issued);
            if let Err(error) = result {
                session.revoke_quick_unlock(&id)?;
                self.remove_retired(session, &mut stored_id)?;
                return Err(error);
            }
        } else {
            if let Some(id) = session.quick_unlock_enrollment_id()? {
                session.revoke_quick_unlock(&id)?;
            }
            self.remove_retired(session, &mut stored_id)?;
        }
        Ok(())
    }

    pub(crate) fn unlock(
        &self,
        session: &DesktopVaultSession,
        path: &Path,
    ) -> Result<VaultSummary, ArcaError> {
        let _prompt = self.prompt.try_lock().map_err(|_| unavailable())?;
        let attempt = session.prepare_quick_unlock(path)?;
        match self.keychain.retrieve(attempt.enrollment_id()) {
            Ok(credential) => session
                .redeem_quick_unlock(attempt, credential)
                .map_err(Into::into),
            Err(KeychainError::Cancelled) => {
                Err(ArcaError::new("touch_id_cancelled", "Touch ID cancelled"))
            }
            Err(KeychainError::Missing | KeychainError::InvalidCredential) => {
                session.revoke_failed_quick_unlock_attempt(attempt)?;
                self.reconcile(session)?;
                Err(unavailable())
            }
            Err(_) => Err(unavailable()),
        }
    }

    fn stored_id(&self) -> Result<MutexGuard<'_, Option<String>>, ArcaError> {
        self.stored_id.lock().map_err(|_| unavailable())
    }

    fn reconcile(&self, session: &DesktopVaultSession) -> Result<(), ArcaError> {
        self.remove_retired(session, &mut *self.stored_id()?)
    }

    fn remove_retired(
        &self,
        session: &DesktopVaultSession,
        stored: &mut Option<String>,
    ) -> Result<(), ArcaError> {
        if let Some(id) = stored.as_deref() {
            if session.quick_unlock_enrollment_id()?.as_deref() != Some(id) {
                let result = self.keychain.delete(id);
                *stored = None;
                result.map_err(|_| {
                    ArcaError::new(
                        "touch_id_cleanup_failed",
                        "Arca disabled Touch ID but could not remove its Keychain item.",
                    )
                })?;
            }
        }
        Ok(())
    }
}
