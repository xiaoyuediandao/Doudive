//! A point identifies a field, never a position within its existing text.
//! This check is independent of plan availability, narration and tool name.
use super::*;

pub(in crate::orchestrator) const NEED_ANCHOR: &str =
    "已有正文的写入位置未经核实，未输入。请用 gui_edit 按原文唯一定位。若当前没有该工具，先核对编辑器状态，勿用坐标、键盘或整框覆盖代替。";

// An action can change text indirectly (e.g. via a secondary dialog).
// Once the current stage is a local revision, expose only observation
// and the anchored operation. Navigation remains subject to the usual
// destination and progress checks.
pub(in crate::orchestrator) fn indirect(a: &AgentAction) -> bool {
    a.is_mutating_os_action()
        && !matches!(
            a,
            AgentAction::Edit { .. } | AgentAction::Scroll { .. } | AgentAction::OpenApp { .. }
        )
}

#[derive(Clone, Copy)]
pub(in crate::orchestrator) struct Guard {
    pub(super) native: bool,
    revision: bool,
}

impl Guard {
    pub(in crate::orchestrator) fn new(s: Option<&AxSnapshot>, goal: &str) -> Self {
        let native = s.is_none_or(|s| s.web.is_none() && s.document.is_none());
        Self {
            native,
            revision: native && document::requested(goal),
        }
    }

    fn protects(self, role: &str, value: &str) -> bool {
        self.native
            && role == "AXTextArea"
            && !value.is_empty()
            && (self.revision || value.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
    }

    pub(in crate::orchestrator) fn refuses(self, s: Option<&AxSnapshot>, a: &AgentAction) -> bool {
        let Some(s) = s.filter(|_| self.native) else {
            return false;
        };
        let point = match a {
            AgentAction::Fill { x, y, .. } => Some((*x, *y)),
            AgentAction::TypeText { .. } => None,
            AgentAction::Hotkey { keys, .. } | AgentAction::KeyHold { keys, .. }
                if editing_keys(keys) =>
            {
                None
            }
            AgentAction::KeySequence { keys, .. } if keys.iter().any(|k| editing_keys(k)) => None,
            _ => return false,
        };
        s.elements.iter().any(|e| {
            self.protects(&e.role, &e.value)
                && point.map_or(e.focused, |(x, y)| {
                    e.covers(x, y)
                        || e.focused && s.elements.iter().filter(|v| v.is_text_editor()).eq([e])
                })
        })
    }

    pub(in crate::orchestrator) fn has_body(self, s: &AxSnapshot) -> bool {
        s.elements
            .iter()
            .any(|e| e.focused && self.protects(&e.role, &e.value))
    }

    pub(in crate::orchestrator) fn pending_revision(self, s: &AxSnapshot) -> bool {
        self.native
            && s.elements.iter().any(|e| {
                e.enabled && e.role == "AXTextArea" && !e.value.is_empty() && e.value != "[secure]"
            })
    }

    pub(in crate::orchestrator) fn field(self, e: &ReadableElement) -> Result<()> {
        ensure!(!self.protects(&e.role, &e.value), NEED_ANCHOR);
        Ok(())
    }

    pub(in crate::orchestrator) fn live(self, f: &doudive_macos_sys::FocusedText) -> Result<()> {
        ensure!(
            !self.protects(&f.role, f.value.as_deref().unwrap_or_default()),
            NEED_ANCHOR
        );
        Ok(())
    }
}

// Diagnostic categories only. Never emit field values, titles, paths,
// opaque handles or the contents of a rejected proposal.
pub(in crate::orchestrator) fn unavailable(
    scene: &desktop::Scene,
    goal: &str,
    ledger: &Ledger,
) -> &'static str {
    let Some(s) = scene.controls.as_ref() else {
        return "无控件快照";
    };
    if s.incomplete {
        return "控件快照不完整";
    }
    if !view::eligible(s) {
        return "窗口或弹层状态待核实";
    }
    let Some(e) = s
        .elements
        .iter()
        .find(|e| e.role == "AXTextArea" && e.focused)
        .or_else(|| s.elements.iter().find(|e| e.role == "AXTextArea"))
    else {
        return "未发现正文控件";
    };
    if !e.enabled {
        return "正文控件已停用";
    }
    if !view::inside(s, e) {
        return "正文控件被遮挡或范围不可核实";
    }
    if !plain(&e.value) {
        return "内容为空、超限或不适合纯文本修订";
    }
    if e.title.is_empty() && !e.focused {
        return "未聚焦无标题的正文控件";
    }
    if !candidate(s, e, goal) {
        return "无法唯一确定正文控件";
    }
    if ledger.contains(&scene.handles, s, e) {
        return "已核实的内容只读";
    }
    if view::Surface::capture(scene).is_none() {
        return "窗口身份待复核";
    }
    "前台应用不支持该修订方式"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::forms::tests::{control, view as frame};

    #[test]
    fn an_indirect_change_cannot_escape_the_current_revision() {
        assert!(indirect(&AgentAction::Click {
            x: 7.,
            y: 12.,
            target: "apply".into()
        }));
        assert!(indirect(&AgentAction::Hotkey {
            keys: "cmd f".into(),
            description: String::new()
        }));
        assert!(!indirect(&AgentAction::OpenApp {
            app_name: "Surface".into()
        }));
    }
    #[test]
    fn cursor_is_not_proof_even_after_resume_or_an_incomplete_snapshot() {
        let mut body = control("AXTextArea", "", 240, 260);
        body.value = "blue: 14\nred: 14".into();
        body.focused = true;
        let mut s = frame(vec![body.clone()]);
        let send = |s: &AxSnapshot, a: AgentAction| {
            Guard::new(Some(s), "update the count").refuses(Some(s), &a)
        };
        let insert = || AgentAction::TypeText {
            content: "6".into(),
            submit: false,
        };
        assert!(!send(&s, insert()));
        s.web = None;
        s.incomplete = true;
        assert!(send(&s, insert()));
        let key = |k: &str| AgentAction::Hotkey {
            keys: k.into(),
            description: String::new(),
        };
        for k in ["7", "cmd v", "ctrl k", "backspace", "return", "tab"] {
            assert!(send(&s, key(k)), "{k}");
        }
        for k in ["cmd c", "cmd s", "escape", "shift tab", "right"] {
            assert!(!send(&s, key(k)), "{k}");
        }
        for replace in [true, false] {
            assert!(send(
                &s,
                AgentAction::Fill {
                    x: body.cx.into(),
                    y: body.cy.into(),
                    content: "6".into(),
                    target: String::new(),
                    replace
                }
            ));
        }
        let missed = || AgentAction::Fill {
            x: 42.,
            y: 52.,
            target: String::new(),
            content: "whole\nbody".into(),
            replace: true,
        };
        assert!(send(&s, missed()));
        s.elements[0].focused = false;
        let mut search = control("AXSearchField", "Topic", 90, 50);
        search.focused = true;
        s.elements.push(search);
        assert!(!send(&s, insert()));
        assert!(!send(&s, missed()));
        s.elements[0].focused = true;
        s.elements[0].value.clear();
        assert!(!send(&s, insert()));
        s.elements[0].value = "red: 14".into();
        assert!(Guard::new(Some(&s), "replace the red value").refuses(Some(&s), &insert()));
    }
}
