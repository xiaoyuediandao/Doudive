//! Receipt for a user-requested final comparison or preview. This module
//! cannot request input. Compare the original field values to the result
//! *after* a real press, including fields that were meant to be untouched.
use super::{
    advance, button_anchor, destination, verbatim, AgentAction, AxSnapshot, ReadableElement,
};
use doudive_macos_sys::ax::Document;
use std::sync::Arc;

#[derive(Default)]
pub(in crate::orchestrator) struct Evidence(Option<Check>);

struct Check {
    doc: Arc<Document>,
    button: ReadableElement,
    editors: advance::Edits,
    originals: Vec<(String, String)>,
    preview: bool,
    prior: Vec<String>,
    attachment: Option<Attachment>,
}

/// A text transfer may be accompanied by a drag. If the form exposes
/// the attached filename alongside a user-named label, require both to
/// reappear together in the receipt. Keep no data beyond this task.
struct Attachment {
    label: String,
    file: String,
}

fn visible_lines(s: &AxSnapshot) -> Vec<&str> {
    s.elements
        .iter()
        .filter(|e| {
            e.role == "AXStaticText"
                && !e.occluded
                && s.web
                    .as_ref()
                    .is_some_and(|w| w.contains(e.cx as f64, e.cy as f64))
        })
        .map(|e| e.title.trim())
        .collect()
}

fn pair_visible(lines: &[&str], label: &str, text: &str) -> bool {
    let mut found = false;
    for (n, line) in lines.iter().enumerate() {
        let Some(rest) = line.strip_prefix(label) else {
            continue;
        };
        let value = if rest.is_empty() {
            lines.get(n + 1).copied().unwrap_or("")
        } else if rest.starts_with(['：', ':', ' ', '·', '　']) {
            rest.trim_start_matches(['：', ':', ' ', '·', '　'])
        } else {
            continue;
        };
        if value != text || found {
            return false;
        }
        found = true;
    }
    found
}

impl Attachment {
    fn read(goal: &str, s: &AxSnapshot) -> Option<Self> {
        if !["拖", "附上", "附件", "attach", "drop "]
            .iter()
            .any(|word| goal.to_ascii_lowercase().contains(word))
        {
            return None;
        }
        let mut captions = visible_lines(s).into_iter().filter_map(|line| {
            let (label, file) = line
                .split_once(" · ")
                .or_else(|| line.split_once(['：', ':']))?;
            let (label, file) = (label.trim(), file.trim());
            let (stem, ext) = file.rsplit_once('.')?;
            (goal.contains(label)
                && (2..=32).contains(&label.chars().count())
                && !stem.is_empty()
                && (2..=8).contains(&ext.len())
                && ext.bytes().all(|c| c.is_ascii_alphanumeric())
                && file.chars().count() <= 120
                && !file.contains(['…', '/', '\\', '\n'])
                && !file.contains("..."))
            .then(|| Self {
                label: label.to_string(),
                file: file.to_string(),
            })
        });
        let one = captions.next()?;
        captions.next().is_none().then_some(one)
    }
    fn matches(&self, s: &AxSnapshot) -> bool {
        pair_visible(&visible_lines(s), &self.label, &self.file)
    }
}

pub(super) fn compare_last(goal: &str, button: &str) -> bool {
    let last = goal
        .trim()
        .trim_end_matches(['。', '！', '.', '!'])
        .rsplit(['，', ',', '。', '；', ';', '\n'])
        .next()
        .unwrap_or("")
        .trim();
    let label = button.trim();
    let tail = [
        "最后点击",
        "然后点击",
        "然后点",
        "最后点",
        "再点击",
        "再点",
        "点击",
        "点",
        "click ",
    ]
    .iter()
    .find_map(|v| last.strip_prefix(v))
    .map(|s| s.trim().trim_matches(['“', '”', '「', '」', '"']));
    tail == Some(label) && check_label(label)
}

pub(super) fn check_label(label: &str) -> bool {
    let name = label.to_lowercase();
    [
        "核对", "校验", "检查", "验证", "比对", "对比", "复核", "check", "verify", "compare",
        "validate",
    ]
    .iter()
    .any(|v| {
        name.strip_prefix(v).is_some_and(|object| {
            matches!(
                object.trim(),
                "" | "内容"
                    | "原文"
                    | "全文"
                    | "信息"
                    | "表单"
                    | "草稿"
                    | "数据"
                    | "输入"
                    | "结果"
                    | "资料"
                    | "记录"
                    | "copy"
                    | "draft"
                    | "form"
                    | "details"
                    | "values"
                    | "text"
            )
        })
    })
}

fn passed(text: &str) -> bool {
    let t = text
        .trim()
        .trim_end_matches(['。', '!', '！', '.'])
        .to_lowercase();
    matches!(
        t.as_str(),
        "一致"
            | "完全一致"
            | "全部一致"
            | "核对无误"
            | "内容无误"
            | "匹配成功"
            | "校验成功"
            | "通过校验"
            | "全部正确"
            | "all matched"
            | "values match"
            | "verified"
            | "validation passed"
            | "no differences"
            | "exact match"
    ) || ["核对", "检查", "校验", "验证", "复核", "比对"]
        .iter()
        .any(|start| t.strip_prefix(start) == Some("通过"))
        || [
            "原文",
            "原稿",
            "原件",
            "源文件",
            "原始内容",
            "原始记录",
            "原始资料",
            "源数据",
            "原始数据",
            "来源",
        ]
        .iter()
        .any(|source| {
            t.strip_prefix('与')
                .and_then(|s| s.strip_prefix(source))
                .is_some_and(|v| matches!(v, "一致" | "完全一致" | "相符" | "相同" | "无差异"))
        })
}

pub(super) fn nearby(s: &AxSnapshot, b: &ReadableElement) -> bool {
    s.elements.iter().any(|e| {
        e.role == "AXStaticText"
            && !e.occluded
            && passed(&e.title)
            && e.cy.abs_diff(b.cy) <= 60
            && e.cx.abs_diff(b.cx) < 420
            && s.web
                .as_ref()
                .is_some_and(|web| web.contains(e.cx.into(), e.cy.into()))
    })
}

fn originals(copies: &[verbatim::Binding]) -> Option<Vec<(String, String)>> {
    if copies.is_empty() || !copies.iter().all(verbatim::Binding::current) {
        return None;
    }
    let mut values = copies.iter().map(|b| b.literal()).collect::<Vec<_>>();
    values.sort();
    if values.windows(2).any(|p| p[0].0 == p[1].0) {
        return None;
    }
    Some(values)
}

impl Evidence {
    pub fn applied(
        &mut self,
        goal: &str,
        a: &AgentAction,
        s: &AxSnapshot,
        copies: &[verbatim::Binding],
    ) {
        if !a.is_mutating_os_action() {
            return;
        }
        self.0 = Check::arm(goal, a, s, copies);
    }
    /// A terminal preview obligation survives an unchanged picture. Once
    /// the button was pressed there can be *no* replay or model-provided
    /// success in place of the result. Verification here is read-only and
    /// does not require fresh source bindings on the destination.
    pub fn expects_preview(&self) -> bool {
        self.0.as_ref().is_some_and(|check| check.preview)
    }
    pub fn verified(&self, goal: &str, s: &AxSnapshot, copies: &[verbatim::Binding]) -> bool {
        self.0
            .as_ref()
            .is_some_and(|check| check.verified(goal, s, copies))
    }
}
impl Check {
    fn arm(
        goal: &str,
        a: &AgentAction,
        s: &AxSnapshot,
        copies: &[verbatim::Binding],
    ) -> Option<Self> {
        if copies.is_empty() || !advance::valid(s) || s.web.as_ref()?.in_dialog {
            return None;
        }
        let button = button_anchor(a, s)?;
        if button.occluded {
            return None;
        }
        let preview = destination::preview_stop(goal)
            .or_else(|| destination::observed_end(goal))
            .is_some_and(|name| button.title.to_lowercase() == name);
        if !preview && (!compare_last(goal, &button.title) || nearby(s, button)) {
            return None;
        }
        let originals = originals(copies)?;
        Some(Self {
            doc: s.document.clone()?,
            button: button.clone(),
            editors: advance::Edits::current(s)?,
            originals,
            preview,
            attachment: if preview {
                Attachment::read(goal, s)
            } else {
                None
            },
            prior: if preview {
                destination::prior_headings(s, &button.title.to_lowercase(), button.cy)
            } else {
                Vec::new()
            },
        })
    }

    fn verified(&self, goal: &str, s: &AxSnapshot, copies: &[verbatim::Binding]) -> bool {
        if !advance::valid(s)
            || !s.document.as_ref().is_some_and(|d| d.same_page(&self.doc))
            || !s.web.as_ref().is_some_and(|web| !web.in_dialog)
        {
            return false;
        }
        if self.preview {
            // Check::arm already matched this exact button against the
            // terminal instruction, including spoken clause boundaries.
            let name = self.button.title.to_lowercase();
            let lines = visible_lines(s);
            // A value existing anywhere on a receipt is insufficient
            // when the receipt also prints separate field labels.
            let fields = self.editors.previewed(s, &self.originals)
                && self.originals.iter().all(|(label, text)| {
                    !lines.contains(&label.as_str()) || pair_visible(&lines, label, text)
                });
            let attached = self.attachment.as_ref().is_none_or(|f| f.matches(s));
            let mut arrived = destination::arrived(s, &name, &name, goal, &self.prior);
            if fields
                && attached
                && !arrived
                && self.originals.len() >= 2
                && self
                    .originals
                    .iter()
                    .all(|(label, text)| pair_visible(&lines, label, text))
            {
                arrived = destination::copy_arrived(s, &name, goal, &self.prior);
            }
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "PREVIEW heading={arrived} fields={fields} file={} matched={attached} rows={}",
                self.attachment.is_some(),
                s.elements.len()
            );
            return fields && arrived && attached;
        }
        self.editors.holds(s)
            && originals(copies).as_ref() == Some(&self.originals)
            && s.elements.iter().any(|b| {
                b.role == "AXButton"
                    && b.title == self.button.title
                    && !b.occluded
                    && b.cx.abs_diff(self.button.cx) < 12
                    && b.cy.abs_diff(self.button.cy) < 60
                    && nearby(s, b)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paired_text_and_attachment_must_survive_preview() {
        use super::super::tests::{control, view};
        let page = |lines: &[&str]| {
            view(
                lines
                    .iter()
                    .enumerate()
                    .map(|(n, line)| control("AXStaticText", line, 420, 200 + 30 * n as i32))
                    .collect(),
            )
        };
        let form = page(&["行程附件 · 归档凭证 05.pdf"]);
        let item = Attachment::read("拖入行程附件", &form).unwrap();
        assert!(item.matches(&page(&["行程附件", "归档凭证 05.pdf"])));
        for receipt in [
            vec!["归档凭证 05.pdf"],
            vec!["行程附件", "归档凭证 5.pdf", "归档凭证 05.pdf"],
            vec!["行程附件：归档凭证 05.pdf", "行程附件：草稿.pdf"],
        ] {
            assert!(!item.matches(&page(&receipt)));
        }
        assert!(!pair_visible(
            &["姓名", "四号", "地址", "三号"],
            "地址",
            "四号"
        ));
    }
    #[test]
    fn terminal_comparison_is_exact() {
        assert!(compare_last(
            "把资料原样复制，然后点「核对资料」。",
            "核对资料"
        ));
        for goal in [
            "先不要点核对资料",
            "点击核对资料，再修改",
            "如果一致就点核对资料",
            "点击验证并发送",
        ] {
            assert!(!compare_last(goal, "核对资料"));
        }
        assert!(!compare_last("复制，点击验证并发送", "验证并发送"));
        for status in ["与原件一致", "与原文完全一致。", "验证通过", "Exact match"]
        {
            assert!(passed(status))
        }
        for status in [
            "不一致",
            "与原件不一致",
            "校验未通过",
            "已检查",
            "一致但仍有错误",
            "unverified",
            "请再试一次",
        ] {
            assert!(!passed(status))
        }
    }
}
