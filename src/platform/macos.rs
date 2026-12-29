//! Minimal macOS FFI bindings (CoreFoundation, CoreGraphics, Accessibility) plus the display,
//! permission, clipboard, process and window queries built on them.
//!
//! Callers work in physical pixels of the main display with a top-left origin. CoreGraphics and
//! Accessibility use points, so the conversion happens here and nowhere else.

#![allow(
    non_snake_case,
    non_camel_case_types,
    non_upper_case_globals,
    dead_code,
    clippy::upper_case_acronyms
)]

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Opaque window handle. On macOS the value is the `CGWindowID`, not a pointer.
pub type HWND = *mut c_void;
pub type CFTypeRef = *const c_void;
pub type CFIndex = isize;
pub type Id = *mut c_void;
pub type Sel = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RECT {
    pub fn contains(&self, p: (i32, i32)) -> bool {
        p.0 >= self.left && p.0 < self.right && p.1 >= self.top && p.1 < self.bottom
    }
    /// Equality within `tol` pixels, because point/pixel conversion rounds.
    pub fn near(&self, b: &RECT, tol: i32) -> bool {
        (self.left - b.left).abs() <= tol
            && (self.top - b.top).abs() <= tol
            && (self.right - b.right).abs() <= tol
            && (self.bottom - b.bottom).abs() <= tol
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
const kCFNumberSInt64Type: CFIndex = 4;
const kCFNumberFloat64Type: CFIndex = 6;

pub const kCGWindowListOptionAll: u32 = 0;
pub const kCGWindowListOptionOnScreenOnly: u32 = 1;
pub const kCGWindowListOptionIncludingWindow: u32 = 1 << 3;

const kAXValueCGPointType: u32 = 1;
const kAXValueCGSizeType: u32 = 2;

const DOCK_LAYER: i64 = 20;
const NORMAL_LAYER: i64 = 0;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    pub fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: u8,
    ) -> CFTypeRef;
    fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(len: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, len: CFIndex, encoding: u32) -> u8;
    fn CFNumberGetValue(n: CFTypeRef, kind: CFIndex, out: *mut c_void) -> u8;
    fn CFNumberCreate(alloc: CFTypeRef, kind: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    fn CFArrayGetCount(a: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: CFIndex) -> CFTypeRef;
    fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFURLCreateFromFileSystemRepresentation(
        alloc: CFTypeRef,
        path: *const u8,
        len: CFIndex,
        is_dir: u8,
    ) -> CFTypeRef;
    fn CFURLGetFileSystemRepresentation(url: CFTypeRef, resolve: u8, buf: *mut u8, len: CFIndex)
        -> u8;
    fn CFBundleCreate(alloc: CFTypeRef, url: CFTypeRef) -> CFTypeRef;
    fn CFBundleGetIdentifier(bundle: CFTypeRef) -> CFTypeRef;
    fn CFPreferencesCopyAppValue(key: CFTypeRef, app: CFTypeRef) -> CFTypeRef;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;
    static kCFPreferencesAnyApplication: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub fn CGMainDisplayID() -> u32;
    pub fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> CFTypeRef;
    fn CGDisplayModeGetWidth(mode: CFTypeRef) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: CFTypeRef) -> usize;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGWindowListCopyWindowInfo(option: u32, window: u32) -> CFTypeRef;
    fn CGRectMakeWithDictionaryRepresentation(d: CFTypeRef, out: *mut CGRect) -> bool;
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;
    fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    static kCGWindowNumber: CFTypeRef;
    static kCGWindowOwnerPID: CFTypeRef;
    static kCGWindowOwnerName: CFTypeRef;
    static kCGWindowName: CFTypeRef;
    static kCGWindowLayer: CFTypeRef;
    static kCGWindowAlpha: CFTypeRef;
    static kCGWindowBounds: CFTypeRef;
    static kCGWindowIsOnscreen: CFTypeRef;

    fn GetFrontProcess(psn: *mut ProcessSerialNumber) -> i32;
    fn GetProcessPID(psn: *const ProcessSerialNumber, pid: *mut i32) -> i32;

    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(el: CFTypeRef, name: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(el: CFTypeRef, name: CFTypeRef, value: CFTypeRef) -> i32;
    fn AXUIElementIsAttributeSettable(el: CFTypeRef, name: CFTypeRef, out: *mut u8) -> i32;
    fn AXUIElementPerformAction(el: CFTypeRef, action: CFTypeRef) -> i32;
    fn AXUIElementCopyElementAtPosition(
        app: CFTypeRef,
        x: f32,
        y: f32,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(el: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(el: CFTypeRef, seconds: f32) -> i32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn LSCopyApplicationURLsForBundleIdentifier(id: CFTypeRef, err: *mut CFTypeRef) -> CFTypeRef;
}

// Linked for the classes looked up by name below.
#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    static _NSConcreteGlobalBlock: c_void;
}

extern "C" {
    fn proc_pidpath(pid: i32, buf: *mut c_void, size: u32) -> i32;
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_len: *mut usize,
        new: *mut c_void,
        new_len: usize,
    ) -> i32;
    fn sysctl(
        name: *mut i32,
        namelen: u32,
        old: *mut c_void,
        oldlen: *mut usize,
        new: *mut c_void,
        newlen: usize,
    ) -> i32;
}

// ---------------------------------------------------------------------------
// CoreFoundation
// ---------------------------------------------------------------------------

/// Owned CoreFoundation reference, released on drop.
pub struct Cf(CFTypeRef);

impl Cf {
    /// Takes over a reference returned by a `Create`/`Copy` function.
    pub fn own(p: CFTypeRef) -> Option<Self> {
        // Lazily: dropping a wrapper around null would trap in CFRelease.
        (!p.is_null()).then(|| Self(p))
    }
    /// Adds a reference to a value returned by a `Get` function.
    pub fn retain(p: CFTypeRef) -> Option<Self> {
        if p.is_null() {
            return None;
        }
        Some(Self(unsafe { CFRetain(p) }))
    }
    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Clone for Cf {
    fn clone(&self) -> Self {
        Self(unsafe { CFRetain(self.0) })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl PartialEq for Cf {
    fn eq(&self, b: &Self) -> bool {
        unsafe { CFEqual(self.0, b.0) != 0 }
    }
}

pub fn cfstr(s: &str) -> Cf {
    let p = unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            kCFStringEncodingUTF8,
            0,
        )
    };
    assert!(!p.is_null(), "CFString allocation failed");
    Cf(p)
}

pub fn cf_to_string(p: CFTypeRef) -> Option<String> {
    unsafe {
        if p.is_null() || CFGetTypeID(p) != CFStringGetTypeID() {
            return None;
        }
        let cap = CFStringGetMaximumSizeForEncoding(CFStringGetLength(p), kCFStringEncodingUTF8) + 1;
        let mut buf = vec![0u8; cap.max(1) as usize];
        if CFStringGetCString(p, buf.as_mut_ptr().cast(), cap, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        Some(CStr::from_ptr(buf.as_ptr().cast()).to_string_lossy().into_owned())
    }
}

pub fn cf_to_i64(p: CFTypeRef) -> Option<i64> {
    unsafe {
        if p.is_null() || CFGetTypeID(p) != CFNumberGetTypeID() {
            return None;
        }
        let mut v = 0i64;
        (CFNumberGetValue(p, kCFNumberSInt64Type, (&mut v as *mut i64).cast()) != 0).then_some(v)
    }
}

pub fn cf_to_f64(p: CFTypeRef) -> Option<f64> {
    unsafe {
        if p.is_null() || CFGetTypeID(p) != CFNumberGetTypeID() {
            return None;
        }
        let mut v = 0f64;
        (CFNumberGetValue(p, kCFNumberFloat64Type, (&mut v as *mut f64).cast()) != 0).then_some(v)
    }
}

pub fn cf_to_bool(p: CFTypeRef) -> Option<bool> {
    unsafe {
        if p.is_null() || CFGetTypeID(p) != CFBooleanGetTypeID() {
            return None;
        }
        Some(CFBooleanGetValue(p) != 0)
    }
}

pub fn cf_i64(v: i64) -> Cf {
    let p = unsafe {
        CFNumberCreate(std::ptr::null(), kCFNumberSInt64Type, (&v as *const i64).cast())
    };
    assert!(!p.is_null(), "CFNumber allocation failed");
    Cf(p)
}

pub fn cf_f64(v: f64) -> Cf {
    let p = unsafe {
        CFNumberCreate(std::ptr::null(), kCFNumberFloat64Type, (&v as *const f64).cast())
    };
    assert!(!p.is_null(), "CFNumber allocation failed");
    Cf(p)
}

pub fn cf_dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> Cf {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    let p = unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as CFIndex,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    };
    assert!(!p.is_null(), "CFDictionary allocation failed");
    Cf(p)
}

fn cf_items(array: &Cf) -> Vec<CFTypeRef> {
    unsafe {
        if CFGetTypeID(array.0) != CFArrayGetTypeID() {
            return Vec::new();
        }
        (0..CFArrayGetCount(array.0))
            .map(|i| CFArrayGetValueAtIndex(array.0, i))
            .filter(|p| !p.is_null())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Objective-C (only the handful of messages with no C equivalent)
// ---------------------------------------------------------------------------

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}

macro_rules! msg {
    ($ret:ty, $obj:expr, $sel:literal $(, $ty:ty : $arg:expr)*) => {{
        let f: unsafe extern "C" fn(Id, Sel $(, $ty)*) -> $ret =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        f($obj, sel_registerName($sel.as_ptr()) $(, $arg)*)
    }};
}

// ---------------------------------------------------------------------------
// Displays and coordinates
// ---------------------------------------------------------------------------

/// Backing scale of the main display (2.0 on Retina). Cached briefly: it is needed per event.
pub fn main_scale() -> f64 {
    static CACHE: Mutex<Option<(Instant, f64)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, scale)) = *cache {
        if at.elapsed() < Duration::from_millis(500) {
            return scale;
        }
    }
    let scale = unsafe {
        Cf::own(CGDisplayCopyDisplayMode(CGMainDisplayID()))
            .map(|mode| {
                let points = CGDisplayModeGetWidth(mode.0).max(1);
                CGDisplayModeGetPixelWidth(mode.0) as f64 / points as f64
            })
            .filter(|s| *s > 0.0)
            .unwrap_or(1.0)
    };
    *cache = Some((Instant::now(), scale));
    scale
}

/// Main display size in physical pixels. Its origin is always `(0, 0)`.
pub fn primary_size() -> (i32, i32) {
    let b = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    let s = main_scale();
    ((b.size.width * s).round() as i32, (b.size.height * s).round() as i32)
}

/// Windows-style DPI (96 = 100%) of the main display, as carried in frame metadata.
pub fn primary_dpi() -> u32 {
    (96.0 * main_scale()).round() as u32
}

pub fn to_points(p: (i32, i32)) -> CGPoint {
    let s = main_scale();
    CGPoint { x: p.0 as f64 / s, y: p.1 as f64 / s }
}

fn rect_to_pixels(r: CGRect) -> RECT {
    let s = main_scale();
    let px = |v: f64| (v * s).round() as i32;
    RECT {
        left: px(r.origin.x),
        top: px(r.origin.y),
        right: px(r.origin.x + r.size.width),
        bottom: px(r.origin.y + r.size.height),
    }
}

/// Main display area not covered by the menu bar or the Dock.
pub fn visible_frame() -> RECT {
    let (w, h) = primary_size();
    let full = RECT { left: 0, top: 0, right: w, bottom: h };
    unsafe {
        let _pool = AutoreleasePool::new();
        let screens = msg!(Id, objc_getClass(c"NSScreen".as_ptr()), c"screens");
        if screens.is_null() || msg!(usize, screens, c"count") == 0 {
            return full;
        }
        let first = msg!(Id, screens, c"objectAtIndex:", usize: 0);
        let v = msg!(CGRect, first, c"visibleFrame");
        let height = CGDisplayBounds(CGMainDisplayID()).size.height;
        // AppKit's origin is bottom-left.
        rect_to_pixels(CGRect {
            origin: CGPoint { x: v.origin.x, y: height - v.origin.y - v.size.height },
            size: v.size,
        })
    }
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    let ev = Cf::own(unsafe { CGEventCreate(std::ptr::null()) })?;
    let p = unsafe { CGEventGetLocation(ev.0) };
    let s = main_scale();
    Some(((p.x * s).round() as i32, (p.y * s).round() as i32))
}

/// Product version such as `26.1`.
pub fn os_version() -> String {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    let ok = unsafe {
        sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    let text = if ok == 0 { &buf[..len.min(buf.len())] } else { &[] };
    String::from_utf8_lossy(text).trim_end_matches('\0').to_string()
}

pub fn is_escape_pressed() -> bool {
    // Combined session state would also see our own injected Esc, exactly like GetAsyncKeyState.
    unsafe { CGEventSourceKeyState(0, 53) }
}

/// `AppleInterfaceStyle` only exists while dark mode is on.
pub fn system_prefers_dark_mode() -> bool {
    let key = cfstr("AppleInterfaceStyle");
    Cf::own(unsafe { CFPreferencesCopyAppValue(key.0, kCFPreferencesAnyApplication) })
        .and_then(|v| cf_to_string(v.0))
        .is_some_and(|s| s.eq_ignore_ascii_case("dark"))
}

pub fn copy_text_to_clipboard(text: &str) -> bool {
    // pbcopy decodes stdin with the locale's encoding, so pin it to UTF-8.
    let child = Command::new("/usr/bin/pbcopy")
        .env("LC_CTYPE", "UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && written
}

// ---------------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicPermission {
    NotDetermined,
    Denied,
    Granted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
    pub microphone: MicPermission,
}

pub fn screen_recording_granted() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn accessibility_granted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

pub fn microphone_permission() -> MicPermission {
    let media = cfstr("soun"); // AVMediaTypeAudio
    let status = unsafe {
        let _pool = AutoreleasePool::new();
        msg!(isize, objc_getClass(c"AVCaptureDevice".as_ptr()), c"authorizationStatusForMediaType:", CFTypeRef: media.0)
    };
    match status {
        0 => MicPermission::NotDetermined,
        3 => MicPermission::Granted,
        _ => MicPermission::Denied,
    }
}

pub fn permissions() -> Permissions {
    Permissions {
        screen_recording: screen_recording_granted(),
        accessibility: accessibility_granted(),
        microphone: microphone_permission(),
    }
}

/// Shows the system prompts for Screen Recording and Accessibility if not granted yet. The microphone
/// is optional, see [`request_microphone`].
pub fn request_permissions() {
    request_screen_recording();
    request_accessibility();
}

pub fn request_screen_recording() {
    if !screen_recording_granted() {
        unsafe { CGRequestScreenCaptureAccess() };
    }
}

pub fn request_accessibility() {
    if !accessibility_granted() {
        let key = cfstr("AXTrustedCheckOptionPrompt");
        unsafe {
            let options = cf_dict(&[(key.0, kCFBooleanTrue)]);
            AXIsProcessTrustedWithOptions(options.0);
        }
    }
}

#[repr(C)]
struct ObjCBlockDescriptor {
    reserved: usize,
    size: usize,
}

#[repr(C)]
struct ObjCGlobalBlock {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    /// ObjC `BOOL` is a `signed char` on x86_64, where values other than 0 and 1 are not a valid `bool`.
    invoke: extern "C" fn(*const ObjCGlobalBlock, i8),
    descriptor: *const ObjCBlockDescriptor,
}

// SAFETY: `ObjCGlobalBlock` points exclusively to immutable static memory (`_NSConcreteGlobalBlock`,
// function pointer, and static descriptor) and is never mutated.
unsafe impl Sync for ObjCGlobalBlock {}

extern "C" fn noop_microphone_completion(_block: *const ObjCGlobalBlock, _granted: i8) {}

const OBJC_BLOCK_IS_GLOBAL: i32 = 1 << 28;

static MIC_BLOCK_DESCRIPTOR: ObjCBlockDescriptor = ObjCBlockDescriptor {
    reserved: 0,
    size: std::mem::size_of::<ObjCGlobalBlock>(),
};

static MIC_REQUEST_BLOCK: ObjCGlobalBlock = ObjCGlobalBlock {
    isa: &raw const _NSConcreteGlobalBlock,
    flags: OBJC_BLOCK_IS_GLOBAL,
    reserved: 0,
    invoke: noop_microphone_completion,
    descriptor: &raw const MIC_BLOCK_DESCRIPTOR,
};

/// Triggers the macOS Microphone permission prompt if authorization has not been determined yet.
pub fn request_microphone() {
    if microphone_permission() != MicPermission::NotDetermined {
        return;
    }
    let media = cfstr("soun");
    // SAFETY: `AVCaptureDevice` is linked via `AVFoundation`, `media.0` is a valid CFString
    // matching `AVMediaTypeAudio`, and `MIC_REQUEST_BLOCK` is a valid static global ObjC block.
    unsafe {
        let _pool = AutoreleasePool::new();
        msg!(
            (),
            objc_getClass(c"AVCaptureDevice".as_ptr()),
            c"requestAccessForMediaType:completionHandler:",
            CFTypeRef: media.0,
            *const ObjCGlobalBlock: &raw const MIC_REQUEST_BLOCK
        );
    }
}

// ---------------------------------------------------------------------------
// Processes and applications
// ---------------------------------------------------------------------------

/// What a process is, resolved once per `(pid, start time)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppIdentity {
    pub exe: PathBuf,
    /// The `.app` directory whose `Contents/MacOS` holds the executable, if any.
    pub bundle: Option<PathBuf>,
    pub bundle_id: String,
}

/// Process start time in microseconds, or `None` if the process is gone.
pub fn process_start_time(pid: u32) -> Option<u64> {
    // CTL_KERN, KERN_PROC, KERN_PROC_PID. `kinfo_proc` starts with `p_starttime` (a timeval).
    let mut mib = [1i32, 14, 1, pid as i32];
    let mut buf = [0u64; 128];
    let mut len = std::mem::size_of_val(&buf);
    let ok = unsafe {
        sysctl(mib.as_mut_ptr(), 4, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0)
    };
    if ok != 0 || len < 16 {
        return None;
    }
    let micros = buf[0].checked_mul(1_000_000)? + (buf[1] & 0xffff_ffff);
    (micros > 0).then_some(micros)
}

pub fn process_path(pid: u32) -> Option<PathBuf> {
    let mut buf = [0u8; 4096];
    let n = unsafe { proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&buf[..n as usize]).into_owned()))
}

pub fn bundle_identifier(app: &Path) -> Option<String> {
    let path = app.to_str()?;
    unsafe {
        let url = Cf::own(CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            path.as_ptr(),
            path.len() as CFIndex,
            1,
        ))?;
        let bundle = Cf::own(CFBundleCreate(std::ptr::null(), url.0))?;
        cf_to_string(CFBundleGetIdentifier(bundle.0))
    }
}

/// `/A/B.app/Contents/MacOS/b` -> `/A/B.app`.
fn enclosing_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.ends_with("Contents/MacOS") && app.extension().is_some_and(|e| e == "app"))
        .then(|| app.to_path_buf())
}

pub fn app_identity(pid: u32) -> Option<Arc<AppIdentity>> {
    static CACHE: OnceLock<Mutex<HashMap<(u32, u64), Arc<AppIdentity>>>> = OnceLock::new();
    let key = (pid, process_start_time(pid)?);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(&key) {
        return Some(hit.clone());
    }
    let exe = process_path(pid)?;
    let bundle = enclosing_bundle(&exe);
    let bundle_id = bundle.as_deref().and_then(bundle_identifier).unwrap_or_default();
    let identity = Arc::new(AppIdentity { exe, bundle, bundle_id });
    let mut cache = cache.lock().ok()?;
    if cache.len() > 512 {
        cache.clear();
    }
    cache.insert(key, identity.clone());
    Some(identity)
}

/// Installed copies of an application, Launch Services' preferred one first.
pub fn application_paths(bundle_id: &str) -> Vec<PathBuf> {
    let id = cfstr(bundle_id);
    let urls = Cf::own(unsafe {
        LSCopyApplicationURLsForBundleIdentifier(id.0, std::ptr::null_mut())
    });
    let Some(urls) = urls else { return Vec::new() };
    cf_items(&urls)
        .into_iter()
        .filter_map(|url| {
            let mut buf = [0u8; 4096];
            let ok = unsafe {
                CFURLGetFileSystemRepresentation(url, 1, buf.as_mut_ptr(), buf.len() as CFIndex)
            };
            let end = buf.iter().position(|b| *b == 0)?;
            (ok != 0).then(|| PathBuf::from(String::from_utf8_lossy(&buf[..end]).into_owned()))
        })
        .collect()
}

pub fn front_pid() -> Option<u32> {
    let mut psn = ProcessSerialNumber::default();
    let mut pid = 0i32;
    // Asks the window server directly. NSWorkspace needs a running run loop to stay current.
    let ok = unsafe { GetFrontProcess(&mut psn) == 0 && GetProcessPID(&psn, &mut pid) == 0 };
    (ok && pid > 0).then_some(pid as u32)
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u32,
    pub pid: u32,
    pub layer: i64,
    pub on_screen: bool,
    pub rect: RECT,
    pub owner: String,
    /// Empty for other applications' windows until Screen Recording is granted.
    pub title: String,
}

impl WindowInfo {
    pub fn hwnd(&self) -> HWND {
        self.id as usize as HWND
    }
    pub fn is_normal(&self) -> bool {
        self.layer == NORMAL_LAYER
    }
}

fn read_window(d: CFTypeRef) -> Option<WindowInfo> {
    unsafe {
        let get = |key: CFTypeRef| CFDictionaryGetValue(d, key);
        if cf_to_f64(get(kCGWindowAlpha)).is_some_and(|a| a < 0.01) {
            return None;
        }
        let mut bounds = CGRect::default();
        let raw = get(kCGWindowBounds);
        if raw.is_null() || !CGRectMakeWithDictionaryRepresentation(raw, &mut bounds) {
            return None;
        }
        Some(WindowInfo {
            id: u32::try_from(cf_to_i64(get(kCGWindowNumber))?).ok()?,
            pid: u32::try_from(cf_to_i64(get(kCGWindowOwnerPID))?).ok()?,
            layer: cf_to_i64(get(kCGWindowLayer))?,
            on_screen: cf_to_bool(get(kCGWindowIsOnscreen)).unwrap_or(false),
            rect: rect_to_pixels(bounds),
            owner: cf_to_string(get(kCGWindowOwnerName)).unwrap_or_default(),
            title: cf_to_string(get(kCGWindowName)).unwrap_or_default(),
        })
    }
}

fn list_windows(option: u32, id: u32) -> Vec<WindowInfo> {
    let Some(list) = Cf::own(unsafe { CGWindowListCopyWindowInfo(option, id) }) else {
        return Vec::new();
    };
    cf_items(&list)
        .into_iter()
        .filter_map(read_window)
        .filter_map(clip_dock)
        .collect()
}

/// The Dock's window spans the whole display and is transparent outside the bar itself.
fn clip_dock(mut w: WindowInfo) -> Option<WindowInfo> {
    let (sw, sh) = primary_size();
    let covers_display = w.rect.right - w.rect.left >= sw && w.rect.bottom - w.rect.top >= sh;
    if w.layer == DOCK_LAYER && covers_display {
        w.rect = dock_rect(w.pid)?;
    }
    Some(w)
}

fn dock_rect(pid: u32) -> Option<RECT> {
    static CACHE: Mutex<Option<(Instant, Option<RECT>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().ok()?;
    if let Some((at, rect)) = *cache {
        if at.elapsed() < Duration::from_secs(1) {
            return rect;
        }
    }
    let rect = AxElement::application(pid)
        .and_then(|dock| dock.children().into_iter().find(|c| c.role() == "AXList"))
        .and_then(|list| list.frame());
    *cache = Some((Instant::now(), rect));
    rect
}

/// Visible windows, front to back, including menus, the menu bar and the desktop.
pub fn on_screen_windows() -> Vec<WindowInfo> {
    list_windows(kCGWindowListOptionOnScreenOnly, 0)
}

pub fn window_info(h: HWND) -> Option<WindowInfo> {
    let id = u32::try_from(h as usize).ok().filter(|id| *id != 0)?;
    list_windows(kCGWindowListOptionIncludingWindow, id)
        .into_iter()
        .find(|w| w.id == id)
}

/// Front-most ordinary window of the active application, or its desktop window if it has none.
pub fn foreground_window() -> Option<WindowInfo> {
    let pid = front_pid()?;
    let mut own: Vec<WindowInfo> =
        on_screen_windows().into_iter().filter(|w| w.pid == pid).collect();
    let i = own.iter().position(WindowInfo::is_normal).unwrap_or(0);
    (i < own.len()).then(|| own.swap_remove(i))
}

pub fn foreground_hwnd() -> HWND {
    foreground_window().map_or(std::ptr::null_mut(), |w| w.hwnd())
}

/// Title from the window server, or from Accessibility when Screen Recording is missing.
pub fn window_title(w: &WindowInfo) -> String {
    if !w.title.is_empty() {
        return w.title.clone();
    }
    ax_window(w).and_then(|el| el.string("AXTitle")).unwrap_or_default()
}

pub fn find_window_by_title(title: &str) -> Option<(HWND, RECT)> {
    on_screen_windows()
        .into_iter()
        .filter(WindowInfo::is_normal)
        .find(|w| window_title(w) == title)
        .map(|w| (w.hwnd(), w.rect))
}

// ---------------------------------------------------------------------------
// Accessibility
// ---------------------------------------------------------------------------

/// Accessibility element. Every call is a round trip to the owning app, bounded to 250 ms.
#[derive(Clone, PartialEq)]
pub struct AxElement(Cf);

impl AxElement {
    fn new(cf: Cf) -> Self {
        unsafe { AXUIElementSetMessagingTimeout(cf.0, 0.25) };
        Self(cf)
    }
    pub fn application(pid: u32) -> Option<Self> {
        if !accessibility_granted() {
            return None;
        }
        Cf::own(unsafe { AXUIElementCreateApplication(pid as i32) }).map(Self::new)
    }
    /// Deepest element at a screen point (pixels).
    pub fn at(p: (i32, i32)) -> Option<Self> {
        if !accessibility_granted() {
            return None;
        }
        let system = Self::new(Cf::own(unsafe { AXUIElementCreateSystemWide() })?);
        let pt = to_points(p);
        let mut out = std::ptr::null();
        let err = unsafe {
            AXUIElementCopyElementAtPosition(system.0 .0, pt.x as f32, pt.y as f32, &mut out)
        };
        if err != 0 {
            return None;
        }
        Cf::own(out).map(Self::new)
    }
    pub fn pid(&self) -> Option<u32> {
        let mut pid = 0;
        (unsafe { AXUIElementGetPid(self.0 .0, &mut pid) } == 0).then_some(pid as u32)
    }
    fn attr(&self, name: &str) -> Option<Cf> {
        let key = cfstr(name);
        let mut out = std::ptr::null();
        if unsafe { AXUIElementCopyAttributeValue(self.0 .0, key.0, &mut out) } != 0 {
            return None;
        }
        Cf::own(out)
    }
    pub fn string(&self, name: &str) -> Option<String> {
        self.attr(name).and_then(|v| cf_to_string(v.0))
    }
    pub fn bool(&self, name: &str) -> Option<bool> {
        self.attr(name).and_then(|v| cf_to_bool(v.0).or_else(|| cf_to_i64(v.0).map(|n| n != 0)))
    }
    pub fn element(&self, name: &str) -> Option<Self> {
        self.attr(name).map(Self::new)
    }
    pub fn elements(&self, name: &str) -> Vec<Self> {
        let Some(list) = self.attr(name) else { return Vec::new() };
        cf_items(&list).into_iter().filter_map(Cf::retain).map(Self::new).collect()
    }
    pub fn children(&self) -> Vec<Self> {
        self.elements("AXChildren")
    }
    pub fn role(&self) -> String {
        self.string("AXRole").unwrap_or_default()
    }
    pub fn subrole(&self) -> String {
        self.string("AXSubrole").unwrap_or_default()
    }
    pub fn settable(&self, name: &str) -> bool {
        let key = cfstr(name);
        let mut out = 0;
        unsafe { AXUIElementIsAttributeSettable(self.0 .0, key.0, &mut out) == 0 && out != 0 }
    }
    fn set(&self, name: &str, value: CFTypeRef) -> bool {
        let key = cfstr(name);
        unsafe { AXUIElementSetAttributeValue(self.0 .0, key.0, value) == 0 }
    }
    pub fn set_bool(&self, name: &str, value: bool) -> bool {
        self.set(name, unsafe { if value { kCFBooleanTrue } else { kCFBooleanFalse } })
    }
    pub fn set_string(&self, name: &str, value: &str) -> bool {
        self.set(name, cfstr(value).0)
    }
    pub fn perform(&self, action: &str) -> bool {
        let action = cfstr(action);
        unsafe { AXUIElementPerformAction(self.0 .0, action.0) == 0 }
    }
    fn frame_points(&self) -> Option<CGRect> {
        let mut r = CGRect::default();
        let position = self.attr("AXPosition")?;
        let size = self.attr("AXSize")?;
        let ok = unsafe {
            AXValueGetValue(position.0, kAXValueCGPointType, (&raw mut r.origin).cast()) != 0
                && AXValueGetValue(size.0, kAXValueCGSizeType, (&raw mut r.size).cast()) != 0
        };
        ok.then_some(r)
    }
    pub fn frame(&self) -> Option<RECT> {
        self.frame_points().map(rect_to_pixels)
    }
    fn set_frame(&self, r: RECT) -> bool {
        let origin = to_points((r.left, r.top));
        let corner = to_points((r.right, r.bottom));
        let size = CGSize { width: corner.x - origin.x, height: corner.y - origin.y };
        unsafe {
            let p = Cf::own(AXValueCreate(kAXValueCGPointType, (&raw const origin).cast()));
            let s = Cf::own(AXValueCreate(kAXValueCGSizeType, (&raw const size).cast()));
            let (Some(p), Some(s)) = (p, s) else { return false };
            self.set("AXPosition", p.0) && self.set("AXSize", s.0)
        }
    }
}

/// Finds the Accessibility window behind a `CGWindowID`. There is no public mapping, so it is
/// matched by process and frame, with the title breaking ties.
pub fn ax_window(w: &WindowInfo) -> Option<AxElement> {
    let mut same: Vec<AxElement> = AxElement::application(w.pid)?
        .elements("AXWindows")
        .into_iter()
        .filter(|el| el.frame().is_some_and(|r| r.near(&w.rect, 2)))
        .collect();
    if same.len() > 1 && !w.title.is_empty() {
        if let Some(i) = same.iter().position(|el| el.string("AXTitle").as_ref() == Some(&w.title)) {
            return Some(same.swap_remove(i));
        }
    }
    (!same.is_empty()).then(|| same.swap_remove(0))
}

/// Raises a window, activates its application and waits for the switch to be visible.
pub fn activate_window(h: HWND) -> bool {
    let Some(w) = window_info(h) else { return false };
    let is_front = || foreground_window().is_some_and(|f| f.id == w.id);
    if is_front() {
        return true;
    }
    if let Some(el) = ax_window(&w) {
        if el.bool("AXMinimized") == Some(true) {
            el.set_bool("AXMinimized", false);
        }
        el.set_bool("AXMain", true);
        el.perform("AXRaise");
    }
    let raised = AxElement::application(w.pid).is_some_and(|a| a.set_bool("AXFrontmost", true));
    if !raised {
        unsafe {
            let _pool = AutoreleasePool::new();
            let app = msg!(
                Id,
                objc_getClass(c"NSRunningApplication".as_ptr()),
                c"runningApplicationWithProcessIdentifier:",
                i32: w.pid as i32
            );
            if app.is_null() || !msg!(bool, app, c"activateWithOptions:", usize: 2) {
                return false;
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        if is_front() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Minimized,
    Maximized,
}

impl WindowState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Minimized => "minimized",
            Self::Maximized => "maximized",
        }
    }
}

/// "Maximized" means full screen, or filling the area between the menu bar and the Dock.
pub fn window_state(w: &WindowInfo) -> WindowState {
    let (sw, sh) = primary_size();
    let full = RECT { left: 0, top: 0, right: sw, bottom: sh };
    if !w.on_screen {
        WindowState::Minimized
    } else if w.rect.near(&visible_frame(), 8) || w.rect.near(&full, 8) {
        WindowState::Maximized
    } else {
        WindowState::Normal
    }
}

/// Frames replaced by `maximize`, so that `restore` can put them back.
fn saved_frames() -> &'static Mutex<HashMap<u32, RECT>> {
    static SAVED: OnceLock<Mutex<HashMap<u32, RECT>>> = OnceLock::new();
    SAVED.get_or_init(Default::default)
}

/// Idempotent `maximize` / `minimize` / `restore`. Needs Accessibility.
pub fn set_window_state(h: HWND, op: &str) -> bool {
    let Some(w) = window_info(h) else { return false };
    let Some(el) = ax_window(&w) else { return false };
    let state = window_state(&w);
    match op {
        "minimize" => el.set_bool("AXMinimized", true),
        "maximize" => {
            if el.bool("AXMinimized") == Some(true) && !el.set_bool("AXMinimized", false) {
                return false;
            }
            if state == WindowState::Maximized {
                return true;
            }
            if let Ok(mut saved) = saved_frames().lock() {
                saved.insert(w.id, w.rect);
            }
            el.set_frame(visible_frame())
        }
        "restore" => {
            if el.bool("AXMinimized") == Some(true) {
                return el.set_bool("AXMinimized", false);
            }
            if el.bool("AXFullScreen") == Some(true) {
                return el.set_bool("AXFullScreen", false);
            }
            if state != WindowState::Maximized {
                return true;
            }
            // Without a frame saved by us there is nothing truthful to restore to.
            let saved = saved_frames().lock().ok().and_then(|mut s| s.remove(&w.id));
            saved.is_some_and(|r| el.set_frame(r))
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// System alert
// ---------------------------------------------------------------------------

const ALERT_CAUTION: u64 = 2;
const ALERT_RESPONSE_MASK: u64 = 0x3;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFUserNotificationAlertHeaderKey: CFTypeRef;
    static kCFUserNotificationAlertMessageKey: CFTypeRef;
    static kCFUserNotificationDefaultButtonTitleKey: CFTypeRef;
    static kCFUserNotificationAlternateButtonTitleKey: CFTypeRef;
    static kCFUserNotificationOtherButtonTitleKey: CFTypeRef;
    fn CFUserNotificationCreate(
        allocator: CFTypeRef,
        timeout: f64,
        flags: u64,
        error: *mut i32,
        dictionary: CFTypeRef,
    ) -> CFTypeRef;
    fn CFUserNotificationReceiveResponse(n: CFTypeRef, timeout: f64, response: *mut u64) -> i32;
    fn CFUserNotificationCancel(n: CFTypeRef) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertChoice {
    Default,
    Alternate,
    Other,
    /// Closed without a button, or taken down because `cancelled` returned true.
    Dismissed,
}

/// Shows a system alert and blocks until it is answered. The alert is drawn by
/// `UserNotificationCenter`, so no Cocoa run loop is needed. Return presses `default`.
pub fn show_alert(
    header: &str,
    message: &str,
    default: &str,
    alternate: &str,
    other: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Option<AlertChoice> {
    let texts = [header, message, default, alternate].map(cfstr);
    let other = other.map(cfstr);
    unsafe {
        let mut pairs = vec![
            (kCFUserNotificationAlertHeaderKey, texts[0].as_ptr()),
            (kCFUserNotificationAlertMessageKey, texts[1].as_ptr()),
            (kCFUserNotificationDefaultButtonTitleKey, texts[2].as_ptr()),
            (kCFUserNotificationAlternateButtonTitleKey, texts[3].as_ptr()),
        ];
        if let Some(o) = &other {
            pairs.push((kCFUserNotificationOtherButtonTitleKey, o.as_ptr()));
        }
        let dict = cf_dict(&pairs);
        let mut error = 0;
        let alert = Cf::own(CFUserNotificationCreate(
            std::ptr::null(),
            0.0,
            ALERT_CAUTION,
            &mut error,
            dict.as_ptr(),
        ))?;
        if error != 0 {
            return None;
        }
        let mut response = 0u64;
        // A non-zero result means the wait timed out and the alert is still up.
        while CFUserNotificationReceiveResponse(alert.as_ptr(), 0.1, &mut response) != 0 {
            if cancelled() {
                CFUserNotificationCancel(alert.as_ptr());
                return Some(AlertChoice::Dismissed);
            }
        }
        Some(match response & ALERT_RESPONSE_MASK {
            0 => AlertChoice::Default,
            1 => AlertChoice::Alternate,
            2 => AlertChoice::Other,
            _ => AlertChoice::Dismissed,
        })
    }
}

// ---------------------------------------------------------------------------
// Quit signals
// ---------------------------------------------------------------------------

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
static QUIT: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

extern "C" fn on_quit_signal(sig: i32) {
    QUIT.store(true, Ordering::SeqCst);
    // Back to the default action, so a second Ctrl+C always ends the process.
    unsafe { signal(sig, 0) };
}

/// Turns the first Ctrl+C / SIGTERM into a request that `quit_requested` reports.
pub fn catch_quit_signals() {
    for sig in [SIGINT, SIGTERM] {
        unsafe { signal(sig, on_quit_signal as extern "C" fn(i32) as usize) };
    }
}

pub fn quit_requested() -> bool {
    QUIT.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_values_round_trip() {
        assert_eq!(cf_to_string(cfstr("设置 ⌘").as_ptr()).as_deref(), Some("设置 ⌘"));
        assert_eq!(cf_to_i64(cf_i64(-7).as_ptr()), Some(-7));
        assert_eq!(cf_to_string(cf_i64(1).as_ptr()), None);
        assert_eq!(cf_to_bool(unsafe { kCFBooleanTrue }), Some(true));
    }

    #[test]
    fn own_process_is_identified() {
        let pid = std::process::id();
        let start = process_start_time(pid).expect("start time");
        assert_eq!(process_start_time(pid), Some(start));
        assert_eq!(app_identity(pid).unwrap().exe, process_path(pid).unwrap());
        assert_eq!(process_start_time(0x3fff_ffff), None);
    }

    #[test]
    fn bundle_is_the_innermost_app() {
        let nested = "/Applications/A.app/Contents/Frameworks/B.app/Contents/MacOS/B";
        assert_eq!(
            enclosing_bundle(Path::new(nested)),
            Some(PathBuf::from("/Applications/A.app/Contents/Frameworks/B.app"))
        );
        assert_eq!(enclosing_bundle(Path::new("/usr/bin/true")), None);
        assert_eq!(
            bundle_identifier(Path::new("/System/Library/CoreServices/Finder.app")).as_deref(),
            Some("com.apple.finder")
        );
    }

    #[test]
    fn display_geometry_is_consistent() {
        let (w, h) = primary_size();
        if w == 0 {
            return; // no display attached (CI)
        }
        let v = visible_frame();
        assert!(v.left >= 0 && v.top >= 0 && v.right <= w && v.bottom <= h && v.bottom > v.top);
        assert!(primary_dpi() >= 96);
        let p = to_points((w, h));
        assert!((p.x * main_scale() - w as f64).abs() < 1e-6);
    }

    #[test]
    fn microphone_permission_block_abi_matches_objc() {
        assert_eq!(std::mem::size_of::<ObjCGlobalBlock>(), 32);
        assert_eq!(MIC_BLOCK_DESCRIPTOR.size, std::mem::size_of::<ObjCGlobalBlock>());
        assert_eq!(MIC_REQUEST_BLOCK.flags, OBJC_BLOCK_IS_GLOBAL);
        let invoke: extern "C" fn(*const ObjCGlobalBlock, i8) = MIC_REQUEST_BLOCK.invoke;
        for granted in [0, 1, -1] {
            invoke(&MIC_REQUEST_BLOCK, granted);
        }
        if microphone_permission() != MicPermission::NotDetermined {
            request_microphone();
        }
    }
}
