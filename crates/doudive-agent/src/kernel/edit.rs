//! Compile substitutions into one verified value assignment. The model
//! never has to reproduce unrelated lines or calculate character offsets.
use super::*;
use doudive_kernel::Edit;
use doudive_macos_sys::ax::{ControlIdentity, Document};
use serde_json::json;
use std::sync::atomic::AtomicBool;
#[path = "edit/comparison.rs"]
mod comparison;
#[path = "edit/selection.rs"]
mod selection;
pub(in crate::orchestrator) use selection::{Issue as SelectionIssue, Scope};
#[path = "edit/guard.rs"]
mod guard;
#[path = "edit/receipt.rs"]
mod receipt;
pub(in crate::orchestrator) use guard::{indirect, unavailable, Guard, NEED_ANCHOR};
pub(in crate::orchestrator) use receipt::Receipt;

/// An anchored edit is a single transaction against the user's original.
/// A later model turn sees the result, not a fresh authorization to edit it.
/// Retain opaque object identity only for the life of this task. A web
/// framework may replace its node after a write, so also remember the
/// unique accessible name on that exact document, never the field value.
pub(in crate::orchestrator) struct Commit {
    pid: i32,
    editor: ControlIdentity,
    scalar: bool,
    name: u64,
    page: Option<Arc<Document>>,
    revision: Option<receipt::Revision>,
}

pub(super) fn name(e: &ReadableElement) -> u64 {
    let mut hasher = DefaultHasher::new();
    e.role.hash(&mut hasher);
    e.title.hash(&mut hasher);
    hasher.finish()
}

impl Commit {
    fn bind(ax: &AxEngine, s: &AxSnapshot, e: &ReadableElement) -> Result<Self> {
        Ok(Self {
            pid: s.app_pid,
            editor: ax.control_identity(e).context("无障碍控件已失效")?,
            scalar: e.role == "AXSlider",
            name: name(e),
            page: s.document.clone(),
            revision: None,
        })
    }
}

#[derive(Default, Clone)]
pub(in crate::orchestrator) struct Ledger(Vec<Arc<Commit>>);

const LOCKED: &str =
    "已核对该字段的最终值，未重复改写。只处理其他未完成事项，若已完成请立即 done。";

impl Ledger {
    pub(in crate::orchestrator) fn record(&mut self, verified: Commit) {
        self.0.push(Arc::new(verified));
    }

    fn contains(&self, ax: &AxEngine, s: &AxSnapshot, e: &ReadableElement) -> bool {
        (e.is_text_editor() || e.role == "AXSlider")
            && self.0.iter().any(|c| {
                c.pid == s.app_pid
                    && (c.editor.matches(ax, e)
                        || name(e) == c.name
                            && c.page
                                .as_ref()
                                .zip(s.document.as_ref())
                                .is_some_and(|(a, b)| a.same_page(b)))
            })
    }

    pub(in crate::orchestrator) fn annotate(&self, scene: &desktop::Scene, text: &mut String) {
        if self.0.is_empty() {
            return;
        }
        let Some(s) = scene.controls.as_ref() else {
            return;
        };
        let ids: Vec<_> = s
            .elements
            .iter()
            .filter(|e| self.contains(&scene.handles, s, e))
            .map(|e| e.id.as_str())
            .collect();
        if !ids.is_empty() {
            text.push_str("\n以下控件的最终值已读回核对，本任务内只读，禁止再次点击、拖动或以按键改写。已完成就调用 done。");
            text.push_str(&ids.join("、"));
        }
    }

    /// This applies after target snapping and to all composite-tool
    /// leaves, including a model switching from edits to ordinary fills.
    pub(in crate::orchestrator) fn allow(
        &self,
        ax: &AxEngine,
        view: Option<&AxSnapshot>,
        action: &AgentAction,
        scalar: bool,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        if self.0.iter().any(|c| c.scalar) {
            let s = view.context(LOCKED)?;
            for e in s
                .elements
                .iter()
                .filter(|e| e.role == "AXSlider" && self.contains(ax, s, e))
            {
                let conflict = match action {
                    AgentAction::Click { x, y, .. }
                    | AgentAction::DoubleClick { x, y, .. }
                    | AgentAction::LongPress { x, y, .. }
                    | AgentAction::ModifierClick { x, y, .. }
                    | AgentAction::Scroll { x, y, .. }
                    | AgentAction::Fill { x, y, .. } => e.covers(*x, *y),
                    AgentAction::Drag {
                        start_x, start_y, ..
                    } => e.covers(*start_x, *start_y),
                    AgentAction::Hotkey { keys, .. } | AgentAction::KeyHold { keys, .. } => {
                        e.focused && slider_keys(keys)
                    }
                    AgentAction::KeySequence { keys, .. } => {
                        e.focused && keys.iter().any(|k| slider_keys(k))
                    }
                    _ => false,
                };
                ensure!(!conflict, LOCKED);
            }
        }
        if self.0.iter().all(|c| c.scalar) {
            return Ok(());
        }
        let target = match action {
            AgentAction::Fill { x, y, .. } => Some((*x, *y)),
            AgentAction::TypeText { .. } => None,
            AgentAction::Hotkey { keys, .. } | AgentAction::KeyHold { keys, .. }
                if editing_keys(keys) =>
            {
                None
            }
            AgentAction::KeySequence { keys, .. } if keys.iter().any(|k| editing_keys(k)) => None,
            _ => return Ok(()),
        };
        let s = view.context(LOCKED)?;
        if !self.0.iter().any(|c| c.pid == s.app_pid) {
            return Ok(());
        }
        if let Some((x, y)) = target {
            if scalar {
                return Ok(());
            }
            let e = ax.editor_in(s, (x, y, s.app_pid))?.context(LOCKED)?;
            ensure!(!self.contains(ax, s, &e), LOCKED);
        } else {
            ensure!(
                !s.elements
                    .iter()
                    .any(|e| e.focused && self.contains(ax, s, e)),
                LOCKED
            );
        }
        Ok(())
    }

    /// Focus can move after planning (including during a permission prompt).
    /// Repeat the opaque identity check just before keyboard delivery.
    pub(in crate::orchestrator) fn keyboard(&self, keys: Option<&str>, guard: Guard) -> Result<()> {
        if (self.0.is_empty() && !guard.native) || keys.is_some_and(|k| !editing_keys(k)) {
            return Ok(());
        }
        if let Some(f) = doudive_macos_sys::focused_text() {
            guard.live(&f)?;
            ensure!(
                !self
                    .0
                    .iter()
                    .any(|c| c.pid == f.pid && c.editor.owns_focus(&f)),
                LOCKED
            );
        }
        Ok(())
    }
}

fn slider_keys(keys: &str) -> bool {
    let key = doudive_macos_sys::normalize_macos_hotkey(keys, None);
    matches!(
        key.split_whitespace().last(),
        Some("left" | "up" | "right" | "down" | "home" | "end" | "pageup" | "pagedown" | "space")
    )
}

fn editing_keys(keys: &str) -> bool {
    let keys = doudive_macos_sys::normalize_macos_hotkey(keys, None);
    // Classify keystrokes by effect. Non-editing shortcuts like save,
    // copy, print and navigation must still work after revising a document.
    let mut command = false;
    let mut control = false;
    let mut key = "";
    for token in keys.split_whitespace() {
        match token {
            "cmd" | "command" => command = true,
            "ctrl" | "control" => control = true,
            "alt" | "option" | "shift" => (),
            _ => key = token,
        }
    }
    match key {
        "tab" => keys == "tab",
        "delete" | "backspace" | "forwarddelete" | "return" | "enter" => true,
        _ if command => matches!(key, "v" | "x" | "z" | "y"),
        _ if control => matches!(key, "d" | "h" | "k" | "u" | "w" | "y"),
        _ => key.chars().count() == 1 || key == "space",
    }
}

fn nonterminal() -> bool {
    bridge::frontmost_bundle_id().is_some_and(|b| !doudive_macos_sys::is_terminal_app(Some(&b)))
}

fn plain(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= Edit::MAX_BYTES
        && !s.chars().any(|c| {
            (c.is_control() && c != '\n') || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fffc}')
        })
}

/// Data containing line feeds must not be typed into a control which
/// might interpret Return as a command. Only a positively identified
/// multiline editor with a truly empty original can take a new draft.
fn draft_target(s: &AxSnapshot, e: &ReadableElement, target: &str, original: &str) -> bool {
    let (id, title) = targets::id_title(target);
    e.role == "AXTextArea"
        && original.is_empty()
        && e.value.is_empty()
        && view::inside(s, e)
        && !e.title.is_empty()
        && title == e.title
        && !title.chars().any(char::is_control)
        && id.is_none_or(|hint| hint == e.id)
        && !s
            .elements
            .iter()
            .any(|other| other.id != e.id && other.is_text_editor() && other.title == title)
}

// A native editor can lack a label. In that case require a complete
// view with a *single*, already focused, editable object. This never
// nominates a webpage, a second editor or a destination for a new draft.
fn sole_native_editor(s: &AxSnapshot, e: &ReadableElement) -> bool {
    e.title.is_empty()
        && e.focused
        && e.role == "AXTextArea"
        && s.web.is_none()
        && s.document.is_none()
        && view::eligible(s)
        && s.elements.iter().filter(|v| v.is_text_editor()).eq([e])
}

fn local_editor(s: &AxSnapshot) -> Option<&ReadableElement> {
    let e = s.elements.iter().find(|e| e.is_text_editor())?;
    (sole_native_editor(s, e) && view::inside(s, e) && plain(&e.value)).then_some(e)
}
pub(in crate::orchestrator) fn local_revision(scene: &desktop::Scene) -> bool {
    scene.controls.as_ref().and_then(local_editor).is_some()
}

// A multi-line generic proposal would introduce Return or rewrite
// unrelated lines. Ask for an unambiguous anchor instead. Never turn a
// proposal into authority for a cheaper write or invent the target.
pub(in crate::orchestrator) fn would_rewrite(scene: &desktop::Scene, a: &AgentAction) -> bool {
    let Some(editor) = scene.controls.as_ref().and_then(local_editor) else {
        return false;
    };
    let content = match a {
        AgentAction::Fill {
            x,
            y,
            replace: true,
            content,
            ..
        } if editor.covers(*x, *y) => content,
        AgentAction::TypeText {
            content,
            submit: false,
        } => content,
        _ => return false,
    };
    content.contains('\n')
        && scene
            .handles
            .original_value(editor)
            .is_some_and(|old| doudive_macos_sys::ax::local_change(&old, content).is_some())
}

fn candidate(s: &AxSnapshot, e: &ReadableElement, goal: &str) -> bool {
    e.role == "AXTextArea"
        && view::inside(s, e)
        && plain(&e.value)
        && (!e.title.is_empty() || sole_native_editor(s, e))
        && !e.title.chars().any(char::is_control)
        && (e.focused
            || goal.contains(&e.title)
            || (!s.incomplete
                && document::requested(goal)
                && !s
                    .elements
                    .iter()
                    .any(|v| v.id != e.id && v.is_text_editor() && view::inside(s, v))))
        && !s
            .elements
            .iter()
            .any(|v| v.id != e.id && v.is_text_editor() && v.title == e.title)
}

pub(in crate::orchestrator) fn offer(
    scene: &desktop::Scene,
    goal: &str,
    ledger: &Ledger,
) -> Option<Value> {
    let s = scene.controls.as_ref()?;
    let fields = s
        .elements
        .iter()
        .filter(|e| candidate(s, e, goal) && !ledger.contains(&scene.handles, s, e))
        .map(|e| &e.id)
        .collect::<Vec<_>>();
    if fields.is_empty() || !nonterminal() {
        return None;
    }
    view::Surface::capture(scene)?;
    let single = s.elements.iter().any(|e| sole_native_editor(s, e));
    let description = if single {
        "对当前唯一聚焦的正文只修订一处。field 必须是列出的 id，changes 只给一个含 find 和 replacement 的对象。禁止整框覆盖，必须在原文中唯一匹配。重复内容需用同行上下文区分，find 和 replacement 原样保留上下文、空格；不得跨行或使用 all。只能处理用户要求修改的位置，其他情况不要调用。如果满足全部目标设 final=true，客户端会独立核对。"
    } else {
        "对已有纯文本做局部修改，优先于整框重写。field 用目标编辑框 id。changes 必须在一次调用内提交此编辑框的全部修订。各项都在同一版原文中查找、一次替换、保留未涉及内容。成功后此框只读。如果本次修改即完成全部目标，填 final=true，客户端会独立复查。find 为不跨行的连续原文片段，重名时带上足够上下文。仅用户要求全部替换才填 all=true。各片段不可相交。不会模拟回车。"
    };
    let limit = if single { 1 } else { Edit::LIMIT };
    Some(json!({
        "type":"function","name":"gui_edit",
        "description":description,
        "parameters":{"type":"object","additionalProperties":false,"required":["field","changes"],"properties":{
            "final":{"type":"boolean"},"field":{"type":"string","enum":fields},
            "changes":{"type":"array","minItems":1,"maxItems":limit,"items":{
                "type":"object","additionalProperties":false,"required":["find","replacement"],
                "properties":{"find":{"type":"string"},"replacement":{"type":"string"},"all":{"type":"boolean"}}
            }}
        }}
    }))
}

pub(in crate::orchestrator) fn resolve(
    scene: &desktop::Scene,
    goal: &str,
    edit: &Edit,
    constraint: Option<(&Scope, doudive_ark::types::EditSelection, Value)>,
) -> Result<AgentAction> {
    let s = scene.controls.as_ref().context("编辑框不可见")?;
    let e = s
        .elements
        .iter()
        .find(|e| e.id == edit.field && candidate(s, e, goal))
        .context("无法唯一定位可修改的编辑框")?;
    let previous = scene.handles.original_value(e).context("无法读取原文")?;
    ensure!(plain(&previous), "无法核对纯文本内容");
    if e.title.is_empty() {
        ensure!(
            edit.changes.len() == 1 && !edit.changes[0].all,
            "只可选择一个唯一的原文片段，不支持批量覆盖"
        );
    }
    Ok(AgentAction::Fill {
        x: e.cx as f64,
        y: e.cy as f64,
        target: e.title.clone(),
        content: if let Some((scope, selection, answer)) = constraint {
            ensure!(sole_native_editor(s, e), "原文窗口已变化");
            scope.apply(&previous, goal, edit, selection, answer)?
        } else {
            edit.apply(&previous)?
        },
        replace: true,
    })
}

/// An AX assignment is the only write path for this operation. No shortcut,
/// pasted text or Return is dispatched, even after an unsupported attribute.
pub(in crate::orchestrator) struct Assignment {
    commit: Commit,
    editor: ReadableElement,
    pid: i32,
    change: Change,
}

enum Change {
    Text(String),
    Slider(f64),
}

pub(in crate::orchestrator) fn sliders(scene: &desktop::Scene, text: &mut String, ledger: &Ledger) {
    let Some(s) = scene.controls.as_ref().filter(|s| view::eligible(s)) else {
        return;
    };
    let mut count = 0;
    for e in &s.elements {
        if !is_slider(s, e) {
            continue;
        }
        let Some((lo, hi)) = scene.handles.slider_range(e) else {
            continue;
        };
        if count == 0 && !ledger.0.iter().any(|v| v.scalar) {
            text.push_str("\n仅需调节数值时，先算出最终数值，再用 gui_form 指定滑块 id 和 value（最终数字）。只改用户要求的项。若已满足目标，直接 done。");
        }
        text.push_str(&format!(" {} 范围[{lo},{hi}] 当前{}", e.id, e.value));
        count += 1;
        if count == 12 {
            break;
        }
    }
}

fn is_slider(s: &AxSnapshot, e: &ReadableElement) -> bool {
    e.role == "AXSlider"
        && view::inside(s, e)
        && !e.title.is_empty()
        && !e.title.chars().any(char::is_control)
        && e.value.parse::<f64>().is_ok_and(f64::is_finite)
        && !s
            .elements
            .iter()
            .any(|t| t.id != e.id && t.role == "AXSlider" && t.title == e.title)
}

pub(in crate::orchestrator) fn slider_value(
    s: &AxSnapshot,
    e: &ReadableElement,
    new: &str,
) -> Result<f64> {
    let value = new.trim().parse::<f64>().ok();
    ensure!(
        is_slider(s, e) && !s.incomplete && value.is_some_and(f64::is_finite),
        "目标控件已变化，请核对可见的唯一滑块并只指定最终数字"
    );
    value.context("无法解析滑块数值")
}

impl Assignment {
    pub(in crate::orchestrator) fn bind_slider(
        ax: &AxEngine,
        s: &AxSnapshot,
        action: &AgentAction,
    ) -> Result<Self> {
        let AgentAction::Fill {
            x,
            y,
            target,
            content,
            replace: true,
        } = action
        else {
            anyhow::bail!("滑块请求已失效")
        };
        let e = s
            .elements
            .iter()
            .find(|e| {
                e.role == "AXSlider" && e.cx as f64 == *x && e.cy as f64 == *y && e.title == *target
            })
            .context("目标控件已变化，请核对当前滑块")?;
        let value = slider_value(s, e, content)?;
        ensure!(
            nonterminal()
                && view::eligible(s)
                && ax
                    .slider_range(e)
                    .is_some_and(|(lo, hi)| (lo..=hi).contains(&value)),
            "目标控件已变化，无法核实滑块范围或数值不在范围内"
        );
        Ok(Self {
            commit: Commit::bind(ax, s, e)?,
            editor: e.clone(),
            pid: s.app_pid,
            change: Change::Slider(value),
        })
    }

    /// This is a value-only transaction. Failure to bind leaves the original
    /// confirmation rules in place. Once bound, an unsupported AX setter or
    /// any focus/identity/value mismatch aborts without a keyboard fallback.
    pub(in crate::orchestrator) fn draft(
        ax: &AxEngine,
        s: &AxSnapshot,
        action: &AgentAction,
    ) -> Result<Option<Self>> {
        let AgentAction::Fill {
            x,
            y,
            target,
            content,
            replace: true,
        } = action
        else {
            return Ok(None);
        };
        if !content.contains('\n')
            || !plain(content)
            || !view::eligible(s)
            || s.document.is_none()
            || !valid_point(*x, *y)
            || !nonterminal()
            || s.elements.iter().any(|el| el.value == "[secure]")
        {
            return Ok(None);
        }
        let Some(e) = ax.editor_in(s, (*x, *y, s.app_pid))? else {
            return Ok(None);
        };
        let Some(original) = ax.original_value(&e) else {
            return Ok(None);
        };
        if !draft_target(s, &e, target, &original) {
            return Ok(None);
        }
        Ok(Some(Self {
            commit: Commit::bind(ax, s, &e)?,
            pid: s.app_pid,
            editor: e,
            change: Change::Text(content.clone()),
        }))
    }

    pub(in crate::orchestrator) fn bind(
        ax: &AxEngine,
        s: &AxSnapshot,
        goal: &str,
        action: &AgentAction,
    ) -> Result<Self> {
        let AgentAction::Fill {
            x,
            y,
            target,
            content,
            replace: true,
        } = action
        else {
            anyhow::bail!("编辑请求已失效")
        };
        let e = ax
            .editor_in(s, (*x, *y, s.app_pid))?
            .context("找不到编辑框")?;
        ensure!(
            view::eligible(s)
                && candidate(s, &e, goal)
                && nonterminal()
                && f64::from(e.cx) == *x
                && f64::from(e.cy) == *y
                && e.title == *target,
            "编辑框已发生变化"
        );
        let previous = ax.original_value(&e).context("原文已失效")?;
        ensure!(
            plain(&previous)
                && plain(content)
                && previous != *content
                && previous.split('\n').count() == content.split('\n').count(),
            "原文或换行已发生变化"
        );
        let mut commit = Commit::bind(ax, s, &e)?;
        if e.title.is_empty() {
            commit.revision = Some(
                receipt::Revision::new(goal, &previous, content)
                    .context("修订超出可核实的原文范围")?,
            );
        }
        Ok(Self {
            commit,
            editor: e,
            pid: s.app_pid,
            change: Change::Text(content.clone()),
        })
    }
    pub(in crate::orchestrator) fn assign(
        self,
        ax: &AxEngine,
        geom: DisplayGeometry,
        pid: i32,
        aborted: &AtomicBool,
    ) -> Result<Commit> {
        let e = &self.editor;
        let foreground =
            || bridge::frontmost_app_info().is_some_and(|a| a.0 == pid) && nonterminal();
        ensure!(pid == self.pid && foreground(), "编辑窗口已变化");
        let (x, y) = geom.norm_to_logical(e.cx as f64, e.cy as f64);
        let text = match self.change {
            Change::Slider(value) => {
                let live = ax.target_info(&e.id)?;
                ensure!(
                    live.pid == pid
                        && live.role == e.role
                        && live.label.trim() == e.title
                        && foreground()
                        && self.commit.editor.matches(ax, e),
                    "目标控件已变化，已取消滑块写入"
                );
                ax.set_slider_checked(e, (x, y), value, self.commit.page.is_some(), aborted)?;
                return Ok(self.commit);
            }
            Change::Text(text) => text,
        };
        ensure!(self.commit.editor.matches(ax, e), "写入前编辑目标已变化");
        if e.title.is_empty() {
            ensure!(self.commit.page.is_none() && e.focused, "编辑目标已变化");
            ax.replace_focused_span_checked(e, (x, y, pid), &text, aborted)?;
            bridge::append_log("已复核原控件和选区，只改动选区并逐字读回全文");
            return Ok(self.commit);
        }
        ax.focus_verified_editor(e, (x, y, pid), aborted)?;
        ax.check_field_for_edit(e, x, y, aborted)
            .map_err(|why| anyhow::anyhow!("编辑框已变化，{why}"))?;
        let expected = ax.target_info(&e.id)?;
        ensure!(
            foreground()
                && expected.pid == pid
                && expected.role == e.role
                && expected.label.trim() == e.title
                && self.commit.editor.matches(ax, e),
            "编辑目标已变化"
        );
        ensure!(
            ax.set_focused_value_checked(&e.id, &text, &expected, aborted, Some(&e.value))?,
            "编辑器不支持直接修订，未发送按键"
        );
        Ok(self.commit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_draft_needs_an_identified_empty_multiline_destination() {
        use crate::orchestrator::forms::tests::{control, view as frame};
        let mut e = control("AXTextArea", "Notes", 360, 310);
        let mut s = frame(vec![e.clone()]);
        assert!(draft_target(&s, &e, "Notes", ""));
        assert!(draft_target(&s, &e, &format!("{} Notes", e.id), ""));
        for raw in [" ", "\n", "X", "[secure]"] {
            assert!(!draft_target(&s, &e, "Notes", raw));
        }
        for label in ["", "Note", "e7 Notes", "Notes\nX"] {
            assert!(!draft_target(&s, &e, label, ""));
        }
        for role in ["AXTextField", "AXSearchField", "AXComboBox", "AXWebArea"] {
            let mut other = e.clone();
            other.role = role.into();
            assert!(!draft_target(&s, &other, "Notes", ""));
        }
        e.occluded = true;
        assert!(!draft_target(&s, &e, "Notes", ""));
        e.occluded = false;
        s.elements.push(control("AXTextField", "Notes", 281, 407));
        assert!(!draft_target(&s, &e, "Notes", ""));
        assert!(plain("α\n日本語\n🙂"));
        for unsafe_text in ["\n", "a\r\nb", "a\n\tb", "a\n\0", "a\u{2028}\nb"] {
            assert!(!plain(unsafe_text));
        }
    }

    #[test]
    fn an_unnamed_editor_requires_a_unique_complete_local_focus() {
        use crate::orchestrator::forms::tests::{control, view as frame};
        let mut e = control("AXTextArea", "", 240, 260);
        e.value = "Samples\nLabel 17".into();
        e.focused = true;
        let eligible = |e: &ReadableElement| {
            let mut s = frame(vec![e.clone()]);
            s.web = None;
            candidate(&s, e, "revise the label")
        };
        let mut s = frame(vec![e.clone()]);
        assert!(!candidate(&s, &e, "replace a word"));
        assert!(eligible(&e));
        s.web = None;
        s.incomplete = true;
        assert!(!candidate(&s, &e, "revise the label"));
        s.incomplete = false;
        s.elements.push(control("AXTextField", "Other", 110, 205));
        assert!(!candidate(&s, &e, "revise the label"));
        e.focused = false;
        assert!(!eligible(&e));
        e.focused = true;
        e.occluded = true;
        assert!(!eligible(&e));
        e.occluded = false;
        e.value = "[secure]".into();
        assert!(!eligible(&e));
        e.value.clear();
        assert!(!eligible(&e));
    }

    #[test]
    fn an_implicit_edit_needs_one_visible_editor_and_an_edit_request() {
        use crate::orchestrator::forms::tests::{control, view as frame};
        let mut e = control("AXTextArea", "Body", 271, 173);
        e.value = "Today's notes".into();
        let mut s = frame(vec![e.clone()]);
        let goal = "替换第一行的时间";
        assert!(candidate(&s, &e, goal));
        assert!(!candidate(&s, &e, "只读，询问如何替换"));
        s.incomplete = true;
        assert!(!candidate(&s, &e, goal));
        s.incomplete = false;
        s.elements.push(control("AXTextArea", "Comment", 271, 270));
        assert!(!candidate(&s, &e, goal));
        assert!(candidate(&s, &e, "修改 Body"));
        s.elements[1].title = e.title.clone();
        assert!(!candidate(&s, &e, "修改 Body"));
        e.value = "[secure]".into();
        assert!(!candidate(&frame(vec![e.clone()]), &e, goal));
    }

    #[test]
    fn scalar_assignments_need_one_visible_named_slider_and_a_finite_target() {
        use crate::orchestrator::forms::tests::{control, view};
        let mut slider = control("AXSlider", "角度", 315, 610);
        slider.value = "4.0".into();
        let mut s = view(vec![slider.clone()]);
        assert_eq!(slider_value(&s, &slider, "-2.5").unwrap(), -2.5);
        for value in ["1e999", "NaN", "5%", "3;", ""] {
            assert!(slider_value(&s, &slider, value).is_err())
        }
        s.incomplete = true;
        assert!(slider_value(&s, &slider, "3").is_err());
        s.incomplete = false;
        s.elements.push(control("AXSlider", "角度", 315, 695));
        assert!(slider_value(&s, &slider, "3").is_err());
        assert!(slider_keys("shift+right"));
        assert!(!slider_keys("tab"));
    }
    #[test]
    fn committed_text_survives_keyboard_rewrites_but_navigation_is_available() {
        for key in [
            "ctrl+v",
            "cmd shift z",
            "⌘x",
            "option delete",
            "shift a",
            "return",
            "space",
            "ctrl k",
        ] {
            assert!(editing_keys(key), "{key}");
        }
        for key in [
            "cmd c",
            "⌘s",
            "shift tab",
            "left",
            "cmd p",
            "escape",
            "cmd shift right",
            "ctrl f",
        ] {
            assert!(!editing_keys(key), "{key}");
        }
    }
}
