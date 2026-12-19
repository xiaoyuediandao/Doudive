//! Allocate extra model effort to an ambiguous selection. No goal
//! vocabulary, predicted action, element id or coordinates enter history.
use super::{view, AxSnapshot, DefaultHasher, Hash, Hasher, ReadableElement};

#[derive(Default)]
pub struct Budget {
    seen: Vec<u64>,
}

fn normalized(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn comparable(a: &ReadableElement, b: &ReadableElement, row: bool) -> bool {
    let height = |e: &ReadableElement| e.y2.saturating_sub(e.y1);
    let width = |e: &ReadableElement| e.x2.saturating_sub(e.x1);
    let h = height(a).min(height(b));
    let w = width(a).min(width(b));
    a.role == b.role
        && h > 0
        && w > 0
        && height(a).abs_diff(height(b)) <= (h / 4).max(2) as u32
        && width(a).abs_diff(width(b)) <= (w / 2).max(3) as u32
        && if row {
            a.cy.abs_diff(b.cy) <= (h / 4).max(2) as u32
        } else {
            a.cx.abs_diff(b.cx) <= (w / 5).max(2) as u32
        }
}

impl Budget {
    pub fn request(&mut self, snapshot: Option<&AxSnapshot>, goal: &str) -> bool {
        let Some(s) = snapshot.filter(|s| view::eligible(s)) else {
            return false;
        };
        if self.seen.len() >= 2 || goal.trim().is_empty() {
            return false;
        }
        let mut candidates = Vec::new();
        let goal = normalized(goal);
        for e in s.elements.iter().filter(|e| view::inside(s, e)) {
            match e.role.as_str() {
                "AXTextField" | "AXTextArea" | "AXSearchField" => {
                    let title = normalized(&e.title);
                    if e.focused || (!title.is_empty() && goal.contains(&title)) {
                        return false;
                    }
                    continue;
                }
                "AXButton" | "AXTab" | "AXRadioButton" | "AXSwitch" | "AXCheckBox" => {}
                _ => continue,
            }
            // AXValue may describe a mutable state. Only use the accessible name.
            if e.title.is_empty() || e.title.len() > 384 {
                continue;
            }
            let title = normalized(&e.title);
            if title.is_empty() {
                continue;
            }
            if candidates.len() == 48 || goal.contains(&title) {
                return false;
            }
            candidates.push((e, title));
        }
        if candidates.len() < 3 {
            return false;
        }
        // Choose one stable, dominant comparison set. A redraw or movement
        // of the same group does not buy another round of reasoning.
        let mut best = (0, 0);
        for (anchor, _) in &candidates {
            for row in [true, false] {
                let mut names: Vec<_> = candidates
                    .iter()
                    .filter(|(other, _)| comparable(anchor, other, row))
                    .map(|(_, title)| title.as_str())
                    .collect();
                names.sort_unstable();
                names.dedup();
                if !(3..=24).contains(&names.len()) {
                    continue;
                }
                let mut hash = DefaultHasher::new();
                (s.app_pid, &anchor.role, &names).hash(&mut hash);
                best = best.max((names.len(), hash.finish()));
            }
        }
        if best.0 == 0 || self.seen.contains(&best.1) {
            return false;
        }
        self.seen.push(best.1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::forms::tests::{control, view};

    fn group() -> AxSnapshot {
        let mut s = view(vec![
            control("AXButton", "North Gate", 200, 280),
            control("AXButton", "亭桥", 500, 280),
            control("AXButton", "Luçon", 800, 279),
        ]);
        s.web = None;
        s
    }

    #[test]
    fn effort_follows_comparisons_without_overriding_named_or_focused_work() {
        let mut budget = Budget::default();
        let mut s = group();
        assert!(!budget.request(Some(&s), "请点 NORTHgate"));
        assert!(!budget.request(Some(&s), "亭 桥"));
        s.elements.push(control("AXTextField", "专栏", 300, 400));
        assert!(!budget.request(Some(&s), "写到专栏"));
        s.elements[3].focused = true;
        assert!(!budget.request(Some(&s), "read"));
        s.elements[3].focused = false;
        assert!(budget.request(Some(&s), "use the closer one"));
    }

    #[test]
    fn selection_history_ignores_order_position_identifiers_and_values_and_is_bounded() {
        let mut budget = Budget::default();
        let mut s = group();
        assert!(budget.request(Some(&s), "pick"));
        s.elements.reverse();
        for (n, e) in s.elements.iter_mut().enumerate() {
            *e = control("AXButton", &e.title, 640, 100 + n as i32 * 60);
            e.value = "Changed".into();
        }
        assert!(!budget.request(Some(&s), "pick"));
        s.elements[0].title = "Alba".into();
        assert!(budget.request(Some(&s), "pick"));
        s.elements[0].title = "Nuevo".into();
        assert!(!budget.request(Some(&s), "pick"));
    }

    #[test]
    fn require_distinct_aligned_peers_in_a_complete_snapshot() {
        for change in 0..8 {
            let mut s = group();
            match change {
                0 => s.elements[2].enabled = false,
                1 => s.elements[0].occluded = true,
                2 => s.elements[2].value = "[secure]".into(),
                3 => s.elements[2].title = "亭桥".into(),
                4 => s.incomplete = true,
                5 => s.elements[1].role = "AXTab".into(),
                6 => s.elements[0] = control("AXButton", "Else", 110, 400),
                _ => s.elements.push(control("AXMenuItem", "Item", 270, 204)),
            }
            assert!(!Budget::default().request(Some(&s), "select"));
        }
    }
}
