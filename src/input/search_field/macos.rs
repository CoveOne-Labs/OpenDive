//! Accessibility version of the web search field reader. Without the Accessibility permission, or
//! while the browser keeps its web tree switched off, every query is `None` and the visual path is used.
use super::search_name;
use crate::input::executor::{current_browser, window_title_norm};
use crate::input::pointer_guard::WindowStamp;
use crate::platform::macos::{self as mac, AxElement};

pub(crate) struct SearchField {
    element: AxElement,
    root: WindowStamp,
}

fn focused_element(root: &WindowStamp) -> Option<AxElement> {
    AxElement::application(root.pid)?.element("AXFocusedUIElement")
}

/// The address bar is browser chrome, so it has no web area above it.
fn in_web_page(el: &AxElement) -> bool {
    let mut cur = el.element("AXParent");
    for _ in 0..64 {
        let Some(el) = cur else { return false };
        match el.role().as_str() {
            "AXWebArea" => return true,
            "AXWindow" | "AXApplication" => return false,
            _ => cur = el.element("AXParent"),
        }
    }
    false
}

impl SearchField {
    // Labels only predict whether we can skip a visual model call.
    pub fn focused() -> Option<Self> {
        let field = Self::editor()?;
        let el = &field.element;
        let name = ["AXTitle", "AXDescription", "AXPlaceholderValue"]
            .iter()
            .filter_map(|a| el.string(a))
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default();
        let role = if el.subrole() == "AXSearchField" { "searchbox" } else { "" };
        let id = el.string("AXDOMIdentifier").unwrap_or_default();
        if !search_name(&name, role, "", &id, &window_title_norm(field.root.hwnd())) {
            crate::core::logx::info("FIELD", "no early search match; use visual plan");
            return None;
        }
        Some(field)
    }

    pub fn editor() -> Option<Self> {
        let root = current_browser()?;
        let element = focused_element(&root)?;
        if !matches!(element.role().as_str(), "AXTextField" | "AXTextArea" | "AXComboBox")
            || !in_web_page(&element)
        {
            return None;
        }
        let field = Self { element, root };
        field.valid().then_some(field)
    }

    pub fn valid(&self) -> bool {
        let el = &self.element;
        if focused_element(&self.root).as_ref() != Some(el)
            || el.subrole() == "AXSecureTextField"
            || el.bool("AXEnabled") == Some(false)
            || !el.settable("AXValue")
            || el.pid() != Some(self.root.pid)
        {
            return false;
        }
        let Some(r) = el.frame() else { return false };
        let [l, t, right, bottom] = self.root.rect;
        r.left >= l
            && r.top >= t
            && r.right <= right
            && r.bottom <= bottom
            && r.right > r.left
            && r.bottom > r.top
            && current_browser().as_ref() == Some(&self.root)
    }

    pub fn contains(&self, point: (i32, i32)) -> bool {
        self.element.frame().is_some_and(|r| r.contains(point))
    }

    pub fn matches(&self, text: &str) -> bool {
        self.valid() && self.element.string("AXValue").unwrap_or_default() == text
    }

    pub fn set(&self, text: &str) -> bool {
        self.valid() && self.element.set_string("AXValue", text)
    }
}

/// Depth-first search for the tab strip. Web pages are never entered, so a page's own tab
/// controls cannot be mistaken for browser tabs.
fn browser_tabs(el: &AxElement, depth: usize, budget: &mut usize) -> Vec<AxElement> {
    if depth == 0 || *budget == 0 {
        return Vec::new();
    }
    *budget -= 1;
    match el.role().as_str() {
        "AXWebArea" => Vec::new(),
        "AXTabGroup" => {
            let tabs = el.elements("AXTabs");
            if tabs.is_empty() { el.children() } else { tabs }
        }
        _ => el
            .children()
            .iter()
            .map(|c| browser_tabs(c, depth - 1, budget))
            .find(|t| !t.is_empty())
            .unwrap_or_default(),
    }
}

// Collect only the top browser tab row, never a page's own tab controls.
pub fn visible_tabs(ox: i32, oy: i32, w: i32, h: i32) -> Option<serde_json::Value> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let root = current_browser()?;
    let info = mac::window_info(root.hwnd())?;
    let win = mac::ax_window(&info)?;
    let title = win.string("AXTitle")?;
    let mut items = Vec::new();
    for el in browser_tabs(&win, 8, &mut 160).into_iter().take(80) {
        let Some(r) = el.frame() else { continue };
        if r.right - r.left < 12 || r.bottom <= r.top {
            continue;
        }
        let x = (r.left + r.right) / 2 - ox;
        let y = (r.top + r.bottom) / 2 - oy;
        if x < 0 || x >= w || y < 0 || y >= h {
            continue;
        }
        let active = el.bool("AXValue") == Some(true) || el.bool("AXSelected") == Some(true);
        let label: String = ["AXTitle", "AXDescription"]
            .iter()
            .filter_map(|a| el.string(a))
            .find(|s| !s.is_empty())
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(24)
            .collect();
        items.push((x * 1000 / w, y * 1000 / h, active, label));
    }
    items.sort_by_key(|q| q.0);
    if items.is_empty()
        || items.len() > 48
        || current_browser().as_ref() != Some(&root)
        || win.string("AXTitle")? != title
    {
        return None;
    }
    Some(serde_json::json!({"title": title, "items": items}))
}
