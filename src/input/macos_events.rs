//! CoreGraphics event injection. Keys stay Windows virtual-key ids everywhere above this file
//! (see `keymap::map_vk`) and are translated to `CGKeyCode`s only when an event is created.

#![allow(non_upper_case_globals)]

use crate::platform::macos::{self as mac, CFTypeRef, CGPoint, Cf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const kCGEventLeftMouseDown: u32 = 1;
const kCGEventLeftMouseUp: u32 = 2;
const kCGEventRightMouseDown: u32 = 3;
const kCGEventRightMouseUp: u32 = 4;
const kCGEventMouseMoved: u32 = 5;
const kCGEventLeftMouseDragged: u32 = 6;
const kCGEventRightMouseDragged: u32 = 7;
const kCGEventOtherMouseDown: u32 = 25;
const kCGEventOtherMouseUp: u32 = 26;
const kCGEventOtherMouseDragged: u32 = 27;

const kCGMouseEventClickState: u32 = 1;
const kCGMouseEventDeltaX: u32 = 4;
const kCGMouseEventDeltaY: u32 = 5;
const kCGHIDEventTap: u32 = 0;
const kCGEventSourceStatePrivate: i32 = -1;
const kCGScrollEventUnitPixel: u32 = 0;

const MASK_SHIFT: u64 = 0x0002_0000;
const MASK_CONTROL: u64 = 0x0004_0000;
const MASK_ALTERNATE: u64 = 0x0008_0000;
const MASK_COMMAND: u64 = 0x0010_0000;
const MASK_MODIFIERS: u64 = MASK_SHIFT | MASK_CONTROL | MASK_ALTERNATE | MASK_COMMAND | 0x207F;

/// Default `NSEvent.doubleClickInterval`.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const VK_DELETE: u16 = 0x2E;
const KEYCODE_BACKSPACE: u16 = 51;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGEventSourceCreate(state: i32) -> CFTypeRef;
    fn CGEventCreateMouseEvent(source: CFTypeRef, kind: u32, at: CGPoint, button: u32) -> CFTypeRef;
    fn CGEventCreateKeyboardEvent(source: CFTypeRef, key: u16, down: bool) -> CFTypeRef;
    fn CGEventCreateScrollWheelEvent2(
        source: CFTypeRef,
        units: u32,
        wheels: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CFTypeRef;
    fn CGEventKeyboardSetUnicodeString(event: CFTypeRef, len: usize, text: *const u16);
    fn CGEventSetIntegerValueField(event: CFTypeRef, field: u32, value: i64);
    fn CGEventGetFlags(event: CFTypeRef) -> u64;
    fn CGEventSetFlags(event: CFTypeRef, flags: u64);
    fn CGEventSetLocation(event: CFTypeRef, at: CGPoint);
    fn CGEventPost(tap: u32, event: CFTypeRef);
}

#[derive(Clone, Copy)]
struct Click {
    button: u32,
    at: (i32, i32),
    when: Instant,
    count: i64,
}

struct State {
    modifiers: Vec<u16>,
    button: Option<u32>,
    click: Option<Click>,
}

static STATE: Mutex<State> = Mutex::new(State { modifiers: Vec::new(), button: None, click: None });

/// macOS drops posted events silently when Accessibility is missing, so check before claiming success.
pub fn can_post() -> bool {
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, ok)) = *cache {
        if at.elapsed() < Duration::from_secs(1) {
            return ok;
        }
    }
    let ok = unsafe { CGPreflightPostEventAccess() };
    *cache = Some((Instant::now(), ok));
    ok
}

/// Private source, so the user's physically held modifiers never leak into injected events.
fn source() -> Option<Cf> {
    Cf::own(unsafe { CGEventSourceCreate(kCGEventSourceStatePrivate) })
}

fn post(event: &Cf) -> bool {
    if !can_post() {
        return false;
    }
    unsafe { CGEventPost(kCGHIDEventTap, event.as_ptr()) };
    true
}

fn button_id(button: &str) -> u32 {
    match button {
        "right" => 1,
        "middle" => 2,
        _ => 0,
    }
}

fn modifier_flags(held: &[u16]) -> u64 {
    held.iter().fold(0, |flags, vk| {
        flags
            | match vk {
                0x10 | 0xA0 => MASK_SHIFT | 0x02,
                0xA1 => MASK_SHIFT | 0x04,
                0x11 | 0xA2 => MASK_CONTROL | 0x01,
                0xA3 => MASK_CONTROL | 0x2000,
                0x12 | 0xA4 => MASK_ALTERNATE | 0x20,
                0xA5 => MASK_ALTERNATE | 0x40,
                0x5B => MASK_COMMAND | 0x08,
                0x5C => MASK_COMMAND | 0x10,
                _ => 0,
            }
    })
}

/// Replaces the modifier bits and keeps the rest (arrows carry NumericPad/Fn, for example).
fn set_modifiers(event: &Cf, held: &[u16]) {
    unsafe {
        let other = CGEventGetFlags(event.as_ptr()) & !MASK_MODIFIERS;
        CGEventSetFlags(event.as_ptr(), other | modifier_flags(held));
    }
}

fn mouse_event(kind: u32, at: (i32, i32), button: u32, st: &State) -> Option<Cf> {
    let src = source()?;
    let ev = Cf::own(unsafe {
        CGEventCreateMouseEvent(src.as_ptr(), kind, mac::to_points(at), button)
    })?;
    set_modifiers(&ev, &st.modifiers);
    Some(ev)
}

/// Pointer motion from `from` to `at`: a drag while a button is held, a plain move otherwise.
fn motion_event(from: (i32, i32), at: (i32, i32), st: &State) -> Option<Cf> {
    let (kind, button) = match st.button {
        None => (kCGEventMouseMoved, 0),
        Some(0) => (kCGEventLeftMouseDragged, 0),
        Some(1) => (kCGEventRightMouseDragged, 1),
        Some(b) => (kCGEventOtherMouseDragged, b),
    };
    let ev = mouse_event(kind, at, button, st)?;
    // Games and canvases read the deltas, which are zero unless set. Rounding the positions
    // instead of their difference keeps the deltas of a path adding up to its length.
    let (a, b) = (mac::to_points(from), mac::to_points(at));
    unsafe {
        CGEventSetIntegerValueField(ev.as_ptr(), kCGMouseEventDeltaX, (b.x.round() - a.x.round()) as i64);
        CGEventSetIntegerValueField(ev.as_ptr(), kCGMouseEventDeltaY, (b.y.round() - a.y.round()) as i64);
    }
    Some(ev)
}

/// Moves the pointer. With `settle` it also waits for the cursor to arrive.
pub fn move_to(from: (i32, i32), at: (i32, i32), settle: bool) -> bool {
    {
        let Ok(st) = STATE.lock() else { return false };
        let Some(ev) = motion_event(from, at, &st) else { return false };
        if !post(&ev) {
            return false;
        }
    }
    let deadline = Instant::now() + Duration::from_millis(40);
    while settle && Instant::now() < deadline {
        if mac::cursor_pos().is_some_and(|p| (p.0 - at.0).abs() <= 2 && (p.1 - at.1).abs() <= 2) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    // Posted but not observed: the caller compares the real position and reports the mismatch.
    true
}

/// Consecutive presses only count as a double-click if the event says so.
fn next_click(prev: Option<Click>, button: u32, at: (i32, i32), when: Instant) -> Click {
    let count = match prev {
        Some(p)
            if p.button == button
                && when.saturating_duration_since(p.when) <= DOUBLE_CLICK
                && (p.at.0 - at.0).abs() <= 8
                && (p.at.1 - at.1).abs() <= 8 =>
        {
            p.count + 1
        }
        _ => 1,
    };
    Click { button, at, when, count }
}

pub fn mouse_button(button: &str, down: bool, at: (i32, i32)) -> bool {
    let id = button_id(button);
    let kind = match (id, down) {
        (0, true) => kCGEventLeftMouseDown,
        (0, false) => kCGEventLeftMouseUp,
        (1, true) => kCGEventRightMouseDown,
        (1, false) => kCGEventRightMouseUp,
        (_, true) => kCGEventOtherMouseDown,
        (_, false) => kCGEventOtherMouseUp,
    };
    let Ok(mut st) = STATE.lock() else { return false };
    let Some(ev) = mouse_event(kind, at, id, &st) else { return false };
    let click = if down {
        next_click(st.click, id, at, Instant::now())
    } else {
        st.click.unwrap_or(Click { button: id, at, when: Instant::now(), count: 1 })
    };
    unsafe { CGEventSetIntegerValueField(ev.as_ptr(), kCGMouseEventClickState, click.count) };
    if !post(&ev) {
        return false;
    }
    st.button = down.then_some(id);
    st.click = Some(click);
    true
}

/// `delta` uses Windows wheel units: 120 per notch, positive is up or right.
fn scroll_wheels(delta: i32, horizontal: bool) -> (i32, i32) {
    // One notch is 100 px in browsers on Windows. A positive second wheel scrolls left here.
    let px = (delta as f64 * 100.0 / 120.0).round() as i32;
    if horizontal {
        (0, -px)
    } else {
        (px, 0)
    }
}

pub fn scroll(delta: i32, horizontal: bool, at: (i32, i32)) -> bool {
    let (vertical, side) = scroll_wheels(delta, horizontal);
    let Ok(st) = STATE.lock() else { return false };
    let Some(src) = source() else { return false };
    let ev = Cf::own(unsafe {
        CGEventCreateScrollWheelEvent2(src.as_ptr(), kCGScrollEventUnitPixel, 2, vertical, side, 0)
    });
    let Some(ev) = ev else { return false };
    set_modifiers(&ev, &st.modifiers);
    unsafe { CGEventSetLocation(ev.as_ptr(), mac::to_points(at)) };
    post(&ev)
}

/// US ANSI key positions for the ids produced by `keymap::map_vk`.
pub fn key_code(vk: u16) -> Option<u16> {
    const LETTERS: [u16; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6,
    ];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const FUNCTION: [u16; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    Some(match vk {
        0x41..=0x5A => LETTERS[(vk - 0x41) as usize],
        0x30..=0x39 => DIGITS[(vk - 0x30) as usize],
        0x70..=0x83 => FUNCTION[(vk - 0x70) as usize],
        0x0D => 36,
        0x09 => 48,
        0x1B => 53,
        0x08 => KEYCODE_BACKSPACE,
        VK_DELETE => 117,
        0x2D => 114, // Insert sits where Help is
        0x20 => 49,
        0x25 => 123,
        0x26 => 126,
        0x27 => 124,
        0x28 => 125,
        0x24 => 115,
        0x23 => 119,
        0x21 => 116,
        0x22 => 121,
        0x11 | 0xA2 => 59,
        0xA3 => 62,
        0x12 | 0xA4 => 58,
        0xA5 => 61,
        0x10 | 0xA0 => 56,
        0xA1 => 60,
        0x5B => 55,
        0x5C => 54,
        0x5D => 110,
        0x14 => 57,
        0x2C => 105, // PrintScreen sits where F13 is
        0xBB => 24,
        0xBD => 27,
        0xDB => 33,
        0xDD => 30,
        0xDE => 39,
        0xBA => 41,
        0xDC => 42,
        0xBC => 43,
        0xBF => 44,
        0xBE => 47,
        0xC0 => 50,
        _ => return None,
    })
}

fn key_event(vk: u16, down: bool, held: &[u16]) -> Option<Cf> {
    // "Cmd+Delete" always means the main delete key on a Mac keyboard.
    let command = modifier_flags(held) & MASK_COMMAND != 0;
    let code = if vk == VK_DELETE && command { KEYCODE_BACKSPACE } else { key_code(vk)? };
    let src = source()?;
    let ev = Cf::own(unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), code, down) })?;
    set_modifiers(&ev, held);
    Some(ev)
}

pub fn key(vk: u16, down: bool) -> bool {
    let Ok(mut st) = STATE.lock() else { return false };
    let mut held = st.modifiers.clone();
    held.retain(|m| *m != vk);
    if down && modifier_flags(&[vk]) != 0 {
        held.push(vk);
    }
    let Some(ev) = key_event(vk, down, &held) else { return false };
    if !post(&ev) {
        return false;
    }
    st.modifiers = held;
    true
}

/// Types one character independent of the keyboard layout.
pub fn unicode(ch: char) -> bool {
    let mut buf = [0u16; 2];
    let text = ch.encode_utf16(&mut buf);
    let pair = [true, false].map(|down| {
        let src = source()?;
        let ev = Cf::own(unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 0, down) })?;
        unsafe {
            CGEventSetFlags(ev.as_ptr(), 0);
            CGEventKeyboardSetUnicodeString(ev.as_ptr(), text.len(), text.as_ptr());
        }
        Some(ev)
    });
    let [Some(down), Some(up)] = pair else { return false };
    post(&down) && post(&up)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::keymap::map_vk;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventGetIntegerValueField(event: CFTypeRef, field: u32) -> i64;
        fn CGEventGetType(event: CFTypeRef) -> u32;
    }
    const kCGKeyboardEventKeycode: u32 = 9;

    #[test]
    fn named_keys_reach_mac_key_codes() {
        for (name, code) in [
            ("enter", 36), ("a", 0), ("z", 6), ("0", 29), ("9", 25), ("f1", 122), ("f12", 111),
            ("cmd", 55), ("option", 58), ("right_ctrl", 62), ("/", 44), ("`", 50), ("up", 126),
        ] {
            assert_eq!(map_vk(name).and_then(key_code), Some(code), "{name}");
        }
        assert_eq!(key_code(map_vk("f24").unwrap()), None);
    }

    #[test]
    fn events_carry_only_our_modifiers() {
        let cmd = map_vk("cmd").unwrap();
        let ev = key_event(map_vk("c").unwrap(), true, &[cmd]).unwrap();
        unsafe {
            assert_eq!(CGEventGetIntegerValueField(ev.as_ptr(), kCGKeyboardEventKeycode), 8);
            assert_eq!(CGEventGetFlags(ev.as_ptr()) & MASK_MODIFIERS, MASK_COMMAND | 0x08);
        }
        let plain = key_event(map_vk("c").unwrap(), true, &[]).unwrap();
        assert_eq!(unsafe { CGEventGetFlags(plain.as_ptr()) } & MASK_MODIFIERS, 0);
        let modifier = key_event(cmd, true, &[cmd]).unwrap();
        assert_eq!(unsafe { CGEventGetType(modifier.as_ptr()) }, 12); // kCGEventFlagsChanged
    }

    #[test]
    fn command_delete_is_the_main_delete_key() {
        let del = map_vk("delete").unwrap();
        let code = |held: &[u16]| {
            let ev = key_event(del, true, held).unwrap();
            unsafe { CGEventGetIntegerValueField(ev.as_ptr(), kCGKeyboardEventKeycode) }
        };
        assert_eq!(code(&[]), 117);
        assert_eq!(code(&[map_vk("cmd").unwrap()]), 51);
    }

    #[test]
    fn double_click_needs_same_button_place_and_time() {
        let t = Instant::now();
        let first = next_click(None, 0, (100, 100), t);
        assert_eq!(first.count, 1);
        let soon = t + Duration::from_millis(80);
        assert_eq!(next_click(Some(first), 0, (101, 100), soon).count, 2);
        assert_eq!(next_click(Some(first), 1, (100, 100), soon).count, 1);
        assert_eq!(next_click(Some(first), 0, (160, 100), soon).count, 1);
        assert_eq!(next_click(Some(first), 0, (100, 100), t + Duration::from_secs(1)).count, 1);
    }

    #[test]
    fn drag_deltas_add_up_to_the_path() {
        let st = State { modifiers: Vec::new(), button: Some(0), click: None };
        let (mut from, mut sum) = ((101, 57), 0);
        for x in (104..=201).step_by(3) {
            let ev = motion_event(from, (x, 57), &st).unwrap();
            unsafe {
                assert_eq!(CGEventGetType(ev.as_ptr()), kCGEventLeftMouseDragged);
                sum += CGEventGetIntegerValueField(ev.as_ptr(), kCGMouseEventDeltaX);
                assert_eq!(CGEventGetIntegerValueField(ev.as_ptr(), kCGMouseEventDeltaY), 0);
            }
            from = (x, 57);
        }
        let points = |x| mac::to_points((x, 57)).x.round() as i64;
        assert_eq!(sum, points(from.0) - points(101));
    }

    #[test]
    fn wheel_direction_matches_windows() {
        assert_eq!(scroll_wheels(120, false), (100, 0));
        assert_eq!(scroll_wheels(-240, false), (-200, 0));
        assert_eq!(scroll_wheels(120, true), (0, -100));
    }
}
