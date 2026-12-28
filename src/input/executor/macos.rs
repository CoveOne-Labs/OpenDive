//! macOS desktop queries and window operations behind the command executor.
use super::{caption_matches, is_active_window_alias, PointerFault};
use crate::input::application_open::{self, App};
use crate::input::pointer_guard::WindowStamp;
use crate::platform::macos::{self as mac, WindowInfo, WindowState, HWND};
use crate::ui;
use serde_json::{json, Value};
use std::time::Duration;

/// Smaller windows are status items and invisible helpers, not something to act on.
const MIN_WINDOW_SIDE: i32 = 40;

fn clean_title(s: &str) -> String {
    s.replace('\u{200b}', "").trim().chars().take(96).collect()
}

pub(super) fn window_title_raw(h: HWND) -> String {
    mac::window_info(h).map(|w| clean_title(&mac::window_title(&w))).unwrap_or_default()
}

pub(in crate::input) fn window_title_norm(h: HWND) -> String {
    mac::window_info(h).map(|w| mac::window_title(&w).to_lowercase()).unwrap_or_default()
}

/// The closest macOS has to a window class: the bundle id.
pub(super) fn window_class_norm(h: HWND) -> String {
    mac::window_info(h)
        .and_then(|w| mac::app_identity(w.pid))
        .map(|a| a.bundle_id.to_lowercase())
        .unwrap_or_default()
}

fn exe_name(pid: u32) -> String {
    mac::app_identity(pid)
        .and_then(|a| a.exe.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

pub(super) fn window_exe_norm(h: HWND) -> String {
    mac::window_info(h).map(|w| exe_name(w.pid)).unwrap_or_default()
}

pub(super) fn canonical_app_alias(exe: &str, bundle: &str, _title_lc: &str) -> String {
    let alias = match bundle {
        "com.google.chrome" => "chrome",
        "com.apple.safari" => "safari",
        "com.microsoft.edgemac" => "edge",
        "com.google.antigravity" => "antigravity",
        "com.openai.codex" => "codex",
        "com.tencent.xinwechat" => "wechat",
        "com.tencent.qq" => "qq",
        "com.apple.finder" => "finder",
        "com.apple.systempreferences" => "settings",
        "com.apple.terminal"
        | "com.googlecode.iterm2"
        | "dev.warp.warp-stable"
        | "com.mitchellh.ghostty"
        | "net.kovidgoyal.kitty"
        | "org.alacritty"
        | "com.github.wez.wezterm" => "terminal",
        _ if exe.is_empty() => "window",
        _ => exe,
    };
    alias.to_string()
}

fn usable(w: &WindowInfo) -> bool {
    w.is_normal()
        && w.rect.right - w.rect.left >= MIN_WINDOW_SIDE
        && w.rect.bottom - w.rect.top >= MIN_WINDOW_SIDE
        && !ui::is_own_window(w)
}

/// Captures the foreground window and visible applications in `[0..1000]` normalized coordinates.
/// Minimized windows are left out: the window server does not tell them apart from hidden helpers.
pub fn snapshot_desktop_context(
    screen_ox: i32,
    screen_oy: i32,
    screen_w: i32,
    screen_h: i32,
) -> Value {
    let norm = |p: i32, origin: i32, size: i32| -> i32 {
        (((p - origin) as f64 / size.max(1) as f64) * 1000.0).round().clamp(0.0, 1000.0) as i32
    };
    let x = |p| norm(p, screen_ox, screen_w);
    let y = |p| norm(p, screen_oy, screen_h);
    let cursor = mac::cursor_pos().unwrap_or_default();
    let cursor_norm = [x(cursor.0), y(cursor.1)];

    let describe = |w: &WindowInfo| {
        let identity = mac::app_identity(w.pid).unwrap_or_default();
        let exe = exe_name(w.pid);
        let app = canonical_app_alias(&exe, &identity.bundle_id.to_lowercase(), "");
        let r = w.rect;
        let rect = [x(r.left), y(r.top), x(r.right), y(r.bottom)];
        (app, exe, clean_title(&w.title), mac::window_state(w).name(), rect)
    };
    let windows: Vec<WindowInfo> =
        mac::on_screen_windows().into_iter().filter(usable).take(10).collect();
    let open_apps: Vec<Value> = windows
        .iter()
        .take(8)
        .map(|w| {
            let (app, _, title, state, rect) = describe(w);
            json!({ "app": app, "title": title, "state": state, "rect": rect })
        })
        .collect();

    let front = mac::front_pid();
    let fg = windows.iter().find(|w| Some(w.pid) == front).or(windows.first());
    let (app, exe, title, state, rect) = match fg {
        Some(w) => describe(w),
        None => ("desktop".into(), String::new(), String::new(), "normal", [0, 0, 1000, 1000]),
    };
    json!({
        "fg_app": app,
        "fg_exe": exe,
        "fg_title": title,
        "fg_state": state,
        "fg_rect": rect,
        "cursor_norm": cursor_norm,
        "open_apps": open_apps,
    })
}

fn is_app_window(app: App, w: &WindowInfo) -> bool {
    usable(w) && mac::app_identity(w.pid).is_some_and(|a| app.matches_bundle(&a.bundle_id))
}

pub(in crate::input) fn app_matches_stamp(app: App, s: &WindowStamp) -> bool {
    mac::window_info(s.hwnd()).is_some_and(|w| w.pid == s.pid && is_app_window(app, &w))
}

/// Several windows of one app are not ambiguous here: they share a process, and activating it
/// brings its front-most window forward. So at most that one is reported.
pub(super) fn known_app_windows(app: App) -> Result<Vec<WindowStamp>, PointerFault> {
    Ok(mac::on_screen_windows()
        .iter()
        .find(|w| is_app_window(app, w))
        .and_then(WindowStamp::from_info)
        .into_iter()
        .collect())
}

pub(super) fn request_window_op(h: HWND, op: &str) -> bool {
    match op {
        "focus" | "activate" => mac::activate_window(h),
        _ => mac::set_window_state(h, op),
    }
}

pub(super) fn find_window_by_target_or_active(
    raw_target: &str,
    pt_hint: Option<(i32, i32)>,
) -> Option<HWND> {
    let target = raw_target.trim().to_lowercase();
    if !is_active_window_alias(&target) {
        let app = App::from_alias(&target);
        return mac::on_screen_windows()
            .iter()
            .filter(|w| usable(w))
            .find(|w| match app {
                Some(app) => is_app_window(app, w),
                None => {
                    w.owner.to_lowercase().contains(&target)
                        || mac::window_title(w).to_lowercase().contains(&target)
                }
            })
            .map(WindowInfo::hwnd);
    }
    if let Some(w) = pt_hint.and_then(mac::window_at).filter(usable) {
        return Some(w.hwnd());
    }
    mac::foreground_window().filter(usable).map(|w| w.hwnd())
}

/// Idempotent window state controller (`maximize` / `minimize` / `restore`).
pub(super) fn apply_idempotent_window_state(
    op: &str,
    raw_target: &str,
    pt_hint: Option<(i32, i32)>,
) -> bool {
    let Some(h) = find_window_by_target_or_active(raw_target, pt_hint) else {
        return false;
    };
    mac::set_window_state(h, op) && (op == "minimize" || mac::activate_window(h))
}

pub(super) fn focus_or_launch_target(raw_target: &str) -> bool {
    if raw_target.trim().is_empty() {
        return false;
    }
    if let Some(h) = find_window_by_target_or_active(raw_target, None) {
        return mac::activate_window(h);
    }
    let opened = App::from_alias(raw_target).is_some_and(|app| {
        application_open::installed_path(app).is_ok_and(|p| application_open::spawn_exact(app, &p))
    });
    if opened {
        std::thread::sleep(Duration::from_millis(250));
    }
    opened
}

/// Tab chords use Cmd here, and Cmd+T/W/L are ordinary shortcuts in most apps, so they are never
/// redirected to a browser.
pub(super) fn ensure_browser_focused_for_tab_chord(_keys: &[String]) {}

pub(super) fn ensure_point_window_focused(sx: i32, sy: i32) {
    if let Some(w) = mac::window_at((sx, sy)).filter(usable) {
        mac::activate_window(w.hwnd());
    }
}

pub(crate) fn current_browser() -> Option<WindowStamp> {
    let w = mac::foreground_window()?;
    [App::Chrome, App::Edge, App::Safari]
        .iter()
        .any(|app| is_app_window(*app, &w))
        .then(|| WindowStamp::from_info(&w))?
}

/// Hit-tests the title bar buttons. The codes are the `WM_NCHITTEST` ones `caption_matches`
/// checks; the close button is never looked up.
pub(super) fn caption_hit(h: HWND, point: (i32, i32), op: &str) -> bool {
    let Some(w) = mac::window_info(h) else { return false };
    let Some(el) = mac::ax_window(&w) else { return false };
    let hit = [("AXMinimizeButton", 8), ("AXZoomButton", 9), ("AXFullScreenButton", 9)]
        .iter()
        .find(|(name, _)| {
            el.element(name).and_then(|b| b.frame()).is_some_and(|r| r.contains(point))
        })
        .map_or(0, |(_, code)| *code);
    caption_matches(op, hit, mac::window_state(&w) == WindowState::Maximized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_named_by_bundle() {
        assert_eq!(canonical_app_alias("google chrome", "com.google.chrome", ""), "chrome");
        assert_eq!(canonical_app_alias("iterm2", "com.googlecode.iterm2", ""), "terminal");
        assert_eq!(canonical_app_alias("figma", "com.figma.desktop", ""), "figma");
        assert_eq!(canonical_app_alias("", "", ""), "window");
    }

    #[test]
    fn snapshot_is_normalized() {
        let (w, h) = mac::primary_size();
        let v = snapshot_desktop_context(0, 0, w, h);
        assert!(v["fg_app"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(v["open_apps"].as_array().is_some_and(|a| a.len() <= 8));
        for n in v["fg_rect"].as_array().unwrap() {
            assert!((0..=1000).contains(&n.as_i64().unwrap()));
        }
    }
}
