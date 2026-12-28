//! macOS half of the application-opening policy: apps are identified by bundle id and only
//! installed, trusted bundles are opened.
use super::App;
use crate::input::pointer_guard::WindowStamp;
use crate::platform::macos as mac;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

impl App {
    /// Preferred bundle first. Empty for applications macOS has no counterpart of.
    pub fn bundle_ids(self) -> &'static [&'static str] {
        match self {
            Self::Chrome => &["com.google.Chrome"],
            Self::Safari => &["com.apple.Safari"],
            Self::Edge => &["com.microsoft.edgemac"],
            Self::WeChat => &["com.tencent.xinWeChat"],
            Self::QQ => &["com.tencent.qq"],
            Self::Antigravity => &["com.google.antigravity"],
            Self::Codex => &["com.openai.codex"],
            Self::Terminal => &["com.apple.Terminal", "com.googlecode.iterm2"],
            Self::Explorer => &["com.apple.finder"],
            Self::Settings => &["com.apple.systempreferences"],
            Self::Notepad => &["com.apple.TextEdit"],
            Self::Calculator => &["com.apple.calculator"],
            Self::PowerShell | Self::Cmd | Self::Paint => &[],
        }
    }

    pub fn matches_bundle(self, id: &str) -> bool {
        self.bundle_ids().iter().any(|b| b.eq_ignore_ascii_case(id))
    }
}

/// "browser" without a name: Chrome when installed, otherwise the one that always is.
pub(super) fn default_browser() -> App {
    if installed_path(App::Chrome).is_ok() {
        App::Chrome
    } else {
        App::Safari
    }
}

/// Launch Services also knows about copies in Downloads or on disk images; never open those.
fn trusted_location(p: &Path) -> bool {
    let user = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    p.starts_with("/Applications")
        || p.starts_with("/System")
        || user.is_some_and(|u| p.starts_with(u))
}

pub(crate) fn exact_path(app: App, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let p = path.canonicalize().ok()?;
    let is_app = p.is_dir() && p.extension().is_some_and(|e| e == "app");
    (is_app && trusted_location(&p) && app.matches_bundle(&mac::bundle_identifier(&p)?)).then_some(p)
}

pub(crate) fn installed_path(app: App) -> Result<PathBuf, &'static str> {
    app.bundle_ids()
        .iter()
        .flat_map(|id| mac::application_paths(id))
        .find_map(|p| exact_path(app, &p))
        .ok_or("application_path_unavailable")
}

pub(crate) fn focus_existing(stamp: &WindowStamp, app: App) -> bool {
    let h = stamp.hwnd();
    if WindowStamp::sample_any_visibility(h).as_ref() != Some(stamp) {
        return false;
    }
    super::super::executor::app_matches_stamp(app, stamp) && mac::activate_window(h)
}

pub(crate) fn spawn_exact(app: App, path: &Path) -> bool {
    let Some(canon) = exact_path(app, path) else { return false };
    // Fixed program, one verified bundle path, no shell and no arguments for the app itself.
    Command::new("/usr/bin/open")
        .arg("-a")
        .arg(canon)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trusted_bundles_resolve() {
        let finder = Path::new("/System/Library/CoreServices/Finder.app");
        assert!(exact_path(App::Explorer, finder).is_some());
        assert!(exact_path(App::Chrome, finder).is_none());
        assert!(exact_path(App::Explorer, Path::new("Finder.app")).is_none());
        assert!(exact_path(App::Explorer, Path::new("/usr/bin/open")).is_none());
        assert!(!trusted_location(Path::new("/Users/x/Downloads/Finder.app")));
        assert!(!trusted_location(Path::new("/Volumes/Image/Finder.app")));
    }

    #[test]
    fn system_apps_are_installed() {
        assert!(installed_path(App::Settings).is_ok());
        assert!(installed_path(App::Explorer).is_ok());
        assert_eq!(installed_path(App::Paint), Err("application_path_unavailable"));
    }
}
