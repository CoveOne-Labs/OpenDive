//! Windows virtual-key mapping and low-level `SendInput` / child-window hit helpers.
//! Aligned with official `Skydive.exe` (`DesktopKeyboardWindows.swift` 101-entry `namedKeys` table
//! and UIPI-aware `SendInput` delivery count verification).

#[cfg(target_os = "windows")]
use crate::platform::win32;

#[cfg(target_os = "windows")]
/// Injects low-level Win32 input packets and returns `true` iff Windows accepted all packets
/// (returns `false` when Windows UIPI blocks injection into an elevated Administrator window).
pub fn send_inputs(items: &[win32::INPUT]) -> bool {
    if items.is_empty() {
        return true;
    }
    let sent = unsafe {
        win32::SendInput(
            items.len() as win32::UINT,
            items.as_ptr(),
            std::mem::size_of::<win32::INPUT>() as i32,
        )
    };
    sent == items.len() as win32::UINT
}

#[cfg(target_os = "windows")]
pub fn hit_child(root: win32::HWND, sx: i32, sy: i32) -> (win32::HWND, i32, i32) {
    struct Ctx {
        sx: i32,
        sy: i32,
        best_area: i64,
        best: Option<(win32::HWND, i32, i32)>,
    }
    unsafe extern "system" fn cb(ch: win32::HWND, lp: win32::LPARAM) -> win32::BOOL {
        let ctx = &mut *(lp as *mut Ctx);
        let mut r = win32::RECT::default();
        if win32::GetWindowRect(ch, &mut r) != 0
            && ctx.sx >= r.left
            && ctx.sx < r.right
            && ctx.sy >= r.top
            && ctx.sy < r.bottom
        {
            let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
            if area < ctx.best_area {
                ctx.best_area = area;
                ctx.best = Some((ch, ctx.sx - r.left, ctx.sy - r.top));
            }
        }
        1
    }
    let mut ctx = Ctx {
        sx,
        sy,
        best_area: i64::MAX,
        best: None,
    };
    unsafe {
        win32::EnumChildWindows(root, Some(cb), (&mut ctx as *mut Ctx) as win32::LPARAM);
    }
    ctx.best.unwrap_or((root, sx, sy))
}

#[cfg(target_os = "windows")]
pub fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0xA3 | 0xA5
    )
}

pub fn map_vk(key: &str) -> Option<u16> {
    let k = key.trim().to_ascii_lowercase();
    if k.is_empty() {
        return None;
    }
    let named = match k.as_str() {
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "escape" | "esc" => Some(0x1B),
        "backspace" | "bksp" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "space" | "spacebar" => Some(0x20),
        "left" | "arrowleft" => Some(0x25),
        "up" | "arrowup" => Some(0x26),
        "right" | "arrowright" => Some(0x27),
        "down" | "arrowdown" => Some(0x28),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "ctrl" | "control" => Some(0x11),
        "left_ctrl" | "left_control" | "lctrl" => Some(0xA2),
        "right_ctrl" | "right_control" | "rctrl" => Some(0xA3),
        "alt" | "option" => Some(0x12),
        "left_alt" | "lalt" => Some(0xA4),
        "right_alt" | "ralt" => Some(0xA5),
        "shift" => Some(0x10),
        "left_shift" | "lshift" => Some(0xA0),
        "right_shift" | "rshift" => Some(0xA1),
        "win" | "windows" | "super" | "meta" | "cmd" | "command" | "left_win" | "lwin" => {
            Some(0x5B)
        }
        "right_win" | "rwin" => Some(0x5C),
        "menu" | "apps" | "contextmenu" => Some(0x5D),
        "capslock" => Some(0x14),
        "printscreen" | "prtsc" => Some(0x2C),
        // Official Skydive OEM punctuation names & aliases (`0xb941a8`, `0xb96ec8`)
        "equal" | "equals" | "=" | "+" | "plus" => Some(0xBB),
        "minus" | "hyphen" | "-" => Some(0xBD),
        "left_bracket" | "lbracket" | "[" => Some(0xDB),
        "right_bracket" | "rbracket" | "]" => Some(0xDD),
        "apostrophe" | "quote" | "'" => Some(0xDE),
        "semicolon" | ";" => Some(0xBA),
        "backslash" | "\\" => Some(0xDC),
        "comma" | "," => Some(0xBC),
        "slash" | "/" => Some(0xBF),
        "period" | "dot" | "." => Some(0xBE),
        "grave" | "backtick" | "`" => Some(0xC0),
        _ => None,
    };
    if named.is_some() {
        return named;
    }

    // Function keys `f1`..`f24` (`0x70`..`0x87`, matching official Skydive loop at `0x6a604b`)
    if let Some(rest) = k.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }

    let mut chars = k.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    // Layout/IME-invariant ASCII alphanumerics (`0x6a61c0` in official Skydive.exe)
    if ch.is_ascii_alphabetic() {
        return Some(ch.to_ascii_uppercase() as u16);
    }
    if ch.is_ascii_digit() {
        return Some(ch as u16);
    }
    // Other single characters are typed as text on macOS, so they need no key id.
    #[cfg(target_os = "macos")]
    return None;
    #[cfg(target_os = "windows")]
    {
        let scan = unsafe { win32::VkKeyScanW(ch as u16) };
        if scan == -1 {
            None
        } else {
            Some((scan & 0xFF) as u16)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vk_mapping() {
        assert_eq!(map_vk("enter"), Some(0x0D));
        assert_eq!(map_vk("Ctrl"), Some(0x11));
        assert_eq!(map_vk("right_ctrl"), Some(0xA3));
        assert_eq!(map_vk("escape"), Some(0x1B));
        assert_eq!(map_vk("f5"), Some(0x74));
        assert_eq!(map_vk("f24"), Some(0x87));
        assert_eq!(map_vk("minus"), Some(0xBD));
        assert_eq!(map_vk("w"), Some(b'W' as u16));
    }
}
