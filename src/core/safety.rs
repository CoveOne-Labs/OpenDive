//! High-Risk Operation Audit Engine & Cross-Thread Review Broker.
//!
//! Aligns with official `Skydive.exe` (`DesktopControl/ClickPacing.swift`, `ClickPausePillWindows`,
//! `NoticePillWindows`, `Guardian`) and extends it with an optional local high-risk audit guard:
//! - Handles server-driven `computer.confirm` (`ClickPacing` timed or explicit review).
//! - Handles server-driven `computer.safety.finished` (`blocked` / `confirm_requested` / `review_offer`).
//! - Classifies high-risk local actions (destructive hotkeys, dangerous shell commands, payment/delete/format
//!   window contexts) before execution in interactive mode.
//! - Synchronizes pending reviews simultaneously between the native Win32 High-Risk Review Modal
//!   AND the local Web Control Panel (`/api/reviews/*`) with zero race conditions!

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

impl RiskLevel {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Low => "低风险提示",
            Self::Medium => "中风险确认",
            Self::High => "高危操作审核",
            Self::Critical => "极高危操作拦截",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSource {
    ServerConfirm,
    ServerSafety,
    LocalGuard,
    UiPreview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditDecision {
    ApprovedOnce,
    ApprovedSession,
    Elapsed,
    Cancelled,
    Denied,
    AlternativeAccepted,
    TimedOut,
}

impl AuditDecision {
    pub fn is_allow(self) -> bool {
        matches!(self, Self::ApprovedOnce | Self::ApprovedSession | Self::Elapsed)
    }

    pub fn review_wire_value(self) -> &'static str {
        match self {
            Self::ApprovedOnce | Self::ApprovedSession => "continued",
            Self::Elapsed => "elapsed",
            Self::Cancelled | Self::Denied | Self::TimedOut => "cancelled",
            Self::AlternativeAccepted => "alternative",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::ApprovedOnce => "已手动放行",
            Self::ApprovedSession => "已本轮放行",
            Self::Elapsed => "倒计时自动继续",
            Self::Cancelled => "用户已取消",
            Self::Denied => "已拦截拒绝",
            Self::AlternativeAccepted => "采用安全替代方案",
            Self::TimedOut => "审核超时未放行",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingReview {
    pub id: String,
    pub source: AuditSource,
    pub risk_level: RiskLevel,
    pub title: String,
    pub action_label: String,
    pub detail: String,
    pub command_preview: String,
    pub target_frame_xy: Option<(i32, i32)>,
    pub target_screen_xy: Option<(i32, i32)>,
    pub countdown_ms: Option<u64>,
    /// When `true`, countdown expiry does NOT auto-approve (strict explicit review!).
    pub require_explicit: bool,
    pub allow_label: String,
    pub deny_label: String,
    pub alternative_label: Option<String>,
    pub created_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: String,
    pub source: AuditSource,
    pub risk_level: RiskLevel,
    pub title: String,
    pub detail: String,
    pub command_preview: String,
    pub decision: AuditDecision,
    pub decided_by: String, // "native_modal" | "web_panel" | "timer" | "server_cancel" | "headless"
    pub created_unix: u64,
    pub decided_unix: u64,
}

struct WaitingSlot {
    review: PendingReview,
    decision: Option<(AuditDecision, String)>,
}

type NativeOpenHook = Arc<dyn Fn(PendingReview) + Send + Sync>;
type NativeDismissHook = Arc<dyn Fn(&str) + Send + Sync>;

pub struct ReviewBroker {
    inner: Mutex<BrokerState>,
    cvar: Condvar,
}

struct BrokerState {
    active: HashMap<String, WaitingSlot>,
    history: VecDeque<AuditLogEntry>,
    session_bypass_categories: HashMap<String, bool>,
    on_open: Option<NativeOpenHook>,
    on_dismiss: Option<NativeDismissHook>,
}

impl Default for ReviewBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl ReviewBroker {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(BrokerState {
                active: HashMap::new(),
                history: VecDeque::new(),
                session_bypass_categories: HashMap::new(),
                on_open: None,
                on_dismiss: None,
            }),
            cvar: Condvar::new(),
        }
    }

    pub fn install_ui_hooks(
        &self,
        on_open: NativeOpenHook,
        on_dismiss: NativeDismissHook,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.on_open = Some(on_open);
            g.on_dismiss = Some(on_dismiss);
        }
    }

    pub fn clear_session_bypasses(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.session_bypass_categories.clear();
        }
    }

    pub fn is_category_bypassed(&self, category: &str) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.session_bypass_categories.get(category).copied())
            .unwrap_or(false)
    }

    pub fn mark_category_bypassed(&self, category: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.session_bypass_categories.insert(category.to_string(), true);
        }
    }

    pub fn list_pending(&self) -> Vec<PendingReview> {
        self.inner
            .lock()
            .ok()
            .map(|g| {
                let mut list: Vec<PendingReview> =
                    g.active.values().map(|s| s.review.clone()).collect();
                list.sort_by_key(|r| r.created_unix);
                list
            })
            .unwrap_or_default()
    }

    pub fn list_history(&self) -> Vec<AuditLogEntry> {
        self.inner
            .lock()
            .ok()
            .map(|g| g.history.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Registers a non-blocking review (e.g. UI preview or server safety card).
    pub fn post_async_review(&self, review: PendingReview) -> String {
        let id = review.id.clone();
        let hook = {
            let mut g = self.inner.lock().unwrap();
            g.active.insert(
                id.clone(),
                WaitingSlot {
                    review: review.clone(),
                    decision: None,
                },
            );
            g.on_open.clone()
        };
        if let Some(cb) = hook {
            cb(review);
        }
        id
    }

    /// Blocks the caller thread until the user resolves the review (native modal OR Web panel),
    /// a server `confirm.cancel` arrives, `is_cancelled()` becomes true, or the timeout expires.
    pub fn request_blocking<F>(
        &self,
        review: PendingReview,
        max_wait: Duration,
        is_cancelled: F,
    ) -> AuditDecision
    where
        F: Fn() -> bool,
    {
        let id = review.id.clone();
        let created_unix = review.created_unix;
        let require_explicit = review.require_explicit;
        let countdown_ms = review.countdown_ms;

        let hook = {
            let mut g = self.inner.lock().unwrap();
            g.active.insert(
                id.clone(),
                WaitingSlot {
                    review: review.clone(),
                    decision: None,
                },
            );
            g.on_open.clone()
        };
        if let Some(cb) = hook {
            cb(review.clone());
        }

        let start = Instant::now();
        let effective_limit = if !require_explicit {
            countdown_ms
                .map(Duration::from_millis)
                .unwrap_or(max_wait)
                .min(max_wait)
        } else {
            max_wait
        };

        let (decision, decided_by) = {
            let mut g = self.inner.lock().unwrap();
            loop {
                if let Some(slot) = g.active.get(&id) {
                    if let Some((dec, ref by)) = slot.decision {
                        break (dec, by.clone());
                    }
                } else {
                    break (AuditDecision::Cancelled, "server_cancel".to_string());
                }
                if is_cancelled() {
                    break (AuditDecision::Cancelled, "session_interrupted".to_string());
                }
                let elapsed = start.elapsed();
                if elapsed >= effective_limit {
                    if !require_explicit && countdown_ms.is_some() {
                        break (AuditDecision::Elapsed, "timer".to_string());
                    }
                    break (AuditDecision::TimedOut, "timeout".to_string());
                }
                let rem = effective_limit.saturating_sub(elapsed).min(Duration::from_millis(40));
                let (next_g, _) = self.cvar.wait_timeout(g, rem).unwrap();
                g = next_g;
            }
        };

        let dismiss_hook = {
            let mut g = self.inner.lock().unwrap();
            g.active.remove(&id);
            g.history.push_front(AuditLogEntry {
                id: id.clone(),
                source: review.source,
                risk_level: review.risk_level,
                title: review.title,
                detail: review.detail,
                command_preview: review.command_preview,
                decision,
                decided_by,
                created_unix,
                decided_unix: now_unix_secs(),
            });
            while g.history.len() > 120 {
                g.history.pop_back();
            }
            g.on_dismiss.clone()
        };
        if let Some(cb) = dismiss_hook {
            cb(&id);
        }
        decision
    }

    pub fn resolve(&self, id: &str, decision: AuditDecision, decided_by: &str) -> bool {
        let dismiss_hook = {
            let mut g = self.inner.lock().unwrap();
            if let Some(slot) = g.active.get_mut(id) {
                if slot.decision.is_some() {
                    return false;
                }
                slot.decision = Some((decision, decided_by.to_string()));
                let review = slot.review.clone();
                // For async reviews (like UI preview), record directly and clear active
                if review.source == AuditSource::UiPreview {
                    g.active.remove(id);
                    g.history.push_front(AuditLogEntry {
                        id: review.id,
                        source: review.source,
                        risk_level: review.risk_level,
                        title: review.title,
                        detail: review.detail,
                        command_preview: review.command_preview,
                        decision,
                        decided_by: decided_by.to_string(),
                        created_unix: review.created_unix,
                        decided_unix: now_unix_secs(),
                    });
                    while g.history.len() > 120 {
                        g.history.pop_back();
                    }
                }
                self.cvar.notify_all();
                g.on_dismiss.clone()
            } else {
                return false;
            }
        };
        if let Some(cb) = dismiss_hook {
            cb(id);
        }
        true
    }

    pub fn cancel_all(&self, reason: &str) {
        let (ids, dismiss_hook) = {
            let mut g = self.inner.lock().unwrap();
            let ids: Vec<String> = g.active.keys().cloned().collect();
            for slot in g.active.values_mut() {
                if slot.decision.is_none() {
                    slot.decision = Some((AuditDecision::Cancelled, reason.to_string()));
                }
            }
            self.cvar.notify_all();
            (ids, g.on_dismiss.clone())
        };
        if let Some(cb) = dismiss_hook {
            for id in ids {
                cb(&id);
            }
        }
    }

    pub fn record_audit_event(&self, entry: AuditLogEntry) {
        if let Ok(mut g) = self.inner.lock() {
            g.history.push_front(entry);
            while g.history.len() > 120 {
                g.history.pop_back();
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct RiskAssessment {
    pub level: RiskLevel,
    pub category: String,
    pub title: String,
    pub action_label: String,
    pub detail: String,
    pub command_preview: String,
}

/// Mac chords with the same consequences as the Windows ones in `assess_command_risk`.
#[cfg(target_os = "macos")]
fn assess_mac_hotkey(
    keys: &[String],
    fg_app: &str,
    fg_title: &str,
    strict: bool,
) -> Option<RiskAssessment> {
    let any = |names: &[&str]| keys.iter().any(|k| names.contains(&k.as_str()));
    if !any(&["cmd", "command", "win", "meta", "super", "right_win"]) {
        return None;
    }
    let shift = any(&["shift", "left_shift", "right_shift"]);
    let option = any(&["alt", "option", "left_alt", "right_alt"]);
    let delete = any(&["delete", "del", "backspace", "bksp"]);
    let (level, category, title, action) = if delete && (option || (shift && fg_app == "finder")) {
        (RiskLevel::Critical, "hotkey_permanent_delete", "检测到永久删除快捷键", "永久删除或清空废纸篓")
    } else if delete && shift {
        (RiskLevel::High, "hotkey_clear_data", "检测到清除浏览器/系统数据快捷键", "清除数据")
    } else if any(&["q"]) && shift {
        (RiskLevel::High, "hotkey_log_out", "检测到退出登录快捷键", "退出登录")
    } else if any(&["q"]) || (option && any(&["escape", "esc"])) {
        (RiskLevel::High, "hotkey_close_app", "检测到退出应用操作", "退出应用")
    } else if strict && (delete || any(&["w"])) {
        (RiskLevel::Medium, "strict_hotkey", "严格模式 · 删除/关闭键审核", "删除或关闭")
    } else {
        return None;
    };
    let preview = keys.join("+");
    Some(RiskAssessment {
        level,
        category: category.to_string(),
        title: title.to_string(),
        action_label: format!("{action} ({preview})"),
        detail: format!(
            "即将向前台窗口「{}」发送 {}，可能导致数据丢失。请确认是否允许继续。",
            short_title(fg_title),
            preview
        ),
        command_preview: format!("hotkey({preview})"),
    })
}

/// Evaluates whether an incoming `computer.*` command is high-risk under the active safety policy.
/// Policies: `"server_only"` | `"high_risk"` (default) | `"strict"`.
pub fn assess_command_risk(
    cmd: &Value,
    fg_app: &str,
    fg_title: &str,
    policy: &str,
) -> Option<RiskAssessment> {
    if policy == "server_only" || policy == "off" {
        return None;
    }
    let strict = policy == "strict";
    let raw_type = cmd.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let ctype = raw_type.strip_prefix("computer.").unwrap_or(raw_type);
    let fg_app_lc = fg_app.to_ascii_lowercase();
    let fg_title_lc = fg_title.to_ascii_lowercase();

    // 1. Destructive / system-level hotkeys
    if matches!(ctype, "hotkey" | "keys" | "press" | "key") {
        let mut keys: Vec<String> = Vec::new();
        if let Some(arr) = cmd.get("keys").and_then(|v| v.as_array()) {
            for k in arr {
                if let Some(s) = k.as_str() {
                    keys.push(s.to_ascii_lowercase());
                }
            }
        }
        if let Some(arr) = cmd.get("modifiers").and_then(|v| v.as_array()) {
            for k in arr {
                if let Some(s) = k.as_str() {
                    keys.push(s.to_ascii_lowercase());
                }
            }
        }
        if let Some(k) = cmd
            .get("key")
            .or_else(|| cmd.get("character"))
            .and_then(|v| v.as_str())
        {
            keys.push(k.to_ascii_lowercase());
        }
        let has = |k: &str| keys.iter().any(|x| x == k);
        let preview = keys.join("+");

        #[cfg(target_os = "macos")]
        if let Some(risk) = assess_mac_hotkey(&keys, &fg_app_lc, fg_title, strict) {
            return Some(risk);
        }

        if has("shift") && (has("delete") || has("del")) {
            return Some(RiskAssessment {
                level: RiskLevel::Critical,
                category: "hotkey_permanent_delete".to_string(),
                title: "检测到永久删除快捷键".to_string(),
                action_label: "执行 Shift+Delete".to_string(),
                detail: format!(
                    "即将向前台窗口「{}」发送 Shift+Delete（绕过回收站永久删除）。请确认是否允许继续。",
                    short_title(fg_title)
                ),
                command_preview: format!("hotkey({})", preview),
            });
        }
        if has("alt") && has("f4") {
            return Some(RiskAssessment {
                level: RiskLevel::High,
                category: "hotkey_close_app".to_string(),
                title: "检测到强制关闭窗口操作".to_string(),
                action_label: "执行 Alt+F4".to_string(),
                detail: format!(
                    "即将向前台窗口「{}」发送 Alt+F4，可能导致未保存数据丢失。",
                    short_title(fg_title)
                ),
                command_preview: format!("hotkey({})", preview),
            });
        }
        if (has("ctrl") || has("control")) && has("shift") && (has("delete") || has("del")) {
            return Some(RiskAssessment {
                level: RiskLevel::High,
                category: "hotkey_clear_data".to_string(),
                title: "检测到清除浏览器/系统数据快捷键".to_string(),
                action_label: "执行 Ctrl+Shift+Delete".to_string(),
                detail: format!(
                    "即将在「{}」中触发清除数据快捷键。",
                    short_title(fg_title)
                ),
                command_preview: format!("hotkey({})", preview),
            });
        }
        if (has("win") || has("meta") || has("super")) && has("r") {
            return Some(RiskAssessment {
                level: RiskLevel::High,
                category: "hotkey_win_run".to_string(),
                title: "检测到系统「运行」命令框".to_string(),
                action_label: "打开 Win+R".to_string(),
                detail: "即将唤起 Windows 系统运行对话框以执行外部命令。".to_string(),
                command_preview: format!("hotkey({})", preview),
            });
        }
        if strict && (has("delete") || has("del") || ((has("ctrl") || has("control")) && has("w"))) {
            return Some(RiskAssessment {
                level: RiskLevel::Medium,
                category: "strict_hotkey".to_string(),
                title: "严格模式 · 删除/关闭键审核".to_string(),
                action_label: format!("执行 {}", preview),
                detail: format!(
                    "严格安全策略已拦截快捷键 {}（目标窗口：{}）。",
                    preview,
                    short_title(fg_title)
                ),
                command_preview: format!("hotkey({})", preview),
            });
        }
    }

    // 2. Dangerous shell / terminal text commands
    if matches!(ctype, "text" | "type") {
        let txt = cmd.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let lc = txt.to_ascii_lowercase();
        let is_terminal = matches!(
            fg_app_lc.as_str(),
            "wt" | "terminal" | "cmd" | "powershell" | "pwsh" | "conhost" | "windowsterminal"
        ) || fg_title_lc.contains("powershell")
            || fg_title_lc.contains("command prompt")
            || fg_title_lc.contains("cmd.exe")
            || fg_title_lc.contains("terminal")
            || fg_title_lc.contains("命令提示符")
            || fg_title_lc.contains("终端")
            || fg_title_lc.contains("运行");

        const CRITICAL_SHELL_PATTERNS: &[(&str, &str)] = &[
            ("rm -rf", "递归强制删除目录"),
            ("rm -fr", "递归强制删除目录"),
            ("del /f", "强制删除文件"),
            ("del /s", "递归删除文件"),
            ("rd /s", "递归删除目录"),
            ("rmdir /s", "递归删除目录"),
            ("remove-item", "PowerShell 删除文件/目录"),
            ("format ", "磁盘格式化指令"),
            ("diskpart", "磁盘分区高危工具"),
            ("reg delete", "删除 Windows 注册表键"),
            ("bcdedit", "修改系统引导配置"),
            ("shutdown ", "系统关机/重启命令"),
            ("net user", "修改系统账户权限"),
            ("icacls ", "修改文件系统权限"),
            ("invoke-expression", "动态执行远程/未知脚本"),
            ("diskutil erase", "抹掉磁盘或宗卷"),
            ("sudo rm", "以管理员权限删除文件"),
            ("| sh", "管道执行远程 Shell 脚本"),
            ("| bash", "管道执行远程 Shell 脚本"),
        ];

        for &(pat, reason) in CRITICAL_SHELL_PATTERNS {
            if lc.contains(pat) && (is_terminal || strict || pat == "rm -rf" || pat == "format " || pat == "diskpart" || pat == "reg delete") {
                return Some(RiskAssessment {
                    level: RiskLevel::Critical,
                    category: "dangerous_shell_text".to_string(),
                    title: format!("检测到高危命令行输入（{}）", reason),
                    action_label: "输入高危命令".to_string(),
                    detail: format!(
                        "即将向「{}」键入包含高危模式 `{}` 的内容，可能造成数据不可逆破坏。",
                        short_title(fg_title),
                        pat.trim()
                    ),
                    command_preview: format!("text({:?})", txt.chars().take(90).collect::<String>()),
                });
            }
        }
    }

    // 3. Sensitive financial / destructive window context clicks in high_risk / strict mode
    if matches!(ctype, "click" | "double_click") {
        let sensitive_keywords = [
            "确认支付",
            "立即付款",
            "转账",
            "收银台",
            "支付宝",
            "微信支付",
            "confirm payment",
            "checkout",
            "wire transfer",
            "永久删除",
            "格式化",
            "注册表编辑器",
            "registry editor",
            "卸载程序",
            "uninstall",
            "delete account",
            "注销账号",
        ];
        if let Some(matched) = sensitive_keywords.iter().find(|&&kw| fg_title_lc.contains(kw)) {
            return Some(RiskAssessment {
                level: RiskLevel::High,
                category: format!("sensitive_window:{}", matched),
                title: "高危敏感页面点击审核".to_string(),
                action_label: "点击敏感页面".to_string(),
                detail: format!(
                    "当前前台窗口「{}」涉及高敏操作（命中规则：{}），点击前需要人工确认。",
                    short_title(fg_title),
                    matched
                ),
                command_preview: format!(
                    "{}(x={:?}, y={:?})",
                    ctype,
                    cmd.get("x").and_then(|v| v.as_i64()),
                    cmd.get("y").and_then(|v| v.as_i64())
                ),
            });
        }
    }

    None
}

fn short_title(t: &str) -> String {
    let clean = t.trim();
    if clean.is_empty() {
        return "当前窗口".to_string();
    }
    if clean.chars().count() > 38 {
        let mut s: String = clean.chars().take(36).collect();
        s.push('…');
        s
    } else {
        clean.to_string()
    }
}

pub fn make_review_id(prefix: &str) -> String {
    format!("{}_{}", prefix, &Uuid::new_v4().simple().to_string()[..10])
}

pub fn build_preview_audit_review() -> PendingReview {
    PendingReview {
        id: make_review_id("preview"),
        source: AuditSource::UiPreview,
        risk_level: RiskLevel::High,
        title: "高危操作安全审核 · 确认继续".to_string(),
        action_label: "执行删除 / 提交操作".to_string(),
        detail: "助手请求在目标位置执行可能不可逆的高危操作（例如删除文件、执行高危终端命令或提交支付确认）。请核对屏幕目标位置后再决定是否放行。".to_string(),
        command_preview: "confirm(4500ms @ 640,360) -> hotkey(shift+delete)".to_string(),
        target_frame_xy: Some((640, 360)),
        target_screen_xy: None,
        countdown_ms: Some(8000),
        require_explicit: true,
        allow_label: "放行继续 (Tab)".to_string(),
        deny_label: "拦截取消 (Esc)".to_string(),
        alternative_label: None,
        created_unix: now_unix_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_risk_assessment_catches_destructive_hotkeys_and_shell() {
        let del = json!({"type": "computer.hotkey", "keys": ["shift", "delete"]});
        let r = assess_command_risk(&del, "explorer", "Documents", "high_risk").unwrap();
        assert_eq!(r.level, RiskLevel::Critical);

        let rm = json!({"type": "computer.text", "text": "rm -rf /tmp/test"});
        let r2 = assess_command_risk(&rm, "wt", "Windows PowerShell", "high_risk").unwrap();
        assert_eq!(r2.level, RiskLevel::Critical);

        let safe = json!({"type": "computer.text", "text": "hello world"});
        assert!(assess_command_risk(&safe, "chrome", "Google", "high_risk").is_none());

        assert!(assess_command_risk(&del, "explorer", "Documents", "server_only").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_command_key_hotkeys_are_reviewed() {
        let risk = |keys: &[&str], app: &str, policy: &str| {
            let cmd = json!({"type": "computer.hotkey", "keys": keys});
            assess_command_risk(&cmd, app, "Documents", policy).map(|r| r.category)
        };
        assert_eq!(risk(&["cmd", "q"], "safari", "high_risk").as_deref(), Some("hotkey_close_app"));
        assert_eq!(risk(&["cmd", "shift", "q"], "safari", "high_risk").as_deref(), Some("hotkey_log_out"));
        assert_eq!(risk(&["cmd", "option", "delete"], "finder", "high_risk").as_deref(), Some("hotkey_permanent_delete"));
        assert_eq!(risk(&["cmd", "shift", "delete"], "finder", "high_risk").as_deref(), Some("hotkey_permanent_delete"));
        assert_eq!(risk(&["cmd", "c"], "finder", "strict"), None);
        assert_eq!(risk(&["cmd", "w"], "safari", "high_risk"), None);
        assert_eq!(risk(&["cmd", "w"], "safari", "strict").as_deref(), Some("strict_hotkey"));
    }

    #[test]
    fn test_review_broker_resolve_and_history() {
        let broker = Arc::new(ReviewBroker::new());
        let b2 = broker.clone();
        let review = PendingReview {
            id: "rev_test_1".to_string(),
            source: AuditSource::ServerConfirm,
            risk_level: RiskLevel::High,
            title: "Test Confirm".to_string(),
            action_label: "Confirm".to_string(),
            detail: "Detail".to_string(),
            command_preview: "confirm".to_string(),
            target_frame_xy: Some((100, 100)),
            target_screen_xy: Some((150, 150)),
            countdown_ms: Some(3000),
            require_explicit: true,
            allow_label: "Allow".to_string(),
            deny_label: "Cancel".to_string(),
            alternative_label: None,
            created_unix: now_unix_secs(),
        };
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            b2.resolve("rev_test_1", AuditDecision::ApprovedOnce, "web_panel");
        });
        let dec = broker.request_blocking(review, Duration::from_secs(2), || false);
        handle.join().unwrap();
        assert_eq!(dec, AuditDecision::ApprovedOnce);
        assert!(broker.list_pending().is_empty());
        assert_eq!(broker.list_history().len(), 1);
        assert_eq!(broker.list_history()[0].decision, AuditDecision::ApprovedOnce);
    }
}
