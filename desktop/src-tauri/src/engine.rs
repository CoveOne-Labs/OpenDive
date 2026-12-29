//! Runs one engine session at a time and reports what it does to the pill.

use crate::config::{self, Config, DEFAULT_ENDPOINT};
use crate::windows;
use opendive::core::accounts::{AccountStore, AppSettings, LiveSessionStatus, SharedAppState};
use opendive::core::logx;
use opendive::core::safety::{AuditDecision, PendingReview, ReviewBroker};
use opendive::core::session::{self, SessionConfig, SessionHandle, UiEvent};
use opendive::core::vfs::VfsStore;
use opendive::net::rtc::RtcBackend;
use opendive::ui;
use opendive::ui::render::{play_chime, ChimeKind};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::async_runtime::{self, JoinHandle};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;

/// How long a stopping session gets to release held input and close its connection.
const STOP_LIMIT: Duration = Duration::from_secs(4);
const MIC_METER_INTERVAL: Duration = Duration::from_millis(100);
const MIC_DENIED_NOTICE: &str =
    "Microphone permission is denied. Allow Microphone in Settings to use voice input.";

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Idle,
    Connecting,
    Live,
    Error,
}

/// A message that needs more room than the status line.
#[derive(Clone, Serialize)]
pub struct Notice {
    kind: &'static str, // "info" | "warn" | "error"
    text: String,
}

/// Everything the pill shows.
#[derive(Clone, Serialize)]
pub struct Status {
    revision: u64,
    phase: Phase,
    started_at_ms: Option<u64>,
    detail: String,
    notice: Option<Notice>,
    mic: bool,
}

impl Status {
    fn new(mic: bool) -> Self {
        Self {
            revision: 0,
            phase: Phase::Idle,
            started_at_ms: None,
            detail: String::new(),
            notice: None,
            mic,
        }
    }

    fn set_live(&mut self, status: String) {
        self.phase = Phase::Live;
        if self.started_at_ms.is_none() {
            self.started_at_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_millis() as u64);
        }
        self.detail = status;
    }

    fn finish(&mut self, phase: Phase) {
        self.phase = phase;
        self.started_at_ms = None;
        self.detail = String::new();
    }
}

fn change_status(mut status: MutexGuard<'_, Status>, change: impl FnOnce(&mut Status)) -> Status {
    change(&mut status);
    status.revision += 1;
    status.clone()
}

struct Session {
    id: u64,
    handle: SessionHandle,
    task: JoinHandle<()>,
    captures_mic: bool,
}

#[derive(Default)]
struct Sessions {
    next_id: u64,
    current: Option<Session>,
    /// Task of the session before, which may still be closing.
    previous: Option<JoinHandle<()>>,
}

impl Sessions {
    fn is_current(&self, id: u64) -> bool {
        self.current.as_ref().is_some_and(|s| s.id == id)
    }

    fn current_status<'a>(&'a self, id: u64, status: &'a Mutex<Status>) -> Option<MutexGuard<'a, Status>> {
        self.is_current(id).then(|| status.lock().unwrap())
    }

    fn take_current(&mut self) -> Option<SessionHandle> {
        let session = self.current.take()?;
        self.previous = Some(session.task);
        Some(session.handle)
    }
}

pub struct Engine {
    app: AppHandle,
    dir: PathBuf,
    shared: Arc<SharedAppState>,
    config: Mutex<Config>,
    sessions: Mutex<Sessions>,
    status: Mutex<Status>,
    /// Reviews waiting for the user, oldest first.
    reviews: Mutex<Vec<PendingReview>>,
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
}

impl Engine {
    pub fn new(app: AppHandle, dir: PathBuf) -> Arc<Self> {
        let config = Config::load(&dir);
        let shared = Arc::new(SharedAppState {
            store: Mutex::new(AccountStore::load_from_dir(dir.clone())),
            live: Mutex::new(LiveSessionStatus { state: "Idle".to_string(), ..Default::default() }),
            panel_url: Mutex::new(None),
            vfs: Mutex::new(VfsStore::load_from_dir(dir.clone())),
            reviews: Arc::new(ReviewBroker::new()),
            ui_actions: Mutex::default(),
        });
        let engine = Arc::new(Self {
            app,
            dir,
            shared,
            status: Mutex::new(Status::new(config.mic_enabled)),
            mic_enabled: Arc::new(AtomicBool::new(config.mic_enabled)),
            mic_level: Arc::new(AtomicU32::new(0)),
            config: Mutex::new(config),
            sessions: Mutex::default(),
            reviews: Mutex::default(),
        });
        engine.install_review_hooks();
        engine
    }

    // The broker calls these from the thread that waits for the answer, so they must not block.
    fn install_review_hooks(self: &Arc<Self>) {
        let (opened, dismissed) = (Arc::downgrade(self), Arc::downgrade(self));
        self.shared.reviews.install_ui_hooks(
            Arc::new(move |review| {
                if let Some(engine) = opened.upgrade() {
                    engine.reviews.lock().unwrap().push(review);
                    play_chime(ChimeKind::Alert, true);
                    windows::sync_review(&engine.app);
                }
            }),
            Arc::new(move |id| {
                if let Some(engine) = dismissed.upgrade() {
                    engine.reviews.lock().unwrap().retain(|r| r.id != id);
                    windows::sync_review(&engine.app);
                }
            }),
        );
    }

    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    pub fn set_config(&self, next: Config) -> Result<(), String> {
        let mut config = self.config.lock().unwrap();
        next.save(&self.dir)?;
        *config = next;
        Ok(())
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn emit_status(&self, snapshot: Status) {
        let _ = self.app.emit_to("pill", "status", snapshot);
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        self.emit_status(change_status(self.status.lock().unwrap(), change));
    }

    fn update_if_current(&self, id: u64, change: impl FnOnce(&mut Status)) -> bool {
        let snapshot = {
            let sessions = self.sessions.lock().unwrap();
            let Some(status) = sessions.current_status(id, &self.status) else {
                return false;
            };
            change_status(status, change)
        };
        self.emit_status(snapshot);
        true
    }

    fn notify(&self, kind: &'static str, text: impl Into<String>) {
        let notice = Notice { kind, text: text.into() };
        self.update(|s| s.notice = Some(notice));
    }

    fn notify_if_current(&self, id: u64, kind: &'static str, text: String) -> bool {
        self.update_if_current(id, |s| s.notice = Some(Notice { kind, text }))
    }

    pub fn dismiss_notice(&self) {
        self.update(|s| s.notice = None);
    }

    /// Steers the running session, or starts one. An empty instruction starts in voice standby.
    pub fn submit(self: &Arc<Self>, text: &str) {
        let text = text.trim();
        // The agent looks at the application in front, which must not be this one.
        ui::restore_external_foreground();
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(session) = &sessions.current {
            if !text.is_empty() && !session.handle.steer(text.to_string()) {
                let id = session.id;
                drop(sessions);
                self.notify_if_current(id, "warn", "The session is ending. Try again in a moment.".into());
            }
            return;
        }
        let snapshot = self.start(&mut sessions, text.to_string());
        drop(sessions);
        let started = snapshot.phase == Phase::Connecting;
        self.emit_status(snapshot);
        if started {
            play_chime(ChimeKind::Start, true);
        } else {
            windows::show_settings(&self.app);
        }
    }

    fn start(self: &Arc<Self>, sessions: &mut Sessions, prompt: String) -> Status {
        let config = self.config();
        if config.api_key.is_empty() {
            return self.refuse("Add your CoveOne API key in Settings to start.");
        }
        if let Some(why) = missing_permission() {
            return self.refuse(why);
        }
        if let Some(why) = missing_media_runtime(&config) {
            return self.refuse(&why);
        }
        if let Err(e) = self.apply_settings(&config) {
            return self.refuse(&format!("Couldn’t save the engine settings: {e}"));
        }
        let captures_mic = config.mic_enabled;
        if captures_mic {
            request_microphone_if_needed();
        }
        let mut mic_prompt_pending = !microphone_granted() && !microphone_denied();
        let mic_warning = (captures_mic && microphone_denied()).then(|| Notice {
            kind: "warn",
            text: MIC_DENIED_NOTICE.to_string(),
        });
        self.shared.reviews.clear_session_bypasses();
        let snapshot = change_status(self.status.lock().unwrap(), |s| {
            s.phase = Phase::Connecting;
            s.started_at_ms = None;
            s.detail = String::new();
            s.notice = mic_warning;
        });

        let stop_flag = Arc::new(AtomicBool::new(false));
        let (steer_tx, steer_rx) = mpsc::unbounded_channel();
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        sessions.next_id += 1;
        let id = sessions.next_id;
        let previous = sessions.previous.take();

        let engine = self.clone();
        let stop = stop_flag.clone();
        let task = async_runtime::spawn(async move {
            if let Some(task) = previous {
                let _ = tokio::time::timeout(STOP_LIMIT, task).await;
            }
            let routed = config.clone();
            let proxy = async_runtime::spawn_blocking(move || routed.proxy_override()).await.ok().flatten();
            if !stop.load(Ordering::Relaxed) {
                let meter_done = Arc::new(AtomicBool::new(false));
                let run_done = meter_done.clone();
                let run = async {
                    let _ = session::run_session(
                        session_config(config, prompt, proxy),
                        engine.shared.clone(),
                        stop.clone(),
                        engine.mic_enabled.clone(),
                        engine.mic_level.clone(),
                        steer_rx,
                        ui_tx,
                    )
                    .await;
                    run_done.store(true, Ordering::Release);
                };
                let report = async {
                    while let Some(event) = ui_rx.recv().await {
                        engine.on_event(id, event);
                    }
                };
                let meter = async {
                    let mut last_level = 0.0f32;
                    while !stop.load(Ordering::Acquire) && !meter_done.load(Ordering::Acquire) {
                        if mic_prompt_pending
                            && mic_prompt_denied(&mut mic_prompt_pending, microphone_granted(), microphone_denied())
                            && engine.mic_enabled.load(Ordering::Relaxed)
                        {
                            engine.notify_if_current(id, "warn", MIC_DENIED_NOTICE.into());
                        }
                        let raw = if engine.mic_enabled.load(Ordering::Relaxed)
                            && engine.is_live(id)
                        {
                            f32::from_bits(engine.mic_level.load(Ordering::Relaxed))
                        } else {
                            0.0
                        };
                        let level = quantize_mic_level(raw);
                        if (level - last_level).abs() >= 0.02 {
                            last_level = level;
                            engine.emit_mic_level(level);
                        }
                        tokio::time::sleep(MIC_METER_INTERVAL).await;
                    }
                };
                tokio::join!(run, report, meter);
            }
            engine.ended(id, Phase::Idle, None);
        });
        sessions.current = Some(Session { id, handle: SessionHandle { stop_flag, steer_tx }, task, captures_mic });
        snapshot
    }

    fn refuse(&self, why: &str) -> Status {
        logx::warn("UI", &format!("Session not started: {why}"));
        change_status(self.status.lock().unwrap(), |s| {
            s.finish(Phase::Error);
            s.detail = "Not started".to_string();
            s.notice = Some(Notice { kind: "error", text: why.to_string() });
        })
    }

    /// The executor reads its safety policy from the engine's own settings file.
    fn apply_settings(&self, config: &Config) -> Result<(), String> {
        let next = AppSettings {
            model: config.model.clone(),
            reasoning: config.reasoning.as_str().to_string(),
            backend_mode: "webrtc_lora".to_string(),
            debug_mode: false,
            safety_policy: if config.require_confirmation { "high_risk" } else { "server_only" }.to_string(),
            confirm_explicit: config.require_confirmation,
            ..Default::default()
        };
        ui::overlay::overlay().configure(next.show_annotations, next.annotations_in_capture, next.show_cua_cursor);
        self.shared.store.lock().unwrap().update_settings(next).map(|_| ())
    }

    pub fn stop(&self) {
        let (handle, snapshot) = {
            let mut sessions = self.sessions.lock().unwrap();
            let handle = sessions.take_current();
            let snapshot = change_status(self.status.lock().unwrap(), |s| {
                s.finish(Phase::Idle);
                s.notice = None;
            });
            (handle, snapshot)
        };
        self.emit_status(snapshot);
        if let Some(handle) = handle {
            handle.stop();
            play_chime(ChimeKind::Stop, true);
        }
        self.shared.reviews.cancel_all("session_stopped");
        ui::overlay::overlay().set_confirm_ring(None);
        self.emit_mic_level(0.0);
    }

    /// Stops and waits, so held keys and buttons are released before the process exits.
    pub fn shut_down(&self) {
        self.stop();
        let task = self.sessions.lock().unwrap().previous.take();
        if let Some(task) = task {
            let done = async_runtime::block_on(async { tokio::time::timeout(STOP_LIMIT, task).await });
            if done.is_err() {
                logx::warn("UI", "Session did not stop in time");
            }
        }
    }

    pub fn toggle_mic(&self) -> Result<(), String> {
        let on = !self.mic_enabled.load(Ordering::Relaxed);
        self.set_config(Config { mic_enabled: on, ..self.config() })?;
        self.mic_enabled.store(on, Ordering::Relaxed);
        if !on {
            self.emit_mic_level(0.0);
        }
        self.update(|s| s.mic = on);
        if on {
            request_microphone_if_needed();
            if microphone_denied() {
                self.notify("warn", MIC_DENIED_NOTICE);
                return Ok(());
            }
        }
        let captured = self.sessions.lock().unwrap().current.as_ref().is_none_or(|s| s.captures_mic);
        if on && !captured {
            self.notify("info", "The microphone turns on with the next session.");
        }
        Ok(())
    }

    fn emit_mic_level(&self, level: f32) {
        let _ = self.app.emit_to("pill", "mic-level", level);
    }

    fn is_live(&self, id: u64) -> bool {
        self.sessions.lock().unwrap().current_status(id, &self.status).is_some_and(|s| s.phase == Phase::Live)
    }

    fn on_event(&self, id: u64, event: UiEvent) {
        // The session waits for this one to be received, whether or not it is still shown.
        if let UiEvent::TerminalNotice { received, .. } = &event {
            received.store(true, Ordering::Release);
        }
        let alert = matches!(event, UiEvent::SafetyBlocked(_));
        let updated = match event {
            UiEvent::Connecting(text) => self.update_if_current(id, |s| {
                s.phase = Phase::Connecting;
                s.detail = text;
            }),
            UiEvent::Live { status, .. } => self.update_if_current(id, |s| s.set_live(status)),
            UiEvent::TaskLabel(text) => self.update_if_current(id, |s| s.detail = text),
            UiEvent::SafetyChecking(true) => self.update_if_current(id, |s| s.detail = "Checking safety…".to_string()),
            UiEvent::ActionUpdate(text) if !text.starts_with("move(") => self.update_if_current(id, |s| s.detail = text),
            UiEvent::SafetyChecking(false) | UiEvent::ActionUpdate(_) | UiEvent::Stats { .. } => return,
            UiEvent::AiMessage(text) => self.notify_if_current(id, "info", text),
            UiEvent::SafetyBlocked(text) | UiEvent::TerminalNotice { message: text, .. } => {
                self.notify_if_current(id, "warn", text)
            }
            UiEvent::Finished(text) => {
                logx::info("UI", &text);
                return self.ended(id, Phase::Idle, None);
            }
            UiEvent::Error(text) => {
                logx::error("UI", &text);
                return self.ended(id, Phase::Error, Some(Notice { kind: "error", text }));
            }
        };
        if updated && alert {
            play_chime(ChimeKind::Alert, true);
        }
    }

    /// Does nothing for a session the user has already stopped or replaced.
    fn ended(&self, id: u64, phase: Phase, notice: Option<Notice>) {
        let snapshot = {
            let mut sessions = self.sessions.lock().unwrap();
            if !sessions.is_current(id) {
                return;
            }
            sessions.take_current();
            change_status(self.status.lock().unwrap(), |s| {
                s.finish(phase);
                // The last message of the assistant stays readable after the session.
                if notice.is_some() {
                    s.notice = notice;
                }
            })
        };
        self.emit_status(snapshot);
        self.emit_mic_level(0.0);
    }

    pub fn reviews(&self) -> Vec<PendingReview> {
        self.reviews.lock().unwrap().clone()
    }

    /// Answers a review. The agent continues right away, so the user's application has to be back in
    /// front by then.
    pub fn decide(&self, id: &str, decision: AuditDecision) {
        if self.reviews().len() <= 1 {
            windows::hide_review(&self.app);
            ui::restore_external_foreground();
        }
        self.shared.reviews.resolve(id, decision, "native_modal");
    }

    pub fn deny_all(&self) {
        for review in self.reviews() {
            self.decide(&review.id, AuditDecision::Denied);
        }
    }

    pub fn preview_review(&self) {
        let review = opendive::core::safety::build_preview_audit_review();
        self.shared.reviews.post_async_review(review);
    }
}

fn session_config(config: Config, prompt: String, proxy: Option<String>) -> SessionConfig {
    let endpoint = if config.endpoint.is_empty() { DEFAULT_ENDPOINT.to_string() } else { config.endpoint };
    #[cfg(target_os = "windows")]
    let rtc_backend = Some(config.rtc_backend);
    #[cfg(not(target_os = "windows"))]
    let rtc_backend = Some(RtcBackend::Builtin);
    SessionConfig {
        prompt,
        model: config.model,
        reasoning: config.reasoning.as_str().to_string(),
        enable_mic: config.mic_enabled,
        proxy_override: proxy,
        backend_mode: "webrtc_lora".to_string(),
        lora_endpoint: Some(endpoint),
        lora_api_key: Some(config.api_key),
        interactive: true,
        rtc_backend,
        ..Default::default()
    }
}

#[cfg(target_os = "windows")]
fn missing_media_runtime(config: &Config) -> Option<String> {
    if config.rtc_backend != RtcBackend::LegacyDll {
        return None;
    }
    let mut missing = Vec::new();
    if let Err(err) = opendive::net::rtc::discover_skydive_rtc_dir() {
        missing.push(err);
    }
    if let Err(err) = opendive::find_ffmpeg() {
        missing.push(err);
    }
    if missing.is_empty() {
        None
    } else {
        Some(format!(
            "{} Switch Media Engine to Built-in in Settings to run without external dependencies.",
            missing.join(" ")
        ))
    }
}

#[cfg(not(target_os = "windows"))]
fn missing_media_runtime(_config: &Config) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn missing_permission() -> Option<&'static str> {
    use opendive::platform::macos as mac;
    if !mac::screen_recording_granted() {
        Some("Allow Screen Recording in Settings, then reopen OpenDive.")
    } else if !mac::accessibility_granted() {
        Some("Allow Accessibility in Settings so OpenDive can use the mouse and keyboard.")
    } else {
        None
    }
}

#[cfg(not(target_os = "macos"))]
fn missing_permission() -> Option<&'static str> {
    None
}

#[cfg(target_os = "macos")]
fn microphone_granted() -> bool {
    use opendive::platform::macos::{microphone_permission, MicPermission};
    matches!(microphone_permission(), MicPermission::Granted)
}

#[cfg(not(target_os = "macos"))]
fn microphone_granted() -> bool {
    true
}

#[cfg(target_os = "macos")]
fn microphone_denied() -> bool {
    use opendive::platform::macos::{microphone_permission, MicPermission};
    matches!(microphone_permission(), MicPermission::Denied)
}

#[cfg(not(target_os = "macos"))]
fn microphone_denied() -> bool {
    false
}

#[cfg(target_os = "macos")]
fn request_microphone_if_needed() {
    opendive::platform::macos::request_microphone();
}

#[cfg(not(target_os = "macos"))]
fn request_microphone_if_needed() {}

/// Whether the user answered the pending permission prompt with a denial. Either answer settles it.
fn mic_prompt_denied(pending: &mut bool, granted: bool, denied: bool) -> bool {
    let was_pending = *pending;
    *pending = was_pending && !granted && !denied;
    was_pending && denied
}

fn quantize_mic_level(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.01 {
        0.0
    } else {
        (raw.clamp(0.0, 1.0) * 50.0).round() / 50.0
    }
}

/// Creates the private directory and starts the log in it.
pub fn prepare_dir() -> std::io::Result<PathBuf> {
    let dir = config::desktop_dir();
    config::create_private_dir(&dir)?;
    logx::init(dir.join("opendive-desktop.log").to_str());
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_revision_increments_and_serializes() {
        let status = Mutex::new(Status::new(false));
        assert_eq!(status.lock().unwrap().revision, 0);

        let first = change_status(status.lock().unwrap(), |s| s.set_live("Live".into()));
        let second = change_status(status.lock().unwrap(), |s| s.finish(Phase::Idle));
        assert_eq!(first.revision, 1);
        assert_eq!(second.revision, 2);
        assert_eq!(serde_json::to_value(&second).unwrap()["revision"], 2);
    }

    #[test]
    fn stopped_session_cannot_update_idle_or_replacement_status() {
        let session = |id| Session {
            id,
            handle: SessionHandle { stop_flag: Arc::default(), steer_tx: mpsc::unbounded_channel().0 },
            task: async_runtime::spawn(async {}),
            captures_mic: false,
        };
        let mut sessions = Sessions { current: Some(session(1)), ..Default::default() };
        let status = Mutex::new(Status::new(false));
        change_status(sessions.current_status(1, &status).unwrap(), |s| {
            s.set_live("First".into())
        });

        sessions.take_current();
        change_status(status.lock().unwrap(), |s| s.finish(Phase::Idle));
        assert!(sessions.current_status(1, &status).is_none());

        sessions.current = Some(session(2));
        change_status(sessions.current_status(2, &status).unwrap(), |s| {
            s.set_live("Second".into())
        });
        assert!(sessions.current_status(1, &status).is_none());
        assert_eq!(status.lock().unwrap().detail, "Second");
    }

    #[test]
    fn status_serializes_started_at_ms() {
        let mut status = Status::new(false);
        let idle = serde_json::to_value(&status).unwrap();
        assert_eq!(idle.get("started_at_ms"), Some(&serde_json::Value::Null));

        status.set_live(String::new());
        let live = serde_json::to_value(&status).unwrap();
        assert_eq!(live["started_at_ms"], status.started_at_ms.unwrap());
    }

    #[test]
    fn duplicate_live_updates_preserve_start_time() {
        let mut status = Status::new(false);
        status.set_live("Live".into());
        assert!(status.started_at_ms.is_some());

        status.started_at_ms = Some(123);
        status.set_live("Updated".into());
        assert_eq!(status.started_at_ms, Some(123));
        assert_eq!(status.detail, "Updated");
    }

    #[test]
    fn finishing_clears_start_time() {
        for phase in [Phase::Idle, Phase::Error] {
            let mut status = Status::new(false);
            status.set_live(String::new());
            assert!(status.started_at_ms.is_some());
            status.finish(phase);
            assert_eq!(status.started_at_ms, None);
        }
    }

    #[test]
    fn session_goes_to_the_configured_endpoint_without_accounts() {
        let config = Config { api_key: "sk-test".to_string(), mic_enabled: false, ..Default::default() };
        let cfg = session_config(config, "hi".to_string(), Some("direct".to_string()));
        assert_eq!(cfg.backend_mode, "webrtc_lora");
        assert_eq!(cfg.lora_endpoint.as_deref(), Some(DEFAULT_ENDPOINT));
        assert_eq!(cfg.lora_api_key.as_deref(), Some("sk-test"));
        assert_eq!(cfg.model, crate::config::DEFAULT_MODEL);
        assert_eq!(cfg.rtc_backend, Some(RtcBackend::Builtin));
        assert!(cfg.interactive && !cfg.enable_mic && !cfg.debug_mode);
    }

    #[test]
    fn session_captures_mic_only_when_enabled_at_start() {
        for mic_enabled in [false, true] {
            let config = Config { mic_enabled, ..Default::default() };
            assert_eq!(session_config(config, String::new(), None).enable_mic, mic_enabled);
        }
    }

    #[test]
    fn mic_denial_is_reported_once_per_prompt() {
        let mut pending = true;
        assert!(!mic_prompt_denied(&mut pending, false, false));
        assert!(mic_prompt_denied(&mut pending, false, true));
        assert!(!mic_prompt_denied(&mut pending, false, true));

        let mut pending = true;
        assert!(!mic_prompt_denied(&mut pending, true, false));
        assert!(!pending);
    }

    #[test]
    fn mic_level_quantization_clamps_and_zeroes_noise() {
        assert_eq!(quantize_mic_level(f32::NAN), 0.0);
        assert_eq!(quantize_mic_level(-0.5), 0.0);
        assert_eq!(quantize_mic_level(0.01), 0.0);
        assert_eq!(quantize_mic_level(0.25), 0.26);
        assert_eq!(quantize_mic_level(1.8), 1.0);
    }
}
