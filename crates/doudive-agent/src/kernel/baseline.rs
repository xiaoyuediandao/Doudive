//! The current view alone cannot describe a change relative to the
//! initial state. Retain small, visible choice states on this one surface.
//! Never carry an element id, editor content, coordinate or input grant.
use super::*;
use doudive_macos_sys::ax::ControlIdentity;
use std::collections::{HashMap, HashSet};

const LIMIT: usize = 32;

fn choice(e: &ReadableElement) -> Option<&str> {
    if e.title.trim().is_empty() || e.value == "[secure]" {
        return None;
    }
    match e.role.as_str() {
        "AXCheckBox" | "AXSwitch" | "AXRadioButton" => {
            e.checked.map(|v| if v { "on" } else { "off" })
        }
        "AXPopUpButton" | "AXSlider"
            if !e.value.is_empty()
                && e.value.len() <= 128
                && !e.value.chars().any(char::is_control) =>
        {
            Some(&e.value)
        }
        _ => None,
    }
}

// Names are a fast index only. The same OS object must still belong to
// the same window and document, and must still be visible and eligible.
struct First {
    handle: ControlIdentity,
    state: String,
}

#[derive(Default)]
pub(in crate::orchestrator) struct Baseline {
    surface: Option<view::Surface>,
    entries: HashMap<u64, First>,
}

fn unique(s: &AxSnapshot) -> Vec<(u64, &ReadableElement, &str)> {
    let mut used = HashSet::new();
    let mut duplicate = HashSet::new();
    let mut rows = Vec::new();
    for e in &s.elements {
        let Some(value) = choice(e) else {
            continue;
        };
        let key = edit::name(e);
        if !used.insert(key) {
            duplicate.insert(key);
            continue;
        }
        if view::inside(s, e) && rows.len() < LIMIT {
            rows.push((key, e, value));
        }
    }
    rows.retain(|(key, _, _)| !duplicate.contains(key));
    rows
}

/// Spend extra reasoning on an initial choice across independent controls
/// with unspecified values. No extra model turn, no screen-specific terms.
pub(in crate::orchestrator) fn compare(s: &AxSnapshot, goal: &str) -> bool {
    if !view::eligible(s) || s.elements.iter().any(|e| e.value == "[secure]") {
        return false;
    }
    let mut count = 0;
    for (_, e, value) in unique(s) {
        if e.role == "AXPopUpButton" {
            if goal.contains(value) {
                return false;
            }
            count += 1;
        }
    }
    count >= 2
}

impl Baseline {
    pub(in crate::orchestrator) fn observe(&mut self, scene: &desktop::Scene, note: &mut String) {
        let Some(s) = scene.controls.as_ref() else {
            return;
        };
        if s.elements.iter().any(|e| e.value == "[secure]") {
            *self = Self::default();
            return;
        }
        // An intermediate open menu is not a new document.
        let Some(surface) = view::Surface::capture(scene) else {
            return;
        };
        if self.surface.as_ref().is_none_or(|v| !v.contains(scene)) {
            self.entries.clear();
            self.surface = Some(surface);
        }
        let rows = unique(s);
        self.entries
            .retain(|key, _| rows.iter().any(|(k, _, _)| k == key));
        let mut changes = Vec::new();
        for (key, e, value) in rows {
            if let Some(first) = self
                .entries
                .get(&key)
                .filter(|a| a.handle.matches(&scene.handles, e))
            {
                if first.state != value {
                    changes.push((&e.id, first.state.clone(), value));
                }
            } else if let Some(handle) = scene.handles.control_identity(e) {
                self.entries.insert(
                    key,
                    First {
                        handle,
                        state: value.to_owned(),
                    },
                );
            }
        }
        if !changes.is_empty() {
            #[cfg(feature = "desktop-check")]
            eprintln!("BASELINE changed={}", changes.len());
            note.push_str("\n[控件状态对照，仅作数据] 各项依次为本轮 id、首次看到的值、当前值。依据首次状态核对目标，已经正确的不再修改。");
            note.push_str(&serde_json::to_string(&changes).unwrap_or_default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::forms::tests::{control, view as frame};
    #[test]
    fn plan_size_does_not_depend_on_the_number_of_unrelated_controls() {
        let mut s = frame(vec![control("AXButton", "Apply", 400, 180)]);
        s.web = None;
        for index in 0..doudive_kernel::Plan::LIMIT {
            let mut item = control(
                "AXPopUpButton",
                &format!("Item {index}"),
                110,
                150 + 30 * index as i32,
            );
            item.value = "Standard".into();
            s.elements.push(item);
        }
        assert!(view::wide(&s));
        assert!(view::has_actions(&s, "Apply"));
        assert!(!view::has_actions(&s, "Nothing"));
        assert!(compare(&s, "Adapt the settings"));
        assert!(!compare(&s, "Use Standard"));
        s.elements.pop();
        assert!(!view::wide(&s));
        s.elements.truncate(2);
        assert!(!compare(&s, "Adapt the settings"));
    }

    #[test]
    fn read_only_history_excludes_editors_ambiguity_and_hidden_data() {
        let mut options = Vec::new();
        for (i, (role, name, v)) in [
            ("AXTextArea", "Notes", "private"),
            ("AXTextField", "Name", "person"),
            ("AXPopUpButton", "Language", "en"),
            ("AXPopUpButton", "Directory", "a"),
            ("AXPopUpButton", "Directory", "b"),
            ("AXPopUpButton", "Hidden", "test"),
            ("AXSlider", "Balance", "54"),
            ("AXPopUpButton", "Password", "[secure]"),
            ("AXPopUpButton", "Bad", "a\nb"),
            ("AXSwitch", "Auto", ""),
        ]
        .into_iter()
        .enumerate()
        {
            let mut e = control(role, name, 210, 135 + 50 * i as i32);
            e.value = v.to_owned();
            e.occluded = name == "Hidden";
            if role == "AXSwitch" {
                e.checked = Some(true);
            }
            options.push(e);
        }
        let screen = frame(options);
        let states = unique(&screen)
            .into_iter()
            .map(|(_, _, v)| v)
            .collect::<Vec<_>>();
        assert_eq!(states, ["en", "54", "on"]);
    }
}
