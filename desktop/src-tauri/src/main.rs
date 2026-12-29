//! OpenDive desktop app: a floating pill, a settings window and a review window around the
//! `opendive` engine, which runs in this process.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod config;
mod engine;
mod probe;
mod windows;

use engine::Engine;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{ContextMenu, Menu, MenuItem};
use tauri::{AppHandle, Manager, RunEvent, Theme, WindowEvent};

const FOCUS_INTERVAL: Duration = Duration::from_millis(250);

fn argument(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

/// `--preview <pill|settings|review>` shows a window for a visual check, and `--preview-theme
/// <light|dark>` picks its appearance. Screenshots then work.
fn preview() -> Option<String> {
    argument("--preview")
}

fn previewing() -> bool {
    preview().is_some()
}

/// Ends the session on another thread, since it still needs the main thread to let go of the pill.
fn quit(app: &AppHandle, restart: bool) {
    static QUITTING: AtomicBool = AtomicBool::new(false);
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        app.state::<Arc<Engine>>().shut_down();
        if restart {
            app.request_restart();
        } else {
            app.exit(0);
        }
    });
}

/// macOS only delivers Copy and Paste to a web view through an Edit menu.
#[cfg(target_os = "macos")]
fn app_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    use tauri::menu::{PredefinedMenuItem as Item, Submenu};
    let separator = || Item::separator(app);
    Menu::with_items(
        app,
        &[
            &Submenu::with_items(
                app,
                "OpenDive",
                true,
                &[
                    &Item::about(app, None, None)?,
                    &separator()?,
                    &MenuItem::with_id(app, "settings", "Settings…", true, Some("Cmd+,"))?,
                    &separator()?,
                    &Item::hide(app, None)?,
                    &Item::hide_others(app, None)?,
                    &Item::show_all(app, None)?,
                    &separator()?,
                    &MenuItem::with_id(app, "quit", "Quit OpenDive", true, Some("Cmd+Q"))?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &Item::undo(app, None)?,
                    &Item::redo(app, None)?,
                    &separator()?,
                    &Item::cut(app, None)?,
                    &Item::copy(app, None)?,
                    &Item::paste(app, None)?,
                    &Item::select_all(app, None)?,
                ],
            )?,
            &Submenu::with_items(app, "Window", true, &[&Item::minimize(app, None)?, &Item::close_window(app, None)?])?,
        ],
    )
}

#[tauri::command]
async fn pill_menu(app: AppHandle, window: tauri::Window) -> Result<(), String> {
    let show = || {
        Menu::with_items(
            &app,
            &[
                &MenuItem::with_id(&app, "settings", "Settings…", true, None::<&str>)?,
                &MenuItem::with_id(&app, "quit", "Quit OpenDive", true, None::<&str>)?,
            ],
        )?
        .popup(window)
    };
    show().map_err(|e| e.to_string())
}

fn main() {
    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            commands::status,
            commands::submit,
            commands::stop,
            commands::toggle_mic,
            commands::dismiss_notice,
            commands::expand_pill,
            commands::open_settings,
            commands::config,
            commands::save_config,
            commands::test_connection,
            commands::reviews,
            commands::decide_review,
            commands::permissions,
            commands::open_permission,
            commands::windows_media_status,
            commands::restart,
            pill_menu,
        ])
        .on_menu_event(|app, event| match event.id().as_ref() {
            "settings" => windows::show_settings(app),
            "quit" => quit(app, false),
            _ => {}
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle().clone();
                match window.label() {
                    "pill" => {
                        api.prevent_close();
                        quit(&app, false);
                    }
                    // Closing the question is a no.
                    "review" => {
                        api.prevent_close();
                        std::thread::spawn(move || app.state::<Arc<Engine>>().deny_all());
                    }
                    _ => {}
                }
            }
        })
        .setup(|app| {
            let handle = app.handle();
            #[cfg(target_os = "macos")]
            app.set_menu(app_menu(handle)?)?;
            let engine = Engine::new(handle.clone(), engine::prepare_dir()?);
            app.manage(engine.clone());
            match argument("--preview-theme").as_deref() {
                Some("dark") => handle.set_theme(Some(Theme::Dark)),
                Some("light") => handle.set_theme(Some(Theme::Light)),
                _ => {}
            }
            windows::show_pill(handle, !previewing())?;
            std::thread::spawn(|| loop {
                opendive::ui::note_foreground();
                std::thread::sleep(FOCUS_INTERVAL);
            });
            match preview().as_deref() {
                Some("settings") => windows::show_settings(handle),
                Some("review") => engine.preview_review(),
                Some(_) => {}
                // Nothing works without a key, so the first launch begins in Settings.
                None if engine.config().api_key.is_empty() => windows::show_settings(handle),
                None => {}
            }
            // Like the CLI, `--prompt <text>` starts right away.
            if let Some(prompt) = argument("--prompt") {
                std::thread::spawn(move || engine.submit(&prompt));
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the bundled configuration is valid");
    app.run(|app, event| {
        // Quitting from the Dock ends the event loop without going through `quit`.
        if let RunEvent::Exit = event {
            app.state::<Arc<Engine>>().shut_down();
        }
    });
}
