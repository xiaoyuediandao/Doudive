//! Recover a labelled record and the possible values of each decision
//! dimension from visible, mutually exclusive buttons. No hidden DOM access.
use super::*;
use doudive_macos_sys::ReadableElement;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Eq, PartialEq, serde::Serialize)]
pub(super) struct Shape {
    pub fields: Vec<String>,
    pub outcomes: Vec<Vec<String>>,
    pub notices: Vec<String>,
}
pub(super) struct Record {
    pub shape: Shape,
    pub values: BTreeMap<String, String>,
    pub buttons: Vec<(Vec<String>, ReadableElement)>,
    // Static text, disabled controls, and even labels outside the field
    // grid can change what the user wants. Never forward this fingerprint.
    pub context: Context,
}
#[derive(Clone, Eq, PartialEq)]
pub(super) struct Context {
    title: String,
    lines: Vec<(String, bool, String, String)>,
}

fn label(text: &str, count: Option<(usize, usize)>, values: &BTreeMap<String, String>) -> String {
    if let Some((key, val)) = text.split_once([':', '：']) {
        if values.get(key.trim()).is_some_and(|v| v == val.trim()) {
            return format!("field:{}", key.trim());
        }
    }
    if values.values().any(|v| v == text) {
        return "value".to_string();
    }
    if let Some((n, total)) = count {
        // Remove only the verified counter itself. Prefixes, special
        // conditions, and any text after it must still match exactly.
        let lower = text.to_ascii_lowercase().replace(" of ", "/");
        if let Some((a, b)) = lower.split_once('/') {
            if let (Some(start), Some(end)) = (
                a.trim_end().strip_suffix(&n.to_string()),
                b.trim_start().strip_prefix(&total.to_string()),
            ) {
                if !start.ends_with(|c: char| c.is_ascii_digit())
                    && !end.starts_with(|c: char| c.is_ascii_digit())
                {
                    return format!("progress:{start}/{total}{end}");
                }
            }
        }
        if let Some((name, num)) = text.rsplit_once(char::is_whitespace) {
            if num == (n + 1).to_string()
                && name.chars().count() <= 16
                && name.chars().all(char::is_alphabetic)
            {
                return format!("ordinal:{name}");
            }
        }
    }
    format!("literal:{text}")
}

fn clean(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 320
        && !text.contains(['@', '…', '\n', '\r'])
        && !text.contains("://")
}

fn band<'a>(labels: &[&'a ReadableElement], y: i32) -> Vec<&'a ReadableElement> {
    let mut row = labels
        .iter()
        .copied()
        .filter(|l| (l.cy - y).abs() <= 4)
        .collect::<Vec<_>>();
    row.sort_by_key(|v| v.cx);
    row
}

fn fields(labels: &[&ReadableElement]) -> Option<BTreeMap<String, String>> {
    let mut lines = labels.to_vec();
    lines.sort_by_key(|t| t.cy);
    let mut direct = BTreeMap::new();
    for label in &lines {
        let Some((k, v)) = label.title.split_once([':', '：']) else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty()
            || k.chars().count() > 16
            || v.is_empty()
            || v.chars().count() > 36
            || v.contains([':', '：'])
        {
            continue;
        }
        if direct.insert(k.to_owned(), v.to_owned()).is_some() {
            return None;
        }
    }
    if (2..=16).contains(&direct.len()) {
        return Some(direct);
    }
    let mut seen = BTreeSet::new();
    let mut pairs = BTreeMap::new();
    for l in &lines {
        if !seen.insert(l.cy) {
            continue;
        }
        let headers = band(&lines, l.cy);
        if !(2..=10).contains(&headers.len()) {
            continue;
        }
        let Some(next) = lines.iter().find(|x| (10..=48).contains(&(x.cy - l.cy))) else {
            continue;
        };
        let values = band(&lines, next.cy);
        if values.len() != headers.len()
            || !headers.iter().zip(&values).all(|(a, b)| {
                ((a.cx - b.cx).abs() <= 12 || (a.x1 - b.x1).abs() <= 8 || (a.x2 - b.x2).abs() <= 8)
                    && a.title.chars().count() <= 24
            })
        {
            continue;
        }
        if headers
            .iter()
            .any(|h| pairs.values().any(|v| v == &h.title))
        {
            continue;
        }
        for (h, v) in headers.iter().zip(values) {
            if pairs.insert(h.title.clone(), v.title.clone()).is_some() {
                return None;
            }
        }
    }
    if pairs.is_empty() {
        pairs = direct;
    }
    (1..=16).contains(&pairs.len()).then_some(pairs)
}

impl Record {
    pub fn read(s: &AxSnapshot) -> Option<Self> {
        let page = s.web.as_ref().filter(|w| !w.in_dialog)?;
        let visible = s
            .elements
            .iter()
            .filter(|e| page.contains(e.cx as f64, e.cy as f64));
        if visible.clone().any(|e| {
            e.value == "[secure]"
                || matches!(e.role.as_str(), "AXTextField" | "AXTextArea" | "AXCheckBox")
        }) {
            return None;
        }
        let buttons = visible
            .clone()
            .filter(|e| e.enabled && e.role == "AXButton" && clean(&e.title) && !named(&e.title))
            .collect::<Vec<_>>();
        let first = *buttons.first()?;
        let close = |a: &ReadableElement, b: &ReadableElement| {
            ((a.y2 - a.y1) - (b.y2 - b.y1)).abs() <= 6
                && ((a.x2 - a.x1) - (b.x2 - b.x1)).abs() <= 10
        };
        if !(2..=24).contains(&buttons.len()) || buttons.iter().any(|v| !close(first, v)) {
            return None;
        }
        let top = buttons.iter().map(|e| e.y1).min()?;
        let left = buttons.iter().map(|e| e.x1).min()?;
        let right = buttons.iter().map(|e| e.x2).max()?;
        let labels = visible
            .clone()
            .filter(|e| {
                (e.cy < top || e.x2 < left || e.x1 > right)
                    && e.role == "AXStaticText"
                    && clean(&e.title)
            })
            .collect::<Vec<_>>();
        let values = fields(&labels)?;
        let mut combos = BTreeSet::new();
        let mut options = Vec::with_capacity(buttons.len());
        let mut groups: Vec<BTreeSet<String>> = Vec::new();
        for b in buttons {
            let names = b
                .title
                .split(['·', '|', '｜', '/', '•', '—'])
                .map(|v| v.trim().to_owned())
                .collect::<Vec<_>>();
            if !(1..=4).contains(&names.len()) || !combos.insert(names.clone()) {
                return None;
            }
            if groups.is_empty() {
                groups.resize(names.len(), BTreeSet::new());
            }
            if names.len() != groups.len() {
                return None;
            }
            for (g, n) in groups.iter_mut().zip(&names) {
                if !clean(n) || n.chars().count() > 25 {
                    return None;
                }
                g.insert(n.clone());
            }
            options.push((names, b.clone()));
        }
        if groups.iter().any(|g| g.len() < 2) {
            return None;
        }
        let notices = labels
            .iter()
            .filter(|l| {
                let t = l.title.to_ascii_lowercase();
                !values.contains_key(&l.title)
                    && !values.values().any(|v| v == &l.title)
                    && (mentions(
                        &t,
                        &[
                            "变更",
                            "临时",
                            "更改",
                            "改为",
                            "调整",
                            "通知",
                            "本次",
                            "注意",
                            "变动",
                            "例外",
                            "特别",
                            "update",
                            "change",
                            "override",
                            "exception",
                            "notice",
                        ],
                    ) || groups
                        .iter()
                        .flatten()
                        .any(|n| t.contains(&n.to_ascii_lowercase())))
            })
            .map(|l| l.title.clone())
            .collect();
        let shape = Shape {
            fields: values.keys().cloned().collect(),
            outcomes: groups
                .into_iter()
                .map(|s| s.into_iter().collect())
                .collect(),
            notices,
        };
        let at = super::receipt::count(s);
        // Notices are already part of Shape. Keep them separate so a
        // newly posted notice invalidates the policy, but other changed
        // text still forces a full reconsideration of the entire page.
        let mut lines = visible
            .filter(|e| e.role != "AXStaticText" || !shape.notices.contains(&e.title))
            .map(|e| {
                let title = if e.role == "AXStaticText" {
                    label(&e.title, at, &values)
                } else {
                    e.title.clone()
                };
                let value = if e.value == e.title {
                    String::new()
                } else {
                    e.value.clone()
                };
                (e.role.clone(), e.enabled, title, value)
            })
            .collect::<Vec<_>>();
        lines.sort_unstable();
        Some(Self {
            context: Context {
                title: page.title.clone(),
                lines,
            },
            shape,
            values,
            buttons: options,
        })
    }
}
