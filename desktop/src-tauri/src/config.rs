//! User settings of the desktop app, kept apart from the `settings.json` of the `opendive` CLI.

use opendive::core::proxy::detect_proxy;
use opendive::net::rtc::RtcBackend;
use opendive::net::signaling::proxy_is_reachable;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const DEFAULT_ENDPOINT: &str = "https://api.coveone.dev/v1";
pub const DEFAULT_MODEL: &str = "sd-fast";
const FILE_NAME: &str = "config.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reasoning {
    Low,
    Medium,
    High,
}

impl Reasoning {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    Auto,
    Custom,
    Direct,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
    pub reasoning: Reasoning,
    pub proxy_mode: ProxyMode,
    pub proxy_url: String,
    pub rtc_backend: RtcBackend,
    pub require_confirmation: bool,
    pub mic_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            endpoint: DEFAULT_ENDPOINT.to_string(),
            api_key: String::new(),
            model: DEFAULT_MODEL.to_string(),
            reasoning: Reasoning::Low,
            proxy_mode: ProxyMode::Auto,
            proxy_url: String::new(),
            rtc_backend: RtcBackend::Builtin,
            require_confirmation: true,
            mic_enabled: true,
        }
    }
}

/// What the settings page sees. The key itself never goes back to a web view.
#[derive(Serialize)]
pub struct ConfigView {
    endpoint: String,
    key_hint: Option<String>,
    model: String,
    reasoning: Reasoning,
    proxy_mode: ProxyMode,
    proxy_url: String,
    rtc_backend: RtcBackend,
    require_confirmation: bool,
}

/// The settings page as it is filled in.
#[derive(Deserialize)]
pub struct ConfigForm {
    endpoint: String,
    /// `None` keeps the saved key and an empty string removes it.
    api_key: Option<String>,
    model: String,
    reasoning: Reasoning,
    proxy_mode: ProxyMode,
    proxy_url: String,
    #[serde(default)]
    rtc_backend: Option<RtcBackend>,
    require_confirmation: bool,
}

impl Config {
    pub fn load(dir: &Path) -> Self {
        fs::read_to_string(dir.join(FILE_NAME))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Replaces the file in one step. It holds the API key, so only the user may read it.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let path = dir.join(FILE_NAME);
        let tmp = dir.join(format!("{FILE_NAME}.tmp"));
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let write = || -> std::io::Result<()> {
            create_private_dir(dir)?;
            // A leftover file would keep its own permissions.
            let _ = fs::remove_file(&tmp);
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&tmp)?;
            file.write_all(&json)?;
            file.sync_all()?;
            fs::rename(&tmp, &path)
        };
        write().map_err(|e| format!("Couldn’t save {}: {e}", path.display()))
    }

    pub fn view(&self) -> ConfigView {
        ConfigView {
            endpoint: self.endpoint.clone(),
            key_hint: key_hint(&self.api_key),
            model: self.model.clone(),
            reasoning: self.reasoning,
            proxy_mode: self.proxy_mode,
            proxy_url: self.proxy_url.clone(),
            rtc_backend: self.rtc_backend,
            require_confirmation: self.require_confirmation,
        }
    }

    /// This configuration with the form applied, or why the form cannot be used.
    pub fn with(&self, form: ConfigForm) -> Result<Self, String> {
        let model = form.model.trim();
        let proxy_url = form.proxy_url.trim();
        if form.proxy_mode == ProxyMode::Custom {
            check_proxy(proxy_url)?;
        }
        Ok(Self {
            endpoint: clean_endpoint(&form.endpoint)?,
            api_key: match form.api_key {
                Some(key) => clean_key(&key)?,
                None => self.api_key.clone(),
            },
            model: if model.is_empty() { DEFAULT_MODEL } else { model }.to_string(),
            reasoning: form.reasoning,
            proxy_mode: form.proxy_mode,
            proxy_url: proxy_url.to_string(),
            rtc_backend: form.rtc_backend.unwrap_or(self.rtc_backend),
            require_confirmation: form.require_confirmation,
            mic_enabled: self.mic_enabled,
        })
    }

    /// The engine's proxy setting. Its own peer does not look for a proxy, so `auto` is settled here.
    /// Blocks for as long as a dead proxy takes to answer.
    pub fn proxy_override(&self) -> Option<String> {
        match self.proxy_mode {
            ProxyMode::Direct => Some("direct".to_string()),
            ProxyMode::Custom => Some(self.proxy_url.clone()),
            ProxyMode::Auto => detect_proxy().map(|p| p.url).filter(|url| proxy_is_reachable(url)),
        }
    }
}

pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

pub fn desktop_dir() -> PathBuf {
    opendive::core::accounts::opendive_data_dir().join("desktop")
}

fn key_hint(key: &str) -> Option<String> {
    let chars: Vec<char> = key.chars().collect();
    match chars.len() {
        0 => None,
        // The end of a short key would give away too much of it.
        1..=11 => Some("saved".to_string()),
        n => Some(format!("ends in {}", chars[n - 4..].iter().collect::<String>())),
    }
}

fn clean_key(raw: &str) -> Result<String, String> {
    let key = raw.trim();
    if key.chars().all(|c| c.is_ascii_graphic()) {
        Ok(key.to_string())
    } else {
        Err("The API key contains spaces or unsupported characters.".to_string())
    }
}

fn clean_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(DEFAULT_ENDPOINT.to_string());
    }
    let full = if trimmed.contains("://") { trimmed.to_string() } else { format!("https://{trimmed}") };
    let url = reqwest::Url::parse(&full).map_err(|_| "Enter a valid endpoint URL.".to_string())?;
    let host = url.host_str().unwrap_or_default();
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err("Use an https:// endpoint, so the API key is never sent in the clear.".to_string()),
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err("Enter the endpoint without a user name, query or fragment.".to_string());
    }
    Ok(full)
}

fn check_proxy(raw: &str) -> Result<(), String> {
    match reqwest::Url::parse(raw) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => Ok(()),
        _ => Err("Enter the proxy as http://host:port.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(endpoint: &str, api_key: Option<&str>) -> ConfigForm {
        ConfigForm {
            endpoint: endpoint.to_string(),
            api_key: api_key.map(str::to_string),
            model: " ".to_string(),
            reasoning: Reasoning::High,
            proxy_mode: ProxyMode::Direct,
            proxy_url: String::new(),
            rtc_backend: None,
            require_confirmation: true,
        }
    }

    #[test]
    fn rtc_backend_defaults_to_builtin_and_updates_from_form() {
        let legacy: Config = serde_json::from_str(r#"{"endpoint":"https://api.coveone.dev/v1"}"#).unwrap();
        assert_eq!(legacy.rtc_backend, RtcBackend::Builtin);

        let mut next_form = form("", None);
        next_form.rtc_backend = Some(RtcBackend::LegacyDll);
        let updated = legacy.with(next_form).unwrap();
        assert_eq!(updated.rtc_backend, RtcBackend::LegacyDll);

        let preserved = updated.with(form("", None)).unwrap();
        assert_eq!(preserved.rtc_backend, RtcBackend::LegacyDll);
    }

    #[test]
    fn endpoint_is_normalized_and_must_be_encrypted() {
        assert_eq!(clean_endpoint(" https://api.coveone.dev/v1/ ").unwrap(), DEFAULT_ENDPOINT);
        assert_eq!(clean_endpoint("api.coveone.dev/v1").unwrap(), DEFAULT_ENDPOINT);
        assert_eq!(clean_endpoint("").unwrap(), DEFAULT_ENDPOINT);
        assert!(clean_endpoint("http://127.0.0.1:8080/v1").is_ok());
        assert!(clean_endpoint("http://api.coveone.dev/v1").is_err());
        assert!(clean_endpoint("http://localhost.example.com/v1").is_err());
        assert!(clean_endpoint("https://me:pw@api.coveone.dev/v1").is_err());
        assert!(clean_endpoint("file:///etc/passwd").is_err());
    }

    #[test]
    fn empty_model_falls_back_to_the_default() {
        assert_eq!(Config::default().with(form("", None)).unwrap().model, DEFAULT_MODEL);
    }

    #[test]
    fn key_is_kept_replaced_or_removed() {
        let saved = Config { api_key: "sk-0123456789abcd".to_string(), ..Default::default() };
        assert_eq!(saved.with(form("", None)).unwrap().api_key, saved.api_key);
        assert_eq!(saved.with(form("", Some(" new-key "))).unwrap().api_key, "new-key");
        assert_eq!(saved.with(form("", Some(""))).unwrap().api_key, "");
        assert!(saved.with(form("", Some("two words"))).is_err());
    }

    #[test]
    fn view_never_contains_the_key() {
        let saved = Config { api_key: "sk-0123456789abcd".to_string(), ..Default::default() };
        let json = serde_json::to_string(&saved.view()).unwrap();
        assert!(json.contains("ends in abcd") && !json.contains("0123456789"));
        assert_eq!(key_hint("short").as_deref(), Some("saved"));
    }

    #[test]
    fn custom_proxy_needs_an_http_url() {
        assert!(check_proxy("http://127.0.0.1:7897").is_ok());
        assert!(check_proxy("127.0.0.1:7897").is_err());
        assert!(check_proxy("").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_private_and_reads_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("opendive-desktop-config-{}", std::process::id()));
        let config = Config { api_key: "sk-test".to_string(), ..Default::default() };
        config.save(&dir).unwrap();
        config.save(&dir).unwrap();
        let mode = fs::metadata(dir.join(FILE_NAME)).unwrap().permissions().mode();
        let loaded = Config::load(&dir);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(mode & 0o777, 0o600);
        assert!(loaded == config);
    }
}
