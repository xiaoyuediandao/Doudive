//! Bind table cells to one unambiguous visible choice. No inference from
//! arbitrary numbers, selected totals, offscreen controls or input values.
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Eq, PartialEq, Serialize)]
pub(super) struct Data {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub notes: Vec<String>,
}

pub(super) struct Table<'a> {
    pub data: Data,
    pub choices: Vec<&'a ReadableElement>,
}

fn short(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 180
        && !s.contains(['…', '\n', '\r', '@'])
        && !s.contains("://")
}
fn aggregate(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    [
        "已选择",
        "已选",
        "当前合计",
        "本次合计",
        "小计",
        "selected ",
        "subtotal ",
        "your selection",
    ]
    .iter()
    .any(|s| lower.starts_with(s))
}

impl<'a> Table<'a> {
    pub fn read(screen: &'a AxSnapshot) -> Option<Self> {
        let visible = |e: &&ReadableElement| {
            screen
                .web
                .as_ref()
                .is_none_or(|w| w.contains(e.cx as f64, e.cy as f64))
        };
        let mut choices = screen
            .elements
            .iter()
            .filter(visible)
            .filter(|e| e.role == "AXCheckBox")
            .collect::<Vec<_>>();
        if !(2..=18).contains(&choices.len()) {
            return None;
        }
        choices.sort_by_key(|e| e.cy);
        let mut names = HashSet::new();
        let mut marks = HashSet::new();
        for c in &choices {
            if !c.enabled
                || c.checked.is_none()
                || !short(&c.title)
                || c.value == "[secure]"
                || !marks.insert(c.id.as_str())
                || !names.insert(c.title.trim())
                || (c.cx - choices[0].cx).abs() > 10
            {
                return None;
            }
        }
        let min_gap = choices.windows(2).map(|a| a[1].cy - a[0].cy).min()?;
        if min_gap < 12 {
            return None;
        }
        let tolerance = (min_gap / 4).clamp(3, 9);
        let mut texts = screen
            .elements
            .iter()
            .filter(visible)
            .filter(|e| e.role == "AXStaticText" && short(&e.title))
            .collect::<Vec<_>>();
        texts.sort_by_key(|e| e.cx);
        let first = choices[0];
        // Headers must form a band of at least two items just above
        // the selectable rows. An isolated subtitle isn't a column.
        let mut bands: Vec<_> = texts
            .iter()
            .filter(|e| e.cy < first.cy - tolerance && first.cy - e.cy <= min_gap * 3)
            .map(|e| e.cy)
            .collect();
        bands.sort_unstable();
        bands.dedup();
        for y in bands.into_iter().rev() {
            let mut band = Vec::new();
            for e in &texts {
                if (e.cy - y).abs() > tolerance.min(5) {
                    continue;
                }
                let distance = band
                    .last()
                    .map(|p: &&ReadableElement| e.cx - p.cx)
                    .unwrap_or(0);
                if distance > 190 && band.len() >= 2 {
                    break;
                }
                if e.cx + 30 >= first.cx {
                    band.push(*e);
                }
            }
            if !(2..=12).contains(&band.len()) || (band[0].cx - first.cx).abs() > 130 {
                continue;
            }
            let Some(data) = Self::cells(&band, &choices, &texts, tolerance) else {
                continue;
            };
            return Some(Self { data, choices });
        }
        None
    }
    fn cells(
        headers: &[&ReadableElement],
        choices: &[&ReadableElement],
        texts: &[&ReadableElement],
        tolerance: i32,
    ) -> Option<Data> {
        let columns = headers
            .iter()
            .map(|e| e.title.trim().to_string())
            .collect::<Vec<_>>();
        if columns.iter().collect::<HashSet<_>>().len() != columns.len() {
            return None;
        }
        let mut used = headers
            .iter()
            .map(|e| e.id.as_str())
            .collect::<HashSet<_>>();
        let mut rows = Vec::new();
        for c in choices {
            let line = texts
                .iter()
                .filter(|e| (e.cy - c.cy).abs() <= tolerance)
                .collect::<Vec<_>>();
            let mut fields = vec![c.title.trim().to_string()];
            let mut previous = c.cx;
            for (i, h) in headers.iter().enumerate().skip(1) {
                let limit = headers
                    .get(i + 1)
                    .map(|e| e.cx - h.cx)
                    .unwrap_or(120)
                    .min(h.cx - headers[i - 1].cx);
                let span = (limit / 2).clamp(7, 56);
                let mut options = line.iter().filter(|e| {
                    e.cx > previous
                        && e.title != c.title
                        && ((e.cx - h.cx).abs() < span
                            || (e.x1 - h.x1).abs() <= 6
                            || (e.x2 - h.x2).abs() <= 6)
                });
                let el = options.next()?;
                if options.next().is_some() || !used.insert(el.id.as_str()) {
                    return None;
                }
                fields.push(el.title.trim().to_string());
                previous = el.cx;
            }
            rows.push(fields);
        }
        let mut notes = Vec::new();
        let mut side: Vec<_> = texts
            .iter()
            .filter(|e| {
                !used.contains(e.id.as_str()) && !choices.iter().any(|c| c.title == e.title)
            })
            .collect();
        side.sort_by_key(|e| (e.cy, e.cx));
        for e in side {
            let t = e.title.trim();
            if !aggregate(t) && !notes.iter().any(|v| v == t) {
                notes.push(t.to_owned());
            }
            if notes.len() > 56 {
                return None;
            }
        }
        Some(Data {
            columns,
            rows,
            notes,
        })
    }
}
