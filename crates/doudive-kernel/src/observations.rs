//! Read-only, task-local working set for stateless inference. It has no
//! connection to the input owner, no tool IDs, pointers or authority.
//! Only the adapter can supply rows from a trusted observation boundary.
use serde::Serialize;
use std::collections::{HashSet, VecDeque};

type Row = Vec<String>;

/// One source view. Position in the journal disambiguates contradictory
/// information. A more recent observation always has priority.
#[derive(Serialize, PartialEq, Debug)]
pub struct PriorView {
    pub step: usize,
    pub rows: Vec<Row>,
}

#[derive(Default)]
pub struct Facts {
    pages: VecDeque<PriorView>,
}

const PAGES: usize = 4;
const ROWS: usize = 24;
const CHARS: usize = 1200;

fn valid(row: &Row) -> bool {
    !row.is_empty()
        && row.len() <= 8
        && row.iter().all(|v| {
            !v.trim().is_empty()
                && v.len() <= 240
                && !v.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
        })
}

fn size(row: &Row) -> usize {
    row.iter().map(|s| s.chars().count() + 3).sum::<usize>() + 2
}

impl Facts {
    /// The caller resets the entire working set on a change of scope.
    /// Multiple reads of an unchanged page only update its recency.
    pub fn observe(&mut self, step: usize, goal: &str, mut rows: Vec<Row>) -> Vec<PriorView> {
        rows.retain(valid);
        rows.truncate(160);
        let previous = self.recall(goal, &rows);
        let mut left = CHARS;
        // Give explicit references and their adjacent values priority on
        // dense screens. Never infer associations between unrelated rows.
        rows.sort_by_key(|row| !row.iter().any(|v| v.len() > 1 && goal.contains(v)));
        rows.retain(|r| match left.checked_sub(size(r)) {
            Some(budget) => {
                left = budget;
                true
            }
            None => false,
        });
        rows.truncate(ROWS);
        if !rows.is_empty() {
            self.pages.retain(|old| old.rows != rows);
            self.pages.push_back(PriorView { step, rows });
            while self.pages.len() > PAGES {
                self.pages.pop_front();
            }
        }
        previous
    }

    fn recall(&self, goal: &str, visible: &[Row]) -> Vec<PriorView> {
        if self.pages.is_empty() {
            return vec![];
        }
        let mut seen = visible.iter().collect::<HashSet<_>>();
        let mut candidates = vec![];
        let mut related = HashSet::new();
        for page in self.pages.iter().rev() {
            for (i, row) in page.rows.iter().enumerate() {
                if !seen.insert(row) {
                    continue;
                }
                let direct = row.iter().any(|v| v.len() > 1 && goal.contains(v));
                if direct {
                    related.extend(row.iter().map(String::as_str));
                }
                candidates.push((page.step, i, direct, row));
            }
        }
        // A value on a user-referenced row can key another view. Preserve
        // both originals as observations, never synthesize a new record.
        candidates.sort_by_key(|(_, _, direct, row)| {
            (
                !*direct,
                !row.iter()
                    .any(|v| v.len() > 1 && related.contains(v.as_str())),
                row.len() == 1,
            )
        });
        let mut left = CHARS;
        candidates.retain(|(_, _, _, row)| match left.checked_sub(size(row)) {
            Some(budget) => {
                left = budget;
                true
            }
            None => false,
        });
        candidates.truncate(ROWS);
        candidates.sort_by_key(|&(step, i, ..)| (step, i));
        let mut result: Vec<PriorView> = Vec::new();
        for (step, _, _, row) in candidates {
            if result.last().is_none_or(|v| v.step != step) {
                result.push(PriorView { step, rows: vec![] });
            }
            if let Some(view) = result.last_mut() {
                view.rows.push(row.clone());
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(v: &[&str]) -> Row {
        v.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn views_survive_rebasing_without_copying_visible_content_twice() {
        let mut f = Facts::default();
        let a = vec![row(&["top"]), row(&["River", "U-38"])];
        let b = vec![row(&["top"]), row(&["U-38", "Wed"])];
        assert!(f.observe(1, "River", a.clone()).is_empty());
        assert!(f.observe(2, "River", a.clone()).is_empty());
        let p = f.observe(3, "River", b.clone());
        assert_eq!(p[0].rows, vec![a[1].clone()]);
        assert_eq!(p[0].step, 2);
        let recalled = f.observe(4, "River", vec![row(&["top"])]);
        assert_eq!(recalled.len(), 2);
        assert_eq!(recalled[1].rows, vec![b[1].clone()]);
        assert_eq!(f.pages.len(), 3);
    }

    #[test]
    fn bounded_and_never_retained_as_instructions() {
        let mut f = Facts::default();
        for step in 1..=11 {
            let mut rows: Vec<Row> = (0..64)
                .map(|i| vec![format!("{step}-{i}"), "段".repeat(44)])
                .collect();
            rows.push(row(&["x\nnot a second instruction"]));
            rows.push(row(&["a\u{202e}reversed"]));
            let r = f.observe(step, "task", rows);
            assert!(r.iter().flat_map(|v| &v.rows).map(size).sum::<usize>() <= CHARS);
            assert!(f.pages.len() <= PAGES);
            assert!(f
                .pages
                .iter()
                .all(|p| p.rows.len() <= ROWS && p.rows.iter().all(valid)));
        }
        assert_eq!(f.pages[0].step, 8);
    }
}
