//! What the pages can ask for. Anything that can block runs on a blocking thread, because
//! synchronous commands run on the main thread.

use crate::config::{ConfigForm, ConfigView};
use crate::engine::{Engine, Status};
use crate::{probe, windows};
use opendive::core::safety::{AuditDecision, PendingReview};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, State};

type Shared<'a> = State<'a, Arc<Engine>>;

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    spawn_blocking(work).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn status(engine: Shared<'_>) -> Status {
    engine.status()
}

#[tauri::command]
pub async fn submit(engine: Shared<'_>, text: String) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.submit(&text)).await
}

#[tauri::command]
pub async fn stop(engine: Shared<'_>) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.stop()).await
}

#[tauri::command]
pub async fn toggle_mic(engine: Shared<'_>) -> Result<(), String> {
    let engine = engine.inner().clone();
    blocking(move || engine.toggle_mic()).await?
}

#[tauri::command]
pub fn dismiss_notice(engine: Shared<'_>) {
    engine.dismiss_notice();
}

#[tauri::command]
pub async fn expand_pill(app: AppHandle, expanded: bool, up: bool) -> Result<bool, String> {
    windows::expand_pill(&app, expanded, up).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_settings(app: AppHandle) {
    windows::show_settings(&app);
}

#[tauri::command]
pub fn config(engine: Shared<'_>) -> ConfigView {
    engine.config().view()
}

#[tauri::command]
pub async fn save_config(engine: Shared<'_>, form: ConfigForm) -> Result<ConfigView, String> {
    let engine = engine.inner().clone();
    blocking(move || {
        let next = engine.config().with(form)?;
        let view = next.view();
        engine.set_config(next).map(|_| view)
    })
    .await?
}

/// Tests what the form says now, saved or not.
#[tauri::command]
pub async fn test_connection(engine: Shared<'_>, form: ConfigForm) -> Result<probe::Report, String> {
    Ok(match engine.config().with(form) {
        Ok(config) => probe::run(config).await,
        Err(e) => probe::Report::error(e),
    })
}

#[tauri::command]
pub fn reviews(engine: Shared<'_>) -> Vec<PendingReview> {
    engine.reviews()
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    Allow,
    Deny,
    Alternative,
}

#[tauri::command]
pub async fn decide_review(engine: Shared<'_>, id: String, choice: Choice) -> Result<(), String> {
    let engine = engine.inner().clone();
    let decision = match choice {
        Choice::Allow => AuditDecision::ApprovedOnce,
        Choice::Deny => AuditDecision::Denied,
        Choice::Alternative => AuditDecision::AlternativeAccepted,
    };
    blocking(move || engine.decide(&id, decision)).await
}

#[derive(Serialize)]
pub struct Permission {
    id: &'static str,
    /// "granted" | "missing" | "undecided"
    state: &'static str,
}

/// Empty where the system has no such permissions.
#[tauri::command]
pub fn permissions() -> Vec<Permission> {
    #[cfg(target_os = "macos")]
    {
        use opendive::platform::macos::{self as mac, MicPermission};
        let p = mac::permissions();
        let state = |granted| if granted { "granted" } else { "missing" };
        vec![
            Permission { id: "screen", state: state(p.screen_recording) },
            Permission { id: "accessibility", state: state(p.accessibility) },
            Permission {
                id: "microphone",
                state: match p.microphone {
                    MicPermission::Granted => "granted",
                    MicPermission::Denied => "missing",
                    MicPermission::NotDetermined => "undecided",
                },
            },
        ]
    }
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// Asks the system first, since an application is only listed in System Settings after it asked.
#[tauri::command]
pub async fn open_permission(id: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use opendive::platform::macos as mac;
        let pane = match id.as_str() {
            "screen" => {
                mac::request_screen_recording();
                "Privacy_ScreenCapture"
            }
            "accessibility" => {
                mac::request_accessibility();
                "Privacy_Accessibility"
            }
            "microphone" => {
                mac::request_microphone();
                "Privacy_Microphone"
            }
            _ => return Err("Unknown permission".to_string()),
        };
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        let status = std::process::Command::new("/usr/bin/open").arg(url).status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Couldn’t open System Settings.".to_string());
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = id;
    Ok(())
}

#[derive(Serialize)]
pub struct DependencyStatus {
    available: bool,
    detail: String,
}

#[derive(Serialize)]
pub struct WindowsMediaStatus {
    skydive_rtc: DependencyStatus,
    ffmpeg: DependencyStatus,
}

/// Returns Windows external media dependency status, or `None` on non-Windows platforms.
#[tauri::command]
pub async fn windows_media_status() -> Result<Option<WindowsMediaStatus>, String> {
    #[cfg(target_os = "windows")]
    {
        blocking(|| {
            let skydive_rtc = match opendive::net::rtc::discover_skydive_rtc_dir() {
                Ok(dir) => DependencyStatus {
                    available: true,
                    detail: dir.join("SkydiveRTC.dll").display().to_string(),
                },
                Err(err) => DependencyStatus { available: false, detail: err },
            };
            let ffmpeg = match opendive::find_ffmpeg() {
                Ok(path) => DependencyStatus { available: true, detail: path },
                Err(err) => DependencyStatus { available: false, detail: err },
            };
            Some(WindowsMediaStatus { skydive_rtc, ffmpeg })
        })
        .await
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(None)
    }
}

#[tauri::command]
pub fn restart(app: AppHandle) {
    crate::quit(&app, true);
}
