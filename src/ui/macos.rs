//! macOS UI: the local Web panel is the main window, and safety reviews also open a system alert.
//!
//! There is no floating capsule, annotation overlay or canvas window here. The panel starts, steers
//! and stops sessions through the same `ui_actions` queue the Windows capsule polls, and it lists the
//! annotations and canvases the model asked for.

pub mod canvas;
pub mod host;
pub mod overlay;
pub mod render;

use crate::core::accounts::SharedAppState;
use crate::core::logx;
use crate::core::safety::{AuditDecision, AuditSource, PendingReview, ReviewBroker};
use crate::core::session::{self, SessionConfig, SessionHandle, UiEvent};
use crate::platform::macos::{self as mac, AlertChoice, MicPermission, WindowInfo};
use crate::web;
use render::{play_chime, ChimeKind};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const POLL_INTERVAL: Duration = Duration::from_millis(45);
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(4);
const ALERT_TEXT_MAX: usize = 700;

/// Process that draws `mac::show_alert`.
const ALERT_OWNER: &str = "UserNotificationCenter";
const ALERT_BUNDLE: &str = "com.apple.UserNotificationCenter";

/// What `/api/overview` reports about the session controls. Unset in `--panel-only` mode.
static CONTROLS: OnceLock<Controls> = OnceLock::new();

/// Last application in front that is not this one. Stays 0 unless a host calls `note_foreground`.
static LAST_EXTERNAL_PID: AtomicU32 = AtomicU32::new(0);

/// Reviews whose alert is on screen.
static OPEN_ALERTS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

struct Controls {
    active: AtomicBool,
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    draft: String,
    notice: Mutex<Notice>,
}

#[derive(Clone, Default)]
struct Notice {
    kind: &'static str, // "info" | "warn" | "error"
    text: String,
}

pub struct UiOptions {
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub fps: Option<u32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub force_no_mic: bool,
    pub initial_prompt: String,
    pub window_title: Option<String>,
    pub smoke_ui_ms: Option<u64>,
    pub ui_screenshot: Option<String>,
    pub preview_error: Option<String>,
    pub preview_state: Option<String>,
    pub preview_theme: Option<String>,
    /// Always the case here: without the panel there would be nothing to see.
    #[allow(dead_code)]
    pub open_panel_on_start: bool,
    pub panel_port: Option<u16>,
    pub debug_mode: bool,
    pub debug_dir: Option<String>,
    pub backend_mode: Option<String>,
    pub lora_endpoint: Option<String>,
    pub lora_api_key: Option<String>,
    pub lora_max_steps: Option<u32>,
}

/// Windows the agent must neither see as a target nor click. This includes the safety alert, which
/// another process draws, so the agent cannot approve its own actions.
pub fn is_own_window(w: &WindowInfo) -> bool {
    // Owner names are localized, so the bundle id decides when the name does not match.
    w.pid == std::process::id()
        || w.owner == ALERT_OWNER
        || mac::app_identity(w.pid).is_some_and(|a| a.bundle_id.eq_ignore_ascii_case(ALERT_BUNDLE))
}

pub fn is_own_hwnd(hwnd: mac::HWND) -> bool {
    mac::window_info(hwnd).is_some_and(|w| is_own_window(&w))
}

/// Remembers the application in front. A host whose own windows take focus calls this regularly.
pub fn note_foreground() {
    if let Some(pid) = mac::front_pid().filter(|pid| *pid != std::process::id()) {
        LAST_EXTERNAL_PID.store(pid, Ordering::Release);
    }
}

/// Gives focus back to the user's application if one of this process's windows has it. The panel
/// and the safety alert never take it, so this only does something for a host.
pub fn restore_external_foreground() {
    if mac::front_pid() != Some(std::process::id()) {
        return;
    }
    let pid = LAST_EXTERNAL_PID.load(Ordering::Acquire);
    let last = mac::on_screen_windows().into_iter().find(|w| w.pid == pid && w.is_normal());
    if let Some(w) = last {
        mac::activate_window(w.hwnd());
    }
}

pub fn set_pill_click_through(passthrough: bool) {
    host::set_click_through(passthrough);
}

/// Front-most window that would receive a click at a screen point.
pub fn window_at(p: (i32, i32)) -> Option<WindowInfo> {
    mac::on_screen_windows()
        .into_iter()
        .filter(|w| !host::lets_clicks_through(w.id as usize))
        .find(|w| w.rect.contains(p))
}

/// Session controls and permission state for the panel, or `null` when nothing would run them.
pub fn session_controls() -> Value {
    let Some(c) = CONTROLS.get() else {
        return Value::Null;
    };
    let notice = c.notice.lock().map(|n| n.clone()).unwrap_or_default();
    let p = mac::permissions();
    json!({
        "active": c.active.load(Ordering::Acquire),
        "mic_enabled": c.mic_enabled.load(Ordering::Relaxed),
        "mic_level": f32::from_bits(c.mic_level.load(Ordering::Relaxed)).clamp(0.0, 1.0),
        "draft": c.draft,
        "notice": { "kind": notice.kind, "text": notice.text },
        "permissions": {
            "screen_recording": p.screen_recording,
            "accessibility": p.accessibility,
            "microphone": match p.microphone {
                MicPermission::Granted => "granted",
                MicPermission::Denied => "denied",
                MicPermission::NotDetermined => "not_determined",
            },
        },
    })
}

fn set_notice(kind: &'static str, text: impl Into<String>) {
    if let Some(mut n) = CONTROLS.get().and_then(|c| c.notice.lock().ok()) {
        *n = Notice { kind, text: text.into() };
    }
}

/// Button titles carry Windows key hints such as "(Tab)", which the alert does not have.
fn button_title(label: &str) -> &str {
    label
        .trim_end_matches("(Tab)")
        .trim_end_matches("(Esc)")
        .trim_end()
}

fn alert_text(rev: &PendingReview) -> String {
    let mut text = rev.detail.clone();
    if !rev.command_preview.is_empty() {
        text.push_str("\n\n");
        text.push_str(&rev.command_preview);
    }
    if text.chars().count() > ALERT_TEXT_MAX {
        text = text.chars().take(ALERT_TEXT_MAX).collect::<String>() + "…";
    }
    text
}

/// Return presses the deny button, so typing while the alert appears can never approve anything.
fn decision_for(choice: AlertChoice, rev: &PendingReview) -> AuditDecision {
    match choice {
        AlertChoice::Default => AuditDecision::Denied,
        AlertChoice::Alternate if rev.alternative_label.is_some() => {
            AuditDecision::AlternativeAccepted
        }
        AlertChoice::Alternate => AuditDecision::ApprovedOnce,
        AlertChoice::Other => AuditDecision::ApprovedSession,
        AlertChoice::Dismissed => AuditDecision::Cancelled,
    }
}

fn alert_is_open(id: &str) -> bool {
    OPEN_ALERTS
        .lock()
        .map(|g| g.as_ref().is_some_and(|s| s.contains(id)))
        .unwrap_or(false)
}

fn dismiss_review_alert(id: &str) {
    if let Some(open) = OPEN_ALERTS.lock().ok().as_mut().and_then(|g| g.as_mut()) {
        open.remove(id);
    }
}

fn spawn_review_alert(rev: PendingReview, broker: Arc<ReviewBroker>) {
    if let Ok(mut g) = OPEN_ALERTS.lock() {
        g.get_or_insert_with(HashSet::new).insert(rev.id.clone());
    }
    let _ = std::thread::Builder::new()
        .name("opendive-review".to_string())
        .spawn(move || {
            let allow = rev.alternative_label.as_deref().unwrap_or(&rev.allow_label);
            // Only local-guard reviews have a category that can be trusted for the session.
            let trust = (rev.source == AuditSource::LocalGuard).then_some("本次会话信任");
            let choice = mac::show_alert(
                &format!("{} · {}", rev.risk_level.label_zh(), rev.title),
                &alert_text(&rev),
                button_title(&rev.deny_label),
                button_title(allow),
                trust,
                || !alert_is_open(&rev.id),
            );
            match choice {
                // Already false when the panel, the timer or the server decided first.
                Some(c) => {
                    broker.resolve(&rev.id, decision_for(c, &rev), "native_modal");
                }
                None => logx::warn("SAFETY", "System alert unavailable; decide in the Web panel"),
            }
            dismiss_review_alert(&rev.id);
        });
}

struct App {
    opts: UiOptions,
    shared: Arc<SharedAppState>,
    rt: tokio::runtime::Runtime,
    controls: &'static Controls,
    session: Option<SessionHandle>,
    ui_rx: Option<mpsc::UnboundedReceiver<UiEvent>>,
}

impl App {
    fn sound(&self, kind: ChimeKind) {
        let on = self.shared.store.lock().map(|s| s.settings().sound_effects).unwrap_or(false);
        play_chime(kind, on);
    }

    fn missing_permission(&self) -> Option<&'static str> {
        let p = mac::permissions();
        if !p.screen_recording {
            Some("缺少「屏幕录制」权限：请在 系统设置 › 隐私与安全性 › 屏幕录制 中允许启动 OpenDive 的应用（例如终端），然后重新启动 OpenDive。")
        } else if !p.accessibility {
            Some("缺少「辅助功能」权限：请在 系统设置 › 隐私与安全性 › 辅助功能 中允许启动 OpenDive 的应用（例如终端），否则无法控制键鼠。")
        } else {
            None
        }
    }

    fn start_session(&mut self, prompt: String) {
        self.stop_session();
        if let Some(why) = self.missing_permission() {
            logx::warn("UI", "Session not started: Screen Recording or Accessibility is missing");
            set_notice("error", why);
            mac::request_permissions();
            return;
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (steer_tx, steer_rx) = mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();

        let settings = self.shared.store.lock().unwrap().settings();
        play_chime(ChimeKind::Start, settings.sound_effects);
        overlay::overlay().configure(
            settings.show_annotations,
            settings.annotations_in_capture,
            settings.show_cua_cursor,
        );
        self.shared.reviews.clear_session_bypasses();

        let cfg = SessionConfig {
            prompt,
            model: self.opts.model.clone().unwrap_or(settings.model),
            reasoning: self.opts.reasoning.clone().unwrap_or(settings.reasoning),
            fps: self.opts.fps.unwrap_or(settings.fps).clamp(1, 30),
            width: self.opts.width,
            height: self.opts.height,
            window_title: self.opts.window_title.clone(),
            proof_file: None,
            save_frame: None,
            timeout_secs: None,
            enable_mic: !self.opts.force_no_mic && settings.enable_mic,
            proxy_override: settings.proxy_override,
            debug_mode: self.opts.debug_mode || settings.debug_mode,
            debug_dir: self.opts.debug_dir.clone().or(settings.debug_dir),
            backend_mode: self.opts.backend_mode.clone().unwrap_or(settings.backend_mode),
            lora_endpoint: self.opts.lora_endpoint.clone().or(settings.lora_endpoint),
            lora_api_key: self.opts.lora_api_key.clone().or(settings.lora_api_key),
            lora_max_steps: self.opts.lora_max_steps.unwrap_or(settings.lora_max_steps),
            lora_step_delay_ms: settings.lora_step_delay_ms,
            audio_file: None,
            interactive: true,
            rtc_backend: None,
        };

        self.session = Some(SessionHandle {
            stop_flag: stop_flag.clone(),
            steer_tx,
        });
        self.ui_rx = Some(ui_rx);
        self.controls.active.store(true, Ordering::Release);
        set_notice("info", "正在连接…");

        let shared = self.shared.clone();
        let mic_enabled = self.controls.mic_enabled.clone();
        let mic_level = self.controls.mic_level.clone();
        self.rt.spawn(async move {
            let _ = session::run_session(
                cfg,
                shared,
                stop_flag,
                mic_enabled,
                mic_level,
                steer_rx,
                ui_tx,
            )
            .await;
        });
    }

    fn stop_session(&mut self) {
        if let Some(sess) = self.session.take() {
            sess.stop();
            self.sound(ChimeKind::Stop);
        }
        self.shared.reviews.cancel_all("session_stopped");
        overlay::overlay().set_confirm_ring(None);
        self.ui_rx = None;
        self.session_ended();
    }

    fn session_ended(&mut self) {
        self.session = None;
        self.controls.active.store(false, Ordering::Release);
        self.controls.mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    /// Steers the running session, or starts one. An empty prompt starts in voice standby.
    fn submit(&mut self, text: &str) {
        let text = text.trim();
        match &self.session {
            Some(sess) if !text.is_empty() => {
                if !sess.steer(text.to_string()) {
                    set_notice("warn", "指令未送达：会话正在结束，请重试。");
                }
            }
            Some(_) => {}
            None => self.start_session(text.to_string()),
        }
    }

    fn handle_action(&mut self, act: &str) {
        match act {
            "clear_annotations" => overlay::overlay().clear_annotations(),
            "open_canvas" => {
                canvas::canvas_manager().open_or_update(None, Some("Skydive Canvas"), 620, 440, None);
            }
            "stop_session" => {
                if self.session.is_some() {
                    self.stop_session();
                    set_notice("info", "已停止会话");
                }
            }
            "toggle_mic" => {
                let next = !self.controls.mic_enabled.load(Ordering::Relaxed);
                self.controls.mic_enabled.store(next, Ordering::Relaxed);
                logx::info("UI", &format!("Microphone {}", if next { "ON" } else { "MUTED" }));
            }
            "request_permissions" => mac::request_permissions(),
            _ => {
                if let Some(text) = act.strip_prefix("submit:") {
                    self.submit(text);
                }
            }
        }
    }

    fn poll_events(&mut self) {
        for act in self.shared.drain_ui_actions() {
            self.handle_action(&act);
        }
        while let Some(ev) = self.ui_rx.as_mut().and_then(|rx| rx.try_recv().ok()) {
            self.on_event(ev);
        }
    }

    fn on_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Connecting(msg) => set_notice("info", msg),
            UiEvent::Live { status, .. } => set_notice("info", status),
            UiEvent::SafetyChecking(true) => set_notice("info", "正在进行安全检查…"),
            UiEvent::SafetyBlocked(reason) => {
                self.sound(ChimeKind::Alert);
                set_notice("warn", reason);
            }
            UiEvent::ActionUpdate(act) => {
                if !act.starts_with("move(") {
                    set_notice("info", act);
                }
            }
            UiEvent::AiMessage(msg) => set_notice("info", msg),
            UiEvent::TerminalNotice { message, received } => {
                set_notice("warn", message);
                received.store(true, Ordering::Release);
            }
            // The panel reads the task title and link metrics from the shared live status.
            UiEvent::TaskLabel(_) | UiEvent::SafetyChecking(false) | UiEvent::Stats { .. } => {}
            UiEvent::Finished(msg) => {
                self.session_ended();
                set_notice("info", msg);
            }
            UiEvent::Error(msg) => {
                logx::error("UI", &msg);
                self.session_ended();
                set_notice("error", msg);
            }
        }
    }

    /// Lets the session release held input and close its connection before the process exits.
    fn shut_down(mut self) {
        let alert_open = OPEN_ALERTS.lock().is_ok_and(|g| g.as_ref().is_some_and(|s| !s.is_empty()));
        self.shared.reviews.cancel_all("session_stopped");
        if let Some(sess) = self.session.take() {
            sess.stop();
            let since = Instant::now();
            while let Some(rx) = self.ui_rx.as_mut() {
                match rx.try_recv() {
                    Ok(_) => {}
                    Err(mpsc::error::TryRecvError::Disconnected) => break,
                    Err(_) if since.elapsed() > SHUTDOWN_LIMIT => {
                        logx::warn("UI", "Session did not stop in time");
                        break;
                    }
                    Err(_) => std::thread::sleep(POLL_INTERVAL),
                }
            }
        }
        if alert_open {
            // The alert belongs to another process and would outlive this one.
            std::thread::sleep(Duration::from_millis(300));
        }
        self.rt.shutdown_timeout(Duration::from_millis(500));
    }
}

/// Runs the panel and its session until Ctrl+C, SIGTERM or `--smoke-ui` ends it.
pub fn run_floating_ui(opts: UiOptions, shared: Arc<SharedAppState>) -> i32 {
    if opts.ui_screenshot.is_some()
        || opts.preview_error.is_some()
        || opts.preview_state.is_some()
        || opts.preview_theme.is_some()
    {
        eprintln!("--ui-screenshot and --preview-* need the floating pill, which macOS does not have");
        return 1;
    }
    let settings = shared.store.lock().unwrap().settings();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            logx::error("UI", &format!("Failed starting Tokio runtime: {}", e));
            return 1;
        }
    };
    let controls = CONTROLS.get_or_init(|| Controls {
        active: AtomicBool::new(false),
        mic_enabled: Arc::new(AtomicBool::new(!opts.force_no_mic && settings.enable_mic)),
        mic_level: Arc::new(AtomicU32::new(0.0f32.to_bits())),
        draft: opts.initial_prompt.clone(),
        notice: Mutex::new(Notice { kind: "info", text: "待命".to_string() }),
    });

    mac::catch_quit_signals();
    let port = opts.panel_port.unwrap_or(settings.panel_port);
    let url = match rt.block_on(web::start_panel_server(shared.clone(), port)) {
        Ok(url) => url,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    println!("PANEL_URL={}", url);

    let smoke_end = opts.smoke_ui_ms.map(|ms| Instant::now() + Duration::from_millis(ms.max(100)));
    if smoke_end.is_none() {
        let broker = shared.reviews.clone();
        shared.reviews.install_ui_hooks(
            Arc::new(move |rev| spawn_review_alert(rev, broker.clone())),
            Arc::new(|rev_id| dismiss_review_alert(rev_id)),
        );
        let p = mac::permissions();
        logx::info(
            "UI",
            &format!(
                "Permissions: screen_recording={} accessibility={} microphone={:?}",
                p.screen_recording, p.accessibility, p.microphone
            ),
        );
        mac::request_permissions();
        web::open_in_browser(&url);
        println!("Control OpenDive from the Web panel. Press Ctrl+C to quit.");
    }

    let mut app = App { opts, shared, rt, controls, session: None, ui_rx: None };
    while !mac::quit_requested() && smoke_end.is_none_or(|t| Instant::now() < t) {
        app.poll_events();
        std::thread::sleep(POLL_INTERVAL);
    }
    app.shut_down();
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::safety::build_preview_audit_review;

    #[test]
    fn return_key_never_approves() {
        let mut rev = build_preview_audit_review();
        assert!(!decision_for(AlertChoice::Default, &rev).is_allow());
        assert!(!decision_for(AlertChoice::Dismissed, &rev).is_allow());
        assert_eq!(decision_for(AlertChoice::Alternate, &rev), AuditDecision::ApprovedOnce);
        rev.alternative_label = Some("改为选中搜索词".to_string());
        assert_eq!(decision_for(AlertChoice::Alternate, &rev), AuditDecision::AlternativeAccepted);
    }

    #[test]
    fn button_titles_lose_windows_key_hints() {
        assert_eq!(button_title("放行一次 (Tab)"), "放行一次");
        assert_eq!(button_title("拦截取消 (Esc)"), "拦截取消");
        assert_eq!(button_title("Allow"), "Allow");
    }

    #[test]
    fn long_alert_text_is_cut_on_a_character_boundary() {
        let mut rev = build_preview_audit_review();
        rev.detail = "删".repeat(ALERT_TEXT_MAX + 50);
        assert_eq!(alert_text(&rev).chars().count(), ALERT_TEXT_MAX + 1);
    }

    #[test]
    fn agent_cannot_target_the_safety_alert() {
        let mut w = WindowInfo {
            id: 1,
            pid: u32::MAX,
            layer: 0,
            on_screen: true,
            rect: Default::default(),
            owner: ALERT_OWNER.to_string(),
            title: String::new(),
        };
        assert!(is_own_window(&w));
        w.owner = "Finder".to_string();
        assert!(!is_own_window(&w));
        // A localized owner name must still be recognized. The process starts on demand.
        if let Some(pid) = alert_process() {
            w.pid = pid;
            assert!(is_own_window(&w));
        }
    }

    fn alert_process() -> Option<u32> {
        let out = std::process::Command::new("/usr/bin/pgrep").args(["-x", ALERT_OWNER]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).lines().next()?.parse().ok()
    }
}
