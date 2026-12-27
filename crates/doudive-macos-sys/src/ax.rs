use crate::ffi::*;
use anyhow::{ensure, Context, Result};
use doudive_vision::DisplayGeometry;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod ancestry;
mod attributes;
use attributes::*;
mod graphic;
mod range;
mod span;
pub use graphic::Graphic;
pub use span::local_change;
mod anchor;
pub use anchor::{hit_anchor, PointAnchor};
mod freshness;
pub use freshness::AxFreshness;
mod documents;
pub use documents::{open_documents, OpenDocument};
mod literal;
pub use literal::{visible_literal, LiteralIdentity};
mod page;
pub(crate) mod picker;
pub use page::jd::{JdAdvance, JdElement, JdElementKind, JdGrid, JdPager};
pub use page::list::{ListNode, ListPage, ListPager, ListRole};
pub use page::{public_route, Document};

/// A readable control from a macOS Accessibility snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReadableElement {
    pub id: String,
    pub role: String,
    pub title: String,
    pub value: String,
    pub focused: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// This snapshot cannot authorize input at this point. The observed
    /// application itself may still expose the control as enabled.
    #[serde(skip)]
    pub occluded: bool,
    /// On a non-actionable AXStaticText the only possible state is
    /// inherited from the enclosing native row's AXSelected attribute.
    #[serde(default)]
    pub checked: Option<bool>,
    pub cx: i32,
    pub cy: i32,
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

fn default_true() -> bool {
    true
}

/// Geometry of the document viewport in the same 0–1000 coordinate
/// system as the screenshot. Browser chrome is deliberately outside it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebPage {
    /// The web traversal was restricted to a live, topmost dialog.
    #[serde(default)]
    pub in_dialog: bool,
    pub bounds: [i32; 4],
    pub title: String,
    pub origin: String,
}
impl WebPage {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let [l, t, r, b] = self.bounds;
        x >= l as f64 && x <= r as f64 && y >= t as f64 && y <= b as f64
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AxSnapshot {
    /// At least one IPC read could not complete on the renderer's
    /// deadline. The caller can distinguish missing from absent.
    #[serde(skip)]
    pub incomplete: bool,
    pub app_name: String,
    pub app_pid: i32,
    pub elements: Vec<ReadableElement>,
    #[serde(default)]
    pub web: Option<WebPage>,
    #[serde(skip)]
    pub document: Option<Arc<Document>>,
    pub elapsed_ms: f64,
}

thread_local! {
    // A capture is synchronous, entirely on one blocking worker. Do not
    // share this signal between the observation and pre-input readers.
    static MISSED_READ:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
}

impl AxSnapshot {
    /// Formats a compact, high-signal `[AX_TREE]` summary with normalized [0..1000] centers
    /// and safe visible control state (values, toggles, disabled flags).
    pub fn to_prompt_text(&self, max_items: usize) -> String {
        self.prompt_with_references(max_items, |_| None)
    }
    /// Annotate only the static text actually printed within this prompt's
    /// budget. A reference is not an AX handle or an input target.
    pub fn prompt_with_references(
        &self,
        max_items: usize,
        mut mark: impl FnMut(&ReadableElement) -> Option<usize>,
    ) -> String {
        let mut out = format!(
            "[AX_TREE app={:?} count={}]\n",
            self.app_name,
            self.elements.len()
        );
        if let Some(web) = &self.web {
            out.push_str(&format!(
                "[WEB_PAGE {:?} {:?} bounds={:?}] 以下为网页可见内容，边界外是浏览器工具栏等。\n",
                web.origin, web.title, web.bounds
            ));
        }
        if self.elements.is_empty() {
            out.push_str("未读到控件，参照最新截图。");
            return out;
        }
        // Dense pages often finish with the navigation, modal or footer
        // buttons. Reserve room for controls before adding plain text.
        let controls = self
            .elements
            .iter()
            .filter(|e| e.role != "AXStaticText")
            .count();
        let mut text_left = max_items.saturating_sub(controls.min(max_items));
        if !self.incomplete
            && self
                .elements
                .iter()
                .any(|e| e.role == "AXButton" && e.title.is_empty() && e.enabled && !e.occluded)
        {
            out.push_str("无文字的按钮按图像找对应中心，gui_click 的 target 只写当前 id。\n");
        }
        let mut printed = 0;
        for el in &self.elements {
            if printed == max_items {
                break;
            }
            if el.role == "AXStaticText" {
                if text_left == 0 {
                    continue;
                }
                text_left -= 1;
            }
            printed += 1;
            if el.role == "AXStaticText" {
                out.push('·');
                if let Some(n) = mark(el) {
                    out.push_str(&format!("#{n}"));
                }
                let row = match el.checked {
                    Some(true) => " in_selected_row",
                    Some(false) => " in_unselected_row",
                    None => "",
                };
                out.push_str(&format!(" {:?} @{},{}{row}\n", el.title, el.cx, el.cy));
                continue;
            }
            let short_role = el.role.strip_prefix("AX").unwrap_or(&el.role);
            let foc = if el.focused { "*" } else { "" };
            let state_part = if let Some(chk) = el.checked {
                if chk {
                    " on".to_string()
                } else {
                    " off".to_string()
                }
            } else if !el.value.is_empty() {
                format!(" val=\"{}\"", truncate(&el.value, 36))
            } else if editable_role(&el.role) {
                " empty".to_string()
            } else {
                String::new()
            };
            let caption = if el.checked.is_some() && el.title.is_empty() && !el.value.is_empty() {
                format!(" row={:?}", truncate(&el.value, 82))
            } else {
                String::new()
            };
            let dis = if el.occluded {
                " [disabled] [遮挡，请先滚动]"
            } else if el.enabled {
                ""
            } else {
                " [disabled]"
            };
            out.push_str(&format!(
                "{}{} {} \"{}\" @({},{}){}{}{caption}\n",
                el.id,
                foc,
                short_role,
                truncate(&el.title, 44),
                el.cx,
                el.cy,
                state_part,
                dis
            ));
        }
        out
    }
}

// Use the model's requested control name, never the user's utterance, to
// resolve a stale point. No fuzzy/substring search or text-field values.
fn normalized_control_label(label: &str) -> String {
    let lowered: String = label
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '，' => ',',
            '：' => ':',
            '（' => '(',
            '）' => ')',
            '；' => ';',
            other => other,
        })
        .collect();
    for suffix in ["按钮", "输入框", "文本框", "链接", " button", " text field"] {
        if let Some(name) = lowered.strip_suffix(suffix).map(str::trim_end) {
            if name.chars().count() >= 2 {
                return name.to_owned();
            }
        }
    }
    lowered
}

impl HitTarget {
    pub(crate) fn matches_option(&self, pid: i32, option: &str) -> bool {
        self.pid == pid
            && !self.label.is_empty()
            && matches!(
                self.role.as_str(),
                "AXOption" | "AXMenuItem" | "AXStaticText" | "AXRow" | "AXCell" | "AXListBoxOption"
            )
            && norm_opt(&self.label) == norm_opt(option)
    }

    pub fn matches_name(&self, target: &str) -> bool {
        !self.label.is_empty()
            && normalized_control_label(&self.label) == normalized_control_label(target)
    }
}

fn parse_explicit_element_id(target: &str) -> (Option<&str>, &str) {
    let trimmed = target.trim();
    let is_el_id = |token: &str| {
        token
            .strip_prefix('e')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    if let Some((head, rest)) = trimmed.split_once(char::is_whitespace) {
        let id = head.trim_matches(['[', ']', ':', '：']);
        if is_el_id(id) {
            return (Some(id), rest.trim());
        }
    } else {
        let id = trimmed.trim_matches(['[', ']', ':', '：']);
        if is_el_id(id) {
            return (Some(id), "");
        }
    }
    (None, trimmed)
}

fn normalize_click_query(label: &str) -> String {
    let base = normalized_control_label(label);
    for suffix in [
        "标签",
        "选项",
        "菜单",
        "图标",
        "复选框",
        "单选框",
        "开关",
        " tab",
        " link",
        " item",
        " icon",
        " checkbox",
        " switch",
    ] {
        if let Some(name) = base.strip_suffix(suffix).map(str::trim_end) {
            if name.chars().count() >= 2 {
                return name.to_owned();
            }
        }
    }
    base
}

fn interactive_click_role(role: &str) -> bool {
    editable_role(role)
        || matches!(
            role,
            "AXButton"
                | "AXCheckBox"
                | "AXRadioButton"
                | "AXSwitch"
                | "AXLink"
                | "AXMenuButton"
                | "AXPopUpButton"
                | "AXTab"
                | "AXMenuItem"
                | "AXOption"
                | "AXListBoxOption"
                | "AXDisclosureTriangle"
        )
}

fn click_target_role_eligible(role: &str) -> bool {
    interactive_click_role(role) || matches!(role, "AXRow" | "AXCell" | "AXStaticText")
}

fn label_overlap_score(query: &str, candidate: &str) -> f64 {
    if query.is_empty() || candidate.is_empty() {
        return 0.0;
    }
    if query == candidate {
        return 1.0;
    }
    let q_chars = query.chars().count();
    let c_chars = candidate.chars().count();
    let min_chars = q_chars.min(c_chars);
    if min_chars >= 2 && (candidate.contains(query) || query.contains(candidate)) {
        let ratio = min_chars as f64 / q_chars.max(c_chars) as f64;
        return 0.6 + 0.4 * ratio;
    }
    // Word-level overlap (ASCII / space-delimited words >= 2 chars)
    fn split_words(s: &str) -> Vec<&str> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 2)
            .collect()
    }
    let q_words = split_words(query);
    let c_words = split_words(candidate);
    if !q_words.is_empty() && !c_words.is_empty() {
        let matched = q_words
            .iter()
            .filter(|qw| c_words.iter().any(|cw| cw == *qw || cw.contains(*qw)))
            .count();
        if matched > 0 {
            let ratio = matched as f64 / q_words.len() as f64;
            if ratio >= 0.5 {
                return 0.45 + 0.35 * ratio;
            }
        }
    }
    // CJK character overlap for queries of length >= 2 (e.g. "系统偏好" vs "系统设置")
    let q_cjk: Vec<char> = query
        .chars()
        .filter(|c| !c.is_ascii() && c.is_alphanumeric())
        .collect();
    if q_cjk.len() >= 2 {
        let matched = q_cjk.iter().filter(|&&ch| candidate.contains(ch)).count();
        if matched >= 2 {
            let ratio = matched as f64 / q_cjk.len() as f64;
            if ratio >= 0.5 {
                return 0.45 + 0.30 * ratio;
            }
        }
    }
    0.0
}

impl AxSnapshot {
    /// None means there is no unique, appropriate and visible AX target.
    pub fn unique_control(&self, target: &str, field: bool) -> Option<&ReadableElement> {
        let name = normalized_control_label(target);
        if name.chars().count() < 2 {
            return None;
        }
        let mut matches = self.elements.iter().filter(|element| {
            let role = element.role.as_str();
            let eligible = editable_role(role)
                || (!field
                    && matches!(
                        role,
                        "AXButton"
                            | "AXCheckBox"
                            | "AXRadioButton"
                            | "AXLink"
                            | "AXMenuButton"
                            | "AXPopUpButton"
                            | "AXTab"
                            | "AXMenuItem"
                    ));
            eligible && element.enabled && normalized_control_label(&element.title) == name
        });
        let one = matches.next()?;
        matches.next().is_none().then_some(one)
    }

    /// Broad AX target snapping to correct VLM click coordinate offsets using 4 priority tiers:
    /// 1. Explicit element ID (`e12`, `e12 保存`)
    /// 2. Normalized exact title match (nearest within 220 normalized units)
    /// 3. Substring / word overlap match within 160 normalized units
    /// 4. Expanded bounding box (`+18/1000`) containing `(nx, ny)` with label overlap
    ///    (or smallest strictly containing interactive control if target is empty).
    pub fn find_click_target(&self, target: &str, nx: f64, ny: f64) -> Option<&ReadableElement> {
        if !nx.is_finite() || !ny.is_finite() {
            return None;
        }
        let (explicit_id, raw_label) = parse_explicit_element_id(target);
        let norm_query = normalize_click_query(raw_label);
        let dist = |el: &ReadableElement| (el.cx as f64 - nx).hypot(el.cy as f64 - ny);
        let eligible = |el: &&ReadableElement| {
            el.enabled
                && !el.occluded
                && click_target_role_eligible(&el.role)
                && el.cx >= 0
                && el.cy >= 0
        };

        // Tier 1: Explicit element ID (e.g. "e12" or "e12 保存")
        if let Some(id) = explicit_id {
            if let Some(el) = self.elements.iter().filter(eligible).find(|e| e.id == id) {
                let candidate = normalize_click_query(&el.title);
                let label_ok = norm_query.is_empty()
                    || candidate.is_empty()
                    || label_overlap_score(&norm_query, &candidate) >= 0.45
                    || dist(el) <= 260.0;
                if label_ok {
                    return Some(el);
                }
            }
        }

        // Tier 2: Normalized exact title match, nearest within 220 normalized units
        if !norm_query.is_empty() {
            let mut best: Option<(&ReadableElement, bool, f64)> = None;
            for el in self.elements.iter().filter(eligible) {
                if el.title.is_empty() || normalize_click_query(&el.title) != norm_query {
                    continue;
                }
                let d = dist(el);
                if d > 220.0 {
                    continue;
                }
                let inter = interactive_click_role(&el.role);
                let better = match best {
                    None => true,
                    Some((_, best_inter, best_d)) => {
                        (inter && !best_inter) || (inter == best_inter && d < best_d)
                    }
                };
                if better {
                    best = Some((el, inter, d));
                }
            }
            if let Some((el, _, _)) = best {
                return Some(el);
            }
        }

        // Tier 3: Substring / word overlap match within 160 normalized units
        if norm_query.chars().count() >= 2 {
            let mut best: Option<(&ReadableElement, bool, f64, f64)> = None;
            for el in self.elements.iter().filter(eligible) {
                if el.title.is_empty() {
                    continue;
                }
                let d = dist(el);
                if d > 160.0 {
                    continue;
                }
                let score = label_overlap_score(&norm_query, &normalize_click_query(&el.title));
                if score < 0.45 {
                    continue;
                }
                let inter = interactive_click_role(&el.role);
                let better = match best {
                    None => true,
                    Some((_, bi, bs, bd)) => {
                        (inter && !bi)
                            || (inter == bi
                                && (score > bs + 0.05 || ((score - bs).abs() <= 0.05 && d < bd)))
                    }
                };
                if better {
                    best = Some((el, inter, score, d));
                }
            }
            if let Some((el, _, _, _)) = best {
                return Some(el);
            }
        }

        // Tier 4: Expanded bounding box (+18/1000) containing (nx, ny) + word overlap
        let pad = 18.0;
        let mut best: Option<(&ReadableElement, bool, f64, f64)> = None;
        for el in self.elements.iter().filter(eligible) {
            if el.x2 <= el.x1 || el.y2 <= el.y1 {
                continue;
            }
            if norm_query.is_empty() {
                if !interactive_click_role(&el.role) {
                    continue;
                }
                if nx < el.x1 as f64 || nx > el.x2 as f64 || ny < el.y1 as f64 || ny > el.y2 as f64
                {
                    continue;
                }
                let area = ((el.x2 - el.x1) as f64) * ((el.y2 - el.y1) as f64);
                let better = match best {
                    None => true,
                    Some((_, _, _, best_area)) => area < best_area,
                };
                if better {
                    best = Some((el, true, 1.0, area));
                }
                continue;
            }
            if nx < el.x1 as f64 - pad
                || nx > el.x2 as f64 + pad
                || ny < el.y1 as f64 - pad
                || ny > el.y2 as f64 + pad
            {
                continue;
            }
            let title_score = label_overlap_score(&norm_query, &normalize_click_query(&el.title));
            let val_score = if el.value.is_empty() || el.value == "[secure]" {
                0.0
            } else {
                label_overlap_score(&norm_query, &normalize_click_query(&el.value))
            };
            let score = title_score.max(val_score);
            if score <= 0.0 {
                continue;
            }
            let inter = interactive_click_role(&el.role);
            let d = dist(el);
            let better = match best {
                None => true,
                Some((_, bi, bs, bd)) => {
                    (inter && !bi) || (inter == bi && (score > bs || (score == bs && d < bd)))
                }
            };
            if better {
                best = Some((el, inter, score, d));
            }
        }
        best.map(|(el, _, _, _)| el)
    }

    /// Strict, unique high-confidence AX control lookup for zero-VLM instant voice clicks.
    /// Returns `Some(el)` only when a single visible, enabled interactive control uniquely
    /// matches `label` (exact normalized match first, then unique substring match for >=2 chars).
    pub fn instant_voice_target(&self, label: &str) -> Option<&ReadableElement> {
        let (_, raw_label) = parse_explicit_element_id(label);
        let norm = normalize_click_query(raw_label);
        if norm.chars().count() < 2 {
            return None;
        }
        let interactive = |el: &&ReadableElement| {
            el.enabled
                && !el.occluded
                && interactive_click_role(&el.role)
                && !el.title.is_empty()
                && el.cx >= 0
                && el.cy >= 0
        };

        // Pass 1: exact normalized title match (must be strictly unique).
        let mut exact = self
            .elements
            .iter()
            .filter(interactive)
            .filter(|el| normalize_click_query(&el.title) == norm);
        if let Some(first) = exact.next() {
            return exact.next().is_none().then_some(first);
        }

        // Pass 2: unique substring containment match (e.g. voice names a distinct headline/item).
        let mut contains = self
            .elements
            .iter()
            .filter(interactive)
            .filter(|el| normalize_click_query(&el.title).contains(&norm));
        let first = contains.next()?;
        contains.next().is_none().then_some(first)
    }
}

struct RetainedAx(AXUIElementRef);
unsafe impl Send for RetainedAx {}
unsafe impl Sync for RetainedAx {}

impl Drop for RetainedAx {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0 as CFTypeRef) };
        }
    }
}

/// Retain the actual window object, never the title. Matching by title would
/// confuse two untitled documents and break on a normal unsaved-change mark.
pub struct FocusWindow {
    pid: i32,
    window: RetainedAx,
    bounds: Option<(f64, f64, f64, f64)>,
}

impl FocusWindow {
    fn window_with_timeout(pid: i32, timeout_secs: f32) -> Option<RetainedAx> {
        if pid <= 0 || pid == std::process::id() as i32 {
            return None;
        }
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(pid));
            if app.0.is_null() {
                return None;
            }
            AXUIElementSetMessagingTimeout(app.0, timeout_secs);
            copy_ax_attr(app.0, "AXFocusedWindow")
                .or_else(|| copy_ax_attr(app.0, "AXMainWindow"))
                .map(RetainedAx)
        }
    }
    fn window(pid: i32) -> Option<RetainedAx> {
        Self::window_with_timeout(pid, 0.040)
    }
    pub fn capture(pid: i32) -> Option<Arc<Self>> {
        let window = Self::window(pid).or_else(|| Self::window_with_timeout(pid, 0.140))?;
        let bounds = unsafe {
            AXUIElementSetMessagingTimeout(window.0, 0.080);
            copy_frame_attrs(window.0)
        };
        Some(Arc::new(Self {
            pid,
            window,
            bounds,
        }))
    }
    pub fn normalized_bounds(&self, geom: DisplayGeometry) -> Option<[i32; 4]> {
        let (x, y, w, h) = self.bounds?;
        let (l, t) = geom.logical_to_norm(x, y);
        let (r, b) = geom.logical_to_norm(x + w, y + h);
        Some([
            l.ceil() as i32,
            t.ceil() as i32,
            r.floor() as i32,
            b.floor() as i32,
        ])
    }
    pub(super) fn is_sheet_or_dialog(el: AXUIElementRef) -> bool {
        unsafe {
            AXUIElementSetMessagingTimeout(el, 0.080);
            let role = copy_string_attr(el, "AXRole").unwrap_or_default();
            if role == "AXSheet" {
                return true;
            }
            let subrole = copy_string_attr(el, "AXSubrole").unwrap_or_default();
            matches!(
                subrole.as_str(),
                "AXDialog" | "AXSystemDialog" | "AXFloatingWindow"
            )
        }
    }
    /// True when `candidate` is an attached modal sheet/dialog (such as macOS
    /// NSSavePanel after Cmd+S) belonging to `owner` inside `pid`.
    pub(super) fn attached_dialog_of(
        pid: i32,
        candidate: AXUIElementRef,
        owner: AXUIElementRef,
    ) -> bool {
        if !Self::is_sheet_or_dialog(candidate) {
            return false;
        }
        unsafe {
            if copy_ax_attr(candidate, "AXParent")
                .map(RetainedAx)
                .is_some_and(|parent| CFEqual(parent.0, owner))
            {
                return true;
            }
            let app = RetainedAx(AXUIElementCreateApplication(pid));
            if !app.0.is_null() {
                AXUIElementSetMessagingTimeout(app.0, 0.100);
                if copy_ax_attr(app.0, "AXMainWindow")
                    .map(RetainedAx)
                    .is_some_and(|main| CFEqual(main.0, owner))
                {
                    return true;
                }
            }
        }
        false
    }
    /// A process can show multiple windows with identical names and geometry.
    pub fn same_window(&self, other: &Self) -> bool {
        self.pid == other.pid
            && (unsafe { CFEqual(self.window.0, other.window.0) }
                || Self::attached_dialog_of(self.pid, other.window.0, self.window.0)
                || Self::attached_dialog_of(self.pid, self.window.0, other.window.0))
    }
    /// None means the process did not answer. A positive mismatch is a
    /// different window and must not be retried as a transient error.
    pub fn matches_focus(&self) -> Option<bool> {
        // Rendering a busy WebKit window or spawning an out-of-process AppKit
        // Save/Open sheet can temporarily exhaust the 40ms AX budget. Retry
        // only the unavailable read with a wider budget (matching Document),
        // never a positive mismatch or an app switch. Compare retained objects.
        let current = Self::window(self.pid).or_else(|| {
            #[cfg(feature = "desktop-check")]
            eprintln!("SURFACE retry unavailable attribute");
            std::thread::sleep(std::time::Duration::from_millis(14));
            Self::window_with_timeout(self.pid, 0.140)
        });
        current.map(|other| {
            let exact = unsafe { CFEqual(other.0, self.window.0) };
            exact || Self::attached_dialog_of(self.pid, other.0, self.window.0)
        })
    }
    /// Verify both this window's focus and `doc`'s live identity in one
    /// `AXFocusedWindow` read whenever both refer to the exact same window.
    pub fn matches_focused_document(&self, doc: &Document) -> Option<bool> {
        if !doc.same_window_handle(self.pid, self.window.0) {
            return None;
        }
        Some(doc.is_current())
    }
    pub fn still_focused(&self) -> bool {
        self.matches_focus() == Some(true)
    }
    pub fn is_dialog(&self) -> bool {
        Self::is_sheet_or_dialog(self.window.0)
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.bounds
            .is_some_and(|(l, t, w, h)| x >= l && x < l + w && y >= t && y < t + h)
    }
}

/// Plain table cells are evidence for an otherwise unlabelled choice.
/// They must never be addressable by a model-supplied element id.
struct RowCell {
    node: RetainedAx,
    value: String,
    center: (f64, f64),
}

impl RowCell {
    unsafe fn is_current(&self) -> bool {
        let el = self.node.0;
        if copy_string_attr(el, "AXRole").as_deref() != Some("AXStaticText")
            || protected_content(el)
            || copy_bool_attr(el, "AXHidden") == Some(true)
        {
            return false;
        }
        let Some((x, y, w, h)) = copy_frame_attrs(el) else {
            return false;
        };
        w > 0.
            && h > 0.
            && (x + w / 2. - self.center.0).abs() < 4.
            && (y + h / 2. - self.center.1).abs() < 4.
            && copy_string_attr(el, "AXValue").is_some_and(|v| v.trim() == self.value)
    }
}

/// Opaque handle for comparing a control across two independent reads.
/// No actions can be executed through this handle.
pub struct ControlIdentity {
    element: RetainedAx,
}
const AX_VALUE_READBACK_TIMEOUT_MS: u64 = 140;

fn interpret_press_error(err: AXError) -> Result<bool> {
    const INVALID_ELEMENT: AXError = -25202;
    const ACTION_UNSUPPORTED: AXError = -25206;
    const NOT_IMPLEMENTED: AXError = -25208;
    if err == kAXErrorSuccess {
        return Ok(true);
    }
    if err == ACTION_UNSUPPORTED || err == NOT_IMPLEMENTED {
        return Ok(false);
    }
    if err == INVALID_ELEMENT {
        anyhow::bail!("无障碍控件已失效，请改用坐标点击 (AX {err})");
    }
    if err == kAXErrorCannotComplete {
        anyhow::bail!(
            "目标控件已变化或可能已触发弹窗/阻塞主线程，无障碍按下未确认，请先重新观察画面勿盲目重试 (AX {err})"
        );
    }
    anyhow::bail!("目标控件已变化，无障碍按下未确认，请改用坐标点击 (AX {err})")
}

unsafe fn press_once(element: AXUIElementRef) -> Result<bool> {
    let press = cfstring_new("AXPress");
    let err = AXUIElementPerformAction(element, press);
    CFRelease(press as CFTypeRef);
    interpret_press_error(err)
}

impl ControlIdentity {
    /// The caller has just verified the focused window, document, label and
    /// current field value. An unsupported action alone can fall back to
    /// pointer input. An uncertain delivery or a changed hit must stop.
    pub fn press_at(
        &self,
        x: f64,
        y: f64,
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<bool> {
        unsafe {
            let target = self.element.0;
            let Some(hit) = element_at(x, y) else {
                return Err(crate::input::StaleClick.into());
            };
            let same = CFEqual(hit.0, target)
                || copy_ax_attr(hit.0, "AXParent")
                    .map(RetainedAx)
                    .is_some_and(|p| CFEqual(p.0, target));
            let (role_ok, enabled_ok) = if let Some((role, enabled)) = press_meta(target) {
                (
                    role == "AXButton",
                    enabled.or_else(|| copy_bool_attr(target, "AXEnabled")) != Some(false),
                )
            } else {
                (
                    copy_string_attr(target, "AXRole").as_deref() == Some("AXButton"),
                    copy_bool_attr(target, "AXEnabled") != Some(false),
                )
            };
            if !same || !role_ok || !enabled_ok {
                return Err(crate::input::StaleClick.into());
            }
            ensure!(
                !aborted.load(std::sync::atomic::Ordering::Acquire),
                "操作已中止"
            );
            press_once(target)
        }
    }

    /// Pointing at a native control is read-only. Even if a different AX
    /// attribute timed out, the exact retained object, role and visible label
    /// can be confirmed with a bounded hit test. This does not authorize input.
    pub fn visible_at(&self, point: (f64, f64), pid: i32, role: &str, name: &str) -> bool {
        let Some(hit) = element_at(point.0, point.1) else {
            return false;
        };
        unsafe {
            CFEqual(self.element.0, hit.0)
                && inspect_target_with_timeout(hit.0, 0.04).is_some_and(|target| {
                    target.pid == pid && target.role == role && target.label.trim() == name.trim()
                })
        }
    }

    /// Compare the live keyboard owner without copying any of its text.
    pub fn owns_focus(&self, focus: &FocusedText) -> bool {
        focus
            .owner
            .as_ref()
            .is_some_and(|h| unsafe { CFEqual(self.element.0, h.0) })
    }

    pub fn matches(&self, ax: &AxEngine, control: &ReadableElement) -> bool {
        ax.handles
            .lock()
            .get(&control.id)
            .is_some_and(|h| unsafe { CFEqual(self.element.0, h.element.0) })
    }
}

/// A same-site result is only valid on its original page and while the
/// point still resolves to the very same element with the same URL. Avoid
/// keeping the URL in telemetry or in the model conversation.
pub struct PublicLink {
    element: RetainedAx,
    destination: url::Url,
    document: Arc<Document>,
    name: String,
}
impl PublicLink {
    pub fn validates(&self, x: f64, y: f64) -> bool {
        if !self.document.is_current() {
            return false;
        }
        unsafe {
            let Some(actual) = element_at(x, y) else {
                return false;
            };
            let target = self.element.0;
            let same = CFEqual(target, actual.0)
                || copy_ax_attr(actual.0, "AXParent")
                    .map(RetainedAx)
                    .is_some_and(|parent| CFEqual(target, parent.0));
            if !same {
                return false;
            }
            let (name, enabled_ok) = if let Some(meta) = target_meta(target) {
                let name = meta.title.unwrap_or_else(|| {
                    if meta.title_complete {
                        title_from_label_element(target)
                    } else {
                        control_name(target)
                    }
                });
                let enabled_ok =
                    meta.enabled.or_else(|| copy_bool_attr(target, "AXEnabled")) != Some(false);
                (name, enabled_ok)
            } else {
                (
                    control_name(target),
                    copy_bool_attr(target, "AXEnabled") != Some(false),
                )
            };
            name == self.name
                && enabled_ok
                && element_url(target).as_ref() == Some(&self.destination)
        }
    }
}
struct ControlHandle {
    range: Option<(f64, f64)>,
    element: RetainedAx,
    native_search: bool,
    // Prompt-facing values are trimmed. An editor containing only
    // whitespace must never compare equal to an empty one.
    padding: Option<String>,
    viewport: Option<[i32; 4]>,
    row: Vec<RowCell>,
}

// Both kinds of references share an immutable generation. A graphic is
// never reachable through an element ID, an AXPress or a form plan.
#[derive(Default)]
struct References {
    controls: HashMap<String, ControlHandle>,
    graphics: graphic::Graphics,
}
impl std::ops::Deref for References {
    type Target = HashMap<String, ControlHandle>;
    fn deref(&self) -> &Self::Target {
        &self.controls
    }
}

/// Time in each AX pass. This contains no screen data or element names.
#[derive(Clone, Copy, Default)]
pub struct ReadTimings {
    pub discovery: Duration,
    pub probe: Duration,
    pub traversal: Duration,
}

#[derive(Debug, Clone)]
struct StableControlEntry {
    id: String,
    app_pid: i32,
    role: String,
    title: String,
    cx: i32,
    cy: i32,
}

#[derive(Default, Clone)]
struct StableIdBook {
    last_pid: i32,
    entries: Vec<StableControlEntry>,
}

impl StableIdBook {
    /// Assigns monotonically increasing, never-reused IDs (`e1`, `e2`, ...) while preserving the
    /// SAME ID when an identical control stays in place across consecutive snapshots of the same
    /// application (`app_pid`, `role`, `title`, and normalized center within `<= 28`, or `<= 12`
    /// for untitled controls). Any vanished control's ID is retired forever so a newly appearing
    /// button at the same coordinates can NEVER inherit a stale ID.
    fn assign(
        &mut self,
        app_pid: i32,
        elements: &mut [ReadableElement],
        handles: &mut HashMap<String, ControlHandle>,
        next_id: &std::sync::atomic::AtomicUsize,
    ) {
        let same_app = app_pid > 0 && app_pid == self.last_pid;
        let mut claimed = vec![false; self.entries.len()];
        let mut renumbered = HashMap::with_capacity(handles.len());
        let mut next_entries = Vec::with_capacity(elements.len());

        for el in elements.iter_mut() {
            let old_id = el.id.clone();
            let handle = handles.remove(&old_id);
            let max_dist = if el.title.trim().is_empty() { 12 } else { 28 };
            let reused_id = if same_app {
                let mut best: Option<(usize, i32)> = None;
                for (idx, prev) in self.entries.iter().enumerate() {
                    if claimed[idx]
                        || prev.app_pid != app_pid
                        || prev.role != el.role
                        || prev.title != el.title
                    {
                        continue;
                    }
                    let dist = (prev.cx - el.cx).abs().max((prev.cy - el.cy).abs());
                    if dist <= max_dist && best.is_none_or(|(_, bd)| dist < bd) {
                        best = Some((idx, dist));
                    }
                }
                best.map(|(idx, _)| {
                    claimed[idx] = true;
                    self.entries[idx].id.clone()
                })
            } else {
                None
            };
            let assigned = reused_id.unwrap_or_else(|| {
                let n = next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                format!("e{n}")
            });
            el.id = assigned.clone();
            if let Some(h) = handle {
                renumbered.insert(assigned.clone(), h);
            }
            next_entries.push(StableControlEntry {
                id: assigned,
                app_pid,
                role: el.role.clone(),
                title: el.title.clone(),
                cx: el.cx,
                cy: el.cy,
            });
        }
        *handles = renumbered;
        self.last_pid = app_pid;
        self.entries = next_entries;
    }
}

type MenuCacheMap = HashMap<i32, (Instant, Option<String>)>;

/// Thread-safe cache of live AXUIElement handles from the latest snapshot,
/// enabling direct Background-mode `ax_press("e12")` without moving the user's mouse!
#[derive(Clone, Default)]
pub struct AxEngine {
    native_container: Option<fn(i32, &str) -> bool>,
    handles: Arc<Mutex<Arc<References>>>,
    woken_pids: Arc<Mutex<HashMap<i32, Option<Instant>>>>,
    menu_cache: Arc<Mutex<MenuCacheMap>>,
    stable_ids: Arc<Mutex<StableIdBook>>,
    next_id: Arc<std::sync::atomic::AtomicUsize>,
    input: Arc<std::sync::atomic::AtomicUsize>,
}

/// Shared by isolated observers of this job, never by unrelated jobs.
/// This is an advisory scheduling signal. It cannot authorize input.
#[must_use]
pub struct InputPriority(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for InputPriority {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

// A missing system hit is a transport/busy condition. When AX returned
// an object, even an unresponsive *different* object, the evidence is
// contradictory. Never wait out a replacement, cover, or changed value.
// The closure only reads. Focus changes, edits and input never run here.
fn probe_before_edit(
    aborted: &std::sync::atomic::AtomicBool,
    mut probe: impl FnMut() -> Result<(), &'static str>,
) -> Result<bool, &'static str> {
    use std::sync::atomic::Ordering;
    let start = Instant::now();
    for delay in [0, 12, 27] {
        if aborted.load(Ordering::Acquire) {
            return Err("操作已中止");
        }
        if delay > 0 {
            if start.elapsed() >= Duration::from_millis(130) {
                break;
            }
            std::thread::sleep(Duration::from_millis(delay));
            if aborted.load(Ordering::Acquire) {
                return Err("操作已中止");
            }
        }
        match probe() {
            Ok(()) if aborted.load(Ordering::Acquire) => return Err("操作已中止"),
            Ok(()) => return Ok(delay != 0),
            Err("命中点无响应") => continue,
            Err(other) => return Err(other),
        }
    }
    Err("命中点无响应")
}

impl AxEngine {
    /// True means the target took a second observation. Any separate
    /// source used in an exact copy must then be checked again.
    pub fn check_field_for_edit(
        &self,
        expected: &ReadableElement,
        x: f64,
        y: f64,
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<bool, &'static str> {
        let mut timeout = 0.05;
        probe_before_edit(aborted, || {
            let allowed = std::mem::replace(&mut timeout, 0.13);
            self.field_at_timeout(expected, x, y, allowed)
        })
    }

    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_native_container(mut self, check: fn(i32, &str) -> bool) -> Self {
        self.native_container = Some(check);
        self
    }

    /// Reads and caches (20s per PID) a compact, privacy-safe summary of the frontmost macOS
    /// application's live `AXMenuBar` commands and exact `gui_hotkey` shortcuts (e.g.
    /// `显示: 主屏幕(cmd+1), App 切换器(cmd+2), 放大(cmd+plus)`).
    ///
    /// Completely app-agnostic (zero hardcoded app rules): gives any VLM immediate visibility into
    /// native macOS commands & keyboard shortcuts for any app, including zero-AX / mirrored windows.
    pub fn menu_shortcuts_summary(&self, pid: i32) -> Option<String> {
        if pid <= 0 {
            return None;
        }
        const MENU_CACHE_TTL: Duration = Duration::from_secs(20);
        {
            let cache = self.menu_cache.lock();
            if let Some((at, cached)) = cache.get(&pid) {
                if at.elapsed() < MENU_CACHE_TTL {
                    return cached.clone();
                }
            }
        }
        let summary = unsafe { read_app_menu_shortcuts_bounded(pid, Duration::from_millis(45)) };
        let mut cache = self.menu_cache.lock();
        if cache.len() > 24 {
            cache.retain(|_, (at, _)| at.elapsed() < MENU_CACHE_TTL);
        }
        cache.insert(pid, (Instant::now(), summary.clone()));
        summary
    }

    /// Triggers an enabled native macOS menu bar item of `pid` by path (e.g. `"显示 > 主屏幕"`,
    /// `"文件 > 导出为 PDF"`, or a unique item title) via `AXPress` on an isolated worker thread
    /// with a hard `900ms` timeout so modal sheets (Print / Save As) can NEVER hang the executor.
    pub fn trigger_menu_item_by_path(&self, pid: i32, path: &str) -> Result<String> {
        trigger_menu_item_by_path_isolated(pid, path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuEntryMeta {
    pub path: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MenuMatchResult {
    Found(usize),
    Ambiguous(Vec<String>),
    Disabled(String),
    NotFound(Vec<String>),
}

/// Blocks obviously irreversible destructive menu bar commands unless triggered explicitly
/// through normal confirmed interaction.
pub(crate) fn is_destructive_menu_item(title: &str) -> bool {
    let low = title.trim().to_ascii_lowercase();
    let t = title.trim();
    t.contains("清空废纸篓")
        || t.contains("清倒废纸篓")
        || t.contains("删除全部")
        || t.contains("全部删除")
        || t.contains("抹掉")
        || t.contains("重置所有")
        || t.contains("注销")
        || t.contains("关机")
        || t.contains("重新启动")
        || low.contains("empty trash")
        || low.contains("delete all")
        || low.contains("erase all")
        || low.contains("shut down")
        || low.contains("log out")
        || low.contains("sign out")
}

fn normalize_menu_token(s: &str) -> String {
    s.trim()
        .trim_end_matches(['…', '.', ' '])
        .to_ascii_lowercase()
}

/// Matches a requested menu path (`"文件 > 导出为 PDF"`, `"显示/主屏幕"`, or unique item title)
/// against live menu bar entries, preferring enabled exact matches and returning clear candidates
/// on ambiguity or miss.
pub(crate) fn match_menu_item_path(asked: &str, entries: &[MenuEntryMeta]) -> MenuMatchResult {
    let parts: Vec<String> = asked
        .split(['>', '→', '▸', '›', '/'])
        .map(normalize_menu_token)
        .filter(|p| !p.is_empty())
        .collect();
    let Some(leaf) = parts.last() else {
        return MenuMatchResult::NotFound(Vec::new());
    };
    let matches_way = |way: &[String], entry: &MenuEntryMeta| -> bool {
        let Some(entry_leaf) = entry.path.last() else {
            return false;
        };
        if normalize_menu_token(entry_leaf) != *way.last().unwrap() {
            return false;
        }
        if way.len() == 1 {
            return true;
        }
        let mut cursor = 0usize;
        let parents = &entry.path[..entry.path.len().saturating_sub(1)];
        for want_parent in &way[..way.len() - 1] {
            let found = parents[cursor..]
                .iter()
                .position(|p| normalize_menu_token(p) == *want_parent);
            match found {
                Some(rel) => cursor += rel + 1,
                None => return false,
            }
        }
        true
    };

    let mut matched: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| matches_way(&parts, e))
        .map(|(i, _)| i)
        .collect();
    if matched.is_empty() && parts.len() > 1 {
        let leaf_only: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| matches_way(std::slice::from_ref(leaf), e))
            .map(|(i, _)| i)
            .collect();
        if leaf_only.len() == 1 {
            matched = leaf_only;
        }
    }
    if matched.is_empty() {
        let similar: Vec<String> = entries
            .iter()
            .filter(|e| {
                e.enabled
                    && e.path.last().is_some_and(|t| {
                        let nt = normalize_menu_token(t);
                        nt.contains(leaf.as_str()) || leaf.contains(nt.as_str())
                    })
            })
            .take(5)
            .map(|e| e.path.join(" > "))
            .collect();
        return MenuMatchResult::NotFound(similar);
    }
    let enabled: Vec<usize> = matched
        .iter()
        .copied()
        .filter(|&i| entries[i].enabled)
        .collect();
    if enabled.is_empty() {
        return MenuMatchResult::Disabled(entries[matched[0]].path.join(" > "));
    }
    if enabled.len() == 1 {
        return MenuMatchResult::Found(enabled[0]);
    }
    MenuMatchResult::Ambiguous(
        enabled
            .into_iter()
            .take(5)
            .map(|i| entries[i].path.join(" > "))
            .collect(),
    )
}

/// Executes an `AXPress` on a matched native macOS menu bar item of `pid` inside an isolated
/// thread bounded by `900ms`, preventing modal dialogs (Print / Save As) from deadlocking.
pub fn trigger_menu_item_by_path_isolated(pid: i32, path: &str) -> Result<String> {
    anyhow::ensure!(pid > 0, "前台应用 PID 无效");
    let trimmed = path.trim();
    anyhow::ensure!(!trimmed.is_empty(), "菜单路径不能为空");
    anyhow::ensure!(
        !is_destructive_menu_item(trimmed),
        "已阻止直接触发高危破坏性菜单项「{trimmed}」，请先向用户确认"
    );

    let path_owned = trimmed.to_owned();
    let (tx, rx) = std::sync::mpsc::channel::<Result<String>>();
    std::thread::Builder::new()
        .name("doudive-menu-press".into())
        .spawn(move || {
            let res = unsafe { trigger_menu_item_ax_sync(pid, &path_owned) };
            let _ = tx.send(res);
        })
        .map_err(|e| anyhow::anyhow!("无法创建菜单执行线程: {e}"))?;

    match rx.recv_timeout(Duration::from_millis(900)) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(format!(
            "Triggered menu \"{trimmed}\" (app did not reply within 900ms — likely opened a modal dialog; inspect updated screen before retrying)"
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            anyhow::bail!("菜单触发线程异常退出")
        }
    }
}

unsafe fn collect_menu_entries_recursive(
    menu_el: AXUIElementRef,
    prefix: &[String],
    depth: usize,
    t0: Instant,
    budget: Duration,
    entries: &mut Vec<(MenuEntryMeta, RetainedAx)>,
) {
    if depth > 2 || t0.elapsed() >= budget || entries.len() >= 240 {
        return;
    }
    let Some(mi_arr) = copy_raw_attr(menu_el, "AXChildren") else {
        return;
    };
    if CFGetTypeID(mi_arr) == CFArrayGetTypeID() {
        let count = CFArrayGetCount(mi_arr as CFArrayRef).min(48);
        for i in 0..count {
            if t0.elapsed() >= budget || entries.len() >= 240 {
                break;
            }
            let Some(mi) = child_at(mi_arr, i) else {
                continue;
            };
            let title = copy_string_attr(mi, "AXTitle").unwrap_or_default();
            let title = title.trim().to_owned();
            if title.is_empty() || !is_safe_menu_item_title(&title) {
                continue;
            }
            let enabled = copy_bool_attr(mi, "AXEnabled").unwrap_or(true);
            let mut full_path = prefix.to_vec();
            full_path.push(title);

            // Check if this item owns a submenu (`AXMenu` child).
            let mut descended = false;
            if depth < 2 {
                if let Some(sub_kids) = copy_raw_attr(mi, "AXChildren") {
                    if CFGetTypeID(sub_kids) == CFArrayGetTypeID()
                        && CFArrayGetCount(sub_kids as CFArrayRef) > 0
                    {
                        if let Some(sub_menu) = child_at(sub_kids, 0) {
                            collect_menu_entries_recursive(
                                sub_menu,
                                &full_path,
                                depth + 1,
                                t0,
                                budget,
                                entries,
                            );
                            descended = true;
                        }
                    }
                    CFRelease(sub_kids);
                }
            }
            if !descended {
                CFRetain(mi as CFTypeRef);
                entries.push((
                    MenuEntryMeta {
                        path: full_path,
                        enabled,
                    },
                    RetainedAx(mi),
                ));
            }
        }
    }
    CFRelease(mi_arr);
}

unsafe fn trigger_menu_item_ax_sync(pid: i32, path: &str) -> Result<String> {
    let app = AXUIElementCreateApplication(pid);
    if app.is_null() {
        anyhow::bail!("无法连接应用 AX 接口 (pid={pid})");
    }
    let _app_guard = RetainedAx(app);
    AXUIElementSetMessagingTimeout(app, 0.40);

    let Some(bar) = copy_ax_attr(app, "AXMenuBar").map(RetainedAx) else {
        anyhow::bail!("当前应用未暴露原生菜单栏");
    };
    let Some(bar_kids) = copy_raw_attr(bar.0, "AXChildren") else {
        anyhow::bail!("无法读取应用菜单栏项目");
    };
    let t0 = Instant::now();
    let budget = Duration::from_millis(320);
    let mut entries: Vec<(MenuEntryMeta, RetainedAx)> = Vec::new();
    if CFGetTypeID(bar_kids) == CFArrayGetTypeID() {
        let bar_count = CFArrayGetCount(bar_kids as CFArrayRef).min(14);
        for i in 1..bar_count {
            if t0.elapsed() >= budget {
                break;
            }
            let Some(mbi) = child_at(bar_kids, i) else {
                continue;
            };
            let menu_title = copy_string_attr(mbi, "AXTitle").unwrap_or_default();
            let menu_title = menu_title.trim().to_owned();
            if menu_title.is_empty() || menu_title.eq_ignore_ascii_case("apple") {
                continue;
            }
            if let Some(mbi_kids) = copy_raw_attr(mbi, "AXChildren") {
                if CFGetTypeID(mbi_kids) == CFArrayGetTypeID()
                    && CFArrayGetCount(mbi_kids as CFArrayRef) > 0
                {
                    if let Some(menu_el) = child_at(mbi_kids, 0) {
                        collect_menu_entries_recursive(
                            menu_el,
                            &[menu_title],
                            0,
                            t0,
                            budget,
                            &mut entries,
                        );
                    }
                }
                CFRelease(mbi_kids);
            }
        }
    }
    CFRelease(bar_kids);

    let metas: Vec<MenuEntryMeta> = entries.iter().map(|(m, _)| m.clone()).collect();
    match match_menu_item_path(path, &metas) {
        MenuMatchResult::Found(idx) => {
            let full = entries[idx].0.path.join(" > ");
            anyhow::ensure!(
                !is_destructive_menu_item(&full),
                "已阻止直接触发高危破坏性菜单项「{full}」，请先向用户确认"
            );
            let press = cfstring_new("AXPress");
            let err = AXUIElementPerformAction(entries[idx].1 .0, press);
            CFRelease(press as CFTypeRef);
            if err == kAXErrorSuccess {
                Ok(format!("Triggered menu \"{full}\" via AXPress"))
            } else {
                anyhow::bail!(
                    "菜单项「{full}」触发失败 (AXError={err})，可改用快捷键或点击顶部菜单栏"
                )
            }
        }
        MenuMatchResult::Disabled(full) => {
            anyhow::bail!("菜单项「{full}」当前处于置灰不可用状态")
        }
        MenuMatchResult::Ambiguous(cands) => {
            anyhow::bail!(
                "找到多个同名菜单项，请提供完整路径（如「菜单 > 子项」）：{}",
                cands.join(" / ")
            )
        }
        MenuMatchResult::NotFound(similar) => {
            if similar.is_empty() {
                anyhow::bail!("当前应用菜单栏未找到「{path}」")
            } else {
                anyhow::bail!(
                    "未找到菜单项「{path}」，相近可用项：{}",
                    similar.join(" / ")
                )
            }
        }
    }
}

impl AxEngine {
    // Sharing this set across isolated reads is important on Chromium.
    // A second enable request can restart the renderer's two-second wait.
    unsafe fn request_accessibility(&self, pid: i32, app: AXUIElementRef) -> bool {
        if pid <= 0 || app.is_null() {
            return false;
        }
        {
            let mut requested = self.woken_pids.lock();
            let std::collections::hash_map::Entry::Vacant(slot) = requested.entry(pid) else {
                return false;
            };
            slot.insert(Some(Instant::now()));
        }
        // Querying the application role lets Chromium expose basic web
        // content immediately on supported Macs. The enhanced tree can
        // still arrive later. No user interface element is queried here.
        let _ = copy_string_attr(app, "AXRole");
        for attr_name in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
            let attr = cfstring_new(attr_name);
            let _ = AXUIElementSetAttributeValue(app, attr, kCFBooleanTrue as CFTypeRef);
            CFRelease(attr as CFTypeRef);
        }
        true
    }

    /// Estimate when Chromium will publish its full tree. This schedules
    /// speculative work only. A command never waits for this deadline.
    pub fn renderer_ready_at(&self, pid: i32) -> Option<Instant> {
        let since = (*self.woken_pids.lock().get(&pid)?)?;
        let ready = since + Duration::from_millis(2060);
        (ready > Instant::now()).then_some(ready)
    }

    /// Let the foreground renderer prepare its accessibility tree in parallel
    /// with speech. Do not walk the window or publish any control handles.
    pub fn prepare_renderer(&self, pid: i32) {
        if pid <= 0 || pid == std::process::id() as i32 || self.woken_pids.lock().contains_key(&pid)
        {
            return;
        }
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(pid));
            if !app.0.is_null() {
                AXUIElementSetMessagingTimeout(app.0, 0.045);
                self.request_accessibility(pid, app.0);
            }
        }
    }

    pub fn prioritize_input(&self) -> InputPriority {
        self.input.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        InputPriority(self.input.clone())
    }
    pub fn input_in_progress(&self) -> bool {
        self.input.load(std::sync::atomic::Ordering::Acquire) > 0
    }

    /// Only the semantic role in this snapshot, never an inferred label
    /// or a reason to press Return. A trimmed value is not an exact match.
    pub fn native_search(&self, id: &str) -> bool {
        self.handles
            .lock()
            .get(id)
            .is_some_and(|h| h.native_search && h.padding.is_none())
    }

    /// A verification pass must not invalidate any element ids still in use.
    pub fn isolated_read(&self) -> Self {
        Self {
            native_container: self.native_container,
            handles: Default::default(),
            woken_pids: self.woken_pids.clone(),
            menu_cache: self.menu_cache.clone(),
            stable_ids: Arc::new(Mutex::new(self.stable_ids.lock().clone())),
            next_id: self.next_id.clone(),
            input: self.input.clone(),
        }
    }
    /// Publish immutable handles as one unit. Reads on the producer's
    /// isolated engine cannot silently replace the planner's AX ids.
    pub fn adopt(&self, observed: &Self) -> bool {
        if !Arc::ptr_eq(&self.next_id, &observed.next_id) {
            return false;
        }
        let handles = observed.handles.lock().clone();
        *self.handles.lock() = handles;
        *self.stable_ids.lock() = observed.stable_ids.lock().clone();
        true
    }

    /// Captures the frontmost application's `LMReadableElement` tree.
    /// Prefers explicit PID (from NSWorkspace) and falls back to `AXFocusedApplication`.
    /// Explicitly activates `AXManualAccessibility` to wake up Chrome / Electron / VS Code!
    pub fn capture_frontmost_with_hint(
        &self,
        hint_pid: Option<i32>,
        hint_name: Option<&str>,
        geom: DisplayGeometry,
        max_elements: usize,
    ) -> AxSnapshot {
        self.capture_with_budget(hint_pid, hint_name, geom, max_elements, false, true, None)
            .0
    }

    /// Captures the frontmost application's AX tree with an explicit millisecond deadline
    /// (waking `AXManualAccessibility` once per PID for Chromium/Electron apps without
    /// ever spawning an unbounded background walk).
    pub fn capture_frontmost_bounded(
        &self,
        hint_pid: Option<i32>,
        hint_name: Option<&str>,
        geom: DisplayGeometry,
        max_elements: usize,
        budget_ms: u64,
    ) -> AxSnapshot {
        self.capture_with_budget(
            hint_pid,
            hint_name,
            geom,
            max_elements,
            false,
            true,
            Some(budget_ms.clamp(25, 400)),
        )
        .0
    }

    /// Allow extra time on a retry or the final pre-input proof. There
    /// is no sleep or replay. A responsive renderer costs the same.
    pub fn retry_frontmost_with_hint(
        &self,
        hint_pid: Option<i32>,
        hint_name: Option<&str>,
        geom: DisplayGeometry,
        max_elements: usize,
    ) -> AxSnapshot {
        self.timed_retry(hint_pid, hint_name, geom, max_elements).0
    }

    pub fn timed_retry(
        &self,
        hint_pid: Option<i32>,
        hint_name: Option<&str>,
        geom: DisplayGeometry,
        max_elements: usize,
    ) -> (AxSnapshot, ReadTimings) {
        self.capture_with_budget(hint_pid, hint_name, geom, max_elements, true, true, None)
    }

    /// Speculative reads do not enable enhanced accessibility modes in
    /// another process. A later admitted task can wake a lazy renderer.
    pub fn observe_frontmost_with_hint(
        &self,
        hint_pid: Option<i32>,
        hint_name: Option<&str>,
        geom: DisplayGeometry,
        max_elements: usize,
    ) -> AxSnapshot {
        self.capture_with_budget(hint_pid, hint_name, geom, max_elements, false, false, None)
            .0
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_with_budget(
        &self,
        hint_pid: Option<i32>,
        hint_name: Option<&str>,
        geom: DisplayGeometry,
        max_elements: usize,
        retry: bool,
        can_activate: bool,
        budget_override_ms: Option<u64>,
    ) -> (AxSnapshot, ReadTimings) {
        let t0 = Instant::now();
        let mut timing = ReadTimings::default();
        let mut elements = Vec::with_capacity(max_elements.min(96));
        let mut graphics = graphic::Graphics::default();
        let mut new_handles: HashMap<String, ControlHandle> = HashMap::new();
        let mut app_name = hint_name.unwrap_or("Unknown").to_string();
        let mut web_page = None;
        let mut document = None;
        let mut local_pane = false;
        let mut app_pid: i32 = hint_pid.unwrap_or(0);

        unsafe {
            let own = std::process::id() as i32;
            let app_el: AXUIElementRef = if app_pid == own {
                std::ptr::null_mut()
            } else if let Some(pid) = hint_pid.filter(|&p| p > 0) {
                AXUIElementCreateApplication(pid)
            } else {
                let sys = AXUIElementCreateSystemWide();
                if sys.is_null() {
                    std::ptr::null_mut()
                } else {
                    let system = RetainedAx(sys);
                    copy_ax_attr(system.0, "AXFocusedApplication").unwrap_or(std::ptr::null_mut())
                }
            };

            if !app_el.is_null() && app_pid <= 0 {
                let _ = AXUIElementGetPid(app_el, &mut app_pid);
            }
            // Activation after Return is asynchronous. Do not wake,
            // traverse or cache our own floating panel as a task target.
            if app_el.is_null() || app_pid <= 0 || app_pid == own {
                if !app_el.is_null() {
                    CFRelease(app_el);
                }
                *self.handles.lock() = Default::default();
                return (
                    AxSnapshot {
                        incomplete: true,
                        app_name,
                        app_pid,
                        web: None,
                        document: None,
                        elements,
                        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                    },
                    timing,
                );
            }

            AXUIElementSetMessagingTimeout(app_el, if retry { 0.115 } else { 0.045 });
            if let Some(t) = copy_string_attr(app_el, "AXTitle") {
                if !t.is_empty() {
                    app_name = t;
                }
            }

            let is_first_wake = can_activate && self.request_accessibility(app_pid, app_el);
            if is_first_wake {
                std::thread::sleep(Duration::from_millis(55));
            }

            MISSED_READ.set(false);
            let walk_t0 = Instant::now();
            // Prefer walking the focused window (or main window) first so we get crisp UI elements fast.
            let root_el = copy_ax_attr(app_el, "AXFocusedWindow")
                .or_else(|| copy_ax_attr(app_el, "AXMainWindow"))
                .unwrap_or_else(|| {
                    CFRetain(app_el as CFTypeRef);
                    app_el
                });

            let win_clip = copy_frame_attrs(root_el).map(|(wx, wy, ww, wh)| {
                let x1 = wx.max(geom.origin_x) - 8.0;
                let y1 = wy.max(geom.origin_y) - 8.0;
                let x2 = (wx + ww).min(geom.origin_x + geom.logical_width) + 8.0;
                let y2 = (wy + wh).min(geom.origin_y + geom.logical_height) + 8.0;
                (x1, y1, x2, y2)
            });
            let base_budget = budget_override_ms.unwrap_or(if retry { 500 } else { 180 });
            let budget_ms = if is_first_wake {
                base_budget.max(160)
            } else {
                base_budget
            };
            let deadline = walk_t0 + Duration::from_millis(budget_ms);

            // Phase 0: Check app-level direct children for any open native AXMenu (context menu or
            // HTML `<select>` popup menu!) or AXSheet so menu items are ALWAYS Priority 0.
            let mut web_areas: Vec<RetainedAx> = Vec::new();
            let mut modals: Vec<RetainedAx> = Vec::new();
            if let Some(app_kids) = copy_raw_attr(app_el, "AXChildren") {
                if CFGetTypeID(app_kids) == CFArrayGetTypeID() {
                    let n = CFArrayGetCount(app_kids as CFArrayRef).min(16);
                    for i in 0..n {
                        let Some(k) = child_at(app_kids, i) else {
                            continue;
                        };
                        let r = copy_string_attr(k, "AXRole").unwrap_or_default();
                        if matches!(r.as_str(), "AXMenu" | "AXSheet" | "AXDialog") {
                            CFRetain(k as CFTypeRef);
                            modals.push(RetainedAx(k));
                        }
                    }
                }
                CFRelease(app_kids);
            }

            // Phase 1: Locate active modals/dialogs/sheets/menus and primary AXWebArea content surface.
            let mut buttons = Vec::new();
            discover_surfaces(
                root_el,
                0,
                &mut modals,
                &mut web_areas,
                &mut buttons,
                walk_t0 + Duration::from_millis(if retry { 135 } else { 45 }),
                retry,
            );

            let probing = Instant::now();
            timing.discovery = probing - t0;
            // Safari and some WKWebViews expose the document through an
            // accessibility proxy that is not an AXChildren container. Only
            // ascend from a hit in the front window and validate the PID.
            if web_areas.is_empty() {
                if let Some(rect) = win_clip {
                    let known_stops = [root_el, app_el];
                    if let Some(web) = web_area_from_hit(
                        app_el,
                        app_pid,
                        rect,
                        deadline,
                        !buttons.is_empty(),
                        None,
                        &known_stops,
                    ) {
                        web_areas.push(web);
                    }
                }
            }
            let traversing = Instant::now();
            timing.probe = traversing - probing;
            let has_web = !web_areas.is_empty();
            let content_cap = if has_web {
                max_elements.saturating_sub(6).max(max_elements * 9 / 10)
            } else {
                max_elements
            };

            // Walk active open menus/modals/dialogs/sheets FIRST (no tight window clip so overflowing
            // popup menus are never dropped!).
            for modal in &modals {
                if elements.len() >= content_cap || Instant::now() >= deadline {
                    break;
                }
                walk_ax_tree(
                    modal.0,
                    &[],
                    0,
                    28,
                    geom,
                    None,
                    content_cap,
                    false,
                    false,
                    &mut elements,
                    &mut new_handles,
                    &mut graphics,
                    deadline,
                );
            }

            // Walk AXWebArea content surface deeply (up to depth 30, viewport-clipped).
            for web in &web_areas {
                if elements.len() >= content_cap || Instant::now() >= deadline {
                    break;
                }
                let web_clip = viewport_frame(web.0)
                    .map(|(wx, wy, ww, wh)| {
                        let base = win_clip.unwrap_or((
                            geom.origin_x,
                            geom.origin_y,
                            geom.origin_x + geom.logical_width,
                            geom.origin_y + geom.logical_height,
                        ));
                        (
                            wx.max(base.0) - 4.0,
                            wy.max(base.1) - 4.0,
                            (wx + ww).min(base.2) + 4.0,
                            (wy + wh).min(base.3) + 4.0,
                        )
                    })
                    .or(win_clip);
                if let Some((l, t, r, b)) = web_clip {
                    if r <= l || b <= t {
                        continue;
                    }
                    let (l, t) = geom.logical_to_norm(l + 4., t + 4.);
                    let (r, b) = geom.logical_to_norm(r - 4., b - 4.);
                    let bounds = [
                        l.round() as i32,
                        t.round() as i32,
                        r.round() as i32,
                        b.round() as i32,
                    ];
                    if web_page.is_none() {
                        // Read the URL once. A second IPC call can time out
                        // or race a navigation, producing an origin that does
                        // not describe the retained document.
                        AXUIElementSetMessagingTimeout(web.0, if retry { 0.115 } else { 0.075 });
                        let address = element_url(web.0);
                        let native_resource = modals.is_empty()
                            && local_content(address.as_ref(), app_pid, self.native_container);
                        local_pane = web_areas.len() == 1 && native_resource;
                        document = address.and_then(|url| {
                            Document::new(
                                web.0,
                                root_el,
                                app_pid,
                                web_clip.unwrap(),
                                url,
                                native_resource,
                            )
                        });
                        web_page = Some(WebPage {
                            in_dialog: false,
                            bounds,
                            origin: document
                                .as_ref()
                                .map_or_else(String::new, |d| d.prompt_origin()),
                            title: truncate(&control_name(web.0), 80),
                        });
                    }
                }
                // Walk the actual topmost dialog, including its visible
                // labels, before any background fields. A deep document
                // can exhaust the entire AX budget before its last child.
                let dialog = web_clip
                    .and_then(|rect| web_dialog_at_center(app_el, web.0, rect, deadline, retry));
                if let Some(dialog) = dialog {
                    if let Some(page) = web_page.as_mut() {
                        page.in_dialog = true;
                    }
                    walk_ax_tree(
                        dialog.0,
                        &[],
                        0,
                        30,
                        geom,
                        web_clip,
                        content_cap,
                        true,
                        false,
                        &mut elements,
                        &mut new_handles,
                        &mut graphics,
                        deadline,
                    );
                    // An empty read can be a busy renderer. Never expose
                    // covered controls as a substitute for a modal.
                    break;
                }
                // A native results pane can render its text in a local view,
                // leaving its real editors and modes outside the web area.
                // Read only direct native controls and toolbar subtrees. Never
                // promote a link or input inside the anonymous HTML to a tool.
                let mut native_end = None;
                if local_pane && web_page.as_ref().is_some_and(|page| !page.in_dialog) {
                    if let Some(nodes) = copy_raw_attr(root_el, "AXChildren") {
                        if CFGetTypeID(nodes) == CFArrayGetTypeID() {
                            let cut = elements.len();
                            for i in 0..CFArrayGetCount(nodes).min(60) {
                                if elements.len() >= max_elements || Instant::now() >= deadline {
                                    break;
                                }
                                let Some(child) = child_at(nodes, i) else {
                                    continue;
                                };
                                let role = copy_string_attr(child, "AXRole");
                                if matches!(
                                    role.as_deref(),
                                    Some("AXToolbar" | "AXRadioButton" | "AXTab" | "AXSearchField")
                                ) {
                                    walk_ax_tree(
                                        child,
                                        &[],
                                        0,
                                        8,
                                        geom,
                                        win_clip,
                                        max_elements,
                                        false,
                                        false,
                                        &mut elements,
                                        &mut new_handles,
                                        &mut graphics,
                                        deadline,
                                    );
                                }
                            }
                            if elements[cut..]
                                .iter()
                                .any(|e| e.is_text_editor() && !e.occluded)
                            {
                                native_end = Some(elements.len());
                                web_page = None;
                                document = None;
                            } else {
                                for e in elements.drain(cut..) {
                                    new_handles.remove(&e.id);
                                }
                            }
                        }
                        CFRelease(nodes);
                    }
                }
                walk_ax_tree(
                    web.0,
                    &[],
                    0,
                    30,
                    geom,
                    web_clip,
                    content_cap,
                    true,
                    false,
                    &mut elements,
                    &mut new_handles,
                    &mut graphics,
                    deadline,
                );
                if let Some(cut) = native_end {
                    let mut i = 0;
                    elements.retain(|e| {
                        i += 1;
                        if i > cut && e.role != "AXStaticText" {
                            new_handles.remove(&e.id);
                            return false;
                        }
                        true
                    });
                }
            }

            // Phase 2: Native apps (no AXWebArea) walk full window up to depth 18;
            // Prioritize `AXToolbar` first so long native lists (Mail/Finder) never starve toolbar actions.
            // Browser windows skip redundant extension/bookmark toolbars when web content was found.
            if !has_web && elements.len() < max_elements && Instant::now() < deadline {
                if let Some(toolbar) = copy_ax_attr(root_el, "AXToolbar") {
                    walk_ax_tree(
                        toolbar,
                        &buttons,
                        1,
                        6,
                        geom,
                        win_clip,
                        max_elements,
                        false,
                        false,
                        &mut elements,
                        &mut new_handles,
                        &mut graphics,
                        deadline,
                    );
                    CFRelease(toolbar as CFTypeRef);
                }
                walk_ax_tree(
                    root_el,
                    &buttons,
                    0,
                    18,
                    geom,
                    win_clip,
                    max_elements,
                    false,
                    false,
                    &mut elements,
                    &mut new_handles,
                    &mut graphics,
                    deadline,
                );
            }

            CFRelease(root_el as CFTypeRef);
            CFRelease(app_el as CFTypeRef);
            timing.traversal = traversing.elapsed();
        }
        let incomplete = MISSED_READ.get();
        // Group members are retired after traversal so handles always
        // retain their original, non-reused snapshot IDs.
        elements.retain(|e| !e.id.is_empty());

        // DOM visibility does not account for fixed headers, sticky footers
        // or floating controls. Check the most likely covered points locally.
        // Do not enumerate the entire page again.
        if let Some(page) = web_page.as_ref() {
            annotate_switch_rows(&mut elements, page, geom);
            let budget = Instant::now() + Duration::from_millis(22);
            // WebKit sometimes reports the whole inline label as the radio
            // frame, although only the indicator is clickable. Choose an
            // interior point only when a fresh hit resolves to the same
            // retained AX element. Never guess which adjacent option won.
            for e in &mut elements {
                if Instant::now() >= budget {
                    break;
                }
                if !e.enabled
                    || !matches!(e.role.as_str(), "AXRadioButton" | "AXCheckBox")
                    || (e.x2 - e.x1) as f64 * geom.logical_width < 46_000.
                {
                    continue;
                }
                let Some(owner) = new_handles.get(&e.id).map(|h| &h.element) else {
                    continue;
                };
                let pad = (11000. / geom.logical_width).round() as i32;
                for x in [e.x1 + pad, e.x1 + pad * 2, e.x1 + pad * 3, e.x2 - pad, e.cx] {
                    if Instant::now() >= budget {
                        break;
                    }
                    if !page.contains(x as f64, e.cy as f64) {
                        continue;
                    }
                    let (lx, ly) = geom.norm_to_logical(x as f64, e.cy as f64);
                    if element_at(lx, ly).is_some_and(|hit| unsafe { CFEqual(hit.0, owner.0) }) {
                        e.cx = x;
                        break;
                    }
                }
            }
            let [_, top, _, bottom] = page.bounds;
            let mut hidden = Vec::new();
            for (idx, el) in elements.iter().enumerate() {
                if Instant::now() >= budget {
                    break;
                }
                if !el.enabled
                    || !matches!(
                        el.role.as_str(),
                        "AXButton"
                            | "AXTextField"
                            | "AXPopUpButton"
                            | "AXCheckBox"
                            | "AXRadioButton"
                            | "AXSwitch"
                    )
                {
                    continue;
                }
                let edge = el.cy < top + 20 || el.cy > bottom - 20;
                // A fixed title may cover an entire row while WebKit
                // still gives its underlying button an on-screen rect.
                let overlap = elements.iter().any(|other| {
                    other.id != el.id
                        && (other.role != "AXStaticText"
                            || el.role == "AXButton" && el.title != other.title)
                        && (other.x1..=other.x2).contains(&el.cx)
                        && (other.y1..=other.y2).contains(&el.cy)
                });
                if !edge && !overlap && el.role != "AXSwitch" {
                    continue;
                }
                let (x, y) = geom.norm_to_logical(el.cx as f64, el.cy as f64);
                if let Some(hit) = hit_test_once(x, y) {
                    if hit.pid == app_pid && obscured(el, &hit) {
                        hidden.push(idx);
                    }
                }
            }
            for idx in hidden {
                let el = &mut elements[idx];
                el.enabled = false;
                el.occluded = true;
                new_handles.remove(&el.id);
            }
        }
        // Assign stable-yet-never-reused monotonic control IDs (Benson `ControlNumbers` style):
        // unchanged controls keep their exact `eN` across steps while any vanished control's ID
        // is retired permanently so newly appearing buttons never inherit stale IDs.
        self.stable_ids
            .lock()
            .assign(app_pid, &mut elements, &mut new_handles, &self.next_id);
        if !can_activate && !incomplete && app_pid > 0 && document.is_some() && !elements.is_empty()
        {
            // Web content was already exposed. Re-enabling the same mode
            // at the first click costs a round trip and can change layout.
            self.woken_pids.lock().insert(app_pid, None);
        }
        *self.handles.lock() = Arc::new(References {
            controls: new_handles,
            graphics,
        });
        (
            AxSnapshot {
                incomplete,
                app_name,
                app_pid,
                web: web_page,
                document,
                elements,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            },
            timing,
        )
    }

    pub fn capture_frontmost(&self, geom: DisplayGeometry, max_elements: usize) -> AxSnapshot {
        self.capture_frontmost_with_hint(None, None, geom, max_elements)
    }

    /// A batch must stop if the next field was covered, re-rendered,
    /// disabled, edited by the site, or replaced by a different control.
    pub fn field_at(&self, expected: &ReadableElement, x: f64, y: f64) -> Result<(), &'static str> {
        self.field_at_timeout(expected, x, y, 0.05)
    }
    fn field_at_timeout(
        &self,
        expected: &ReadableElement,
        x: f64,
        y: f64,
        timeout: f32,
    ) -> Result<(), &'static str> {
        let handles = self.handles.lock().clone();
        let handle = handles.get(&expected.id).ok_or("控件标记无效")?;
        unsafe {
            let mut actual = element_at_with_timeout(x, y, timeout).ok_or("命中点无响应")?;
            if expected.role == "AXSlider"
                && !CFEqual(handle.element.0, actual.0)
                && copy_string_attr(actual.0, "AXRole").as_deref() == Some("AXValueIndicator")
            {
                if let Some(parent) = copy_ax_attr(actual.0, "AXParent") {
                    actual = RetainedAx(parent);
                }
            }
            if expected.is_text_editor() && !CFEqual(handle.element.0, actual.0) {
                // A text control may expose an internal editable grouping.
                // Only its actual ancestor can substitute for the hit.
                for _ in 0..3 {
                    if !matches!(
                        copy_string_attr(actual.0, "AXRole").as_deref(),
                        Some("AXGroup" | "AXStaticText" | "AXScrollArea")
                    ) {
                        break;
                    }
                    let Some(parent) = copy_ax_attr(actual.0, "AXParent") else {
                        break;
                    };
                    actual = RetainedAx(parent);
                    if CFEqual(handle.element.0, actual.0) {
                        break;
                    }
                }
            }
            if !CFEqual(handle.element.0, actual.0) {
                return Err(match copy_string_attr(actual.0, "AXRole").as_deref() {
                    Some("AXGroup" | "AXWebArea") => "弹层或空白处遮挡",
                    Some(r) if r == expected.role => "同类控件已替换",
                    Some(_) => "命中了另一类控件",
                    None => "目标无响应",
                });
            }
            AXUIElementSetMessagingTimeout(actual.0, 0.09);
            let meta = target_meta(actual.0);
            let actual_role = meta
                .as_ref()
                .map(|m| m.role.clone())
                .or_else(|| copy_string_attr(actual.0, "AXRole"));
            if actual_role.as_ref() != Some(&expected.role) {
                return Err("角色不符");
            }
            let enabled_ok = meta
                .as_ref()
                .and_then(|m| m.enabled)
                .or_else(|| copy_bool_attr(actual.0, "AXEnabled"))
                != Some(false);
            let subrole_secure = meta
                .as_ref()
                .and_then(|m| m.subrole.as_deref())
                .map_or_else(
                    || {
                        copy_string_attr(actual.0, "AXSubrole").as_deref()
                            == Some("AXSecureTextField")
                    },
                    |s| s == "AXSecureTextField",
                );
            let is_protected = meta
                .as_ref()
                .and_then(|m| m.protected)
                .unwrap_or_else(|| protected_content(actual.0));
            if !expected.enabled || !enabled_ok || subrole_secure || is_protected {
                return Err("控件不可写");
            }
            let name = match meta {
                Some(m) => m.title.unwrap_or_else(|| {
                    if m.title_complete {
                        title_from_label_element(actual.0)
                    } else {
                        control_name(actual.0)
                    }
                }),
                None => control_name(actual.0),
            };
            if name.trim() != expected.title {
                return Err("名称不符");
            }
            let value = copy_value_as_string(actual.0)
                .or_else(|| {
                    (expected.role == "AXPopUpButton")
                        .then(|| copy_string_attr(actual.0, "AXTitle"))
                        .flatten()
                })
                .unwrap_or_default();
            if !handle.unchanged(expected, &value) {
                return Err("字段内容已变");
            }
            Ok(())
        }
    }

    /// Ask an editable control to take keyboard focus. This does not set
    /// its value. Unsupported applications keep the ordinary click path.
    /// Success here is never evidence that key events can be sent.
    pub(crate) fn focus_editor(
        &self,
        editor: &ReadableElement,
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<bool> {
        let handles = self.handles.lock().clone();
        let handle = handles.get(&editor.id).context("无障碍控件已失效")?;
        unsafe {
            let key = cfstring_new("AXFocused");
            let mut settable = 0;
            let supported = AXUIElementIsAttributeSettable(handle.element.0, key, &mut settable);
            if settable == 0 || supported != kAXErrorSuccess {
                CFRelease(key as CFTypeRef);
                return Ok(false);
            }
            if aborted.load(std::sync::atomic::Ordering::Acquire) {
                CFRelease(key as CFTypeRef);
                anyhow::bail!("INTERRUPTED_BY_USER")
            }
            let result =
                AXUIElementSetAttributeValue(handle.element.0, key, kCFBooleanTrue as CFTypeRef);
            CFRelease(key as CFTypeRef);
            if matches!(result, -25205 | -25208) {
                return Ok(false);
            }
            ensure!(
                result == kAXErrorSuccess,
                "目标输入框未获得焦点，未发送文字 (AX {result})"
            );
        }
        Ok(true)
    }

    /// Bind a value-only edit to the real first responder. Some web
    /// implementations apply an AXValue assignment to the *currently focused*
    /// text editor even when the request names another AX object.
    pub fn focus_verified_editor(
        &self,
        editor: &ReadableElement,
        at: (f64, f64, i32),
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        let (x, y, pid) = at;
        ensure!(
            editor.enabled && matches!(editor.role.as_str(), "AXTextField" | "AXTextArea"),
            "目标控件已变化，未请求输入焦点"
        );
        self.check_field_for_edit(editor, x, y, aborted)
            .map_err(|reason| anyhow::anyhow!("目标控件已变化，未请求输入焦点（{reason}）"))?;
        ensure!(
            !aborted.load(std::sync::atomic::Ordering::Acquire),
            "操作已中止"
        );
        ensure!(
            self.focus_editor(editor, aborted)?,
            "此控件不支持指定输入焦点"
        );
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(520) {
            ensure!(
                !aborted.load(std::sync::atomic::Ordering::Acquire),
                "操作已中止"
            );
            if let Some(f) = read_focused_text(start.elapsed() >= Duration::from_millis(60)) {
                ensure!(!f.secure && f.pid == pid, "目标控件已变化，输入焦点已离开");
                // During a focus hand-off WebKit may still publish the
                // enclosing document. Its frame contains every editor.
                // Keep reading after a container, never after a conflicting
                // editor, and never re-post the focus request or the write.
                if f.editable
                    && editable_role(&f.role)
                    && f.contains_point(x, y)
                    && self.verify_editor(editor, &f)?
                {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        anyhow::bail!("目标输入框未获得焦点，未写入")
    }

    /// Coordinates alone cannot identify a text input. In particular a
    /// focus handler may replace it with a second field at the same location.
    /// Ok(false) means that a property is still being published by the
    /// application. A different owner or a contradictory value is terminal.
    /// The caller may retry the observation, never a dispatched edit.
    pub(crate) fn verify_editor(
        &self,
        expected: &ReadableElement,
        focused: &FocusedText,
    ) -> Result<bool> {
        const CHANGED: &str = "目标控件已变化，获得焦点的输入框与原控件不符，未发送文字";
        ensure!(
            expected.is_text_editor()
                && expected.role == focused.role
                && expected.enabled
                && !focused.secure
                && focused.editable,
            CHANGED
        );
        let current = focused.owner.as_ref().context(CHANGED)?;
        let handles = self.handles.lock().clone();
        let handle = handles.get(&expected.id).context(CHANGED)?;
        unsafe {
            ensure!(CFEqual(handle.element.0, current.0), CHANGED);
            if let Some(value) = &focused.value {
                ensure!(handle.unchanged(expected, value), CHANGED);
            } else if !expected.value.is_empty() {
                return Ok(false);
            }
            ensure!(
                copy_bool_attr(current.0, "AXEnabled") != Some(false),
                CHANGED
            );
            if copy_bool_attr(current.0, "AXFocused") == Some(false) {
                return Ok(false);
            }
            let name = control_name(current.0);
            if name.trim().is_empty() && !expected.title.is_empty() {
                return Ok(false);
            }
            ensure!(name.trim() == expected.title, CHANGED);
            Ok(true)
        }
    }

    /// A CSS-styled checkbox can be pointer-transparent. Permit a mouse
    /// click on its parent only with a verified adjacent label.
    /// Revalidate the retained control's geometry, ownership and value.
    pub fn toggle_owner_at(&self, e: &ReadableElement, x: f64, y: f64) -> bool {
        self.match_toggle(e, x, y, false)
    }

    /// A declarative choice must still have exactly its observed state at
    /// dispatch, regardless of whether the indicator or parent accepts clicks.
    pub fn toggle_at(&self, e: &ReadableElement, x: f64, y: f64) -> bool {
        self.match_toggle(e, x, y, true)
    }

    fn match_toggle(&self, e: &ReadableElement, x: f64, y: f64, allow_direct: bool) -> bool {
        if !matches!(e.role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch")
            || !e.enabled
            || e.checked.is_none()
        {
            return false;
        }
        let handles = self.handles.lock().clone();
        let Some(control) = handles.get(&e.id) else {
            return false;
        };
        let toggle = &control.element;
        unsafe {
            let Some(hit) = element_at(x, y) else {
                return false;
            };
            let raw_role = copy_string_attr(toggle.0, "AXRole");
            let role_matches = if e.role == "AXSwitch" {
                raw_role.as_deref() == Some("AXSwitch")
                    || copy_string_attr(toggle.0, "AXSubrole").as_deref() == Some("AXSwitch")
            } else {
                raw_role.as_ref() == Some(&e.role)
            };
            if !role_matches
                || copy_bool_attr(toggle.0, "AXEnabled") == Some(false)
                || copy_int_attr(toggle.0, "AXValue") != e.checked.map(i64::from)
                || protected_content(toggle.0)
                || control_name(toggle.0).trim() != e.title
            {
                return false;
            }
            let Some((l, t, w, h)) = copy_frame_attrs(toggle.0) else {
                return false;
            };
            if !(l..=l + w).contains(&x) || !(t..=t + h).contains(&y) {
                return false;
            }
            // Sorting on hover can reuse the same radio/checkbox object and
            // position for a different row. Check every retained cell again
            // at dispatch, including the identifier, without clicking it.
            if !control.row.is_empty() && !control.row.iter().all(|cell| cell.is_current()) {
                return false;
            }
            if allow_direct && CFEqual(hit.0, toggle.0) {
                return true;
            }
            if e.role == "AXSwitch"
                || copy_string_attr(hit.0, "AXRole").as_deref() != Some("AXGroup")
            {
                return false;
            }
            let Some((px, py, pw, ph)) = copy_frame_attrs(hit.0) else {
                return false;
            };
            if ph < h || pw < w || !(px..=px + pw).contains(&x) || !(py..=py + ph).contains(&y) {
                return false;
            }
            let Some(parent) = copy_ax_attr(toggle.0, "AXParent").map(RetainedAx) else {
                return false;
            };
            if !CFEqual(parent.0, hit.0) {
                return false;
            }
            // In a CSS grid WebKit often flattens every card into a single
            // AXGroup. The group alone is insufficient. Demand an exact live
            // text sibling beside this indicator and a shared ancestor.
            let label = e.value.split(" · ").next().unwrap_or("").trim();
            if label.is_empty() || w > 60. || h > 60. {
                return false;
            }
            for pad in [17., 32., 48.] {
                let Some(text) = element_at(l + w + pad, y) else {
                    continue;
                };
                if copy_string_attr(text.0, "AXRole").as_deref() != Some("AXStaticText")
                    || protected_content(text.0)
                    || !copy_string_attr(text.0, "AXValue").is_some_and(|v| v.trim() == label)
                {
                    continue;
                }
                let Some((sx, sy, _, sh)) = copy_frame_attrs(text.0) else {
                    continue;
                };
                if sx < l + w - 2. || sx > l + w + 48. || !(sy..=sy + sh).contains(&y) {
                    continue;
                }
                let mut node = text;
                for _ in 0..3 {
                    let Some(owner) = copy_ax_attr(node.0, "AXParent").map(RetainedAx) else {
                        break;
                    };
                    if CFEqual(owner.0, parent.0) {
                        return true;
                    }
                    if copy_string_attr(owner.0, "AXRole").as_deref() != Some("AXGroup") {
                        break;
                    }
                    node = owner;
                }
            }
            false
        }
    }

    /// Check the observed URL without exposing the user's URL parameters.
    /// A matching label alone cannot auto-follow an off-site search hit.
    pub fn public_link_at(
        &self,
        element: &ReadableElement,
        site: &str,
        x: f64,
        y: f64,
        document: Arc<Document>,
    ) -> Option<PublicLink> {
        if element.role != "AXLink" || !element.enabled || !document.public_view(site) {
            return None;
        }
        let retained = self.control_identity(element)?.element;
        unsafe {
            let url = element_url(retained.0)?;
            let lower = url.as_str().to_lowercase();
            let allowed = page::within_site(&url, site)
                && public_route(&url)
                && url.path() != "/"
                && url.as_str().len() < 600
                && ![
                    "logout",
                    "login",
                    "signout",
                    "account",
                    "unsubscribe",
                    "delete",
                    "/auth/",
                    "token",
                    "download",
                    "checkout",
                    "password",
                    "/settings/",
                    "redirect=",
                ]
                .iter()
                .any(|s| lower.contains(s));
            if !allowed {
                return None;
            }
            let name = control_name(retained.0);
            let proof = PublicLink {
                element: retained,
                destination: url,
                document,
                name,
            };
            proof.validates(x, y).then_some(proof)
        }
    }
    /// Clipped viewport inherited from a containing web list. This is
    /// observation metadata only, not a check of visibility at input time.
    pub fn viewport_for(&self, control: &ReadableElement) -> Option<[i32; 4]> {
        self.handles.lock().get(&control.id)?.viewport
    }

    pub fn control_identity(&self, control: &ReadableElement) -> Option<ControlIdentity> {
        let handles = self.handles.lock();
        let el = handles.get(&control.id)?.element.0;
        unsafe {
            CFRetain(el as CFTypeRef);
        }
        Some(ControlIdentity {
            element: RetainedAx(el),
        })
    }

    /// Retrieve the actual local identity separately from the tool description.
    pub fn target_info(&self, element_id: &str) -> Result<HitTarget> {
        let handles = self.handles.lock().clone();
        let handle = handles.get(element_id).context("找不到对应的无障碍控件")?;
        unsafe { inspect_target(handle.element.0) }.context("读取控件失败")
    }

    /// Returns false when the target does not support AXPress so callers can
    /// fall back to a coordinate click cleanly.
    pub fn press_element_checked(
        &self,
        element_id: &str,
        expected: &HitTarget,
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<bool> {
        let handles = self.handles.lock().clone();
        let handle = handles.get(element_id).context("无障碍控件已失效")?;
        unsafe {
            ensure!(
                inspect_target(handle.element.0).as_ref() == Some(expected),
                "目标控件已变化，请改用坐标点击"
            );
            ensure!(
                !aborted.load(std::sync::atomic::Ordering::Acquire),
                crate::input::StaleClick
            );
            press_once(handle.element.0)
        }
    }

    /// Set a verified first responder through accessibility without posting any keys.
    pub fn set_element_value_checked(
        &self,
        element_id: &str,
        value: &str,
        expected: &HitTarget,
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<bool> {
        self.set_focused_value_checked(element_id, value, expected, aborted, None)
    }

    /// Read-only capability probe on a closed native popup in the
    /// synthetic fixture. Record no option labels or control contents.
    #[cfg(feature = "desktop-check")]
    pub fn test_popup_capabilities(&self, editor: &ReadableElement) -> Result<()> {
        ensure!(editor.role == "AXPopUpButton", "not a test popup");
        let handles = self.handles.lock();
        let h = handles.get(&editor.id).context("missing popup")?.element.0;
        unsafe {
            for attr in [
                "AXValue",
                "AXChildren",
                "AXVisibleChildren",
                "AXSelectedChildren",
                "AXSelectedRows",
                "AXMenu",
            ] {
                let key = cfstring_new(attr);
                let mut can = 0;
                let settable =
                    AXUIElementIsAttributeSettable(h, key, &mut can) == kAXErrorSuccess && can != 0;
                CFRelease(key as CFTypeRef);
                let count = if let Some(v) = copy_raw_attr(h, attr) {
                    let n = if CFGetTypeID(v) == CFArrayGetTypeID() {
                        CFArrayGetCount(v as CFArrayRef)
                    } else {
                        -1
                    };
                    CFRelease(v);
                    Some(n)
                } else {
                    None
                };
                eprintln!("POPUP_CAP attr={attr} settable={settable} count={count:?}");
            }
        }
        Ok(())
    }

    /// Isolated input-layer experiment for the signed window. The
    /// fixture also counts trusted page events and any extra clears.
    #[cfg(feature = "desktop-check")]
    pub fn test_insert(
        &self,
        editor: &ReadableElement,
        at: (f64, f64, i32),
        text: &str,
    ) -> Result<bool> {
        ensure!(
            editor.role == "AXTextField"
                && editor.value.is_empty()
                && editor.enabled
                && !editor.occluded
                && text
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-. /".contains(c)),
            "invalid insert case"
        );
        let token = std::sync::atomic::AtomicBool::new(false);
        self.focus_verified_editor(editor, at, &token)?;
        let (x, y, pid) = at;
        self.check_field_for_edit(editor, x, y, &token)
            .map_err(anyhow::Error::msg)?;
        let focused = read_focused_text(true).context("missing first responder")?;
        ensure!(
            focused.pid == pid
                && focused.contains_point(x, y)
                && self.verify_editor(editor, &focused)?,
            "stale editor"
        );
        if focused.value.as_deref() != Some("") || focused.selection != Some((0, 0)) {
            return Ok(false);
        }
        let handles = self.handles.lock().clone();
        let h = handles.get(&editor.id).context("lost control")?.element.0;
        unsafe {
            let key = cfstring_new("AXSelectedText");
            let mut can = 0;
            let supported =
                AXUIElementIsAttributeSettable(h, key, &mut can) == kAXErrorSuccess && can != 0;
            if !supported || copy_bool_attr(h, "AXFocused") != Some(true) {
                CFRelease(key as CFTypeRef);
                return Ok(false);
            }
            let cf = cfstring_new(text);
            let result = AXUIElementSetAttributeValue(h, key, cf as CFTypeRef);
            CFRelease(cf as CFTypeRef);
            CFRelease(key as CFTypeRef);
            if matches!(result, -25205 | -25208) {
                return Ok(false);
            }
            ensure!(result == kAXErrorSuccess, "unconfirmed AX edit {result}");
            let t = Instant::now();
            while copy_value_as_string(h).as_deref() != Some(text) {
                ensure!(
                    t.elapsed() < Duration::from_millis(620),
                    "AX insert mismatch"
                );
                std::thread::sleep(Duration::from_millis(9));
            }
        }
        Ok(true)
    }
    pub fn set_focused_value_checked(
        &self,
        element_id: &str,
        value: &str,
        expected: &HitTarget,
        aborted: &std::sync::atomic::AtomicBool,
        prior: Option<&str>,
    ) -> Result<bool> {
        // Clone the Arc<References> immediately so we never hold `handles.lock()`
        // across AX IPC calls or the readback wait.
        let handles = self.handles.lock().clone();
        let handle = handles.get(element_id).context("无障碍控件已失效")?;
        unsafe {
            ensure!(
                inspect_target(handle.element.0).as_ref() == Some(expected),
                "目标控件已变化，请重新指定"
            );
            ensure!(
                !aborted.load(std::sync::atomic::Ordering::Acquire),
                "操作已中止"
            );
            let secure = copy_string_attr(handle.element.0, "AXSubrole")
                .is_some_and(|v| v == "AXSecureTextField")
                || protected_content(handle.element.0);
            ensure!(!secure, "已阻止向密码框写入");
            ensure!(
                editable_role(&expected.role)
                    || copy_bool_attr(handle.element.0, "AXEditable") == Some(true),
                "目标不可编辑，已取消写入"
            );
            let first = read_focused_text(true).context("无法核对输入焦点，未写入")?;
            ensure!(
                first.pid == expected.pid
                    && first.editable
                    && !first.secure
                    && first.role == expected.role
                    && first
                        .owner
                        .as_ref()
                        .is_some_and(|owner| CFEqual(owner.0, handle.element.0))
                    && prior.is_none_or(|old| first.value.as_deref()
                        == Some(handle.padding.as_deref().unwrap_or(old)))
                    && copy_bool_attr(handle.element.0, "AXFocused") == Some(true),
                "目标控件已变化，未向其他输入框写入"
            );
            ensure!(
                !aborted.load(std::sync::atomic::Ordering::Acquire),
                "操作已中止"
            );
            let val_attr = cfstring_new("AXValue");
            let cf_val = cfstring_new(value);
            let err = AXUIElementSetAttributeValue(handle.element.0, val_attr, cf_val as CFTypeRef);
            CFRelease(cf_val as CFTypeRef);
            CFRelease(val_attr as CFTypeRef);
            // Only explicit unsupported-attribute errors fall back to typing.
            if err == -25205 || err == -25208 {
                return Ok(false);
            }
            ensure!(
                err == kAXErrorSuccess,
                "目标控件已变化，无障碍写入未确认 (AX {err})"
            );
            let since = Instant::now();
            while copy_value_as_string(handle.element.0).as_deref() != Some(value) {
                ensure!(
                    !aborted.load(std::sync::atomic::Ordering::Acquire),
                    "操作已中止"
                );
                if since.elapsed() >= Duration::from_millis(AX_VALUE_READBACK_TIMEOUT_MS) {
                    tracing::debug!(
                        element_id,
                        "AXValue write succeeded without AX readback echo; deferring to visual check"
                    );
                    break;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        Ok(true)
    }
}

unsafe fn web_area_from_hit(
    root: AXUIElementRef,
    pid: i32,
    rect: (f64, f64, f64, f64),
    deadline: Instant,
    merge: bool,
    known_web: Option<AXUIElementRef>,
    known_stops: &[AXUIElementRef],
) -> Option<RetainedAx> {
    let (x, y, r, b) = rect;
    let mut hits: Vec<RetainedAx> = Vec::with_capacity(3);
    let ascend = |frontier: Vec<RetainedAx>| {
        use ancestry::Step;
        ancestry::first(
            frontier,
            |el| {
                if known_web.is_some_and(|web| CFEqual(el.0, web)) {
                    return Some(Step::Match);
                }
                if known_stops.iter().any(|&stop| CFEqual(el.0, stop)) {
                    return Some(Step::Stop);
                }
                if Instant::now() >= deadline {
                    return None;
                }
                AXUIElementSetMessagingTimeout(el.0, 0.025);
                let (role, next, authoritative) = match probe_ancestor(el.0) {
                    Some((role, parent)) => (Some(role), parent, true),
                    None => (copy_string_attr(el.0, "AXRole"), None, false),
                };
                Some(match role.as_deref() {
                    Some("AXWebArea") => {
                        let mut actual = 0;
                        if AXUIElementGetPid(el.0, &mut actual) == 0 && actual == pid {
                            Step::Match
                        } else {
                            Step::Stop
                        }
                    }
                    Some("AXWindow" | "AXApplication") => Step::Stop,
                    _ => {
                        let parent = if authoritative {
                            next
                        } else {
                            copy_ax_attr(el.0, "AXParent").map(RetainedAx)
                        };
                        parent.map_or(Step::Stop, Step::Parent)
                    }
                })
            },
            |a, b| CFEqual(a.0, b.0),
        )
    };
    let sys = RetainedAx(AXUIElementCreateSystemWide());
    for (u, v, source) in [(0.48, 0.53, root), (0.72, 0.35, sys.0), (0.25, 0.68, root)] {
        if source.is_null() {
            continue;
        }
        if Instant::now() >= deadline {
            break;
        }
        let mut raw = std::ptr::null_mut();
        if AXUIElementCopyElementAtPosition(
            source,
            (x + (r - x) * u) as f32,
            (y + (b - y) * v) as f32,
            &mut raw,
        ) != 0
            || raw.is_null()
        {
            continue;
        }
        let hit = RetainedAx(raw);
        if merge {
            if !hits.iter().any(|prior| CFEqual(prior.0, hit.0)) {
                hits.push(hit);
            }
        } else if let Some(web) = ascend(vec![hit]) {
            return Some(web);
        }
    }
    if hits.is_empty() {
        None
    } else {
        ascend(hits)
    }
}

unsafe fn viewport_frame(el: AXUIElementRef) -> Option<(f64, f64, f64, f64)> {
    let mut parent = copy_ax_attr(el, "AXParent").map(RetainedAx);
    for _ in 0..4 {
        let Some(p) = parent else {
            break;
        };
        match copy_string_attr(p.0, "AXRole").as_deref() {
            Some("AXScrollArea") => {
                if let Some(rect) = copy_frame_attrs(p.0).filter(|r| r.2 > 40. && r.3 > 40.) {
                    return Some(rect);
                }
            }
            Some("AXWindow" | "AXApplication") => break,
            _ => {}
        }
        parent = copy_ax_attr(p.0, "AXParent").map(RetainedAx);
    }
    copy_frame_attrs(el)
}

fn local_content(
    address: Option<&url::Url>,
    pid: i32,
    check: Option<fn(i32, &str) -> bool>,
) -> bool {
    let (Some(url), Some(check)) = (address, check) else {
        return false;
    };
    pid > 0
        && (url.as_str() == "about:blank"
            || (url.scheme() == "file"
                && url.host().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && (url.path().ends_with(".app/Contents/Resources")
                    || url.path().contains(".app/Contents/Resources/")
                    || url.path().starts_with("/System/Library/"))))
        && check(pid, url.as_str())
}

#[test]
fn local_renderer_requires_a_verified_native_host() {
    let decide = |address: &str, pid| {
        local_content(
            url::Url::parse(address).ok().as_ref(),
            pid,
            Some(|id, _| id == 50),
        )
    };
    assert!(decide("about:blank", 50));
    assert!(decide(
        "file:///Applications/Test.app/Contents/Resources/",
        50
    ));
    assert!(!decide("about:blank", 51));
    assert!(decide(
        "file:///System/Library/AssetsV2/example/Resources/",
        50
    ));
    assert!(!decide(
        "file:///System/Library/AssetsV2/example/Resources/",
        51
    ));
    for url in [
        "",
        "https://host/Test.app/Contents/Resources/",
        "about:blank#x",
        "file:///Users/a/file.txt",
        "file://server/a.app/Contents/Resources",
        "file:///a.app/Contents/Resources/?q=1",
        "file:///a.app/Contents/ResourcesCopy/",
        "file:///System/LibraryCopy/content",
        "file:///System/Library/../../Users/a/file.txt",
        "file:///System/Library/AssetsV2/file?q=1",
        "file://remote/System/Library/content",
    ] {
        assert!(!decide(url, 50));
    }
}

unsafe fn element_url(el: AXUIElementRef) -> Option<url::Url> {
    let value = copy_raw_attr(el, "AXURL")?;
    let text = if CFGetTypeID(value) == CFURLGetTypeID() {
        cfstring_to_rust(CFURLGetString(value))
    } else {
        cfstring_to_rust(value)
    };
    CFRelease(value);
    text.and_then(|s| url::Url::parse(&s).ok())
}

unsafe fn discover_surfaces(
    el: AXUIElementRef,
    depth: usize,
    modals: &mut Vec<RetainedAx>,
    web_areas: &mut Vec<RetainedAx>,
    buttons: &mut Vec<RetainedAx>,
    deadline: Instant,
    retry: bool,
) {
    if Instant::now() >= deadline || depth > 14 || el.is_null() || web_areas.len() >= 3 {
        return;
    }
    AXUIElementSetMessagingTimeout(el, if retry { 0.09 } else { 0.025 });
    let role = copy_string_attr(el, "AXRole").unwrap_or_default();
    if role == "AXButton" && buttons.len() < 64 {
        CFRetain(el);
        buttons.push(RetainedAx(el));
    }
    if role == "AXWebArea" {
        if let Some((_, _, w, h)) = copy_frame_attrs(el) {
            if w > 80.0 && h > 80.0 {
                CFRetain(el as CFTypeRef);
                web_areas.push(RetainedAx(el));
                return;
            }
        }
    }
    if matches!(role.as_str(), "AXSheet" | "AXDialog" | "AXMenu") {
        if let Some((_, _, w, h)) = copy_frame_attrs(el) {
            if w > 30.0 && h > 20.0 {
                CFRetain(el as CFTypeRef);
                modals.push(RetainedAx(el));
            }
        }
    }
    // Only recurse into structural container roles so browser toolbars/extensions/leaf buttons
    // are skipped in O(1) and AXWebArea is located in <2ms.
    if !matches!(
        role.as_str(),
        "AXWindow"
            | "AXGroup"
            | "AXSplitGroup"
            | "AXScrollArea"
            | "AXTabGroup"
            | "AXSheet"
            | "AXDialog"
            | "AXApplication"
    ) {
        return;
    }
    if let Some(children_val) = copy_raw_attr(el, "AXChildren") {
        if CFGetTypeID(children_val) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(children_val as CFArrayRef).min(40);
            for i in 0..count {
                if Instant::now() >= deadline || web_areas.len() >= 3 {
                    break;
                }
                let Some(child) = child_at(children_val, i) else {
                    continue;
                };
                discover_surfaces(
                    child,
                    depth + 1,
                    modals,
                    web_areas,
                    buttons,
                    deadline,
                    retry,
                );
            }
        }
        CFRelease(children_val);
    }
}

/// Follow the actual frontmost hit up to this web area. A busy page can
/// time out partway through this ascent, particularly on layout changes.
/// Distinguish that case from a successful read of a page without a dialog.
unsafe fn web_dialog_at_center(
    app: AXUIElementRef,
    web: AXUIElementRef,
    bounds: (f64, f64, f64, f64),
    deadline: Instant,
    retry: bool,
) -> Option<RetainedAx> {
    let (l, t, r, b) = bounds;
    if deadline <= Instant::now() || r - l < 80. || b - t < 60. {
        return None;
    }
    let (x, y) = ((l + r) * 0.5, (t + b) * 0.5);
    let limit = deadline.min(Instant::now() + Duration::from_millis(if retry { 155 } else { 76 }));
    let ascend = || -> Option<Option<RetainedAx>> {
        let mut child = std::ptr::null_mut();
        if AXUIElementCopyElementAtPosition(app, x as f32, y as f32, &mut child) != 0
            || child.is_null()
        {
            return None;
        }
        let mut cur = RetainedAx(child);
        let mut candidate = None;
        for _ in 0..25 {
            if CFEqual(cur.0, web) {
                return Some(candidate);
            }
            if Instant::now() >= limit {
                break;
            }
            AXUIElementSetMessagingTimeout(cur.0, if retry { 0.09 } else { 0.055 });
            let role = copy_string_attr(cur.0, "AXRole")?;
            if matches!(role.as_str(), "AXWebArea" | "AXWindow" | "AXApplication") {
                break;
            }
            if candidate.is_none() && is_dialog(cur.0, &role, x, y) {
                CFRetain(cur.0 as _);
                candidate = Some(RetainedAx(cur.0));
            }
            cur = RetainedAx(copy_ax_attr(cur.0, "AXParent")?);
        }
        None
    };
    if let Some(verified) = ascend() {
        return verified;
    }
    // Some WebKit proxies have incomplete AXParent chains. Look only
    // among this document's last direct children, require explicit modal
    // semantics and center coverage. Never search other frames/windows.
    if Instant::now() >= deadline {
        return None;
    }
    AXUIElementSetMessagingTimeout(web, if retry { 0.09 } else { 0.055 });
    let kids = copy_raw_attr(web, "AXChildren")?;
    if CFGetTypeID(kids) != CFArrayGetTypeID() {
        CFRelease(kids);
        return None;
    }
    let children = OwnedValue(kids);
    let limit = deadline.min(Instant::now() + Duration::from_millis(if retry { 86 } else { 40 }));
    for i in (0..CFArrayGetCount(children.0)).rev().take(6) {
        if Instant::now() >= limit {
            break;
        }
        let Some(k) = retained_child(children.0, i) else {
            continue;
        };
        AXUIElementSetMessagingTimeout(k.0, 0.04);
        if copy_string_attr(k.0, "AXRole").is_some_and(|role| is_dialog(k.0, &role, x, y)) {
            return Some(k);
        }
    }
    None
}

type ClipRect = (f64, f64, f64, f64);
fn nested_clip(base: Option<ClipRect>, frame: Option<ClipRect>) -> Option<ClipRect> {
    let Some((x, y, width, height)) = frame else {
        return base;
    };
    if width < 16. || height < 16. || [x, y, width, height].iter().any(|v| !v.is_finite()) {
        return base;
    }
    Some(match base {
        Some((l, t, r, b)) => (l.max(x), t.max(y), r.min(x + width), b.min(y + height)),
        None => (x, y, x + width, y + height),
    })
}

fn rect_intersects_clip(px: f64, py: f64, pw: f64, ph: f64, clip: (f64, f64, f64, f64)) -> bool {
    let (cx1, cy1, cx2, cy2) = clip;
    (px + pw) >= cx1 && px <= cx2 && (py + ph) >= cy1 && py <= cy2
}

unsafe fn is_dialog(el: AXUIElementRef, role: &str, x: f64, y: f64) -> bool {
    matches!(
        role,
        "AXGroup" | "AXDialog" | "AXSheet" | "AXSection" | "AXScrollArea"
    ) && (matches!(role, "AXDialog" | "AXSheet")
        || matches!(
            copy_string_attr(el, "AXSubrole").as_deref(),
            Some("AXApplicationDialog" | "AXApplicationAlertDialog" | "AXDialog")
        )
        || copy_bool_attr(el, "AXModal") == Some(true))
        && copy_frame_attrs(el).is_some_and(|(left, top, w, h)| {
            w >= 80. && h >= 60. && (left..=left + w).contains(&x) && (top..=top + h).contains(&y)
        })
}

#[allow(clippy::too_many_arguments)]
unsafe fn walk_ax_tree(
    el: AXUIElementRef,
    buttons: &[RetainedAx],
    depth: usize,
    max_depth: usize,
    geom: DisplayGeometry,
    clip: Option<(f64, f64, f64, f64)>,
    max_elements: usize,
    inside_web: bool,
    in_listbox: bool,
    out: &mut Vec<ReadableElement>,
    handles: &mut HashMap<String, ControlHandle>,
    graphics: &mut graphic::Graphics,
    deadline: Instant,
) {
    if Instant::now() >= deadline || depth > max_depth || out.len() >= max_elements || el.is_null()
    {
        return;
    }

    // WKWebView can service a snapshot and the AX tree on the same
    // thread. A 25 ms message deadline cuts a row in half during paint.
    // This is an upper bound, no sleep. Keep the overall walk deadline.
    AXUIElementSetMessagingTimeout(el, 0.075);
    let combined = if !inside_web && buttons.iter().any(|b| CFEqual(b.0, el)) {
        button_layout(el)
    } else {
        None
    };
    let (info, button_details) = match combined {
        Some((info, details)) => (Some(info), Some(details)),
        None => (layout(el), None),
    };
    let (role, rect, subtype) = if let Some(info) = info {
        (info.role, info.frame, info.subrole)
    } else {
        let Some(role) = copy_string_attr(el, "AXRole") else {
            return;
        };
        (role, None, None)
    };
    let bounds = || rect.or_else(|| copy_frame_attrs(el));
    // If the native fallback finds a web area that discovery missed,
    // its descendants cannot safely be used as native controls. They
    // are missing the document identity and dialog boundary.
    if !inside_web && role == "AXWebArea" {
        MISSED_READ.set(true);
    }
    let inside_web = inside_web || role == "AXWebArea";
    if role == "AXStaticText" && !in_listbox {
        // Native AppKit labels can carry the whole question or an error,
        // just like text in a WebView. They are never pressable handles. Keep space
        // for controls, restrict to the viewport, and bound prompt size.
        // A long visible source pane can hold several independent records.
        // Reserve room for inputs but do not silently drop its final rows.
        let text_limit = (max_elements * 3 / 5).min(168);
        let label_needed = inside_web
            && out.last().is_some_and(|e| {
                e.checked.is_some()
                    && e.title.is_empty()
                    && e.value.len() < 240
                    && matches!(e.role.as_str(), "AXCheckBox" | "AXRadioButton")
            });
        let quota = out.iter().filter(|e| e.role == "AXStaticText").count() >= text_limit;
        if quota && !label_needed {
            return;
        }
        if let Some((x, y, w, h)) = bounds() {
            let (xx, yy) = (x + w / 2., y + h / 2.);
            if w >= 3.
                && h >= 5.
                && clip.is_some_and(|(l, t, r, b)| xx >= l && xx <= r && yy >= t && yy <= b)
                && !protected_content(el)
            {
                let val = copy_string_attr(el, "AXValue")
                    .or_else(|| {
                        // A missing attribute halfway through a row can
                        // change the meaning of a nameless choice. Only retry
                        // a failed read here, never an application action.
                        (label_needed && Instant::now() < deadline)
                            .then(|| copy_string_attr(el, "AXValue"))
                            .flatten()
                    })
                    .filter(|v| !v.trim().is_empty())
                    .or_else(|| {
                        // Some native static labels expose their visible
                        // text as a description, without any AXValue.
                        if inside_web || Instant::now() >= deadline {
                            return None;
                        }
                        copy_string_attr(el, "AXTitle")
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| copy_string_attr(el, "AXDescription"))
                    })
                    .unwrap_or_default();
                let text = truncate(val.trim(), 120);
                if !text.is_empty() {
                    let (cx, cy) = geom.logical_to_norm(xx, yy);
                    let (x1, y1) = geom.logical_to_norm(x, y);
                    let (x2, y2) = geom.logical_to_norm(x + w, y + h);
                    // WebKit often omits the accessible label on a choice
                    // embedded in a table. Preserve adjacent static cells as
                    // non-interactive context, never as the control's AX name.
                    if label_needed {
                        if let Some(e) = out.last_mut() {
                            let span = if e.role == "AXRadioButton" {
                                580.
                            } else {
                                240.
                            };
                            if x1 >= e.cx as f64 - 2.
                                && x1 - (e.cx as f64) < span
                                && ((cy - e.cy as f64) * geom.logical_height).abs() <= 12000.
                            {
                                if !e.value.is_empty() {
                                    e.value.push_str(" · ");
                                }
                                e.value.push_str(&text);
                                if let Some(owner) = handles.get_mut(&e.id) {
                                    CFRetain(el as CFTypeRef);
                                    owner.row.push(RowCell {
                                        node: RetainedAx(el),
                                        value: text,
                                        center: (xx, yy),
                                    });
                                }
                                return;
                            }
                        }
                    }
                    // Tables expose the same cells through both AXRow
                    // and AXColumn. Do not lose later rows to duplicates.
                    if quota
                        || out.iter().any(|e| {
                            e.role == "AXStaticText"
                                && e.cx == cx.round() as i32
                                && e.cy == cy.round() as i32
                                && e.title == text
                        })
                    {
                        return;
                    }
                    // Static cells share the snapshot's ID space, but never
                    // receive an actionable handle. This also applies on
                    // the very first capture, when base == 0.
                    out.push(ReadableElement {
                        occluded: false,
                        id: format!("e{}", out.len() + 1),
                        role,
                        title: text,
                        value: String::new(),
                        focused: false,
                        enabled: false,
                        checked: None,
                        cx: cx.round() as i32,
                        cy: cy.round() as i32,
                        x1: x1 as i32,
                        y1: y1 as i32,
                        x2: x2 as i32,
                        y2: y2 as i32,
                    });
                }
            }
        }
        return;
    }
    if role == "AXImage" {
        if !protected_content(el) {
            if let Some(frame) = bounds() {
                graphics.observe(el, frame, clip, geom);
            }
        }
        return;
    }
    // Fast leaf skip: pure decorative text/dividers have no interactive children,
    // EXCEPT AXStaticText directly inside an ARIA listbox (`role="option"` in Chrome/WebKit!).
    if matches!(role.as_str(), "AXSplitter" | "AXScrollBar" | "AXUnknown") {
        return;
    }
    // Prune closed 0x0 menus so large native/Electron menu bars don't burn AX walk budget.
    if role == "AXMenu" && bounds().is_some_and(|(_, _, pw, ph)| pw < 2.0 || ph < 2.0) {
        return;
    }

    let subrole = if matches!(
        role.as_str(),
        "AXCheckBox" | "AXTextField" | "AXButton" | "AXList"
    ) {
        subtype
            .or_else(|| copy_string_attr(el, "AXSubrole"))
            .unwrap_or_default()
    } else {
        String::new()
    };

    let child_in_listbox = in_listbox
        || (role == "AXList"
            && is_aria_listbox_attrs(
                &subrole,
                &copy_string_attr(el, "AXRoleDescription").unwrap_or_default(),
            ));

    let is_interactive = matches!(
        role.as_str(),
        "AXButton"
            | "AXLink"
            | "AXTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXMenuButton"
            | "AXMenuItem"
            | "AXTab"
            | "AXSlider"
            | "AXComboBox"
            | "AXDateField"
            | "AXIncrementor"
            | "AXDisclosureTriangle"
    ) || subrole == "AXSwitch"
        || role == "AXSwitch"
        || (in_listbox && role == "AXStaticText");

    // Only fetch frame on interactive nodes OR coarse structural containers (saves ~60% AX IPC calls!)
    let list_viewport =
        inside_web && !child_in_listbox && matches!(role.as_str(), "AXList" | "AXScrollArea");
    let should_check_clip = is_interactive
        || list_viewport
        || ((2..=10).contains(&depth)
            && matches!(
                role.as_str(),
                "AXGroup" | "AXList" | "AXTable" | "AXRow" | "AXSection"
            ));
    let frame = should_check_clip.then(bounds).flatten();

    // Prune scrolled-out subtrees outside visible viewport (only when frame is reported non-zero).
    if let (Some((px, py, pw, ph)), Some(c)) = (frame, clip) {
        if pw > 1.0 && ph > 1.0 && !rect_intersects_clip(px, py, pw, ph, c) {
            return;
        }
    }

    if is_interactive {
        if let Some((px, py, pw, ph)) = frame {
            let visible = pw >= 4.0
                && ph >= 4.0
                && clip.is_none_or(|c| rect_intersects_clip(px, py, pw, ph, c));
            if visible {
                let details = button_details
                    .or_else(|| control_details(el))
                    .unwrap_or_default();
                let secure = subrole == "AXSecureTextField"
                    || details.protected.unwrap_or_else(|| protected_content(el));
                let title = details.title.unwrap_or_else(|| {
                    if details.title_complete {
                        title_from_label_element(el)
                    } else {
                        control_name(el)
                    }
                });
                let focused = details
                    .focused
                    .or_else(|| copy_bool_attr(el, "AXFocused"))
                    .unwrap_or(false);
                let enabled = details
                    .enabled
                    .or_else(|| copy_bool_attr(el, "AXEnabled"))
                    .unwrap_or(true);
                let is_toggle = matches!(
                    role.as_str(),
                    "AXCheckBox" | "AXRadioButton" | "AXDisclosureTriangle"
                ) || subrole == "AXSwitch"
                    || role == "AXSwitch";
                let checked = if is_toggle {
                    // A mixed/indeterminate value is neither on nor off.
                    match copy_int_attr(el, "AXValue") {
                        Some(0) => Some(false),
                        Some(1) => Some(true),
                        _ => None,
                    }
                } else if role == "AXTab" {
                    copy_bool_attr(el, "AXSelected")
                        .or_else(|| copy_int_attr(el, "AXValue").map(|v| v != 0))
                } else {
                    None
                };
                // Expose safe visible values of non-secure controls so the agent can detect
                // dirty pre-filled text or currently selected dropdown options!
                let value = if secure {
                    "[secure]".to_string()
                } else if editable_role(&role)
                    || matches!(role.as_str(), "AXPopUpButton" | "AXDateField" | "AXSlider")
                    || (in_listbox && role == "AXStaticText")
                {
                    copy_value_as_string(el)
                        .or_else(|| {
                            if role == "AXPopUpButton" {
                                copy_string_attr(el, "AXTitle")
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };

                if !title.trim().is_empty()
                    || !value.trim().is_empty()
                    || focused
                    // A visible icon can be actionable without a text
                    // alternative. Do not expose system window furniture.
                    || (role == "AXButton"
                        && (inside_web || subrole.is_empty())
                        && pw >= 10. && ph >= 10.)
                    || editable_role(&role)
                    || is_toggle
                {
                    let (x1, y1) = geom.logical_to_norm(px, py);
                    let (x2, y2) = geom.logical_to_norm(px + pw, py + ph);
                    let cx = ((x1 + x2) * 0.5).round() as i32;
                    let cy = ((y1 + y2) * 0.5).round() as i32;
                    let dup = out.iter().any(|prev| {
                        prev.role == role
                            && (prev.cx - cx).abs() <= 2
                            && (prev.cy - cy).abs() <= 2
                            && prev.title == title.trim()
                    });
                    if !dup && x2 > x1 && y2 > y1 {
                        let id = format!("e{}", out.len() + 1);
                        let effective_role = if subrole == "AXSwitch" {
                            "AXSwitch".to_string()
                        } else if role == "AXTextField" && subrole == "AXSearchField" {
                            "AXSearchField".to_string()
                        } else if in_listbox && role == "AXStaticText" {
                            "AXOption".to_string()
                        } else {
                            role.clone()
                        };
                        CFRetain(el as CFTypeRef);
                        handles.insert(
                            id.clone(),
                            ControlHandle {
                                native_search: !secure
                                    && !inside_web
                                    && (role == "AXSearchField"
                                        || (role == "AXTextField" && subrole == "AXSearchField")),
                                range: if role == "AXSlider" && !secure {
                                    range::limits(el)
                                } else {
                                    None
                                },
                                element: RetainedAx(el),
                                padding: (editable_role(&role) && value.trim() != value)
                                    .then(|| value.clone()),
                                viewport: clip.map(|(l, t, r, b)| {
                                    let (x1, y1) = geom.logical_to_norm(l, t);
                                    let (x2, y2) = geom.logical_to_norm(r, b);
                                    [
                                        x1.round() as i32,
                                        y1.round() as i32,
                                        x2.round() as i32,
                                        y2.round() as i32,
                                    ]
                                }),
                                row: vec![],
                            },
                        );
                        out.push(ReadableElement {
                            occluded: false,
                            id,
                            role: effective_role,
                            title: title.trim().to_string(),
                            value: value.trim().to_string(),
                            focused,
                            enabled,
                            checked,
                            cx,
                            cy,
                            x1: x1.round() as i32,
                            y1: y1.round() as i32,
                            x2: x2.round() as i32,
                            y2: y2.round() as i32,
                        });
                    }
                }
            }
        }
    }
    if out.len() >= max_elements || Instant::now() >= deadline {
        return;
    }

    // Skip recursing into pure leaf controls (buttons/inputs/checkboxes don't hold nested form trees).
    // Note: an open AXPopUpButton may hold an AXMenu child on macOS, so only skip closed popups.
    if matches!(
        role.as_str(),
        "AXStaticText"
            | "AXTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSlider"
            | "AXIncrementor"
    ) {
        return;
    }
    if role == "AXPopUpButton" {
        if let Some(children_val) = copy_raw_attr(el, "AXChildren") {
            if CFGetTypeID(children_val) == CFArrayGetTypeID() {
                let count = CFArrayGetCount(children_val as CFArrayRef).min(8);
                for i in 0..count {
                    let Some(child) = child_at(children_val, i) else {
                        continue;
                    };
                    let cr = copy_string_attr(child, "AXRole").unwrap_or_default();
                    if cr == "AXMenu" {
                        walk_ax_tree(
                            child,
                            buttons,
                            depth + 1,
                            max_depth,
                            geom,
                            None,
                            max_elements,
                            inside_web,
                            false,
                            out,
                            handles,
                            graphics,
                            deadline,
                        );
                    }
                }
            }
            CFRelease(children_val);
        }
        return;
    }

    // Some renderers retain list rows above and below a scrolling pane
    // in the AX tree. They can still lie inside the *window*. Intersect
    // with that list's own frame before collecting child labels. Never
    // clip a custom listbox that can legitimately open outside its owner.
    let clip = if list_viewport {
        nested_clip(clip, frame)
    } else {
        clip
    };
    #[cfg(feature = "desktop-check")]
    if inside_web
        && depth < 16
        && (list_viewport
            || (role == "AXGroup" && frame.is_some_and(|(_, _, w, h)| w > 180. && h > 180.)))
    {
        // At most the first few containers in the signed fixture. No
        // content, IDs, paths or URLs in diagnostics.
        static LIST_VIEWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if LIST_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
            eprintln!("LIST_VIEW depth={depth} role={role} frame={frame:?} inherited={clip:?}");
        }
    }

    let group_start = out.len();
    // A WebKit table exposes the same cells twice through AXRow and
    // AXColumn. A column pass can exhaust the read budget, duplicate text
    // or attach part of a different row to a radio button. Traverse each
    // visible row once, in order, including its column header cells.
    let children_val = if matches!(role.as_str(), "AXTable" | "AXOutline") {
        let list = |name| {
            copy_raw_attr(el, name).filter(|v| {
                let valid =
                    CFGetTypeID(*v) == CFArrayGetTypeID() && CFArrayGetCount(*v as CFArrayRef) > 0;
                if !valid {
                    CFRelease(*v)
                }
                valid
            })
        };
        // Prefer `AXVisibleRows` on both web and native `AXTable`/`AXOutline` so
        // huge native lists (e.g. Mail 2700+ rows, Finder) never exhaust the AX budget.
        let rows = list("AXVisibleRows").or_else(|| {
            (inside_web && role == "AXTable")
                .then(|| {
                    list("AXRows").filter(|v| {
                        // For a long table below the fold prefer visible children
                        // over an unbounded list starting at row zero.
                        if CFArrayGetCount(*v as CFArrayRef) <= 120 {
                            true
                        } else {
                            CFRelease(*v);
                            false
                        }
                    })
                })
                .flatten()
        });
        rows.or_else(|| list("AXVisibleChildren"))
            .or_else(|| copy_raw_attr(el, "AXChildren"))
    } else {
        copy_raw_attr(el, "AXChildren")
    };

    if let Some(children_val) = children_val {
        if CFGetTypeID(children_val) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(children_val as CFArrayRef).min(120);
            for i in 0..count {
                if out.len() >= max_elements || Instant::now() >= deadline {
                    break;
                }
                let Some(child) = child_at(children_val, i) else {
                    continue;
                };
                walk_ax_tree(
                    child,
                    buttons,
                    depth + 1,
                    max_depth,
                    geom,
                    clip,
                    max_elements,
                    inside_web,
                    child_in_listbox,
                    out,
                    handles,
                    graphics,
                    deadline,
                );
            }
        }
        CFRelease(children_val);
    }
    // Only query visible native rows that yielded a readable label.
    // A row is evidence, not a clickable handle. Prefer the nearest
    // explicit selection in a nested list and never change a toggle.
    if !inside_web && role == "AXRow" && Instant::now() < deadline {
        let labels = out[group_start..]
            .iter_mut()
            .filter(|e| e.role == "AXStaticText" && !e.enabled && e.checked.is_none());
        let mut labels = labels.peekable();
        if labels.peek().is_some() {
            if let Some(selected) = copy_bool_attr(el, "AXSelected") {
                for label in labels {
                    label.checked = Some(selected);
                }
            }
        }
    }
    // WebKit flattens some scrollable lists with custom CSS to AXGroup.
    // A generic group is *not* a clipping boundary. Require a homogeneous
    // run of row actions and independently observe that a row whose center
    // lies outside the group cannot actually be hit there.
    if role == "AXGroup" && inside_web && !child_in_listbox && out.len() >= group_start + 6 {
        if let Some((_, _, w, h)) = frame.filter(|(_, _, w, h)| *w >= 100. && *h >= 95.) {
            if let (Some(outer), Some(inner)) = (clip, nested_clip(clip, frame)) {
                if outer != inner && w <= geom.logical_width && h <= geom.logical_height {
                    let (x1, y1) = geom.logical_to_norm(inner.0, inner.1);
                    let (x2, y2) = geom.logical_to_norm(inner.2, inner.3);
                    let pane = [
                        x1.round() as i32,
                        y1.round() as i32,
                        x2.round() as i32,
                        y2.round() as i32,
                    ];
                    let section = &mut out[group_start..];
                    if let Some(sample) = overflow_row(section, pane) {
                        if let Some(key) = handles.get(&sample.id) {
                            let (cx, cy) = geom.norm_to_logical(sample.cx as f64, sample.cy as f64);
                            if let Some(hit) = element_at(cx, cy) {
                                let mut pid = 0;
                                let mut owner = 0;
                                let outside = AXUIElementGetPid(hit.0, &mut pid) == kAXErrorSuccess
                                    && AXUIElementGetPid(key.element.0, &mut owner)
                                        == kAXErrorSuccess
                                    && owner == pid
                                    && !CFEqual(hit.0, key.element.0)
                                    && copy_string_attr(hit.0, "AXRole").is_some_and(|r| {
                                        matches!(
                                            r.as_str(),
                                            "AXWebArea"
                                                | "AXGroup"
                                                | "AXScrollArea"
                                                | "AXHeading"
                                                | "AXList"
                                        ) || (r == "AXButton"
                                            && control_name(hit.0) != sample.title)
                                    });
                                if outside {
                                    restrict_rows(section, pane, handles)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn center_inside(e: &ReadableElement, [l, t, r, b]: [i32; 4]) -> bool {
    e.cx > l && e.cx < r && e.cy > t && e.cy < b
}
fn overflow_row(rows: &[ReadableElement], bounds: [i32; 4]) -> Option<&ReadableElement> {
    let [l, t, r, b] = bounds;
    if l >= r
        || t >= b
        || rows.iter().any(|e| {
            e.id.is_empty()
                || e.focused
                || e.cx <= l
                || e.cx >= r
                || !matches!(e.role.as_str(), "AXStaticText" | "AXButton" | "AXLink")
        })
    {
        return None;
    }
    let mut buttons = rows.iter().filter(|e| e.role != "AXStaticText");
    let first = buttons.next()?;
    let same = |e: &ReadableElement| {
        e.title == first.title && e.role == first.role && e.cx.abs_diff(first.cx) <= 12
    };
    if first.title.is_empty()
        || !buttons.all(same)
        || rows
            .iter()
            .filter(|e| same(e) && center_inside(e, bounds))
            .count()
            < 3
    {
        return None;
    }
    // Prefer a center below the group (often the unobstructed margin)
    // over a point hidden by a toolbar or a sticky header above it.
    rows.iter()
        .find(|e| same(e) && e.y1 >= b)
        .or_else(|| rows.iter().rev().find(|e| same(e) && e.y2 <= t))
}
fn restrict_rows(
    rows: &mut [ReadableElement],
    pane: [i32; 4],
    handles: &mut HashMap<String, ControlHandle>,
) {
    for row in rows {
        if !center_inside(row, pane) {
            handles.remove(&row.id);
            row.id.clear();
        } else if let Some(key) = handles.get_mut(&row.id) {
            key.viewport = Some(pane);
        }
    }
}

unsafe fn copy_value_as_string(el: AXUIElementRef) -> Option<String> {
    let val = copy_raw_attr(el, "AXValue")?;
    let out = if CFGetTypeID(val) == CFStringGetTypeID() && CFStringGetLength(val) <= 32768 {
        cfstring_to_rust(val)
    } else if CFGetTypeID(val) == CFNumberGetTypeID() {
        let mut f: f64 = 0.0;
        if CFNumberGetValue(val, kCFNumberFloat64Type, &mut f as *mut f64 as *mut _)
            && f.is_finite()
        {
            if f.fract() == 0.0 && f.abs() < 1e15 {
                Some(format!("{}", f as i64))
            } else {
                Some(format!("{f}"))
            }
        } else {
            None
        }
    } else {
        None
    };
    CFRelease(val);
    out.or_else(|| copy_string_attr(el, "AXValueDescription").filter(|s| !s.trim().is_empty()))
}

unsafe fn copy_int_attr(el: AXUIElementRef, name: &str) -> Option<i64> {
    let val = copy_raw_attr(el, name)?;
    let out = if CFGetTypeID(val) == CFNumberGetTypeID() {
        let mut n: i64 = 0;
        if CFNumberGetValue(val, kCFNumberSInt64Type, &mut n as *mut i64 as *mut _) {
            Some(n)
        } else {
            None
        }
    } else if CFGetTypeID(val) == CFBooleanGetTypeID() {
        Some(i64::from(CFBooleanGetValue(val as CFBooleanRef)))
    } else {
        None
    };
    CFRelease(val);
    out
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let out: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{out}…")
    } else {
        out
    }
}

/// Decodes macOS `AXMenuItemCmdChar` + `AXMenuItemCmdModifiers` (`HIToolbox` bitmask:
/// bit 0 = Shift, bit 1 = Option, bit 2 = Control, bit 3 = No-Command) into `gui_hotkey` syntax.
pub(crate) fn format_ax_menu_hotkey(cmd_char: &str, mods: i64) -> Option<String> {
    let mut chars = cmd_char.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let key = match ch {
        '+' => "plus".to_string(),
        '-' => "minus".to_string(),
        ' ' => "space".to_string(),
        '\t' => "tab".to_string(),
        '\r' | '\n' => "return".to_string(),
        '\u{1b}' => "escape".to_string(),
        c if c.is_control() || (c as u32) >= 0xF700 => return None,
        c => c.to_ascii_lowercase().to_string(),
    };
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    if (mods & 4) != 0 {
        parts.push("ctrl");
    }
    if (mods & 2) != 0 {
        parts.push("opt");
    }
    if (mods & 1) != 0 {
        parts.push("shift");
    }
    if (mods & 8) == 0 {
        parts.push("cmd");
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(&key);
    Some(parts.join("+"))
}

fn is_boilerplate_menu_hotkey(hotkey: &str) -> bool {
    matches!(
        hotkey,
        "cmd+c"
            | "cmd+v"
            | "cmd+x"
            | "cmd+a"
            | "cmd+z"
            | "shift+cmd+z"
            | "cmd+q"
            | "cmd+h"
            | "opt+cmd+h"
            | "cmd+m"
            | "cmd+,"
            | "cmd+?"
            | "ctrl+cmd+space"
    )
}

fn is_safe_menu_item_title(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t.chars().count() > 22 {
        return false;
    }
    // Skip dynamic selection-bound menu items that embed filenames/quotes (e.g. Finder
    // `使用“xxx.pptx”新建文件夹`) so user filenames never leak into menu summaries.
    if t.contains('“') || t.contains('”') || t.contains('"') || t.contains('\n') {
        return false;
    }
    let low = t.to_ascii_lowercase();
    !matches!(
        low.rsplit('.').next(),
        Some("docx" | "doc" | "pdf" | "pptx" | "xlsx" | "key" | "pages" | "png" | "jpg")
    )
}

/// Reads level-1 enabled menu items that carry keyboard shortcuts directly from `AXMenuBar`
/// (never descending into submenus like `Open Recent`), bounded by `budget`.
unsafe fn read_app_menu_shortcuts_bounded(pid: i32, budget: Duration) -> Option<String> {
    let t0 = Instant::now();
    let app_el = AXUIElementCreateApplication(pid);
    if app_el.is_null() {
        return None;
    }
    let _app_guard = RetainedAx(app_el);
    AXUIElementSetMessagingTimeout(app_el, 0.045);

    let bar = copy_ax_attr(app_el, "AXMenuBar").map(RetainedAx)?;
    let bar_kids = copy_raw_attr(bar.0, "AXChildren")?;
    if CFGetTypeID(bar_kids) != CFArrayGetTypeID() {
        CFRelease(bar_kids);
        return None;
    }
    let bar_count = CFArrayGetCount(bar_kids as CFArrayRef).min(12);
    let mut sections: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    const MAX_TOTAL_CHARS: usize = 480;

    // Skip index 0 (the system Apple `` menu).
    for i in 1..bar_count {
        if t0.elapsed() >= budget || total_chars >= MAX_TOTAL_CHARS {
            break;
        }
        let Some(mbi) = child_at(bar_kids, i) else {
            continue;
        };
        let menu_title = copy_string_attr(mbi, "AXTitle").unwrap_or_default();
        let menu_title = menu_title.trim();
        if menu_title.is_empty()
            || matches!(
                menu_title.to_ascii_lowercase().as_str(),
                "apple" | "help" | "帮助"
            )
        {
            continue;
        }
        // Each AXMenuBarItem owns a single AXMenu child containing its top-level AXMenuItems.
        let Some(mbi_kids) = copy_raw_attr(mbi, "AXChildren") else {
            continue;
        };
        let mut items_out: Vec<String> = Vec::new();
        if CFGetTypeID(mbi_kids) == CFArrayGetTypeID()
            && CFArrayGetCount(mbi_kids as CFArrayRef) > 0
        {
            if let Some(menu_el) = child_at(mbi_kids, 0) {
                if let Some(mi_arr) = copy_raw_attr(menu_el, "AXChildren") {
                    if CFGetTypeID(mi_arr) == CFArrayGetTypeID() {
                        let mi_count = CFArrayGetCount(mi_arr as CFArrayRef).min(40);
                        for j in 0..mi_count {
                            if t0.elapsed() >= budget || items_out.len() >= 10 {
                                break;
                            }
                            let Some(mi) = child_at(mi_arr, j) else {
                                continue;
                            };
                            if copy_bool_attr(mi, "AXEnabled") == Some(false) {
                                continue;
                            }
                            let title = copy_string_attr(mi, "AXTitle").unwrap_or_default();
                            let title = title.trim();
                            if !is_safe_menu_item_title(title) || is_destructive_menu_item(title) {
                                continue;
                            }
                            if let Some(cmd_char) =
                                copy_string_attr(mi, "AXMenuItemCmdChar").filter(|s| !s.is_empty())
                            {
                                let mods = copy_int_attr(mi, "AXMenuItemCmdModifiers").unwrap_or(0);
                                if let Some(hk) = format_ax_menu_hotkey(&cmd_char, mods) {
                                    if !is_boilerplate_menu_hotkey(&hk) {
                                        let entry = format!("{title}({hk})");
                                        if !items_out.contains(&entry) {
                                            items_out.push(entry);
                                        }
                                    }
                                }
                            } else if items_out.len() < 8 {
                                // Include concise high-signal shortcut-less menu items (triggerable
                                // directly via `gui_menu_click("菜单 > 项名")`).
                                let entry = title.to_owned();
                                if !items_out.contains(&entry) {
                                    items_out.push(entry);
                                }
                            }
                        }
                    }
                    CFRelease(mi_arr);
                }
            }
        }
        CFRelease(mbi_kids);
        if !items_out.is_empty() {
            let sec = format!("{menu_title}: {}", items_out.join(", "));
            total_chars += sec.chars().count() + 3;
            sections.push(sec);
        }
    }
    CFRelease(bar_kids);

    if sections.is_empty() {
        None
    } else {
        Some(format!(
            "[应用菜单与快捷键（带括号用 gui_hotkey，无括号用 gui_menu_click）] {}",
            truncate(&sections.join(" | "), MAX_TOTAL_CHARS)
        ))
    }
}

unsafe fn title_from_label_element(el: AXUIElementRef) -> String {
    // Follow HTML `<label for=...>` via AXTitleUIElement when direct title/description is empty.
    if let Some(label) = copy_ax_attr(el, "AXTitleUIElement").map(RetainedAx) {
        let lbl_el = label.0;
        if protected_content(lbl_el)
            || copy_string_attr(lbl_el, "AXSubrole").as_deref() == Some("AXSecureTextField")
        {
            return String::new();
        }
        let lbl = copy_string_attr(lbl_el, "AXValue")
            .or_else(|| copy_string_attr(lbl_el, "AXTitle"))
            .unwrap_or_default();
        if !lbl.trim().is_empty() {
            return lbl;
        }
    }
    String::new()
}

unsafe fn control_name(el: AXUIElementRef) -> String {
    if let Some(s) = ["AXTitle", "AXDescription", "AXPlaceholderValue", "AXHelp"]
        .iter()
        .find_map(|name| copy_string_attr(el, name).filter(|s| !s.trim().is_empty()))
    {
        return s;
    }
    title_from_label_element(el)
}

fn editable_role(role: &str) -> bool {
    matches!(
        role,
        "AXTextField"
            | "AXTextArea"
            | "AXComboBox"
            | "AXSearchField"
            | "AXEditableText"
            | "AXIncrementor"
    )
}

/// A short-lived local readback. Never put the field's text in logs or prompts.
pub struct FocusedText {
    owner: Option<RetainedAx>,
    pub pid: i32,
    pub role: String,
    pub secure: bool,
    pub editable: bool,
    pub value: Option<String>,
    pub selection: Option<(isize, isize)>,
    pub frame: Option<(f64, f64, f64, f64)>,
}

/// Read-only proof for a single-line editor which is rebuilt *by* the
/// last input event. This has no operation for focusing or writing.
pub(crate) struct EmptyEditor {
    window: RetainedAx,
    name: Option<String>,
    subrole: Option<String>,
}

impl EmptyEditor {
    pub(crate) fn capture(field: &FocusedText) -> Option<Self> {
        if !field.empty_line() {
            return None;
        }
        let owner = field.owner.as_ref()?;
        let name = field.field_name();
        let subrole = unsafe { copy_string_attr(owner.0, "AXSubrole") };
        if name.is_none()
            && subrole.as_deref() != Some("AXSearchField")
            && field.role != "AXSearchField"
        {
            return None;
        }
        let window = unsafe { RetainedAx(copy_ax_attr(owner.0, "AXWindow")?) };
        Some(Self {
            window,
            name,
            subrole,
        })
    }

    pub(crate) fn confirms(&self, before: &FocusedText, after: &FocusedText, text: &str) -> bool {
        if !before.full_echo(after, text) {
            return false;
        }
        let Some(owner) = &after.owner else {
            return false;
        };
        unsafe {
            copy_ax_attr(owner.0, "AXWindow")
                .map(RetainedAx)
                .is_some_and(|w| CFEqual(w.0, self.window.0))
                && self.subrole == copy_string_attr(owner.0, "AXSubrole")
                && self.name == after.field_name()
        }
    }
}

/// Captured read-only identity of a focused editor used to distinguish a
/// legitimate in-place control remount (e.g. React/WebKit/AppKit recreating an
/// input node on first keystroke) from focus jumping to a different field in
/// the same application.
pub(crate) struct EditorIdentity {
    window: RetainedAx,
    subrole: Option<String>,
    name: Option<String>,
}

impl EditorIdentity {
    pub(crate) fn capture(field: &FocusedText) -> Option<Self> {
        let owner = field.owner.as_ref()?;
        let window = unsafe { RetainedAx(copy_ax_attr(owner.0, "AXWindow")?) };
        let subrole = unsafe { copy_string_attr(owner.0, "AXSubrole") };
        let name = field.field_name();
        Some(Self {
            window,
            subrole,
            name,
        })
    }

    pub(crate) fn matches_rebuilt(&self, before: &FocusedText, after: &FocusedText) -> bool {
        if before.pid != after.pid
            || before.role != after.role
            || before.secure
            || after.secure
            || !before.editable
            || !after.editable
        {
            return false;
        }
        // Only treat a different AXUIElement as an in-place rebuild when the
        // original control was actually destroyed/unmounted. If the original
        // element is still alive, focus moved to a sibling field.
        if before.owner_is_alive() {
            return false;
        }
        let same_frame =
            before
                .frame
                .zip(after.frame)
                .is_some_and(|((x, y, w, h), (a, b, c, d))| {
                    let height_ok = if before.role == "AXTextArea" {
                        d >= h - 4.0
                    } else {
                        (h - d).abs() <= 4.0
                    };
                    w > 0.0
                        && h > 0.0
                        && c > 0.0
                        && d > 0.0
                        && (x - a).abs() <= 4.0
                        && (y - b).abs() <= 4.0
                        && (w - c).abs() <= 4.0
                        && height_ok
                });
        if !same_frame {
            return false;
        }
        let Some(owner) = &after.owner else {
            return false;
        };
        unsafe {
            copy_ax_attr(owner.0, "AXWindow")
                .map(RetainedAx)
                .is_some_and(|w| CFEqual(w.0, self.window.0))
                && self.subrole == copy_string_attr(owner.0, "AXSubrole")
                && self.name == after.field_name()
        }
    }
}

impl FocusedText {
    #[cfg(test)]
    pub(crate) fn synthetic(
        pid: i32,
        role: &str,
        frame: Option<(f64, f64, f64, f64)>,
        editable: bool,
        secure: bool,
        value: Option<&str>,
        selection: Option<(isize, isize)>,
    ) -> Self {
        Self {
            owner: None,
            pid,
            role: role.to_owned(),
            secure,
            editable,
            value: value.map(str::to_owned),
            selection,
            frame,
        }
    }

    fn owner_is_alive(&self) -> bool {
        let Some(owner) = &self.owner else {
            return false;
        };
        unsafe { copy_string_attr(owner.0, "AXRole").is_some() }
    }

    fn empty_line(&self) -> bool {
        self.pid > 0
            && self.editable
            && !self.secure
            && matches!(self.role.as_str(), "AXTextField" | "AXSearchField")
            && self.value.as_deref() == Some("")
            && matches!(self.selection, None | Some((0, 0)))
            && self.frame.is_some_and(|(_, _, w, h)| w > 0. && h > 0.)
    }

    fn full_echo(&self, after: &Self, text: &str) -> bool {
        self.empty_line()
            && !text.is_empty()
            && after.pid == self.pid
            && after.role == self.role
            && after.editable
            && !after.secure
            && after.value.as_deref() == Some(text)
            && self
                .frame
                .zip(after.frame)
                .is_some_and(|((x, y, w, h), (a, b, c, d))| {
                    c > 0. && d > 0. && [x - a, y - b, w - c, h - d].iter().all(|v| v.abs() <= 3.)
                })
    }

    pub fn same_editor(&self, other: &Self) -> bool {
        if self.pid != other.pid
            || self.role != other.role
            || self.secure
            || other.secure
            || !self.editable
            || !other.editable
        {
            return false;
        }
        match (&self.owner, &other.owner) {
            (Some(first), Some(second)) => unsafe { CFEqual(first.0, second.0) },
            (None, None) => self.frame == other.frame,
            _ => false,
        }
    }

    /// Select on the retained editor only. A positive return from AX is
    /// never sufficient to write: the caller must re-read the range and
    /// verify both the value and current focus.
    pub(crate) fn select_exact_range(&self, len: isize) -> bool {
        self.set_selection(len, false)
    }

    pub(crate) fn select_end(&self, len: isize) -> bool {
        self.set_selection(len, true)
    }

    fn set_selection(&self, len: isize, end: bool) -> bool {
        let Some(owner) = &self.owner else {
            return false;
        };
        if self.secure
            || !self.editable
            || len <= 0
            || !matches!(
                self.role.as_str(),
                "AXTextField" | "AXSearchField" | "AXTextArea" | "AXComboBox"
            )
            || !self
                .value
                .as_ref()
                .is_some_and(|s| s.encode_utf16().count() == len as usize)
        {
            return false;
        }
        let range = if end { [len, 0isize] } else { [0isize, len] };
        Self::select_range_on(owner, range)
    }

    fn select_range_on(owner: &RetainedAx, range: [isize; 2]) -> bool {
        unsafe {
            let value = AXValueCreate(4, range.as_ptr().cast());
            if value.is_null() {
                return false;
            }
            let name = cfstring_new("AXSelectedTextRange");
            let result = AXUIElementSetAttributeValue(owner.0, name, value as CFTypeRef);
            CFRelease(name as CFTypeRef);
            CFRelease(value as CFTypeRef);
            result == kAXErrorSuccess
        }
    }

    /// Require an actual search field (semantic role, subrole or its own
    /// accessible name). A random editable control cannot authorize Return.
    pub fn is_search_field(&self) -> bool {
        if self.secure
            || !self.editable
            || !matches!(
                self.role.as_str(),
                "AXTextField" | "AXSearchField" | "AXComboBox"
            )
        {
            return false;
        }
        if self.role == "AXSearchField" {
            return true;
        }
        let Some(owner) = &self.owner else {
            return false;
        };
        unsafe {
            if copy_string_attr(owner.0, "AXSubrole").as_deref() == Some("AXSearchField") {
                return true;
            }
            [
                "AXTitle",
                "AXDescription",
                "AXHelp",
                "AXPlaceholderValue",
                "AXRoleDescription",
                "AXDOMIdentifier",
            ]
            .iter()
            .filter_map(|attr| copy_string_attr(owner.0, attr))
            .any(|value| {
                value.to_lowercase().contains("search")
                    || value.contains("搜索")
                    || value.contains("搜一搜")
            })
        }
    }

    pub fn contains_point(&self, x: f64, y: f64) -> bool {
        self.frame.is_some_and(|(px, py, w, h)| {
            x >= px - 4. && x <= px + w + 4. && y >= py - 4. && y <= py + h + 4.
        })
    }

    /// Continuation requires the submitted prefix and an insertion point at
    /// its end. Seeing the same PID/element before WebKit processes a key is
    /// not evidence that it is still the input target after its JS handlers.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn confirms_prefix(&self, after: &Self, prefix: &str, replace: bool) -> bool {
        if !self.same_editor(after) || prefix.is_empty() {
            return false;
        }
        let len = prefix.encode_utf16().count() as isize;
        if replace {
            return after.value.as_deref() == Some(prefix)
                && (after.selection == Some((len, 0))
                    || (after.selection.is_none()
                        && self.selection.is_none()
                        && self.value != after.value));
        }
        let Some((at, _)) = self.selection else {
            return false;
        };
        at >= 0
            && at
                .checked_add(len)
                .is_some_and(|end| after.selection == Some((end, 0)))
            && self.confirms_insert(after, prefix)
    }

    pub fn confirms_insert(&self, after: &Self, text: &str) -> bool {
        if !self.same_editor(after) {
            return false;
        }
        if let Some(value) = &after.value {
            if let (Some(old), Some((start, len))) = (&self.value, self.selection) {
                if start >= 0 && len >= 0 {
                    let mut u: Vec<_> = old.encode_utf16().collect();
                    let end = (start as usize).saturating_add(len as usize);
                    if end <= u.len() {
                        u.splice(start as usize..end, text.encode_utf16());
                        return value.encode_utf16().eq(u)
                            && (self.value != after.value || self.selection != after.selection);
                    }
                }
            }
            if self
                .value
                .as_ref()
                .is_some_and(|old| old != value && !old.contains(text))
                && value.contains(text)
            {
                return true;
            }
        }
        // Some web editors expose selection, but do not expose the document.
        if self.value.is_none() || after.value.is_none() {
            if let (Some((before, _)), Some((end, 0))) = (self.selection, after.selection) {
                return end - before == text.encode_utf16().count() as isize;
            }
        }
        false
    }

    /// After the *last* event only: use the original AX object for readback.
    /// Never redirect an edit or submit to whatever happens to have focus now.
    /// Keep a local, non-serialized identity for forms which replace
    /// their entire DOM node synchronously in an input handler.
    pub(crate) fn field_name(&self) -> Option<String> {
        let owner = self.owner.as_ref()?;
        let name = unsafe { control_name(owner.0) };
        (!name.is_empty() && name.len() <= 240).then_some(name)
    }

    /// Verification only, never permission to type again. Verify a replacement
    /// control using all of pid, current hit, geometry, exact label/role and
    /// value. This is not valid for insertion, submission or secure fields.
    pub(crate) fn rerendered_holds(&self, name: &str, text: &str, at: (f64, f64, i32)) -> bool {
        let Some((l, t, w, h)) = self.frame else {
            return false;
        };
        let (x, y, pid) = at;
        if pid != self.pid
            || !self.editable
            || self.secure
            || !self.contains_point(x, y)
            || name.is_empty()
        {
            return false;
        }
        let Some(el) = element_at(x, y) else {
            return false;
        };
        unsafe {
            let mut current = 0;
            AXUIElementSetMessagingTimeout(el.0, 0.05);
            if AXUIElementGetPid(el.0, &mut current) != kAXErrorSuccess
                || current != pid
                || copy_string_attr(el.0, "AXRole").as_deref() != Some(self.role.as_str())
                || copy_string_attr(el.0, "AXSubrole").as_deref() == Some("AXSecureTextField")
                || protected_content(el.0)
                || control_name(el.0) != name
            {
                return false;
            }
            let Some((a, b, c, d)) = copy_frame_attrs(el.0) else {
                return false;
            };
            if [(a - l).abs(), (b - t).abs(), (c - w).abs(), (d - h).abs()]
                .iter()
                .any(|&delta| delta > 3.)
            {
                return false;
            }
            let value = copy_value_as_string(el.0);
            if self.value_matches(value.as_deref(), text) {
                return true;
            }
            let Some(raw) = copy_raw_attr(el.0, "AXValue") else {
                return false;
            };
            let number = CFGetTypeID(raw) == CFNumberGetTypeID();
            CFRelease(raw);
            number && value.as_deref().is_some_and(|v| same_number(v, text))
        }
    }

    pub fn original_holds(&self, text: &str) -> bool {
        let Some(handle) = &self.owner else {
            return false;
        };
        if self.secure || !self.editable {
            return false;
        }
        unsafe {
            // Revalidate role and protection before requesting the value.
            if let Some(meta) = target_meta(handle.0) {
                let secure = meta.subrole.as_deref() == Some("AXSecureTextField")
                    || meta
                        .protected
                        .unwrap_or_else(|| protected_content(handle.0));
                if meta.role != self.role || secure {
                    return false;
                }
            } else if copy_string_attr(handle.0, "AXRole").as_ref() != Some(&self.role)
                || copy_string_attr(handle.0, "AXSubrole").as_deref() == Some("AXSecureTextField")
                || protected_content(handle.0)
            {
                return false;
            }
            self.value_matches(copy_value_as_string(handle.0).as_deref(), text)
        }
    }
    pub fn confirms_replace(&self, after: &Self, text: &str) -> bool {
        self.same_editor(after) && self.value_matches(after.value.as_deref(), text)
    }
    fn value_matches(&self, value: Option<&str>, text: &str) -> bool {
        if let Some(val) = value {
            if val == text {
                return true;
            }
            if self.role != "AXIncrementor" {
                return false;
            }
            return same_number(val, text);
        }
        false
    }
}

// Compare exact decimal digits, never approximate nearby currency values.
fn same_number(left: &str, right: &str) -> bool {
    fn decimal(input: &str) -> Option<String> {
        let input = input.trim();
        let (sign, input) = match input.strip_prefix('-') {
            Some(v) => ("-", v),
            None => ("", input),
        };
        let (integer, fraction) = input.split_once('.').unwrap_or((input, ""));
        let mut groups = integer.split(',');
        let first = groups.next()?;
        if integer.contains(',') && (first.len() > 3 || groups.any(|g| g.len() != 3)) {
            return None;
        }
        let value = integer.replace(',', "");
        if value.is_empty()
            || !value
                .bytes()
                .chain(fraction.bytes())
                .all(|c| c.is_ascii_digit())
        {
            return None;
        }
        Some(format!(
            "{}{}.{}",
            sign,
            value,
            fraction.trim_end_matches('0')
        ))
    }
    decimal(left).is_some_and(|v| decimal(right).is_some_and(|r| r == v))
}

pub fn focused_text() -> Option<FocusedText> {
    read_focused_text(false)
}

/// A busy browser can omit the first focused node or its value.
pub fn retry_focused_text() -> Option<FocusedText> {
    read_focused_text(true)
}

pub(crate) fn read_focused_text(retry: bool) -> Option<FocusedText> {
    unsafe {
        let sys = RetainedAx(AXUIElementCreateSystemWide());
        if sys.0.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(sys.0, if retry { 0.140 } else { 0.05 });
        let el = RetainedAx(copy_ax_attr(sys.0, "AXFocusedUIElement")?);
        AXUIElementSetMessagingTimeout(el.0, if retry { 0.09 } else { 0.045 });
        let mut pid = 0;
        AXUIElementGetPid(el.0, &mut pid);
        let meta = focused_meta(el.0);
        let role = match meta.as_ref() {
            Some(m) => m.role.clone(),
            None => copy_string_attr(el.0, "AXRole")?,
        };
        let subrole_secure = meta
            .as_ref()
            .and_then(|m| m.subrole.as_deref())
            .map_or_else(
                || copy_string_attr(el.0, "AXSubrole").as_deref() == Some("AXSecureTextField"),
                |s| s == "AXSecureTextField",
            );
        let secure = subrole_secure
            || meta
                .as_ref()
                .and_then(|m| m.protected)
                .unwrap_or_else(|| protected_content(el.0));
        let mut selection = None;
        if !secure {
            if let Some(val) = copy_raw_attr(el.0, "AXSelectedTextRange") {
                let mut range = [0isize; 2];
                if CFGetTypeID(val) == AXValueGetTypeID()
                    && AXValueGetValue(val, 4, range.as_mut_ptr().cast())
                {
                    selection = Some((range[0], range[1]));
                }
                CFRelease(val);
            }
        }
        let editable = editable_role(&role)
            || meta
                .as_ref()
                .and_then(|m| m.editable)
                .or_else(|| copy_bool_attr(el.0, "AXEditable"))
                == Some(true)
            || (selection.is_some() && matches!(role.as_str(), "AXWebArea" | "AXGroup"));
        let value = if editable && !secure {
            copy_value_as_string(el.0)
        } else {
            None
        };
        let frame = meta
            .and_then(|m| m.frame)
            .or_else(|| copy_frame_attrs(el.0));
        Some(FocusedText {
            pid,
            role,
            secure,
            editable,
            value,
            selection,
            frame,
            owner: Some(el),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HitTarget {
    pub pid: i32,
    pub role: String,
    pub label: String,
}

/// Some switch widgets expose their label and description as preceding
/// static siblings. Keep this visible context separate from the actual AX name.
/// Only associate one unambiguous, horizontally aligned row in the viewport.
fn annotate_switch_rows(elements: &mut [ReadableElement], page: &WebPage, geom: DisplayGeometry) {
    for i in 0..elements.len() {
        let (before, tail) = elements.split_at_mut(i);
        let switch = &mut tail[0];
        if switch.role != "AXSwitch"
            || !switch.title.is_empty()
            || !switch.value.is_empty()
            || !page.contains(switch.cx as f64, switch.cy as f64)
        {
            continue;
        }
        let mut row = before.iter().rev().take(3).take_while(|e| {
            e.role == "AXStaticText"
                && !e.title.is_empty()
                && e.x2 < switch.x1
                && ((e.cy - switch.cy) as f64 * geom.logical_height).abs() < 20_000.
                && page.contains(e.cx as f64, e.cy as f64)
        });
        let Some(near) = row.next() else {
            continue;
        };
        let main = if let Some(prev) = row.next() {
            if (prev.x1 - near.x1).abs() > 5 || prev.cy >= near.cy || row.next().is_some() {
                continue;
            }
            prev
        } else {
            near
        };
        switch.value = main.title.clone();
    }
}

fn obscured(el: &ReadableElement, hit: &HitTarget) -> bool {
    if el.role == "AXSwitch" {
        return hit.role != "AXSwitch";
    }
    if matches!(hit.role.as_str(), "AXWebArea" | "AXGroup" | "AXScrollArea") {
        return true;
    }
    if hit.label.is_empty() || el.title.is_empty() || hit.matches_name(&el.title) {
        return false;
    }
    // Labels within an actual button may contain only part of its name.
    // Do not mark these disabled. The live hit is always checked again.
    hit.role == el.role
        || el.role == "AXButton"
            && hit.role == "AXStaticText"
            && !el.title.contains(&hit.label)
            && !hit.label.contains(&el.title)
}

/// Hit test immediately before posting a click. The semantic label is used by
/// the local risk classifier even if the remote tool omits or mislabels it.
pub fn hit_test(x: f64, y: f64) -> Option<HitTarget> {
    hit_anchor(x, y).map(|p| p.hit)
}

fn hit_test_once(x: f64, y: f64) -> Option<HitTarget> {
    let el = element_at(x, y)?;
    unsafe { inspect_target(el.0) }
}

fn element_at(x: f64, y: f64) -> Option<RetainedAx> {
    element_at_with_timeout(x, y, 0.05)
}

fn element_at_with_timeout(x: f64, y: f64, timeout: f32) -> Option<RetainedAx> {
    unsafe {
        let sys = RetainedAx(AXUIElementCreateSystemWide());
        if sys.0.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(sys.0, timeout);
        let mut raw = std::ptr::null_mut();
        let status = AXUIElementCopyElementAtPosition(sys.0, x as f32, y as f32, &mut raw);
        // The system-wide handle also sets a process default. Don't leave
        // the longer retry budget in effect for tree walks.
        if timeout > 0.05 {
            AXUIElementSetMessagingTimeout(sys.0, 0.05);
        }
        if status != 0 || raw.is_null() {
            return None;
        }
        Some(RetainedAx(raw))
    }
}

unsafe fn inspect_target(el: AXUIElementRef) -> Option<HitTarget> {
    inspect_target_with_timeout(el, 0.04)
}

unsafe fn inspect_target_with_timeout(el: AXUIElementRef, timeout: f32) -> Option<HitTarget> {
    inspect_target_inner(el, timeout, false).map(|(hit, _)| hit)
}

/// Inspect target identity and `AXEnabled` in a single batched `target_meta` IPC.
unsafe fn inspect_target_checked(el: AXUIElementRef, timeout: f32) -> Option<(HitTarget, bool)> {
    inspect_target_inner(el, timeout, true)
}

unsafe fn inspect_target_inner(
    el: AXUIElementRef,
    timeout: f32,
    need_enabled: bool,
) -> Option<(HitTarget, bool)> {
    AXUIElementSetMessagingTimeout(el, timeout);
    let mut pid = 0;
    if AXUIElementGetPid(el, &mut pid) != kAXErrorSuccess || pid <= 0 {
        return None;
    }
    if pid == std::process::id() as i32 {
        // Report the occluder to the input guard without inspecting it.
        return Some((
            HitTarget {
                pid,
                role: String::new(),
                label: String::new(),
            },
            false,
        ));
    }
    // Do not request a field value when identifying a target.
    if let Some(meta) = target_meta(el) {
        let role = if meta.subrole.as_deref() == Some("AXSwitch") {
            "AXSwitch".into()
        } else {
            meta.role
        };
        let mut label = meta.title.unwrap_or_else(|| {
            if meta.title_complete {
                title_from_label_element(el)
            } else {
                control_name(el)
            }
        });
        if label.is_empty()
            && matches!(role.as_str(), "AXStaticText" | "AXLink" | "AXCell")
            && !meta.protected.unwrap_or_else(|| protected_content(el))
        {
            label = copy_string_attr(el, "AXValue").unwrap_or_default();
        }
        let enabled = if need_enabled {
            meta.enabled.or_else(|| copy_bool_attr(el, "AXEnabled")) != Some(false)
        } else {
            true
        };
        return Some((
            HitTarget {
                pid,
                role,
                label: truncate(&label, 112),
            },
            enabled,
        ));
    }
    let role = if copy_string_attr(el, "AXSubrole").as_deref() == Some("AXSwitch") {
        "AXSwitch".into()
    } else {
        copy_string_attr(el, "AXRole")?
    };
    let mut label = control_name(el);
    if label.is_empty()
        && matches!(role.as_str(), "AXStaticText" | "AXLink" | "AXCell")
        && !protected_content(el)
    {
        label = copy_string_attr(el, "AXValue").unwrap_or_default();
    }
    let enabled = if need_enabled {
        copy_bool_attr(el, "AXEnabled") != Some(false)
    } else {
        true
    };
    Some((
        HitTarget {
            pid,
            role,
            label: truncate(&label, 112),
        },
        enabled,
    ))
}

/// Candidate item inside an open native macOS `AXMenu` or web ARIA listbox/combobox popover.
#[derive(Debug, Clone)]
pub struct DropdownOption {
    pub label: String,
    pub cx: f64,
    pub cy: f64,
    pub has_frame: bool,
    pub is_native_menu: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DropdownScan {
    pub matched: Option<DropdownOption>,
    pub visible_samples: Vec<String>,
    pub menu_found: bool,
}

/// Returns `(AXRole, current_value_or_title)` for the control directly under logical `(x, y)`.
pub fn control_value_at(x: f64, y: f64) -> Option<(String, String)> {
    unsafe {
        let sys = RetainedAx(AXUIElementCreateSystemWide());
        if sys.0.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(sys.0, 0.04);
        let mut raw = std::ptr::null_mut();
        if AXUIElementCopyElementAtPosition(sys.0, x as f32, y as f32, &mut raw) != 0
            || raw.is_null()
        {
            return None;
        }
        let el = RetainedAx(raw);
        AXUIElementSetMessagingTimeout(el.0, 0.03);
        let role = copy_string_attr(el.0, "AXRole")?;
        let secure = copy_string_attr(el.0, "AXSubrole").is_some_and(|v| v == "AXSecureTextField")
            || protected_content(el.0);
        if secure {
            return Some((role, String::new()));
        }
        let val = copy_value_as_string(el.0)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| copy_string_attr(el.0, "AXTitle"))
            .unwrap_or_default();
        Some((role, val.trim().to_string()))
    }
}

/// Scans open native macOS `AXMenu` popups, popup `AXWindow`s, `AXPopUpButton` children,
/// and ARIA `AXList` (listbox) popovers for a matching option near `anchor`.
pub fn find_dropdown_option(pid: i32, anchor: (f64, f64), option: &str) -> DropdownScan {
    let mut candidates: Vec<DropdownOption> = Vec::new();
    let mut menu_found = false;
    let deadline = Instant::now() + Duration::from_millis(85);

    unsafe {
        let app_el = RetainedAx(AXUIElementCreateApplication(pid));
        if app_el.0.is_null() {
            return DropdownScan::default();
        }
        AXUIElementSetMessagingTimeout(app_el.0, 0.03);

        // 1. Priority 1 (<2ms): Find REAL native macOS AXMenu / AXPopover popups under
        //    AXApplication OR shallowly under AXFocusedWindow -> AXGroup (Chrome/Safari/Cocoa
        //    expose native `<select>` NSMenus as `AXWindow -> AXGroup -> AXMenu`, skipping AXWebArea!).
        if let Some(app_kids) = copy_raw_attr(app_el.0, "AXChildren") {
            if CFGetTypeID(app_kids) == CFArrayGetTypeID() {
                let n = CFArrayGetCount(app_kids as CFArrayRef).min(20);
                for i in 0..n {
                    if Instant::now() >= deadline {
                        break;
                    }
                    let Some(child) = child_at(app_kids, i) else {
                        continue;
                    };
                    let role = copy_string_attr(child, "AXRole").unwrap_or_default();
                    if role == "AXMenu" {
                        menu_found = true;
                        collect_menu_items(child, true, &mut candidates, deadline);
                    } else if matches!(role.as_str(), "AXWindow" | "AXSheet" | "AXPopover") {
                        let sub = copy_string_attr(child, "AXSubrole").unwrap_or_default();
                        if matches!(
                            sub.as_str(),
                            "AXUnknown" | "AXSystemDialog" | "AXDialog" | "AXPopover"
                        ) || role == "AXPopover"
                        {
                            scan_popup_subtree(
                                child,
                                0,
                                6,
                                anchor,
                                true,
                                &mut menu_found,
                                &mut candidates,
                                deadline,
                            );
                        }
                    }
                }
            }
            CFRelease(app_kids);
        }

        // 1b. Shallow search inside AXFocusedWindow (depth <= 4, SKIPPING AXWebArea & AXMenuBar)
        //     for native NSMenu popups (e.g. Chrome's `AXWindow -> AXGroup -> AXMenu`).
        if candidates.is_empty() && Instant::now() < deadline {
            if let Some(win) = copy_ax_attr(app_el.0, "AXFocusedWindow")
                .or_else(|| copy_ax_attr(app_el.0, "AXMainWindow"))
            {
                let win = RetainedAx(win);
                scan_native_window_menus(win.0, 0, &mut menu_found, &mut candidates, deadline);
            }
        }

        // 2. Priority 2: Custom web ARIA listboxes / combobox popovers inside AXWebArea.
        //    (Note: intentionally skips internal closed AXPopUpButton stub children.)
        if candidates.is_empty() && Instant::now() < deadline {
            if let Some(win) = copy_ax_attr(app_el.0, "AXFocusedWindow")
                .or_else(|| copy_ax_attr(app_el.0, "AXMainWindow"))
            {
                let win = RetainedAx(win);
                scan_popup_subtree(
                    win.0,
                    0,
                    26,
                    anchor,
                    false,
                    &mut menu_found,
                    &mut candidates,
                    deadline,
                );
            }
        }
    }

    let matched = match_dropdown_option(&candidates, option, anchor);
    let visible_samples: Vec<String> = candidates
        .iter()
        .map(|c| truncate(&c.label, 32))
        .take(10)
        .collect();
    DropdownScan {
        matched,
        visible_samples,
        menu_found: menu_found || !candidates.is_empty(),
    }
}

/// A missing application is not proof that a menu was dismissed.
/// The input path uses the fallible variant and a target value receipt.
pub fn has_open_native_menu(pid: i32) -> bool {
    picker::open(pid).unwrap_or(false)
}

/// Legacy single attempt. Callers that may dispatch another input must
/// use the checked path: delivery errors must never trigger a second press.
pub fn press_native_menu_item(pid: i32, option: &str) -> bool {
    picker::press(
        pid,
        option,
        option,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap_or(false)
}

unsafe fn collect_native_menus_shallow(
    el: AXUIElementRef,
    depth: usize,
    out: &mut Vec<RetainedAx>,
) {
    if depth > 4 || el.is_null() || out.len() >= 4 {
        return;
    }
    let role = copy_string_attr(el, "AXRole").unwrap_or_default();
    if role == "AXMenu" {
        CFRetain(el as CFTypeRef);
        out.push(RetainedAx(el));
        return;
    }
    if !matches!(
        role.as_str(),
        "AXWindow" | "AXGroup" | "AXSplitGroup" | "AXScrollArea" | "AXSheet" | "AXDialog"
    ) {
        return;
    }
    if let Some(kids) = copy_raw_attr(el, "AXChildren") {
        if CFGetTypeID(kids) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(kids as CFArrayRef).min(30);
            for i in 0..n {
                let Some(c) = child_at(kids, i) else {
                    continue;
                };
                collect_native_menus_shallow(c, depth + 1, out);
            }
        }
        CFRelease(kids);
    }
}

unsafe fn scan_native_window_menus(
    el: AXUIElementRef,
    depth: usize,
    menu_found: &mut bool,
    out: &mut Vec<DropdownOption>,
    deadline: Instant,
) {
    if Instant::now() >= deadline || depth > 4 || el.is_null() || out.len() >= 120 {
        return;
    }
    AXUIElementSetMessagingTimeout(el, 0.02);
    let role = copy_string_attr(el, "AXRole").unwrap_or_default();
    if role == "AXMenu" {
        *menu_found = true;
        collect_menu_items(el, true, out, deadline);
        return;
    }
    if !matches!(
        role.as_str(),
        "AXWindow" | "AXGroup" | "AXSplitGroup" | "AXScrollArea" | "AXSheet" | "AXDialog"
    ) {
        return;
    }
    if let Some(kids) = copy_raw_attr(el, "AXChildren") {
        if CFGetTypeID(kids) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(kids as CFArrayRef).min(30);
            for i in 0..n {
                if Instant::now() >= deadline || out.len() >= 120 {
                    break;
                }
                let Some(c) = child_at(kids, i) else {
                    continue;
                };
                scan_native_window_menus(c, depth + 1, menu_found, out, deadline);
            }
        }
        CFRelease(kids);
    }
}

unsafe fn menu_item_label(el: AXUIElementRef) -> String {
    let direct = control_name(el);
    if !direct.trim().is_empty() {
        return direct.trim().to_string();
    }
    if let Some(v) = copy_string_attr(el, "AXValue") {
        if !v.trim().is_empty() {
            return v.trim().to_string();
        }
    }
    // Some web ARIA option rows wrap an inner AXStaticText child.
    if let Some(kids) = copy_raw_attr(el, "AXChildren") {
        let mut out = String::new();
        if CFGetTypeID(kids) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(kids as CFArrayRef).min(6);
            for i in 0..n {
                let Some(k) = child_at(kids, i) else {
                    continue;
                };
                if let Some(v) =
                    copy_string_attr(k, "AXValue").or_else(|| copy_string_attr(k, "AXTitle"))
                {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() {
                        if !out.is_empty() {
                            out.push(' ');
                        }
                        out.push_str(trimmed);
                    }
                }
            }
        }
        CFRelease(kids);
        return out;
    }
    String::new()
}

unsafe fn collect_menu_items(
    container: AXUIElementRef,
    is_native_menu: bool,
    out: &mut Vec<DropdownOption>,
    deadline: Instant,
) {
    if Instant::now() >= deadline || out.len() >= 120 {
        return;
    }
    let Some(kids) = copy_raw_attr(container, "AXChildren") else {
        return;
    };
    if CFGetTypeID(kids) == CFArrayGetTypeID() {
        let n = CFArrayGetCount(kids as CFArrayRef).min(120);
        for i in 0..n {
            if Instant::now() >= deadline || out.len() >= 120 {
                break;
            }
            let Some(item) = child_at(kids, i) else {
                continue;
            };
            AXUIElementSetMessagingTimeout(item, 0.02);
            let role = copy_string_attr(item, "AXRole").unwrap_or_default();
            if matches!(
                role.as_str(),
                "AXSplitter" | "AXScrollBar" | "AXImage" | "AXListMarker"
            ) {
                continue;
            }
            if role == "AXMenu" {
                collect_menu_items(item, is_native_menu, out, deadline);
                continue;
            }
            let enabled = copy_bool_attr(item, "AXEnabled").unwrap_or(true);
            if !enabled {
                continue;
            }
            let label = menu_item_label(item);
            if label.is_empty() || label == "•" {
                if matches!(role.as_str(), "AXGroup" | "AXRow" | "AXCell") {
                    collect_menu_items(item, is_native_menu, out, deadline);
                }
                continue;
            }
            let frame = copy_frame_attrs(item);
            let (cx, cy, has_frame) = match frame {
                Some((x, y, w, h)) if w >= 6.0 && h >= 6.0 => (x + w * 0.5, y + h * 0.5, true),
                _ => (0.0, 0.0, false),
            };
            if !is_native_menu && !has_frame {
                continue;
            }
            let dup = out.iter().any(|p| {
                p.label == label
                    && has_frame
                    && p.has_frame
                    && (p.cx - cx).abs() < 4.0
                    && (p.cy - cy).abs() < 4.0
            });
            if !dup {
                out.push(DropdownOption {
                    label,
                    cx,
                    cy,
                    has_frame,
                    is_native_menu,
                });
            }
        }
    }
    CFRelease(kids);
}

#[allow(clippy::too_many_arguments)]
unsafe fn scan_popup_subtree(
    el: AXUIElementRef,
    depth: usize,
    max_depth: usize,
    anchor: (f64, f64),
    in_popup_window: bool,
    menu_found: &mut bool,
    out: &mut Vec<DropdownOption>,
    deadline: Instant,
) {
    if Instant::now() >= deadline || depth > max_depth || out.len() >= 120 || el.is_null() {
        return;
    }
    AXUIElementSetMessagingTimeout(el, 0.02);
    let role = copy_string_attr(el, "AXRole").unwrap_or_default();
    if matches!(
        role.as_str(),
        "AXStaticText"
            | "AXImage"
            | "AXTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXSlider"
            | "AXScrollBar"
            | "AXSplitter"
            | "AXToolbar"
            | "AXMenuBar"
    ) {
        return;
    }
    if role == "AXMenu" {
        *menu_found = true;
        collect_menu_items(el, true, out, deadline);
        return;
    }
    let is_aria_listbox = role == "AXList" && {
        let sub = copy_string_attr(el, "AXSubrole").unwrap_or_default();
        let desc = copy_string_attr(el, "AXRoleDescription").unwrap_or_default();
        is_aria_listbox_attrs(&sub, &desc)
    };
    if is_aria_listbox || (in_popup_window && matches!(role.as_str(), "AXList" | "AXTable")) {
        // Verify the listbox is reasonably near the trigger anchor so unrelated page lists are skipped.
        let near = in_popup_window
            || copy_frame_attrs(el).is_some_and(|(x, y, w, h)| {
                w >= 20.0
                    && h >= 16.0
                    && anchor.0 >= x - 420.0
                    && anchor.0 <= x + w + 420.0
                    && anchor.1 >= y - 560.0
                    && anchor.1 <= y + h + 560.0
            });
        if near {
            *menu_found = true;
            collect_menu_items(el, false, out, deadline);
            if !out.is_empty() {
                return;
            }
        }
    }
    if let Some(kids) = copy_raw_attr(el, "AXChildren") {
        if CFGetTypeID(kids) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(kids as CFArrayRef).min(80);
            for i in 0..n {
                if Instant::now() >= deadline || out.len() >= 120 {
                    break;
                }
                let Some(child) = child_at(kids, i) else {
                    continue;
                };
                scan_popup_subtree(
                    child,
                    depth + 1,
                    max_depth,
                    anchor,
                    in_popup_window,
                    menu_found,
                    out,
                    deadline,
                );
            }
        }
        CFRelease(kids);
    }
}

/// Distinguishes a real ARIA `role="listbox"` / combobox popup (`AXSubrole == ""` or
/// localized `AXRoleDescription` like "list box" / "列表框" / "menu") from plain static
/// HTML `<ul>` bullet lists (`AXSubrole == "AXContentList"`).
fn is_aria_listbox_attrs(subrole: &str, role_desc: &str) -> bool {
    let d = role_desc.to_lowercase();
    if d.contains("list box")
        || d.contains("listbox")
        || d.contains("列表框")
        || d.contains("菜单")
        || d.contains("menu")
    {
        return true;
    }
    subrole.is_empty()
}

fn norm_opt(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn match_dropdown_option(
    candidates: &[DropdownOption],
    option: &str,
    _anchor: (f64, f64),
) -> Option<DropdownOption> {
    let labels = candidates
        .iter()
        .map(|c| norm_opt(&c.label))
        .collect::<Vec<_>>();
    Some(candidates[picker::resolve(&labels, option)?].clone())
}

fn option_token(label: &str, target: &str) -> bool {
    let separator = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '·' | '|'
                    | '｜'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '【'
                    | '】'
                    | '，'
                    | ','
                    | '：'
                    | ':'
            )
    };
    label.match_indices(target).any(|(i, _)| {
        let left = label[..i].chars().next_back();
        let right = label[i + target.len()..].chars().next();
        if left.is_none_or(separator) && right.is_none_or(separator) {
            return true;
        }
        // Full department suffixes are often attached to a company name
        // without a space. Never extend this to short names or identifiers.
        let han = |c: char| matches!(c, '\u{3400}'..='\u{9fff}');
        right.is_none()
            && target.chars().count() >= 3
            && target.chars().all(han)
            && left.is_some_and(|c| han(c) && !"零一二三四五六七八九十百千万".contains(c))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_command_panel_cannot_become_its_own_window_or_supply_an_action_target() {
        let pid = std::process::id() as i32;
        assert!(FocusWindow::capture(pid).is_none());
        let engine = AxEngine::new();
        for read in [
            AxEngine::observe_frontmost_with_hint,
            AxEngine::capture_frontmost_with_hint,
            AxEngine::retry_frontmost_with_hint,
        ] {
            let s = read(
                &engine,
                Some(pid),
                Some("Panel"),
                DisplayGeometry::default(),
                64,
            );
            assert_eq!(s.app_pid, pid);
            assert!(s.incomplete && s.elements.is_empty() && s.document.is_none());
            assert!(engine.handles.lock().controls.is_empty());
            assert!(!engine.woken_pids.lock().contains_key(&pid));
        }
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(pid));
            assert!(!app.0.is_null());
            assert!(layout(app.0).is_none());
            assert!(control_details(app.0).is_none());
            assert!(button_layout(app.0).is_none());
            MISSED_READ.set(false);
            assert!(copy_raw_attr(app.0, "AXRole").is_none());
            assert!(MISSED_READ.replace(false));
        }
    }
    #[test]
    fn only_a_missing_observation_can_be_rechecked_before_editing() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let aborted = AtomicBool::new(false);
        assert_eq!(probe_before_edit(&aborted, || Ok(())), Ok(false));
        let mut unseen = true;
        assert_eq!(
            probe_before_edit(&aborted, || {
                if std::mem::take(&mut unseen) {
                    Err("命中点无响应")
                } else {
                    Ok(())
                }
            }),
            Ok(true)
        );
        for why in [
            "目标无响应",
            "同类控件已替换",
            "弹层或空白处遮挡",
            "字段内容已变",
            "控件不可写",
        ] {
            let mut count = 0;
            assert_eq!(
                probe_before_edit(&aborted, || {
                    count += 1;
                    Err(why)
                }),
                Err(why)
            );
            assert_eq!(count, 1);
        }
        assert_eq!(
            probe_before_edit(&aborted, || {
                aborted.store(true, Ordering::Release);
                Ok(())
            }),
            Err("操作已中止")
        );
        assert_eq!(
            probe_before_edit(&aborted, || panic!("cancelled")),
            Err("操作已中止")
        );
    }
    #[test]
    fn no_endless_wait_for_a_missing_control() {
        let mut count = 0;
        let err = probe_before_edit(&std::sync::atomic::AtomicBool::new(false), || {
            count += 1;
            Err("命中点无响应")
        });
        assert_eq!(err, Err("命中点无响应"));
        assert!((1..=3).contains(&count));
    }

    fn sample(text: Option<&str>, range: (isize, isize)) -> FocusedText {
        FocusedText {
            owner: None,
            pid: 42,
            role: "AXTextField".into(),
            secure: false,
            editable: true,
            value: text.map(str::to_string),
            selection: Some(range),
            frame: Some((10., 10., 60., 20.)),
        }
    }

    #[test]
    fn rebuilt_field_requires_an_empty_source_and_a_complete_same_slot_echo() {
        let original = sample(Some(""), (0, 0));
        let echoed = sample(Some("🌱雨水"), (4, 0));
        assert!(original.full_echo(&echoed, "🌱雨水"));
        assert!(!original.full_echo(&echoed, "雨水"));
        assert!(!original.full_echo(&echoed, "🌱雨水 "));
        assert!(!sample(Some("🌱"), (2, 0)).full_echo(&echoed, "🌱雨水"));
        assert!(!sample(None, (0, 0)).full_echo(&echoed, "🌱雨水"));
        assert!(!sample(Some(""), (1, 0)).full_echo(&echoed, "🌱雨水"));
        let reject = |change: fn(&mut FocusedText)| {
            let mut other = sample(Some("🌱雨水"), (4, 0));
            change(&mut other);
            assert!(!original.full_echo(&other, "🌱雨水"));
        };
        reject(|s| s.pid += 1);
        reject(|s| s.secure = true);
        reject(|s| s.editable = false);
        reject(|s| s.role = "AXTextArea".into());
        reject(|s| s.frame = None);
        reject(|s| s.frame.as_mut().unwrap().0 += 12.);
        reject(|s| s.frame.as_mut().unwrap().1 = f64::NAN);
        // Synthetic fields have no window. A pure value match cannot
        // produce the live reference required by confirms().
        assert!(EmptyEditor::capture(&original).is_none());
    }

    #[test]
    fn readback_uses_utf16_offsets_and_rejects_other_fields() {
        let before = sample(Some("🎙你好"), (2, 1));
        let mut after = sample(Some("🎙大家好"), (4, 0));
        assert!(before.confirms_insert(&after, "大家"));
        assert!(!before.confirms_insert(&sample(Some("🎙你大家好"), (5, 0)), "大家"));
        after.pid = 54;
        assert!(!before.confirms_insert(&after, "大家"));
        after.pid = 42;
        after.secure = true;
        assert!(!before.confirms_insert(&after, "大家"));
        assert!(before.contains_point(20., 20.));
        assert!(!before.contains_point(30., 52.));
    }
    #[test]
    fn a_prefix_needs_both_the_right_value_and_caret() {
        let old = sample(Some("原值"), (0, 2));
        assert!(!old.confirms_prefix(&old, "原值", true));
        assert!(!old.confirms_prefix(&sample(Some("a🎙"), (2, 0)), "a🎙", true));
        assert!(!old.confirms_prefix(&sample(Some("wrong"), (3, 0)), "a🎙", true));
        assert!(old.confirms_prefix(&sample(Some("a🎙"), (3, 0)), "a🎙", true));
        let insert = sample(Some("A尾"), (1, 0));
        let mut after = sample(Some("A🎙尾"), (3, 0));
        assert!(insert.confirms_prefix(&after, "🎙", false));
        after.selection = Some((1, 0));
        assert!(!insert.confirms_prefix(&after, "🎙", false));
        after.selection = Some((3, 0));
        after.pid += 1;
        assert!(!insert.confirms_prefix(&after, "🎙", false));
    }
    #[test]
    fn editors_without_readable_value_need_matching_selection() {
        let before = sample(None, (4, 2));
        assert!(before.confirms_insert(&sample(None, (6, 0)), "🎙"));
        assert!(!before.confirms_insert(&sample(None, (5, 0)), "🎙"));
        assert!(!before.confirms_insert(&sample(None, (4, 2)), "🎙"));
    }

    #[test]
    fn confirms_replace_handles_dirty_overwrite_and_numeric_formatting() {
        let before = sample(Some("测试员工"), (0, 4));
        let after = sample(Some("林知远"), (3, 0));
        assert!(before.confirms_replace(&after, "林知远"));

        let numeric = |s: &str| FocusedText {
            role: "AXIncrementor".into(),
            ..sample(Some(s), (0, 0))
        };
        let num_before = numeric("0.00");
        assert!(num_before.confirms_replace(&numeric("0.924"), "0.9240"));
        assert!(num_before.confirms_replace(&numeric("12,400"), "12400"));
        assert!(!num_before.confirms_replace(&numeric("0.1000002"), "0.1"));
        assert!(!num_before.confirms_replace(&numeric("12,4"), "124"));
        assert!(!num_before.confirms_replace(&numeric("123"), "00123"));
        assert!(!before.confirms_replace(&sample(Some("123"), (3, 0)), "000123"));
        assert!(!before.confirms_replace(&sample(Some("A B"), (3, 0)), "AB"));
        let mut other = sample(Some("林知远"), (3, 0));
        other.frame = Some((230., 240., 40., 44.));
        assert!(!before.confirms_replace(&other, "林知远"));
    }

    #[test]
    fn never_guess_between_controls_with_the_same_label() {
        let button = ReadableElement {
            occluded: false,
            id: "e1".into(),
            role: "AXButton".into(),
            title: "继续".into(),
            value: "".into(),
            focused: false,
            enabled: true,
            checked: None,
            cx: 50,
            cy: 500,
            x1: 0,
            x2: 100,
            y1: 490,
            y2: 510,
        };
        let mut snap = AxSnapshot {
            app_name: "Test".into(),
            app_pid: 1,
            web: None,
            document: None,
            elements: vec![button.clone()],
            incomplete: false,
            elapsed_ms: 0.,
        };
        assert!(snap.unique_control("继续按钮", false).is_some());
        assert!(snap.unique_control("继续", true).is_none());
        assert!(snap.unique_control("继续操作", false).is_none());
        snap.elements.push(button);
        assert!(snap.unique_control("继续", false).is_none());
    }

    #[test]
    fn dropdown_option_matching_prefers_exact_and_rejects_ambiguous() {
        let mk = |label: &str, cy: f64| DropdownOption {
            label: label.into(),
            cx: 500.0,
            cy,
            has_frame: true,
            is_native_menu: true,
        };
        let opts = vec![
            mk("上海", 200.0),
            mk("北京", 230.0),
            mk("P1 紧急", 260.0),
            mk("P10 备案", 262.0),
            mk("XP1 紧急", 265.0),
            mk("P2 高优", 290.0),
            mk("华东区-上海一分部", 320.0),
            mk("华东区-上海二分部", 350.0),
        ];
        assert_eq!(
            match_dropdown_option(&opts, "上海", (500.0, 180.0))
                .unwrap()
                .label,
            "上海"
        );
        assert_eq!(
            match_dropdown_option(&opts, "P1", (500.0, 180.0))
                .unwrap()
                .label,
            "P1 紧急"
        );
        for (visible, requested) in [
            ("P10", "P1"),
            ("AB-178A", "AB-178"),
            ("XP1", "P1"),
            ("AB-178", "AB-178A"),
            ("AB-178-B", "AB-178"),
            ("南安新区", "南安"),
            ("十二分部", "二分部"),
            ("10.5", "10"),
            ("区块 101", "01"),
        ] {
            assert!(
                match_dropdown_option(&[mk(visible, 80.)], requested, (50., 40.)).is_none(),
                "{visible} vs {requested}"
            );
        }
        for pair in [["P1 紧急", "普通 P1"], ["上海", "上海"]] {
            assert!(match_dropdown_option(
                &[mk(pair[0], 80.), mk(pair[1], 120.)],
                pair[0].split_whitespace().next().unwrap(),
                (50., 40.)
            )
            .is_none());
        }
        // Ambiguous substring ("华东区") matches 2 items -> must return None (never guess!)
        assert!(match_dropdown_option(&opts, "华东区", (500.0, 180.0)).is_none());
        // Unique substring ("二分部") matches 1 item -> OK
        assert_eq!(
            match_dropdown_option(&opts, "二分部", (500.0, 180.0))
                .unwrap()
                .label,
            "华东区-上海二分部"
        );
    }
}

#[cfg(test)]
#[test]
fn foreground_input_priority_is_scoped_to_related_readers() {
    let ax = AxEngine::new();
    let observer = ax.isolated_read();
    let other = AxEngine::new();
    assert!(!observer.input_in_progress());
    let outer = ax.prioritize_input();
    assert!(observer.input_in_progress());
    let inner = ax.clone().prioritize_input();
    assert!(!other.input_in_progress());
    drop(outer);
    assert!(observer.input_in_progress());
    drop(inner);
    assert!(!observer.input_in_progress());
}

#[cfg(test)]
#[test]
fn clipping_nested_panes_never_expands_window() {
    let window = Some((15., 70., 1100., 820.));
    let pane = nested_clip(window, Some((630., 55., 620., 553.)));
    assert_eq!(pane, Some((630., 70., 1100., 608.)));
    assert_eq!(nested_clip(pane, Some((500., 30., 1000., 2.))), pane);
    assert_eq!(nested_clip(pane, None), pane);
    assert_eq!(
        nested_clip(None, Some((300., 100., 580., 240.))),
        Some((300., 100., 880., 340.))
    );
}

#[cfg(test)]
#[test]
fn grouping_requires_a_repeated_row_and_distinct_offscreen_center() {
    let pane = [220, 220, 730, 500];
    let button = |y: i32| ReadableElement {
        id: format!("e{y}"),
        cx: 680,
        x1: 654,
        x2: 702,
        cy: y,
        y1: y - 12,
        y2: y + 12,
        focused: false,
        checked: None,
        enabled: true,
        occluded: false,
        title: "Open".into(),
        role: "AXButton".into(),
        value: String::new(),
    };
    let mut rows = vec![
        button(170),
        button(245),
        button(320),
        button(395),
        button(470),
        button(545),
    ];
    assert_eq!(overflow_row(&rows, pane).unwrap().cy, 545);
    rows[2].role = "AXTextField".into();
    assert!(overflow_row(&rows, pane).is_none());
    rows[2] = button(320);
    rows[4].title = "Submit".into();
    assert!(overflow_row(&rows, pane).is_none());
    rows[4] = button(470);
    restrict_rows(&mut rows, pane, &mut HashMap::new());
    assert!(rows[0].id.is_empty() && rows[5].id.is_empty());
    assert_eq!(rows[1].id, "e245");
    assert!(overflow_row(&rows[1..5], pane).is_none());
}

#[cfg(test)]
#[test]
fn press_error_mapping_allows_clean_coordinate_fallback() {
    assert!(interpret_press_error(kAXErrorSuccess).unwrap());
    assert!(!interpret_press_error(-25206).unwrap());
    assert!(!interpret_press_error(-25208).unwrap());
    let invalid = interpret_press_error(-25202).unwrap_err().to_string();
    assert!(invalid.starts_with("无障碍控件已失效"));
    assert!(!invalid.contains("已停止"));
    let other = interpret_press_error(kAXErrorCannotComplete)
        .unwrap_err()
        .to_string();
    assert!(other.starts_with("目标控件已变化"));
    assert!(!other.contains("已停止"));
    const { assert!(AX_VALUE_READBACK_TIMEOUT_MS <= 140) };
}

#[cfg(test)]
mod click_target_tests {
    use super::*;

    fn mk(id: &str, role: &str, title: &str, cx: i32, cy: i32) -> ReadableElement {
        ReadableElement {
            id: id.into(),
            role: role.into(),
            title: title.into(),
            value: String::new(),
            focused: false,
            enabled: true,
            occluded: false,
            checked: None,
            cx,
            cy,
            x1: cx - 30,
            y1: cy - 12,
            x2: cx + 30,
            y2: cy + 12,
        }
    }

    fn snap(elements: Vec<ReadableElement>) -> AxSnapshot {
        AxSnapshot {
            incomplete: false,
            app_name: "Safari".into(),
            app_pid: 100,
            elements,
            web: None,
            document: None,
            elapsed_ms: 10.0,
        }
    }

    #[test]
    fn find_click_target_resolves_all_four_priority_tiers() {
        let s = snap(vec![
            mk("e1", "AXButton", "提交", 200, 300),
            mk("e2", "AXButton", "提交", 700, 300),
            mk("e3", "AXLink", "商业航天产业链迎来新突破", 400, 500),
            mk("e4", "AXButton", "Save Draft", 600, 600),
            mk("e5", "AXButton", "", 900, 100),
        ]);
        // Tier 1: explicit element ID
        assert_eq!(
            s.find_click_target("e2 提交", 210.0, 305.0).unwrap().id,
            "e2"
        );
        assert_eq!(s.find_click_target("e5", 890.0, 105.0).unwrap().id, "e5");
        // Tier 2: exact normalized match picks nearest within 220
        assert_eq!(
            s.find_click_target("提交按钮", 230.0, 310.0).unwrap().id,
            "e1"
        );
        assert_eq!(s.find_click_target("提交", 660.0, 290.0).unwrap().id, "e2");
        // Outside 220 for Tier 2 should not blindly jump across screen
        assert!(s.find_click_target("提交", 450.0, 900.0).is_none());
        // Tier 3: substring / word overlap within 160
        assert_eq!(
            s.find_click_target("商业航天", 450.0, 540.0).unwrap().id,
            "e3"
        );
        assert_eq!(s.find_click_target("Draft", 580.0, 620.0).unwrap().id, "e4");
        // Tier 4: expanded bbox (+18) with overlap, or empty target strictly inside
        assert_eq!(s.find_click_target("Save", 642.0, 600.0).unwrap().id, "e4");
        assert_eq!(s.find_click_target("", 905.0, 102.0).unwrap().id, "e5");
    }

    #[test]
    fn instant_voice_target_requires_strict_uniqueness_and_interactive_role() {
        let mut s = snap(vec![
            mk("e1", "AXButton", "系统设置", 200, 200),
            mk("e2", "AXButton", "取消", 300, 200),
            mk("e3", "AXButton", "取消", 400, 200),
            mk("e4", "AXLink", "商业航天产业链迎来新突破", 500, 400),
            mk("e5", "AXStaticText", "仅文本标题", 500, 500),
        ]);
        assert_eq!(s.instant_voice_target("系统设置").unwrap().id, "e1");
        assert_eq!(s.instant_voice_target("系统设置按钮").unwrap().id, "e1");
        // Duplicate exact label is ambiguous -> None
        assert!(s.instant_voice_target("取消").is_none());
        // Unique substring match on interactive link -> Some
        assert_eq!(s.instant_voice_target("商业航天").unwrap().id, "e4");
        // Plain static text is never an instant voice click target
        assert!(s.instant_voice_target("仅文本标题").is_none());
        // Occluded / disabled element is ignored
        s.elements[0].occluded = true;
        assert!(s.instant_voice_target("系统设置").is_none());
    }

    #[test]
    fn ax_menu_hotkey_decoder_and_privacy_filter() {
        // Apple AXMenuItemCmdModifiers: 0 = Cmd, 1 = Shift+Cmd, 2 = Opt+Cmd, 4 = Ctrl+Cmd, 8 = no Cmd.
        assert_eq!(format_ax_menu_hotkey("1", 0).as_deref(), Some("cmd+1"));
        assert_eq!(format_ax_menu_hotkey("2", 0).as_deref(), Some("cmd+2"));
        assert_eq!(format_ax_menu_hotkey("+", 0).as_deref(), Some("cmd+plus"));
        assert_eq!(format_ax_menu_hotkey("-", 0).as_deref(), Some("cmd+minus"));
        assert_eq!(format_ax_menu_hotkey("0", 0).as_deref(), Some("cmd+0"));
        assert_eq!(
            format_ax_menu_hotkey("N", 1).as_deref(),
            Some("shift+cmd+n")
        );
        assert_eq!(format_ax_menu_hotkey("1", 8), None);
        assert!(is_boilerplate_menu_hotkey("cmd+c"));
        assert!(!is_boilerplate_menu_hotkey("cmd+1"));
        assert!(!is_boilerplate_menu_hotkey("cmd+plus"));
        assert!(is_safe_menu_item_title("主屏幕"));
        assert!(is_safe_menu_item_title("App 切换器"));
        assert!(!is_safe_menu_item_title("使用“机密合同.docx”新建文件夹"));
    }

    #[test]
    fn menu_item_path_matcher_and_destructive_guard() {
        let entries = vec![
            MenuEntryMeta {
                path: vec!["显示".into(), "主屏幕".into()],
                enabled: true,
            },
            MenuEntryMeta {
                path: vec!["文件".into(), "导出为 PDF…".into()],
                enabled: true,
            },
            MenuEntryMeta {
                path: vec!["文件".into(), "打印…".into()],
                enabled: false,
            },
            MenuEntryMeta {
                path: vec!["编辑".into(), "复制".into()],
                enabled: true,
            },
            MenuEntryMeta {
                path: vec!["格式".into(), "复制".into()],
                enabled: true,
            },
        ];
        assert_eq!(
            match_menu_item_path("显示 > 主屏幕", &entries),
            MenuMatchResult::Found(0)
        );
        assert_eq!(
            match_menu_item_path("主屏幕", &entries),
            MenuMatchResult::Found(0)
        );
        assert_eq!(
            match_menu_item_path("文件/导出为 PDF", &entries),
            MenuMatchResult::Found(1)
        );
        assert!(matches!(
            match_menu_item_path("文件 > 打印", &entries),
            MenuMatchResult::Disabled(_)
        ));
        assert!(matches!(
            match_menu_item_path("复制", &entries),
            MenuMatchResult::Ambiguous(ref c) if c.len() == 2
        ));
        assert_eq!(
            match_menu_item_path("格式 > 复制", &entries),
            MenuMatchResult::Found(4)
        );
        assert!(matches!(
            match_menu_item_path("导出", &entries),
            MenuMatchResult::NotFound(ref s) if s.iter().any(|x| x.contains("导出为 PDF"))
        ));
        assert!(is_destructive_menu_item("清倒废纸篓…"));
        assert!(is_destructive_menu_item("Empty Trash..."));
        assert!(is_destructive_menu_item("删除全部历史"));
        assert!(!is_destructive_menu_item("显示 > 主屏幕"));
        assert!(!is_destructive_menu_item("文件 > 导出为 PDF"));
    }

    #[test]
    fn stable_id_book_keeps_unchanged_controls_and_never_reuses_vanished_ids() {
        let mut book = StableIdBook::default();
        let next_id = std::sync::atomic::AtomicUsize::new(0);
        let mut handles = HashMap::new();

        // Step 1: Send + Cancel
        let mut s1 = vec![
            mk("e1", "AXButton", "发送", 840, 920),
            mk("e2", "AXButton", "取消", 760, 920),
        ];
        book.assign(100, &mut s1, &mut handles, &next_id);
        assert_eq!(s1[0].id, "e1");
        assert_eq!(s1[1].id, "e2");

        // Step 2: Send stays near (842, 920) -> keeps e1; Cancel vanished and Delete appeared
        // at the exact same spot (760, 920) -> MUST get fresh e3, NEVER e2!
        let mut s2 = vec![
            mk("e1", "AXButton", "发送", 842, 920),
            mk("e2", "AXButton", "删除", 760, 920),
        ];
        book.assign(100, &mut s2, &mut handles, &next_id);
        assert_eq!(s2[0].id, "e1");
        assert_eq!(s2[1].id, "e3");

        // Step 3: App switched to pid=200 -> even same label/coords gets fresh e4!
        let mut s3 = vec![mk("e1", "AXButton", "发送", 842, 920)];
        book.assign(200, &mut s3, &mut handles, &next_id);
        assert_eq!(s3[0].id, "e4");
    }
}
