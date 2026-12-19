//! A caller who requests a read-only end state should get that state.
//! Reconcile a sequence of successful choices with a live, complete
//! progress counter and matching summary on the same document.
use super::*;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Receipt {
    doc: Option<Arc<Document>>,
    total: usize,
    trail: Vec<String>,
    pending: Option<String>,
    last: Option<layout::Record>,
    verified: usize,
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

fn progress(text: &str) -> Option<(usize, usize)> {
    let text = text.to_ascii_lowercase().replace(" of ", "/");
    let (a, b) = text.split_once('/')?;
    let n = a
        .trim_end()
        .rsplit(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    let total = b
        .trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    ((1..=99).contains(&total) && n <= total && !b.contains('/')).then_some((n, total))
}

pub(super) fn count(s: &AxSnapshot) -> Option<(usize, usize)> {
    let mut candidates = s
        .elements
        .iter()
        .filter(|e| e.role == "AXStaticText")
        .filter_map(|e| progress(&e.title));
    let found = candidates.next()?;
    candidates.next().is_none().then_some(found)
}

fn review_name(title: &str) -> Option<String> {
    let name = title.trim().to_lowercase();
    let noun = [
        "open ", "view ", "show ", "打开", "查看", "显示", "进入", "点开",
    ]
    .iter()
    .find_map(|s| name.strip_prefix(s))
    .unwrap_or(&name)
    .trim();
    if noun.chars().count() > 42 || !mentions(noun, &["预览", "preview", "review"]) {
        return None;
    }
    Some(compact(noun))
}

pub(super) fn asked_to_stop(goal: &str) -> bool {
    let text = goal.to_ascii_lowercase();
    mentions(
        &text,
        &[
            "停在",
            "停到",
            "留在",
            "保留预览",
            "保持预览",
            "停留",
            "不用提交",
            "只预览",
            "stop at",
            "stop there",
            "leave it",
            "leave the",
            "leave this",
            "leave open",
        ],
    ) && mentions(&text, &["预览", "preview", "review"])
}

fn ordered(trail: &[String], lines: &[String]) -> bool {
    let mut lines = lines.iter();
    !trail.is_empty()
        && trail.iter().all(|title| {
            lines.any(|row| {
                let t = compact(title);
                !t.is_empty()
                    && (compact(row) == t
                        || row
                            .rsplit_once(['─', '—', ':', '：', '|', '｜'])
                            .is_some_and(|(_, v)| compact(v) == t))
            })
        })
}

#[derive(PartialEq, Eq)]
pub(crate) enum State {
    Unrelated,
    ReadOnly,
    Verified,
}

pub(crate) struct Progress {
    doc: Arc<Document>,
    expected: usize,
    total: usize,
}
impl Progress {
    pub(crate) fn waiting(&self, s: &AxSnapshot) -> bool {
        s.document.as_ref().is_some_and(|d| d.same_page(&self.doc))
            && s.web.as_ref().is_some_and(|w| !w.in_dialog)
            && count(s).is_some_and(|(n, total)| total == self.total && n < self.expected)
            && layout::Record::read(s).is_some()
    }
}
impl Receipt {
    pub(crate) fn progress(&self) -> Option<Progress> {
        self.last.as_ref()?;
        Some(Progress {
            doc: self.doc.clone()?,
            expected: self.trail.len(),
            total: self.total,
        })
    }
    pub(super) fn untouched(&self) -> bool {
        self.pending.is_none() && self.trail.is_empty() && self.doc.is_none()
    }
    pub(super) fn follows(&self, s: &AxSnapshot, row: &layout::Record) -> bool {
        self.pending.is_none()
            && (2..=20).contains(&self.total)
            && self.trail.len() < self.total
            && self
                .doc
                .as_ref()
                .is_some_and(|old| s.document.as_ref().is_some_and(|d| old.same_page(d)))
            && count(s) == Some((self.trail.len(), self.total))
            && self
                .last
                .as_ref()
                .is_some_and(|prev| super::sequence::consistent(prev, row))
    }
    pub(crate) fn applied(&mut self, a: &AgentAction, s: &AxSnapshot, advice: &Advice) {
        self.last = None;
        let Some(doc) = s.document.as_ref() else {
            return;
        };
        if self.doc.as_ref().is_some_and(|old| !old.same_page(doc)) {
            *self = Self::default();
        }
        let Some(clicked) = super::super::forms::button_anchor(a, s) else {
            return;
        };
        if let Some(name) = review_name(&clicked.title) {
            self.pending = Some(name);
            self.doc = Some(doc.clone());
            return;
        }
        let Some(record) = layout::Record::read(s) else {
            return;
        };
        if !record.buttons.iter().any(|(_, e)| e.id == clicked.id) {
            return;
        }
        let Some((at, total)) = count(s) else {
            return;
        };
        if self.trail.len() != at || (at > 0 && self.total != total) {
            return;
        }
        self.doc = Some(doc.clone());
        self.total = total;
        self.trail.push(clicked.title.clone());
        if advice
            .choice
            .as_ref()
            .is_some_and(|choice| choice.id == clicked.id)
        {
            self.last = Some(record);
            self.verified += 1;
        }
    }
    pub(super) fn ready(&self, s: &AxSnapshot) -> bool {
        self.pending.is_none()
            && (2..=20).contains(&self.total)
            && self.total == self.trail.len()
            && self.verified == self.total
            && self
                .doc
                .as_ref()
                .is_some_and(|old| s.document.as_ref().is_some_and(|d| old.same_page(d)))
            && count(s) == Some((self.total, self.total))
            && s.web.as_ref().is_some_and(|page| {
                !page.in_dialog
                    && ordered(
                        &self.trail,
                        &s.elements
                            .iter()
                            .filter(|e| {
                                e.role == "AXStaticText" && page.contains(e.cx as f64, e.cy as f64)
                            })
                            .map(|e| e.title.clone())
                            .collect::<Vec<_>>(),
                    )
            })
    }
    pub(crate) fn state(&self, goal: &str, s: &AxSnapshot) -> State {
        let Some(name) = &self.pending else {
            return State::Unrelated;
        };
        if !asked_to_stop(goal)
            || !s.web.as_ref().is_some_and(|w| !w.in_dialog)
            || !self
                .doc
                .as_ref()
                .is_some_and(|d| s.document.as_ref().is_some_and(|other| d.same_page(other)))
            || s.elements
                .iter()
                .any(|e| e.role == "AXButton" && review_name(&e.title).as_ref() == Some(name))
        {
            return State::Unrelated;
        }
        let lines = s
            .elements
            .iter()
            .filter(|e| e.role == "AXStaticText")
            .map(|e| e.title.clone())
            .collect::<Vec<_>>();
        if !lines.iter().any(|s| compact(s) == *name) {
            return State::Unrelated;
        }
        if self.total == self.trail.len()
            && self.verified == self.total
            && self.total > 0
            && count(s) == Some((self.total, self.total))
            && ordered(&self.trail, &lines)
            && !lines.iter().any(|s| {
                mentions(
                    &s.to_lowercase(),
                    &[
                        "失败",
                        "错误",
                        "不满足",
                        "无效",
                        "重试",
                        "failed",
                        "error",
                        "invalid",
                        "recheck",
                    ],
                )
            })
        {
            State::Verified
        } else {
            State::ReadOnly
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_every_event_in_order_and_do_not_count_twice() {
        let sequence = vec!["Blue".into(), "海风 · 北".into(), "Blue".into()];
        let mut lines = vec![
            "Title".into(),
            "row 1 ─ Blue".into(),
            "第 2 行".into(),
            "海风 · 北".into(),
        ];
        assert!(!ordered(&sequence, &lines));
        lines.push("row 3: Blue".into());
        assert!(ordered(&sequence, &lines));
        lines.swap(1, 3);
        assert!(!ordered(&sequence, &lines));
    }
    #[test]
    fn require_explicit_stop_and_concrete_progress() {
        assert!(asked_to_stop("生成方案，停在预览"));
        assert!(!asked_to_stop("预览后继续下一步"));
        assert_eq!(progress("11 of 12 ready"), Some((11, 12)));
        assert_eq!(progress("已选 12 / 12"), Some((12, 12)));
        assert_eq!(progress("2 / 0"), None);
        assert_eq!(progress("2026/02/18"), None);
        assert_eq!(review_name("Open page"), None);
        assert_eq!(review_name("打开文件预览"), Some("文件预览".into()));
    }
}
