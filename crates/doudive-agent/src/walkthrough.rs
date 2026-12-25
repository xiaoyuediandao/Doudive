//! A disappearing marker is an observation trigger. Advancing a guide
//! requires evidence of the named control in the same application.
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use std::sync::Arc;

pub(crate) struct Step {
    pub number: u8,
    mounted: bool,
    surface: Option<u32>,
    before: Option<Arc<AxSnapshot>>,
    label: String,
}

fn canonical(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '…' | '。'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn label(target: &str, tip: &str) -> String {
    canonical(
        crate::orchestrator::quoted(tip)
            .map(|(_, s, _)| s)
            .unwrap_or(target),
    )
}

fn active(e: &ReadableElement) -> bool {
    !e.occluded && e.enabled && !e.title.trim().is_empty()
}

fn dialog(e: &ReadableElement) -> bool {
    matches!(e.role.as_str(), "AXSheet" | "AXDialog" | "AXSystemDialog")
}

fn fresh(before: &AxSnapshot, e: &ReadableElement) -> bool {
    !before.elements.iter().any(|old| {
        active(old) && e.role == old.role && canonical(&old.title) == canonical(&e.title)
    })
}

impl Step {
    pub fn new(
        number: u8,
        mounted: bool,
        surface: Option<u32>,
        before: Option<Arc<AxSnapshot>>,
        target: &str,
        tip: &str,
    ) -> Self {
        Self {
            number,
            mounted,
            surface,
            before,
            label: label(target, tip),
        }
    }

    fn observations<'a>(
        &'a self,
        after: Option<&'a AxSnapshot>,
        surface: Option<u32>,
    ) -> Option<(&'a AxSnapshot, &'a AxSnapshot)> {
        let (before, after) = (self.before.as_deref()?, after?);
        if !self.mounted
            || before.incomplete
            || before.app_pid <= 0
            || before.app_pid != after.app_pid
            || before.app_name != after.app_name
            || self.surface != surface
        {
            return None;
        }
        Some((before, after))
    }

    pub fn permits(
        &self,
        number: u8,
        after: Option<&AxSnapshot>,
        surface: Option<u32>,
        target: &str,
        tip: &str,
    ) -> bool {
        let next = label(target, tip);
        if number == self.number {
            // A retry may rephrase its tip, never hide a jump by reusing the same number.
            return self.label.is_empty() || self.label == next;
        }
        if self.number.checked_add(1) != Some(number) || next.is_empty() {
            return false;
        }
        let Some((before, after)) = self.observations(after, surface) else {
            return false;
        };
        let from_menu = before
            .elements
            .iter()
            .any(|e| active(e) && canonical(&e.title) == self.label && e.role == "AXMenuBarItem");
        let mut matches = after.elements.iter().filter(|e| {
            active(e)
                && canonical(&e.title) == next
                && if from_menu {
                    e.role == "AXMenuItem"
                } else {
                    matches!(
                        e.role.as_str(),
                        "AXButton"
                            | "AXMenuButton"
                            | "AXMenuItem"
                            | "AXTextField"
                            | "AXPopUpButton"
                            | "AXCheckBox"
                            | "AXRadioButton"
                            | "AXTab"
                            | "AXLink"
                            | "AXComboBox"
                            | "AXRow"
                            | "AXCell"
                    )
                }
        });
        matches.next().is_some_and(|el| fresh(before, el)) && matches.next().is_none()
    }

    pub fn finished(&self, after: Option<&AxSnapshot>, surface: Option<u32>) -> bool {
        let Some((before, after)) = self.observations(after, surface) else {
            return false;
        };
        // Only a change to the selected option, or an associated newly opened
        // sheet/dialog, can prove the *last* operation. Other outcomes require
        // an explicit question. AX ids are regenerated between observations.
        after.elements.iter().filter(|e| active(e)).any(|el| {
            let title = canonical(&el.title);
            if title == self.label && el.checked.is_some() {
                return before.elements.iter().any(|old| {
                    active(old)
                        && old.role == el.role
                        && canonical(&old.title) == title
                        && old.checked.is_some()
                        && old.checked != el.checked
                });
            }
            if !dialog(el) || !fresh(before, el) {
                return false;
            }
            let verb = self.label.trim_end_matches("pdf").trim_end_matches('为');
            verb.chars().count() >= 2 && title.contains(verb)
        })
    }
}
