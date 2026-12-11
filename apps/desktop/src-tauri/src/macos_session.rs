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
    last_boundary: f64,
}

extern "C" {
    fn arca_touch_id_start_lifecycle(callback: extern "C" fn(u32, f64)) -> bool;
    fn arca_touch_id_stop_lifecycle();
    fn arca_touch_id_session_supports_fresh_input(timestamp: f64) -> bool;
}

pub(crate) fn start(app: &AppHandle) {
    let Some(_main_thread) = MainThreadMarker::new() else {
        return;
    };
    OBSERVER.with(|slot| {
        *slot.borrow_mut() = Some(Observer {
            app: app.clone(),
            last_boundary: f64::INFINITY,
        });
    });

    // SAFETY: installation runs on the AppKit thread and the callback has static lifetime.
    // nosemgrep: arca.no-custom-rust-unsafe
    let installed = unsafe { arca_touch_id_start_lifecycle(observe) };
    if !installed {
        stop();
    }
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

extern "C" fn observe(event: u32, uptime: f64) {
    // Match the native event constants in touch_id_lifecycle.m.
    let event = match event {
        1 => NativeDesktopSessionEvent::Suspended,
        2 => NativeDesktopSessionEvent::Unverified,
        _ => return,
    };
    let _ = OBSERVER.try_with(|slot| {
        let app = slot.try_borrow_mut().ok().and_then(|mut slot| {
            let observer = slot.as_mut()?;
            observer.last_boundary = uptime;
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
    if !session.supports_native_quick_unlock() || !input_after_boundary(timestamp) {
        return;
    }
    // SAFETY: the native call takes no pointers and releases its own copied dictionary.
    // nosemgrep: arca.no-custom-rust-unsafe
    let verified = unsafe { arca_touch_id_session_supports_fresh_input(timestamp) };
    if !input_after_boundary(timestamp) {
        return;
    }
    let event = if verified {
        NativeDesktopSessionEvent::VerifiedInput
    } else {
        NativeDesktopSessionEvent::Unverified
    };
    let _ = session.observe_native_session(event);
}

fn input_after_boundary(timestamp: f64) -> bool {
    OBSERVER.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|observer| timestamp.is_finite() && timestamp > observer.last_boundary)
    })
}
