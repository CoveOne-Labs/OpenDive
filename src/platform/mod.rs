#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod win32;

/// The current platform's bindings, for code that only needs what both modules offer.
#[cfg(target_os = "macos")]
pub use macos as native;
#[cfg(target_os = "windows")]
pub use win32 as native;

#[cfg(target_os = "macos")]
pub const HOME_VAR: &str = "HOME";
#[cfg(target_os = "windows")]
pub const HOME_VAR: &str = "USERPROFILE";

pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var(HOME_VAR).ok().filter(|h| !h.trim().is_empty()).map(Into::into)
}

/// `User-Agent` for the Skydive signaling requests.
#[cfg(target_os = "windows")]
pub fn user_agent() -> &'static str {
    "Skydive/1.0 (Windows 10.0.26100) SkydiveEvents/1"
}

#[cfg(target_os = "macos")]
pub fn user_agent() -> &'static str {
    static AGENT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| format!("Skydive/1.0 (macOS {}) SkydiveEvents/1", macos::os_version()))
}
