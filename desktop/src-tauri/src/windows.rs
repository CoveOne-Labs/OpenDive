//! The pill, settings and review windows.

use crate::engine::Engine;
use opendive::ui::host;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

const PILL_WIDTH: f64 = 440.0;
const PILL_HEIGHT: f64 = 48.0;
const PILL_EXPANDED: f64 = 104.0;
/// Distance of the pill from the bottom of the work area at launch.
const PILL_MARGIN: f64 = 24.0;
const MAIN_THREAD_LIMIT: Duration = Duration::from_millis(500);

/// Only one thread at a time creates or closes windows.
static WINDOWS: Mutex<()> = Mutex::new(());

pub fn show_pill(app: &AppHandle, protected: bool) -> tauri::Result<()> {
    let pill = app.get_webview_window("pill").expect("declared in tauri.conf.json");
    // Like the Win32 pill, it stays out of what the agent sees.
    pill.set_content_protected(protected)?;
    #[cfg(target_os = "macos")]
    {
        use tauri::window::{Effect, EffectState, EffectsBuilder};
        pill.set_effects(
            EffectsBuilder::new()
                .effect(Effect::HudWindow)
                .state(EffectState::Active)
                .radius(PILL_HEIGHT / 2.0)
                .build(),
        )?;
    }
    #[cfg(windows)]
    {
        use tauri::window::{Color, Effect, EffectsBuilder};
        let _ = pill.set_effects(
            EffectsBuilder::new()
                .effect(Effect::Acrylic)
                .color(Color(24, 24, 28, 120))
                .build(),
        );
    }
    if let Some(monitor) = pill.primary_monitor()? {
        // A hidden window does not know its scale factor yet, so this has to be in logical units.
        let scale = monitor.scale_factor();
        let origin = monitor.work_area().position.to_logical::<f64>(scale);
        let size = monitor.work_area().size.to_logical::<f64>(scale);
        let x = origin.x + (size.width - PILL_WIDTH) / 2.0;
        let y = origin.y + size.height - PILL_HEIGHT - PILL_MARGIN;
        pill.set_position(LogicalPosition::new(x, y))?;
    }
    pill.show()?;
    if let Some(id) = native_id(&pill) {
        let window = pill.clone();
        host::attach_pill(id, Box::new(move |on| set_click_through(&window, on)));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn native_id(window: &WebviewWindow) -> Option<usize> {
    let ns_window = window.ns_window().ok()? as *mut objc2::runtime::AnyObject;
    let number: isize = unsafe { objc2::msg_send![ns_window, windowNumber] };
    usize::try_from(number).ok().filter(|n| *n > 0)
}

#[cfg(windows)]
fn native_id(window: &WebviewWindow) -> Option<usize> {
    window.hwnd().ok().map(|h| h.0 as usize)
}

/// Called from the agent's input thread, which clicks as soon as this returns.
fn set_click_through(pill: &WebviewWindow, on: bool) -> bool {
    if pill.set_ignore_cursor_events(on).is_err() {
        return false;
    }
    // The main thread handles requests in order, so its answer means the change is made.
    let (tx, rx) = mpsc::channel();
    let asked = pill.run_on_main_thread(move || {
        let _ = tx.send(());
    });
    asked.is_ok() && rx.recv_timeout(MAIN_THREAD_LIMIT).is_ok()
}

/// Makes room for a notice. The pill itself stays where it is, and the window grows into the half of
/// the screen that has more space. Returns true if it grew upwards.
pub fn expand_pill(app: &AppHandle, expanded: bool, was_up: bool) -> tauri::Result<bool> {
    let pill = app.get_webview_window("pill").ok_or(tauri::Error::WindowNotFound)?;
    let scale = pill.scale_factor()?;
    let position = pill.outer_position()?;
    let old = pill.outer_size()?.height as i32;
    let new = (if expanded { PILL_EXPANDED } else { PILL_HEIGHT } * scale).round() as i32;
    if old == new {
        return Ok(was_up);
    }
    let up = if expanded {
        pill.current_monitor()?.is_some_and(|m| {
            let area = m.work_area();
            position.y + old / 2 > area.position.y + area.size.height as i32 / 2
        })
    } else {
        was_up
    };
    pill.set_size(LogicalSize::new(PILL_WIDTH, new as f64 / scale))?;
    if up {
        pill.set_position(PhysicalPosition::new(position.x, position.y + old - new))?;
    }
    Ok(up)
}

/// Windows cannot create a web view from its event loop, so this uses a thread of its own.
pub fn show_settings(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let _one = WINDOWS.lock().unwrap();
        let window = match app.get_webview_window("settings") {
            Some(w) => Ok(w),
            None => WebviewWindowBuilder::new(&app, "settings", WebviewUrl::App("settings.html".into()))
                .title("OpenDive Settings")
                .inner_size(480.0, 700.0)
                .min_inner_size(420.0, 400.0)
                .maximizable(false)
                .center()
                .build(),
        };
        if let Ok(w) = window {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    });
}

/// Opens, refreshes or closes the review window to match the reviews that are waiting.
pub fn sync_review(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let _one = WINDOWS.lock().unwrap();
        let engine = app.state::<Arc<Engine>>();
        let window = app.get_webview_window("review");
        if engine.reviews().is_empty() {
            if let Some(w) = window {
                let _ = w.destroy();
            }
            return;
        }
        let window = match window {
            Some(w) => {
                let _ = w.emit("reviews", ());
                Ok(w)
            }
            None => WebviewWindowBuilder::new(&app, "review", WebviewUrl::App("review.html".into()))
                .title("Review Action")
                .inner_size(420.0, 340.0)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .visible_on_all_workspaces(true)
                .content_protected(!crate::previewing())
                .center()
                .build(),
        };
        match window {
            Ok(w) => {
                #[cfg(target_os = "macos")]
                {
                    use tauri::window::{Effect, EffectState, EffectsBuilder};
                    let _ = w.set_effects(
                        EffectsBuilder::new()
                            .effect(Effect::HudWindow)
                            .state(EffectState::Active)
                            .radius(22.0)
                            .build(),
                    );
                }
                #[cfg(windows)]
                {
                    use tauri::window::{Color, Effect, EffectsBuilder};
                    let _ = w.set_effects(
                        EffectsBuilder::new()
                            .effect(Effect::Acrylic)
                            .color(Color(24, 24, 28, 160))
                            .build(),
                    );
                }
                let _ = w.show();
                let _ = w.set_focus();
            }
            // Nobody could answer, so the action must not wait for a timer that may allow it.
            Err(e) => {
                opendive::core::logx::error("UI", &format!("Review window failed: {e}"));
                engine.deny_all();
            }
        }
    });
}

pub fn hide_review(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("review") {
        let _ = w.hide();
    }
}
