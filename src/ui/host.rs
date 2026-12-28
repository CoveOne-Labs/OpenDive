//! Hooks for an application that draws its own pill around the engine, such as `desktop/`.
//! Without `attach_pill` nothing here has any effect.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Makes the pill ignore the mouse or accept it again. Returns once the change is in effect, or
/// `false` if it could not be made.
type SetClickThrough = Box<dyn Fn(bool) -> bool + Send + Sync>;

struct Pill {
    window: usize,
    set_click_through: SetClickThrough,
}

static PILL: OnceLock<Pill> = OnceLock::new();
static CLICK_THROUGH: AtomicBool = AtomicBool::new(false);

/// `window` is the `HWND` on Windows and the window number on macOS. Only the pill belongs here:
/// a window that approves actions must never let the agent's input through.
pub fn attach_pill(window: usize, set_click_through: SetClickThrough) {
    let _ = PILL.set(Pill { window, set_click_through });
}

pub(super) fn set_click_through(on: bool) {
    if let Some(p) = PILL.get() {
        let done = (p.set_click_through)(on);
        CLICK_THROUGH.store(on && done, Ordering::Release);
    }
}

/// True while input aimed at the pill reaches the window below it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn lets_clicks_through(window: usize) -> bool {
    CLICK_THROUGH.load(Ordering::Acquire) && PILL.get().is_some_and(|p| p.window == window)
}
