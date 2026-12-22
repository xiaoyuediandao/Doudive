//! Detect a return to the same page and action through intermediate
//! screens. Only a negative guard: this can withhold a press, never issue
//! one. Keep no page contents, URLs or identifying values between steps.
use super::AgentAction;
use doudive_macos_sys::AxSnapshot;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default)]
pub(super) struct Visits(Vec<u64>);

#[derive(Clone, Copy)]
pub(super) struct Mark(u64, bool);

/// The actor's explanation can change even when the physical input does
/// not. Compare key tokens, without merging Ctrl with Cmd (terminal apps).
pub(super) fn same_input(previous: &AgentAction, next: &AgentAction) -> bool {
    match (previous, next) {
        (AgentAction::Hotkey { keys: a, .. }, AgentAction::Hotkey { keys: b, .. }) => a
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .eq(b.split_whitespace().map(str::to_ascii_lowercase)),
        (AgentAction::KeySequence { keys: a, .. }, AgentAction::KeySequence { keys: b, .. }) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
        }
        _ => previous == next,
    }
}

// A requested repetition is different from an unsolicited retry. Other
// safety checks (confirmation, stale document, duplicate input) remain.
pub(super) fn intentional(goal: &str) -> bool {
    let lower = goal.to_lowercase();
    [
        "连续",
        "连点",
        "重复点",
        "双击",
        "两次",
        "多次",
        "依次点",
        "twice",
        "double click",
        " times",
        "repeatedly",
    ]
    .iter()
    .any(|v| lower.contains(v))
        || lower
            .split('次')
            .take(lower.matches('次').count())
            .any(|v| v.ends_with(|c: char| c.is_ascii_digit() || "二三四五六七八九十".contains(c)))
}

impl Visits {
    pub fn mark(action: &AgentAction, s: &AxSnapshot) -> Option<Mark> {
        // A native view can loop just like a page. Use real controls, not
        // the varying coordinates or labels proposed by the actor. A bare
        // canvas, a menu layer or a partial tree cannot prove equivalence.
        let web = s.web.as_ref();
        if s.incomplete
            || s.app_pid <= 0
            || web.is_none()
                && (s.document.is_some()
                    || s.elements
                        .iter()
                        .any(|e| matches!(e.role.as_str(), "AXMenuItem" | "AXOption")))
        {
            return None;
        }
        let inside = |a: i32, b: i32| web.is_none_or(|w| w.contains(a as f64, b as f64));
        let eligible = |e: &&doudive_macos_sys::ReadableElement| {
            !e.occluded && !e.title.is_empty() && inside(e.cx, e.cy)
        };
        // A control and its child label frequently both cover the
        // pointer. Prefer the unique actionable parent over static text.
        let actionable = |e: &&doudive_macos_sys::ReadableElement| {
            e.enabled
                && matches!(
                    e.role.as_str(),
                    "AXButton" | "AXLink" | "AXTab" | "AXCheckBox" | "AXRadioButton" | "AXSwitch"
                )
        };
        let button = match action {
            AgentAction::Click { x, y, target } | AgentAction::DoubleClick { x, y, target }
                if web.is_none_or(|w| w.contains(*x, *y)) =>
            {
                let hits = || {
                    s.elements
                        .iter()
                        .filter(eligible)
                        .filter(|e| e.covers(*x, *y))
                };
                let mut controls = hits().filter(actionable);
                if let Some(hit) = controls.next() {
                    if controls.next().is_some() {
                        return None;
                    }
                    hit
                } else {
                    // Native list items may be unpressable labels. Only
                    // compare a unique hit, never identify one by a name
                    // elsewhere on screen or by the actor's coordinates alone.
                    let mut labels = hits().filter(|e| {
                        e.role == "AXStaticText"
                            && e.title.chars().count() <= 48
                            && (web.is_some() || !e.enabled || e.checked.is_some())
                            && (web.is_none() && e.checked.is_some()
                                || !target.trim().is_empty()
                                    && (e.title.contains(target) || target.contains(&e.title)))
                    });
                    let hit = labels.next()?;
                    if labels.next().is_some() {
                        return None;
                    }
                    hit
                }
            }
            AgentAction::AxPress { element_id, .. } => s
                .elements
                .iter()
                .filter(eligible)
                .filter(actionable)
                .find(|e| e.id == *element_id)?,
            _ => return None,
        };
        // Keep reading order and field values. Ignore regenerated ids,
        // indicator offsets, focus and minor layout shifts. A changed
        // association between table rows must still count as progress.
        let mut items: Vec<_> = s
            .elements
            .iter()
            .filter(|v| !v.occluded && inside(v.cx, v.cy))
            .collect();
        if items.len() < 2 {
            return None;
        }
        items.sort_by_key(|v| (v.y1, v.x1, &v.role, &v.title));
        let position = items.iter().position(|v| std::ptr::eq(*v, button))?;
        let mut h = DefaultHasher::new();
        (
            s.app_pid,
            web.map(|w| (w.in_dialog, &w.origin, &w.title)),
            matches!(action, AgentAction::DoubleClick { .. }),
            position,
        )
            .hash(&mut h);
        for v in items {
            (&v.role, &v.title, &v.value, v.enabled, v.checked).hash(&mut h);
        }
        Some(Mark(h.finish(), button.role == "AXStaticText"))
    }

    // A cursor wobble, different click label or switch from pointer to
    // accessibility press is not evidence of progress. Compare against
    // the actual controls on the observed page, not model arguments.
    pub fn ineffective(&self, mark: Mark, stalled: bool) -> bool {
        let same = self.0.iter().rev().take_while(|&&h| h == mark.0).count();
        same >= 2 || same == 1 && (stalled || mark.1)
    }

    pub fn repeating(&self, mark: Mark) -> bool {
        let n = self.0.len();
        (2..=n / 2).any(|period| {
            let (previous, last) = self.0[n - period * 2..].split_at(period);
            previous[0] == mark.0 && previous == last && last.iter().any(|&id| id != mark.0)
        })
    }

    pub fn applied(&mut self, mark: Mark) {
        if self.0.len() >= 32 {
            self.0.remove(0);
        }
        self.0.push(mark.0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::forms::tests::{control, view};
    use super::*;
    #[test]
    fn rewording_a_shortcut_does_not_create_a_new_action() {
        let key = |k: &str, why: &str| AgentAction::Hotkey {
            keys: k.into(),
            description: why.into(),
        };
        let first = key("Cmd F", "search");
        assert!(same_input(&first, &key(" cmd   f ", "重新定位")));
        assert!(!same_input(&first, &key("ctrl f", "search")));
        assert!(!same_input(&first, &key("cmd shift f", "search")));
    }
    #[test]
    fn native_retries_compare_real_controls_but_allow_progress() {
        let mut history = Visits::default();
        let mut s = view(vec![
            control("AXRadioButton", "概览", 210, 105),
            control("AXStaticText", "蓝色", 310, 205),
            control("AXTextField", "备注", 310, 315),
        ]);
        s.web = None;
        s.document = None;
        let click = |x, label: &str| AgentAction::Click {
            x,
            y: 105.,
            target: label.into(),
        };
        let first = Visits::mark(&click(211., "概览"), &s).unwrap();
        history.applied(first);
        s.elements[0].id = "e865".into();
        let again = Visits::mark(&click(208., "换个名字"), &s).unwrap();
        assert!(history.ineffective(again, true));
        assert!(!history.ineffective(again, false));
        history.applied(again);
        assert!(history.ineffective(again, false));
        for i in 0..3 {
            let mut changed = s.clone();
            match i {
                0 => changed.elements[0].checked = Some(true),
                1 => changed.elements[1].title = "绿色".into(),
                _ => changed.elements[2].value = "局部变化".into(),
            }
            assert!(
                !history.ineffective(Visits::mark(&click(209., "概览"), &changed).unwrap(), true)
            );
        }
        assert!(Visits::mark(&click(510., "背景"), &s).is_none());
        s.incomplete = true;
        assert!(Visits::mark(&click(209., "概览"), &s).is_none());
    }
    #[test]
    fn native_row_equivalence_uses_the_live_selection_and_body() {
        let mut s = view(vec![
            control("AXStaticText", "Orchid", 210, 155),
            control("AXStaticText", "Origami", 210, 185),
            control("AXStaticText", "Pending", 510, 155),
        ]);
        s.web = None;
        s.document = None;
        s.elements[0].enabled = false;
        let mut h = Visits::default();
        let click = |x, word: &str| AgentAction::Click {
            x,
            y: 155.,
            target: word.to_owned(),
        };
        assert!(Visits::mark(&click(210., "Other"), &s).is_none());
        h.applied(Visits::mark(&click(209., "Orchid"), &s).unwrap());
        s.elements[0].id = "e9".into();
        let mark = |s: &AxSnapshot| Visits::mark(&click(212., "Orchid row"), s).unwrap();
        assert!(h.ineffective(mark(&s), false));
        let open = AgentAction::DoubleClick {
            x: 210.,
            y: 155.,
            target: "Orchid".into(),
        };
        assert!(!h.ineffective(Visits::mark(&open, &s).unwrap(), true));
        s.elements[0].checked = Some(true);
        assert!(!h.ineffective(mark(&s), true));
        h.applied(mark(&s));
        assert!(h.ineffective(Visits::mark(&click(208., "e9"), &s).unwrap(), false));
        s.elements[2].title = "Arrived".into();
        assert!(!h.ineffective(mark(&s), true));
        s.elements.push(s.elements[0].clone());
        assert!(Visits::mark(&click(210., "Orchid"), &s).is_none());
    }
    #[test]
    fn static_label_and_equivalent_presses_do_not_make_progress() {
        let mut history = Visits::default();
        let mut s = view(vec![
            control("AXButton", "查看", 500, 300),
            control("AXStaticText", "项目目录", 250, 300),
            control("AXStaticText", "本月", 400, 360),
            control("AXTextField", "标题", 450, 415),
        ]);
        let point = |x, target: &str| AgentAction::Click {
            x,
            y: 300.,
            target: target.to_string(),
        };
        history.applied(Visits::mark(&point(249., "目录"), &s).unwrap());
        assert!(history.ineffective(Visits::mark(&point(254., "项目目录"), &s).unwrap(), false));
        history.applied(Visits::mark(&point(504., "查看"), &s).unwrap());
        let ax = AgentAction::AxPress {
            element_id: s.elements[0].id.clone(),
            fallback_x: None,
            fallback_y: None,
            target: "查看".into(),
        };
        assert!(history.ineffective(Visits::mark(&ax, &s).unwrap(), true));
        assert!(!history.ineffective(Visits::mark(&ax, &s).unwrap(), false));
        s.elements[2].title = "下月".into();
        assert!(!history.ineffective(Visits::mark(&ax, &s).unwrap(), true));
        assert!(intentional("点三次加号"));
        assert!(intentional("press 4 times"));
        assert!(!intentional("打开一次"));
    }
    #[test]
    fn detect_a_cycle_but_do_not_limit_new_content() {
        let mut history = Visits::default();
        let a = AgentAction::Click {
            x: 500.,
            y: 300.,
            target: "详情".into(),
        };
        for name in ["甲", "乙", "丙", "甲", "乙", "丙", "丁"] {
            let mut screen = view(vec![
                control("AXButton", "详情", 500, 300),
                control("AXStaticText", name, 200, 300),
                control("AXStaticText", "档案", 120, 220),
                control("AXTextField", "查询", 350, 110),
            ]);
            screen.elements[0].id = format!("e{}", history.0.len());
            let mark = Visits::mark(&a, &screen).unwrap();
            assert!(!history.repeating(mark));
            if name == "丁" {
                screen.elements[1].title = "甲".into();
                assert!(history.repeating(Visits::mark(&a, &screen).unwrap()));
                screen.elements[3].value = "修改".into();
                assert!(!history.repeating(Visits::mark(&a, &screen).unwrap()));
                screen.incomplete = true;
                assert!(Visits::mark(&a, &screen).is_none());
            }
            history.applied(mark);
        }
    }

    #[test]
    fn toggles_nested_labels_and_reflow_cannot_hide_a_cycle() {
        let mut history = Visits::default();
        for i in 0..5 {
            let x = 200 + i * 3;
            let mut s = view(vec![
                control("AXCheckBox", "列表", x, 400),
                control("AXStaticText", "列表", x, 400),
                control("AXTab", "预览", x, 510),
                control("AXTextField", "备注", 600, 450),
            ]);
            s.elements[0].checked = Some(i % 2 == 1);
            let press = AgentAction::Click {
                x: x as f64,
                y: if i % 2 == 0 { 400. } else { 510. },
                target: "列表".to_owned(),
            };
            let mark = Visits::mark(&press, &s).unwrap();
            assert_eq!(history.repeating(mark), i == 4);
            s.elements[3].value = "新增内容".into();
            assert!(!history.repeating(Visits::mark(&press, &s).unwrap()));
            history.applied(mark);
        }
    }
}
