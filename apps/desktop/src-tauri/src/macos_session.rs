use std::cell::RefCell;

use objc2::MainThreadMarker;
use tauri::{AppHandle, Manager};
use vault_api::desktop_session::{DesktopVaultSession, NativeDesktopSessionEvent};

use crate::state::AppState;

// The native bridge delivers every callback on the same thread that owns AppKit.
thread_local! {
    static OBSERVER: RefCell<Option<Observer>> = const { RefCell::new(None) };
}

struct Observer {
    app: AppHandle,
    boundary: InputBoundary,
}

struct InputBoundary {
    last: f64,
    verified: bool,
}

impl Default for InputBoundary {
    fn default() -> Self {
        Self {
            last: f64::INFINITY,
            verified: false,
        }
    }
}

impl InputBoundary {
    fn cross(&mut self, uptime: f64) {
        self.last = uptime;
        self.verified = false;
    }

    fn verify(&mut self) {
        self.verified = true;
    }

    fn awaits(&self, timestamp: f64) -> bool {
        !self.verified && timestamp.is_finite() && timestamp > self.last
    }
}

extern "C" {
    fn arca_touch_id_start_lifecycle(callback: extern "C" fn(u32, f64)) -> bool;
    fn arca_touch_id_stop_lifecycle();
    fn arca_touch_id_session_supports_fresh_input(timestamp: f64) -> bool;
}

pub(crate) fn start(app: &AppHandle) -> bool {
    let Some(_main_thread) = MainThreadMarker::new() else {
        return false;
    };
    OBSERVER.with(|slot| {
        *slot.borrow_mut() = Some(Observer {
            app: app.clone(),
            boundary: InputBoundary::default(),
        });
    });

    // SAFETY: installation runs on the AppKit thread and the callback has static lifetime.
    // nosemgrep: arca.no-custom-rust-unsafe
    let installed = unsafe { arca_touch_id_start_lifecycle(observe) };
    if !installed {
        stop();
    }
    installed
}

pub(crate) fn stop() {
    let Some(_main_thread) = MainThreadMarker::new() else {
        return;
    };
    OBSERVER.with(|slot| {
        slot.borrow_mut().take();
    });
    // SAFETY: removal takes place on the AppKit thread and accepts an absent observer.
    // nosemgrep: arca.no-custom-rust-unsafe
    unsafe { arca_touch_id_stop_lifecycle() };
}

fn native_event(code: u32) -> Option<NativeDesktopSessionEvent> {
    // Match the native event constants in touch_id_lifecycle.m.
    match code {
        1 => Some(NativeDesktopSessionEvent::Suspended),
        2 => Some(NativeDesktopSessionEvent::Unverified),
        _ => None,
    }
}

extern "C" fn observe(code: u32, uptime: f64) {
    let Some(event) = native_event(code) else {
        return;
    };
    let _ = OBSERVER.try_with(|slot| {
        let app = slot.try_borrow_mut().ok().and_then(|mut slot| {
            let observer = slot.as_mut()?;
            observer.boundary.cross(uptime);
            Some(observer.app.clone())
        });
        if let Some(app) = app {
            if let Some(state) = app.try_state::<AppState>() {
                let _ = state.session().observe_native_session(event);
            }
        }
    });
}

pub(crate) fn verify_from_input(session: &DesktopVaultSession, timestamp: f64) {
    if !session.supports_native_quick_unlock() || !awaits_input(timestamp) {
        return;
    }
    // SAFETY: the native call takes no pointers and releases its own copied dictionary.
    // nosemgrep: arca.no-custom-rust-unsafe
    let verified = unsafe { arca_touch_id_session_supports_fresh_input(timestamp) };
    if !awaits_input(timestamp) {
        return;
    }
    let event = if verified {
        NativeDesktopSessionEvent::VerifiedInput
    } else {
        NativeDesktopSessionEvent::Unverified
    };
    if session.observe_native_session(event).is_ok() && verified {
        OBSERVER.with(|slot| {
            if let Some(observer) = slot.borrow_mut().as_mut() {
                observer.boundary.verify();
            }
        });
    }
}

fn awaits_input(timestamp: f64) -> bool {
    OBSERVER.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|observer| observer.boundary.awaits(timestamp))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_input_after_the_latest_boundary_awaits_verification() {
        let mut boundary = InputBoundary::default();
        assert!(!boundary.awaits(1.0));
        assert!(!boundary.awaits(f64::INFINITY));

        boundary.cross(10.0);
        for stale in [9.5, 10.0, f64::NAN, f64::INFINITY] {
            assert!(!boundary.awaits(stale));
        }
        assert!(boundary.awaits(10.5));

        boundary.verify();
        assert!(!boundary.awaits(11.0));

        boundary.cross(12.0);
        assert!(!boundary.awaits(11.5));
        assert!(boundary.awaits(12.5));
    }

    #[test]
    fn native_codes_never_report_verified_input() {
        assert!(matches!(
            native_event(1),
            Some(NativeDesktopSessionEvent::Suspended)
        ));
        assert!(matches!(
            native_event(2),
            Some(NativeDesktopSessionEvent::Unverified)
        ));
        for unknown in [0, 3, u32::MAX] {
            assert!(native_event(unknown).is_none());
        }
    }
}
