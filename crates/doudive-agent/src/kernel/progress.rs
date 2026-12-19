//! Phase boundaries are hints for the planner, never authority to act.
//! Link earlier actions to current *unique* control ids without retaining
//! page strings, values, positions or stale ids across observations.
use super::*;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, RandomState};

#[derive(Default)]
pub(super) struct Progress {
    hasher: RandomState,
    surface: Option<u64>,
    phase: usize,
    names: HashMap<u64, Option<String>>,
    history: VecDeque<(usize, Option<u64>)>,
    complete: bool,
}
impl Progress {
    pub fn read(&mut self, view: Option<&AxSnapshot>) {
        self.complete = false;
        let Some(s) = view.filter(|s| !s.incomplete && s.app_pid > 0) else {
            return;
        };
        let surface = self
            .hasher
            .hash_one((s.app_pid, s.web.as_ref().map(|w| (&w.origin, w.in_dialog))));
        let mut names = HashMap::new();
        for e in &s.elements {
            if e.occluded
                || e.title.is_empty()
                || e.id.is_empty()
                || e.value == "[secure]"
                || !matches!(
                    e.role.as_str(),
                    "AXButton"
                        | "AXTab"
                        | "AXLink"
                        | "AXMenuItem"
                        | "AXTextField"
                        | "AXTextArea"
                        | "AXCheckBox"
                        | "AXRadioButton"
                        | "AXSwitch"
                        | "AXPopUpButton"
                )
            {
                continue;
            }
            let key = self.hasher.hash_one(e.title.trim());
            names
                .entry(key)
                .and_modify(|v| *v = None)
                .or_insert_with(|| Some(e.id.clone()));
        }
        // A loading state, an incomplete tree, a shuffled layout or new
        // AX ids are not evidence of a different set of controls.
        if names.is_empty() {
            return;
        }
        if self
            .surface
            .is_some_and(|p| p != surface || !self.names.keys().any(|k| names.contains_key(k)))
        {
            self.phase += 1;
        }
        self.surface = Some(surface);
        self.names = names;
        self.complete = true;
    }

    pub fn record(&mut self, action: &AgentAction) {
        let name = grounding::target_label(action)
            .map(|s| self.hasher.hash_one(s.trim()))
            .filter(|k| self.complete && self.names.get(k).is_some_and(Option::is_some));
        if self.history.len() == 12 {
            self.history.pop_front();
        }
        self.history.push_back((self.phase, name));
    }
    pub fn before(&self, text: &mut String, i: usize, stage: &mut Option<usize>) {
        let Some(&(phase, _)) = self.history.get(i) else {
            return;
        };
        if *stage != Some(phase) && self.phase > 0 && self.complete {
            text.push_str(if phase == self.phase {
                "[本界面] "
            } else {
                "[先前界面] "
            });
        }
        *stage = Some(phase);
    }
    pub fn identify(&self, text: &mut String, i: usize) {
        let Some(&(phase, Some(key))) = self.history.get(i) else {
            return;
        };
        if phase == self.phase && self.complete {
            if let Some(Some(id)) = self.names.get(&key) {
                if id
                    .strip_prefix('e')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                {
                    text.push_str(&format!("(同名控件现为 {id})"));
                }
            }
        }
    }
    pub fn finish(&self, text: &mut String, stage: Option<usize>) {
        if !self.complete {
            return;
        }
        if stage != Some(self.phase) {
            text.push_str(
                "\n已切换到不同的一组控件，本界面尚无操作记录。不要将之前的导航计作本界面的操作。",
            );
        }
        if self.phase > 0 || self.history.len() > 1 {
            text.push_str(
                "\n以最新画面中的实际进度和顺序为准，按名称重新定位，勿用总点击数推断当前序号。",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(items: &[(&str, &str)]) -> AxSnapshot {
        AxSnapshot {
            incomplete: false,
            app_name: String::new(),
            app_pid: 18,
            web: None,
            document: None,
            elapsed_ms: 1.,
            elements: items
                .iter()
                .map(|(label, id)| ReadableElement {
                    id: id.to_string(),
                    role: "AXButton".into(),
                    title: label.to_string(),
                    value: String::new(),
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                    cx: 35,
                    cy: 35,
                    x1: 20,
                    y1: 20,
                    x2: 50,
                    y2: 50,
                })
                .collect(),
        }
    }
    #[test]
    fn transition_is_distinct_from_reordering_and_never_relocates_an_ambiguous_name() {
        let mut p = Progress::default();
        let action = |target: &str| AgentAction::Click {
            x: 15.,
            y: 17.,
            target: target.to_owned(),
        };
        p.read(Some(&page(&[("A", "e1")])));
        p.record(&action("A"));
        p.read(Some(&page(&[])));
        assert_eq!(p.phase, 0);
        p.read(Some(&page(&[("B", "e1"), ("C", "e2")])));
        assert_eq!(p.phase, 1);
        let mut note = String::new();
        p.finish(&mut note, Some(0));
        assert!(note.contains("尚无操作"));
        p.record(&action("B"));
        p.read(Some(&page(&[("C", "e3"), ("B", "e6")])));
        assert_eq!(p.phase, 1);
        let identify = |p: &Progress| {
            let mut out = String::new();
            p.identify(&mut out, 1);
            out
        };
        assert!(identify(&p).contains("e6"));
        let mut busy = page(&[("D", "e4")]);
        busy.incomplete = true;
        p.read(Some(&busy));
        assert!(identify(&p).is_empty());
        assert_eq!(p.phase, 1);
        p.read(Some(&page(&[("B", "e7"), ("B", "e8")])));
        assert!(identify(&p).is_empty());
    }
}
