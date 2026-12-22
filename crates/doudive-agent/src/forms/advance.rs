//! A one-use continuation attached to a model's form proposal.
//! The offered controls live on this page only. A proposal cannot authorize
//! finalization, cross-page input, or a coordinate-only fallback.
use super::*;
use doudive_macos_sys::ax::{ControlIdentity, Document};
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Select,
    Forward,
    Insert,
    Compare,
}

fn purpose(title: &str, dialog: bool) -> Option<Kind> {
    let title = title
        .trim_matches(|c: char| c.is_whitespace() || "→›»⟶＞>".contains(c))
        .to_lowercase();
    if title.chars().count() > 42 || title.chars().any(char::is_control) {
        return None;
    }
    if dialog {
        // Only a local picker with one positively selected option. Generic
        // confirmations ("OK", "Yes", "确认") can be transactions.
        return matches!(
            title.as_str(),
            "选用"
                | "确认选用"
                | "确认选择"
                | "使用所选"
                | "选择此项"
                | "选择所选项"
                | "use selection"
                | "choose selected"
                | "use selected"
                | "select item"
                | "select"
        )
        .then_some(Kind::Select);
    }
    let n = title.split_whitespace().collect::<String>();
    let next = n
        .strip_prefix("校验并")
        .or_else(|| n.strip_prefix("验证并"))
        .unwrap_or(&n);
    if matches!(
        next,
        "下一步"
            | "下一页"
            | "下一项"
            | "下一条"
            | "下一节"
            | "下一阶段"
            | "下一屏"
            | "预览"
            | "进入预览"
            | "继续填写"
            | "继续录入"
            | "继续填报"
            | "next"
            | "nextstep"
            | "nextpage"
            | "preview"
            | "shownext"
            | "review"
            | "continue"
    ) {
        return Some(Kind::Forward);
    }
    // Numbered wizard navigation. Accept the full grammar, with no free
    // text in which an unrelated effect or negation can hide.
    let digits = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|c| c.is_ascii_digit());
    for verb in ["进入第", "前往第", "转到第"] {
        if let Some(rest) = next.strip_prefix(verb) {
            if ["页", "步", "节", "阶段"]
                .iter()
                .any(|end| rest.strip_suffix(end).is_some_and(digits))
            {
                return Some(Kind::Forward);
            }
        }
    }
    if ["continuetostep", "gotostep", "nextstep", "stepto"]
        .iter()
        .any(|p| n.strip_prefix(p).is_some_and(digits))
    {
        return Some(Kind::Forward);
    }
    entry::insert_label(&title).then_some(Kind::Insert)
}

pub(in crate::orchestrator) fn requested(goal: &str, settings: &Settings) -> bool {
    if settings.operating_mode != OperatingMode::Live
        || !settings.enable_ax_tree
        || !doudive_ark::verification::standard(&settings.custom_instructions)
        || crate::safety::ask_each(goal)
        || crate::safety::ask_each(&settings.custom_instructions)
    {
        return false;
    }
    let n = goal.to_lowercase();
    // A limitation in the instruction takes precedence over an optional
    // acceleration. Leave the next step to a fresh decision in that case.
    if n.contains(['勿', '禁', '仅', '停', '？', '?'])
        || [
            "不许",
            "不能",
            "不可",
            "不必",
            "不需",
            "不用",
            "不再",
            "不点",
            "不按",
            "不加",
            "不选",
            "不动",
            "不跳",
            "不应",
            "不离开",
            "不要",
            "别点",
            "别按",
            "别动",
            "别进",
            "别自动",
            "先别",
            "暂不",
            "先不",
            "不翻",
            "等我",
            "先问",
            "我来",
            "只读",
            "只填",
            "只需",
            "只改",
            "就好",
            "就行",
            "看一眼",
            "手动",
            "除非",
            "don’t",
            "don't",
            "do not",
            "wait for",
            "only ",
            "just ",
            "never ",
            "without ",
            "leave it",
            "stop",
            "manual",
            "before clicking",
        ]
        .iter()
        .any(|w| n.contains(w))
    {
        return false;
    }
    [
        "填",
        "录入",
        "选中",
        "选取",
        "选用",
        "选择",
        "登记",
        "补齐",
        "完成",
        "预览",
        "下一步",
        "下一页",
        "添加行",
        "新增行",
        "fill",
        "complete",
        "populate",
        "select",
        "choose",
        "preview",
        "next step",
        "next page",
        "add row",
    ]
    .iter()
    .any(|s| n.contains(s))
}

pub(super) fn editable(e: &ReadableElement) -> bool {
    matches!(
        e.role.as_str(),
        "AXTextField"
            | "AXTextArea"
            | "AXPopUpButton"
            | "AXComboBox"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSwitch"
            | "AXIncrementor"
            | "AXSearchField"
    )
}
fn click(e: &ReadableElement) -> AgentAction {
    AgentAction::Click {
        x: f64::from(e.cx),
        y: f64::from(e.cy),
        target: e.title.clone(),
    }
}
pub(super) fn valid(s: &AxSnapshot) -> bool {
    s.app_pid > 0
        && !s.incomplete
        && s.web.is_some()
        && !s.elements.iter().any(|e| {
            e.value == "[secure]"
                || e.enabled && matches!(e.role.as_str(), "AXOption" | "AXMenuItem" | "AXAlert")
        })
}
fn candidate(s: &AxSnapshot, e: &ReadableElement) -> Option<Kind> {
    allowed(s, e, false)
}

// A comparison is never offered as navigation in an ordinary form. It can
// only finish a copy requested by this user, after every value is verified.
fn allowed(s: &AxSnapshot, e: &ReadableElement, copy: bool) -> Option<Kind> {
    if e.role != "AXButton" || !e.enabled || e.occluded {
        return None;
    }
    let dialog = s.web.as_ref()?.in_dialog;
    let kind = if copy && !dialog && confirmation::check_label(&e.title) {
        if confirmation::nearby(s, e) {
            return None;
        }
        Kind::Compare
    } else {
        purpose(&e.title, dialog)?
    };
    if kind == Kind::Select
        && !s
            .elements
            .iter()
            .any(|c| c.role == "AXRadioButton" && c.enabled && c.checked.is_some())
    {
        return None;
    }
    let a = click(e);
    (button_anchor(&a, s)? == e && !evaluate_local_risk(&a).suspicious).then_some(kind)
}

pub(in crate::orchestrator) struct Offer {
    ids: Vec<(String, Kind)>,
    row: Option<entry::Row>,
}

impl Offer {
    pub fn new(s: &AxSnapshot, goal: &str) -> Option<Self> {
        if !valid(s) || s.document.is_none() || !s.elements.iter().any(|e| e.enabled && editable(e))
        {
            return None;
        }
        let row = entry::Row::read(s, goal);
        let ids = s
            .elements
            .iter()
            .filter_map(|e| {
                let kind = candidate(s, e)?;
                if kind == Kind::Insert
                    && !row.as_ref().is_some_and(|r| r.may_add && r.button == e.id)
                {
                    return None;
                }
                Some((e.id.clone(), kind))
            })
            .collect::<Vec<_>>();
        (ids.len() <= 4 && (!ids.is_empty() || row.is_some())).then_some(Self { ids, row })
    }
    pub fn hint(&self) -> Option<String> {
        if let Some(row) = &self.row {
            return Some(row.hint());
        }
        let [(id, kind)] = self.ids.as_slice() else {
            return None;
        };
        let context=match kind {
            Kind::Select=>"若原任务要求采用且只剩一个明确匹配的单选项，gui_form 选中该 RadioButton 为 on，同次可在回读后采用本页的选择",
            Kind::Forward=>"仅当原任务要求继续、当前页没有其他未处理项且这批字段互相独立，gui_form 同次可在回读后进入下一步",
            _=>return None
        };
        Some(format!(
            "\n[可选] {context}，参数 after=\"{id}\"。有歧义、联动或需停留检查时不要附加。"
        ))
    }
    pub fn tool(&self) -> Value {
        let mut tool = doudive_ark::tools::form_schema();
        if self.ids.is_empty() {
            return tool;
        }
        let mut ids = self
            .ids
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.push(String::new());
        tool["parameters"]["properties"]["after"] = json!({"type":"string","enum":ids});
        tool["description"]=json!(format!("{} 可选 after 填本轮下一步按钮 id。若本行录完明确还应加行，或本页仅剩这些字段且填完应马上翻页、预览或采用单选结果，请在同一次给出 after。本机会先重新读屏并核对每项。尚有其他内容、需用户查看或不确定则省略 after。",tool["description"].as_str().unwrap_or_default()));
        tool
    }
    pub fn bind(&self, inv: &ToolInvocation, s: &AxSnapshot, ax: &AxEngine) -> Option<Next> {
        let AgentAction::Form { fields } = &inv.action else {
            return None;
        };
        if inv.name != "gui_form" || fields.is_empty() {
            return None;
        }
        let args: Value = serde_json::from_str(&inv.arguments_raw).ok()?;
        let id = args["after"].as_str()?;
        let (_, offered) = self.ids.iter().find(|(name, _)| name == id)?;
        let button = s.elements.iter().find(|b| b.id == id)?;
        let kind = candidate(s, button)?;
        if kind != *offered {
            return None;
        }
        if kind == Kind::Insert && !self.row.as_ref()?.covers(fields) {
            return None;
        }
        let expected = Edits::from(s, fields, kind)?;
        Some(Next {
            pid: s.app_pid,
            doc: s.document.clone()?,
            title: button.title.clone(),
            kind,
            pos: (button.cx, button.cy),
            identity: ax.control_identity(button)?,
            expected,
            dialog: s.web.as_ref()?.in_dialog,
            sources: Vec::new(),
        })
    }
}

/// Only expose a single preview the user explicitly named as the end
/// of the task. This is never a general "after copy" action.
fn requested_end(s: &AxSnapshot, goal: &str) -> Option<String> {
    let preview = destination::preview_stop(goal);
    let mut matches = s.elements.iter().filter(|e| {
        e.role == "AXButton"
            && match preview.as_ref() {
                Some(stop) => e.title.to_lowercase() == *stop,
                None => confirmation::compare_last(goal, &e.title),
            }
    });
    let e = matches.next()?;
    let expected = if preview.is_some() {
        Kind::Forward
    } else {
        Kind::Compare
    };
    (matches.next().is_none() && allowed(s, e, true)? == expected).then(|| e.id.clone())
}

pub(in crate::orchestrator) fn copy_end_id(s: &AxSnapshot, goal: &str) -> Option<String> {
    if !valid(s) || s.document.is_none() || s.web.as_ref()?.in_dialog {
        return None;
    }
    requested_end(s, goal)
}

pub(in crate::orchestrator) fn copied(
    s: &AxSnapshot,
    offered: &str,
    copies: &[verbatim::Binding],
    inv: &ToolInvocation,
    ax: &AxEngine,
) -> Option<Next> {
    let AgentAction::Form { fields } = &inv.action else {
        return None;
    };
    let args: Value = serde_json::from_str(&inv.arguments_raw).ok()?;
    if inv.name != "gui_copy_fields"
        || args["after"].as_str()? != offered
        || fields.is_empty()
        || !copies
            .iter()
            .all(|b| b.current() || fields.iter().any(|f| f.id == b.id()))
    {
        return None;
    }
    let button = s.elements.iter().find(|b| b.id == offered)?;
    let kind = allowed(s, button, true)?;
    if !matches!(kind, Kind::Forward | Kind::Compare) {
        return None;
    }
    Some(Next {
        pid: s.app_pid,
        doc: s.document.clone()?,
        title: button.title.clone(),
        kind,
        dialog: false,
        pos: (button.cx, button.cy),
        identity: ax.control_identity(button)?,
        expected: Edits::from(s, fields, kind)?,
        sources: copies.to_vec(),
    })
}

// Field ids are ephemeral. Validate what the user can see, including
// untouched fields. A calculated total may change and need a new decision.
pub(super) struct Edits(Vec<ReadableElement>);
impl Edits {
    fn from(s: &AxSnapshot, fields: &[FieldEdit], kind: Kind) -> Option<Self> {
        let mut editors = s
            .elements
            .iter()
            .filter(|e| editable(e))
            .cloned()
            .collect::<Vec<_>>();
        let mut did_change = false;
        if editors.len() > 48 || editors.is_empty() {
            return None;
        }
        if kind == Kind::Select {
            if fields.len() != 1
                || fields[0].value != "on"
                || !editors.iter().any(|el| {
                    el.role == "AXRadioButton" && el.id == fields[0].id && el.checked == Some(false)
                })
            {
                return None;
            }
            // A modal with several groups has no single local acceptance
            // state. With one group, WebKit must report exactly one on.
            if editors
                .iter()
                .filter(|e| e.role == "AXRadioButton" && e.checked == Some(true))
                .count()
                > 1
            {
                return None;
            }
            for e in editors.iter_mut().filter(|e| e.role == "AXRadioButton") {
                e.checked = Some(false);
            }
        }
        for edit in fields {
            let e = editors.iter_mut().find(|el| el.id == edit.id)?;
            if !e.enabled || e.occluded || e.value == "[secure]" || edit.value.is_empty() {
                return None;
            }
            match e.role.as_str() {
                "AXCheckBox" | "AXSwitch" | "AXRadioButton" => {
                    let on = match edit.value.as_str() {
                        "on" => true,
                        "off" => false,
                        _ => return None,
                    };
                    if e.role == "AXRadioButton" && (kind != Kind::Select || !on) {
                        return None;
                    }
                    did_change |= e.checked? != on;
                    e.checked = Some(on);
                }
                "AXTextField" | "AXTextArea" | "AXPopUpButton" | "AXIncrementor" => {
                    did_change |= e.value != edit.value;
                    e.value.clone_from(&edit.value);
                }
                _ => return None,
            }
        }
        did_change.then_some(Self(editors))
    }

    pub(super) fn current(s: &AxSnapshot) -> Option<Self> {
        let editors = s
            .elements
            .iter()
            .filter(|e| editable(e))
            .cloned()
            .collect::<Vec<_>>();
        (editors.len() <= 48
            && !editors.is_empty()
            && editors.iter().all(|e| {
                matches!(
                    e.role.as_str(),
                    "AXTextField" | "AXTextArea" | "AXSearchField"
                ) && !e.title.is_empty()
                    && !e.occluded
                    && e.value != "[secure]"
                    && !e.title.contains('…')
            }))
        .then_some(Self(editors))
    }
    pub(super) fn previewed(&self, s: &AxSnapshot, originals: &[(String, String)]) -> bool {
        let Some(web) = s.web.as_ref() else {
            return false;
        };
        let rows = s
            .elements
            .iter()
            .filter(|e| !e.occluded && web.contains(e.cx.into(), e.cy.into()))
            .collect::<Vec<_>>();
        if self.0.iter().any(|field| {
            self.0
                .iter()
                .filter(|other| other.title == field.title)
                .count()
                != 1
        }) {
            return false;
        }
        // A search field may remain in the header. Fields we copied must
        // be present as output, never just the editor still on screen.
        if rows.iter().any(|e| {
            editable(e)
                && (!self
                    .0
                    .iter()
                    .any(|old| old.role == e.role && old.title == e.title && old.value == e.value)
                    || originals.iter().any(|(name, _)| name == &e.title))
        }) {
            return false;
        }
        self.0.iter().all(|field| {
            let v = field.value.as_str();
            let title = field.title.as_str();
            if v.is_empty() {
                return true;
            }
            if v.chars().count() > 115 || v.contains(['…', '\n']) {
                return false;
            }
            let labelled = |text: &str| {
                text.strip_prefix(title).and_then(|rest| {
                    rest.starts_with([' ', '　', ':', '：', '\t'])
                        .then(|| rest.trim_start_matches([' ', '　', ':', '：', '\t']) == v)
                })
            };
            let mut seen = false;
            for e in &rows {
                if editable(e) && e.title == title && e.value == v {
                    seen = true;
                }
                if e.role != "AXStaticText" || e.title.contains('…') {
                    continue;
                }
                if let Some(rest) = labelled(e.title.as_str()) {
                    if !rest {
                        return false;
                    }
                    seen = true;
                } else if e.title == v
                    || (v.chars().count() >= 6
                        && !v.contains(['|', '/', '｜'])
                        && e.title.split(['|', '/', '｜']).any(|part| part.trim() == v))
                {
                    seen = true;
                }
            }
            seen
        }) && originals
            .iter()
            .all(|(label, text)| self.0.iter().any(|e| &e.title == label && &e.value == text))
    }
    pub(super) fn holds(&self, s: &AxSnapshot) -> bool {
        let now = s
            .elements
            .iter()
            .filter(|e| editable(e))
            .collect::<Vec<_>>();
        // Use order, label and geometry together, including repeated rows.
        self.0.len() == now.len()
            && self.0.iter().zip(now).all(|(a, b)| {
                a.role == b.role
                    && a.title == b.title
                    && a.value == b.value
                    && a.checked == b.checked
                    && a.enabled == b.enabled
                    && a.occluded == b.occluded
                    && a.x1.abs_diff(b.x1) <= 6
                    && a.x2.abs_diff(b.x2) <= 6
                    && a.cy.abs_diff(b.cy) <= 6
            })
    }
}

pub(in crate::orchestrator) struct Next {
    pid: i32,
    doc: Arc<Document>,
    dialog: bool,
    title: String,
    kind: Kind,
    pos: (i32, i32),
    identity: ControlIdentity,
    expected: Edits,
    sources: Vec<verbatim::Binding>,
}
impl BoundClick for Next {
    fn activation_button(&self) -> Option<&ControlIdentity> {
        // The preview verified by this proof is the last *read-only*
        // destination after a literal copy. No insert / choose / save /
        // next button or general model click may take this path.
        (self.is_copy()
            && self.kind == Kind::Forward
            && !self.dialog
            && matches!(self.title.to_lowercase().as_str(), "预览" | "preview"))
        .then_some(&self.identity)
    }
    /// Re-check *after* hover, including large forms where a normal
    /// click only hit tests the name at the destination.
    fn validates(
        &self,
        ax: &AxEngine,
        surface: &focus::Surface,
        g: DisplayGeometry,
        lx: f64,
        ly: f64,
    ) -> bool {
        if !surface.identifies(self.pid) || !surface.current() {
            return false;
        }
        let fresh = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 168);
        let Some(AgentAction::Click { x, y, .. }) = self.verify(&fresh, ax) else {
            return false;
        };
        if !self.sources.iter().all(|source| source.validates(g)) {
            return false;
        }
        let (cx, cy) = g.norm_to_logical(x, y);
        (lx - cx).abs() <= 2.0
            && (ly - cy).abs() <= 2.0
            && surface.current()
            && doudive_macos_sys::hit_test(lx, ly).is_some_and(|hit| {
                hit.pid == self.pid
                    && matches!(hit.role.as_str(), "AXButton" | "AXStaticText")
                    && hit.matches_name(&self.title)
            })
    }
}
impl Next {
    pub fn is_copy(&self) -> bool {
        !self.sources.is_empty()
    }
    pub fn verify(&self, s: &AxSnapshot, ax: &AxEngine) -> Option<AgentAction> {
        if s.app_pid != self.pid
            || !valid(s)
            || s.web.as_ref()?.in_dialog != self.dialog
            || !self.doc.same_page(s.document.as_ref()?)
            || !self.expected.holds(s)
        {
            return None;
        }
        let button = s
            .elements
            .iter()
            .find(|e| e.role == "AXButton" && e.title == self.title)?;
        if allowed(s, button, self.is_copy())? != self.kind
            || !self.identity.matches(ax, button)
            || button.cx.abs_diff(self.pos.0) > 6
            || button.cy.abs_diff(self.pos.1) > 6
        {
            return None;
        }
        Some(click(button))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;

    #[test]
    fn only_an_explicit_unique_fresh_comparison_can_follow_a_copy() {
        let action = "原样复制，最后点击「比对数据」。";
        let button = control("AXButton", "比对数据", 700, 720);
        let mut page = view(vec![button.clone()]);
        assert_eq!(candidate(&page, &button), None);
        assert_eq!(requested_end(&page, action), Some(button.id.clone()));
        for goal in [
            "原样复制",
            "不要点比对数据",
            "复制后不点击，除非我说可以，再点比对数据并保存",
            "点比对数据，再点下一步",
            "逐字复制，点击比对",
        ] {
            assert_eq!(requested_end(&page, goal), None);
        }
        page.elements
            .push(control("AXButton", "比对数据", 300, 720));
        assert_eq!(requested_end(&page, action), None);
        page.elements.pop();
        page.elements
            .push(control("AXStaticText", "与原文一致", 780, 718));
        assert_eq!(requested_end(&page, action), None);
        assert_eq!(allowed(&page, &button, true), None);
        page.elements.pop();
        page.web.as_mut().unwrap().in_dialog = true;
        assert_eq!(requested_end(&page, action), None);
    }

    #[test]
    fn preview_requires_all_raw_values_and_protected_fields() {
        let mut name = control("AXTextField", "会议室", 320, 330);
        name.value = "银杏厅".into();
        let mut item = control("AXTextField", "料号", 320, 380);
        item.value = "AB-0194".into();
        let mut serial = control("AXTextField", "批次", 320, 425);
        serial.value = "XYZ007".into();
        let original = vec![
            (item.title.clone(), item.value.clone()),
            (serial.title.clone(), serial.value.clone()),
        ];
        let old = view(vec![item, serial, name]);
        let fields = Edits::current(&old).unwrap();
        let out = |line: &str| {
            view(vec![
                control("AXStaticText", "会议室：银杏厅", 300, 300),
                control("AXStaticText", line, 300, 380),
            ])
        };
        assert!(fields.previewed(&out("AB-0194 / XYZ007"), &original));
        assert!(!fields.previewed(&old, &original));
        for line in [
            "AB-0194Z / XYZ007",
            "AB-0194 / XYZ007…",
            "AB-0194",
            "AB-019 / XYZ007",
        ] {
            assert!(!fields.previewed(&out(line), &original));
        }
        let mut altered = out("AB-0194 / XYZ007");
        altered.elements[0].title = "会议室：白杨厅".into();
        assert!(!fields.previewed(&altered, &original));
        let mut crossed = out("批次：AB-0194");
        crossed
            .elements
            .push(control("AXStaticText", "料号：XYZ007", 300, 348));
        assert!(!fields.previewed(&crossed, &original));
    }
    #[test]
    fn no_auto_navigation_or_suggestion_for_ambiguous_targets() {
        let mut offer = Offer {
            ids: vec![("e123".to_owned(), Kind::Select)],
            row: None,
        };
        assert!(offer.hint().unwrap().contains("e123"));
        let schema = offer.tool();
        assert_eq!(
            schema["parameters"]["properties"]["after"]["enum"],
            serde_json::json!(["e123", ""])
        );
        offer.ids.push(("e124".to_owned(), Kind::Select));
        assert!(offer.hint().is_none());
        offer.ids.clear();
        assert!(offer.hint().is_none());
        assert!(offer.tool()["parameters"]["properties"]
            .get("after")
            .is_none());
    }
    #[test]
    fn no_finalizing_or_compound_buttons() {
        for name in [
            "立即提交",
            "支付并进入下一步",
            "保存下一条",
            "确认",
            "Publish",
            "删除并预览",
            "确认提交订单",
            "预览并发送",
            "Save and Continue",
            "继续付款",
            "下一步：付款",
            "确认选用并发布",
            "按此处继续",
        ] {
            assert!(
                purpose(name, true).is_none() && purpose(name, false).is_none(),
                "{name}"
            );
        }
        assert_eq!(purpose("Next step  →", false), Some(Kind::Forward));
        assert_eq!(purpose("确认选用", true), Some(Kind::Select));
        assert_eq!(purpose("预览", false), Some(Kind::Forward));
        assert_eq!(purpose("Add row", false), Some(Kind::Insert));
        assert_eq!(purpose("确认选用", false), None);
    }
    #[test]
    fn skip_when_user_wants_to_review() {
        for goal in [
            "先填好等我",
            "只填写姓名",
            "补齐金额但不要进入下一页",
            "Stop after filling",
            "Fill the form but do not click next",
        ] {
            assert!(!requested(goal, &Settings::default()));
        }
        assert!(requested("填好以后进入下一步", &Settings::default()));
        let mut cached = Settings {
            enable_session_cache: true,
            ..Settings::default()
        };
        assert!(requested("填好以后进入下一步", &cached));
        cached.enable_session_cache = false;
        assert!(requested("填好以后进入下一步", &cached));
    }
    #[test]
    fn every_value_including_untouched_fields_must_match() {
        let s = view(vec![
            control("AXTextField", "City", 130, 245),
            control("AXTextField", "Alias", 130, 325),
        ]);
        let change = FieldEdit {
            id: s.elements[0].id.clone(),
            value: "杭州".into(),
        };
        let e = Edits::from(&s, &[change], Kind::Forward).unwrap();
        assert!(!e.holds(&s));
        let mut s = s;
        s.elements[0].value = "杭州".into();
        s.elements[0].id = "e778".into();
        assert!(e.holds(&s));
        s.elements[1].value = "server update".into();
        assert!(!e.holds(&s));
        s.elements[1].value.clear();
        s.elements.swap(0, 1);
        assert!(!e.holds(&s));
        s.elements.pop();
        assert!(!e.holds(&s));
    }
    #[test]
    fn verify_exclusive_choice_not_just_target() {
        let mut s = view(vec![
            control("AXRadioButton", "A", 320, 240),
            control("AXRadioButton", "B", 320, 340),
        ]);
        s.elements[0].checked = Some(true);
        s.elements[1].checked = Some(false);
        let edit = FieldEdit {
            id: s.elements[1].id.clone(),
            value: "on".into(),
        };
        let proof = Edits::from(&s, &[edit], Kind::Select).unwrap();
        s.elements[1].checked = Some(true);
        assert!(!proof.holds(&s));
        s.elements[0].checked = Some(false);
        assert!(proof.holds(&s));
    }
}
