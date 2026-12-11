use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;

const INACTIVITY_LOCK_EVENT: &str = "desktop-vault-auto-locked";

pub(crate) fn start(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    macos::start(app)?;

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            match app
                .state::<AppState>()
                .session()
                .take_inactivity_lock_notification()
            {
                Ok(true) => {
                    // The webview reconciles against native state before clearing its view.
                    let _ = app.emit(INACTIVITY_LOCK_EVENT, ());
                }
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });
    Ok(())
}

pub(crate) fn stop() {
    #[cfg(target_os = "macos")]
    macos::stop();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{cell::RefCell, io, ptr::NonNull};

    use block2::RcBlock;
    use objc2::{rc::Retained, runtime::AnyObject, MainThreadMarker};
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventType};

    use super::*;

    const ACTIVITY_EVENTS: NSEventMask = NSEventMask::KeyDown
        .union(NSEventMask::LeftMouseDown)
        .union(NSEventMask::RightMouseDown)
        .union(NSEventMask::OtherMouseDown)
        .union(NSEventMask::ScrollWheel)
        .union(NSEventMask::Gesture)
        .union(NSEventMask::Magnify)
        .union(NSEventMask::Swipe)
        .union(NSEventMask::Rotate);

    thread_local! {
        static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    }

    pub(super) fn start(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
        let main_thread = MainThreadMarker::new().ok_or_else(|| {
            io::Error::other("The inactivity monitor must be installed on the AppKit thread")
        })?;
        let window = app.get_webview_window("main").ok_or_else(|| {
            io::Error::other("The main window is unavailable for inactivity monitoring")
        })?;
        let window_address = window.ns_window()? as usize;
        if window_address == 0 {
            return Err(io::Error::other("The main window has no native handle").into());
        }

        let app = app.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            if let Some(main_thread) = MainThreadMarker::new() {
                // SAFETY: AppKit provides a live NSEvent for the duration of this callback.
                // nosemgrep: arca.no-custom-rust-unsafe
                let native_event = unsafe { event.as_ref() };
                let native_window = native_event.window(main_thread);
                let event_window = native_window
                    .as_ref()
                    .map(|window| Retained::as_ptr(window) as usize);
                if event_window == Some(window_address) {
                    let state = app.state::<AppState>();
                    let session = state.session();
                    if matches!(
                        native_event.r#type(),
                        NSEventType::KeyDown
                            | NSEventType::LeftMouseDown
                            | NSEventType::RightMouseDown
                            | NSEventType::OtherMouseDown
                    ) {
                        crate::macos_session::verify_from_input(session, native_event.timestamp());
                    }
                    let _ = session.record_native_activity();
                }
            }
            event.as_ptr()
        });
        // SAFETY: setup runs on AppKit's main thread, proven by the marker above.
        // The block returns the original event pointer unchanged.
        // nosemgrep: arca.no-custom-rust-unsafe
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(ACTIVITY_EVENTS, &handler)
        }
        .ok_or_else(|| io::Error::other("Unable to install the AppKit inactivity monitor"))?;
        let _ = main_thread;
        MONITOR.with(|slot| *slot.borrow_mut() = Some(monitor));
        Ok(())
    }

    pub(super) fn stop() {
        MONITOR.with(|slot| {
            if let Some(monitor) = slot.borrow_mut().take() {
                // SAFETY: this token was returned by AppKit on this thread and is removed once.
                // nosemgrep: arca.no-custom-rust-unsafe
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn monitor_accepts_direct_input_and_ignores_passive_events() {
            assert!(ACTIVITY_EVENTS.contains(
                NSEventMask::KeyDown | NSEventMask::LeftMouseDown | NSEventMask::ScrollWheel
            ));
            assert!(!ACTIVITY_EVENTS.intersects(
                NSEventMask::MouseMoved | NSEventMask::ApplicationDefined | NSEventMask::Periodic
            ));
        }
    }
}
