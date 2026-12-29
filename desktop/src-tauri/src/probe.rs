//! The "Test Connection" button: one authenticated `GET {endpoint}/models`.

use crate::config::Config;
use reqwest::StatusCode;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Serialize)]
pub struct Report {
    level: &'static str, // "ok" | "warn" | "error"
    text: String,
}

impl Report {
    fn new(level: &'static str, text: impl Into<String>) -> Self {
        Self { level, text: text.into() }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self::new("error", text)
    }
}

pub async fn run(config: Config) -> Report {
    let routed = config.clone();
    let proxy = tauri::async_runtime::spawn_blocking(move || routed.proxy_override()).await.ok().flatten();
    let client = match client(proxy.as_deref()) {
        Ok(c) => c,
        Err(e) => return Report::error(format!("The proxy can’t be used: {e}")),
    };
    let mut request = client.get(format!("{}/models", config.endpoint));
    if !config.api_key.is_empty() {
        request = request.bearer_auth(&config.api_key);
    }
    let response = match request.send().await {
        Ok(r) => r,
        Err(e) => return Report::error(unreachable_text(&e, proxy.as_deref())),
    };
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or_default();
    judge(status, &body, &config)
}

fn client(proxy: Option<&str>) -> reqwest::Result<reqwest::Client> {
    // A redirect would mean the endpoint is wrong, and the key must not follow it.
    let builder = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    match proxy {
        Some(url) if url != "direct" => builder.proxy(reqwest::Proxy::all(url)?),
        _ => builder,
    }
    .build()
}

fn unreachable_text(e: &reqwest::Error, proxy: Option<&str>) -> String {
    let via = match proxy {
        Some(url) if url != "direct" => " through the proxy",
        _ => "",
    };
    if e.is_timeout() {
        format!("The endpoint didn’t answer in time{via}.")
    } else {
        // The full chain names the cause, such as a DNS or TLS failure.
        format!("Can’t reach the endpoint{via}: {}", opendive::net::signaling::format_error_chain(e))
    }
}

fn judge(status: StatusCode, body: &Value, config: &Config) -> Report {
    match status {
        s if s.is_success() => {
            let Some(models) = body["data"].as_array() else {
                return Report::new("warn", "Reachable, but the answer isn’t a model list. Check the endpoint path.");
            };
            if config.api_key.is_empty() {
                Report::new("warn", "Reachable. Add an API key to start a session.")
            } else if models.iter().any(|m| m["id"] == config.model.as_str()) {
                Report::new("ok", format!("Connected. {} is available.", config.model))
            } else if !models.is_empty() && (config.model == crate::config::DEFAULT_MODEL || config.model == "skydive") {
                Report::new(
                    "ok",
                    format!("Connected. {} uses the realtime endpoint (not listed in /models).", config.model),
                )
            } else {
                Report::new("warn", format!("Connected, but {} isn’t in the model list.", config.model))
            }
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN if config.api_key.is_empty() => {
            Report::new("warn", "Reachable. Add an API key to start a session.")
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Report::error(format!("Reachable, but the API key was rejected (HTTP {}).", status.as_u16()))
        }
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => Report::new(
            "warn",
            format!("Reachable, but it has no model list (HTTP {}), so the API key wasn’t checked.", status.as_u16()),
        ),
        StatusCode::TOO_MANY_REQUESTS => Report::new("warn", "Reachable, but rate limited (HTTP 429). Try again later."),
        s => Report::error(format!("The endpoint answered with HTTP {}.", s.as_u16())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn level(status: u16, body: Value, key: &str) -> &'static str {
        let config = Config { api_key: key.to_string(), ..Default::default() };
        judge(StatusCode::from_u16(status).unwrap(), &body, &config).level
    }

    #[test]
    fn listed_model_is_available_with_a_key() {
        let listed = json!({ "data": [{ "id": crate::config::DEFAULT_MODEL }] });
        let config = Config { api_key: "k".into(), ..Default::default() };
        let report = judge(StatusCode::OK, &listed, &config);
        assert_eq!(report.level, "ok");
        assert_eq!(report.text, format!("Connected. {} is available.", config.model));
        assert_eq!(level(200, listed, ""), "warn");
    }

    #[test]
    fn unlisted_realtime_models_explain_the_realtime_endpoint() {
        let body = json!({ "data": [{ "id": "chat" }] });
        for model in [crate::config::DEFAULT_MODEL, "skydive"] {
            let config = Config { api_key: "k".into(), model: model.into(), ..Default::default() };
            let report = judge(StatusCode::OK, &body, &config);
            assert_eq!(report.level, "ok", "{model}");
            assert_eq!(report.text, format!("Connected. {model} uses the realtime endpoint (not listed in /models)."));
        }
        assert_eq!(level(200, body, ""), "warn");
    }

    #[test]
    fn unknown_models_and_empty_or_invalid_lists_warn() {
        let body = json!({ "data": [{ "id": "chat" }] });
        for model in ["unknown", "sd-fsat"] {
            let config = Config { api_key: "k".into(), model: model.into(), ..Default::default() };
            assert_eq!(judge(StatusCode::OK, &body, &config).level, "warn", "{model}");
        }
        assert_eq!(level(200, json!({ "data": [] }), "k"), "warn");
        assert_eq!(level(200, Value::Null, "k"), "warn");
    }

    #[test]
    fn rejected_keys_and_server_errors_are_errors() {
        assert_eq!(level(401, Value::Null, "k"), "error");
        assert_eq!(level(401, Value::Null, ""), "warn");
        assert_eq!(level(403, Value::Null, "k"), "error");
        assert_eq!(level(403, Value::Null, ""), "warn");
        assert_eq!(level(404, Value::Null, "k"), "warn");
        assert_eq!(level(405, Value::Null, "k"), "warn");
        assert_eq!(level(429, Value::Null, "k"), "warn");
        assert_eq!(level(502, Value::Null, "k"), "error");
        assert_eq!(level(302, Value::Null, "k"), "error");
    }
}
