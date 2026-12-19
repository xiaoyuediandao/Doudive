//! Independent completion review for goals outside native programs. The
//! judge can point to local evidence or to a missing span of the user's
//! request. Its answer can never supply an instruction, URL or input.
use super::*;
use doudive_ark::responses::Role;
use doudive_macos_sys::AxSnapshot;
use serde::Deserialize;
use serde_json::json;
use std::collections::VecDeque;

#[derive(Default)]
pub(in crate::orchestrator) struct Audit {
    facts: VecDeque<String>,
}
fn safe(s: &str) -> bool {
    (2..=96).contains(&s.chars().count())
        && !s.contains(['@', '\n', '\r', '\t', '<', '>', '{', '}', '=', '?'])
        && !policy::sensitive(s)
}
impl Audit {
    fn record(&mut self, row: String) {
        if self.facts.contains(&row) {
            return;
        }
        self.facts.push_back(row);
        if self.facts.len() > 36 {
            self.facts.pop_front();
        }
    }
    pub(super) fn committed(&mut self, a: &AgentAction, goal: &str) {
        use AgentAction::*;
        let (kind, label) = match a {
            OpenApp { app_name } => ("已调用打开应用", app_name.as_str()),
            OpenUrl { url, .. } => {
                let Some(host) = doudive_macos_sys::input::validate_url(url)
                    .ok()
                    .and_then(|u| u.domain().map(str::to_owned))
                else {
                    return;
                };
                if safe(&host) {
                    self.record(format!("已调用打开站点 {host}"));
                }
                return;
            }
            Click { .. } | AxPress { .. } | DoubleClick { .. } => {
                ("已点击", grounding::target_label(a).unwrap_or_default())
            }
            Select { .. } => ("已选择", grounding::target_label(a).unwrap_or_default()),
            Form { .. }
            | Fill { .. }
            | AxSetValue { .. }
            | TypeText { .. }
            | Edit { .. }
            | CopyFields { .. } => ("已输入", grounding::target_label(a).unwrap_or_default()),
            Scroll { .. } => ("已滚动", ""),
            Hotkey { .. } => ("已按键", ""),
            _ => return,
        };
        self.record(if safe(label) && goal.contains(label) {
            format!("{kind} {label}")
        } else {
            kind.to_owned()
        });
    }
    pub(super) fn observe(&mut self, s: &AxSnapshot, goal: &str) {
        if s.incomplete || s.app_pid <= 0 || policy::handoff(s) {
            return;
        }
        if safe(&s.app_name) && goal.contains(&s.app_name) {
            self.record(format!("前台应用 {}", s.app_name));
        }
        for e in &s.elements {
            if e.occluded {
                continue;
            }
            // Only user-specified labels. Never send an editor's text,
            // other applications' names or a raw accessibility dump.
            if matches!(
                e.role.as_str(),
                "AXStaticText" | "AXHeading" | "AXTab" | "AXButton" | "AXLink"
            ) {
                let label = if e.title.is_empty() && e.role == "AXStaticText" {
                    &e.value
                } else {
                    &e.title
                };
                if safe(label) && goal.contains(label) {
                    self.record(format!("可见 {} {label}", e.role));
                }
            }
        }
    }
    pub(super) fn facts(&self) -> Vec<String> {
        self.facts.iter().cloned().collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Judgment {
    complete: bool,
    evidence: Vec<usize>,
    missing: String,
}
#[derive(PartialEq, Eq, Debug)]
pub(super) enum Finding {
    Supported,
    Missing(String),
    Unclear,
}
impl Finding {
    pub(super) fn check(data: Value, goal: &str, facts: &[String]) -> Self {
        let Ok(r) = serde_json::from_value::<Judgment>(data) else {
            return Self::Unclear;
        };
        let missing = r.missing.trim();
        if !r.complete && (2..=90).contains(&missing.chars().count()) && goal.contains(missing) {
            return Self::Missing(missing.to_owned());
        }
        if !r.complete
            || !missing.is_empty()
            || r.evidence.is_empty()
            || r.evidence.len() > facts.len()
            || r.evidence
                .iter()
                .enumerate()
                .any(|(n, &i)| i == 0 || i > facts.len() || r.evidence[..n].contains(&i))
        {
            return Self::Unclear;
        }
        let only_navigation = r.evidence.iter().all(|&i| {
            let f = &facts[i - 1];
            f.starts_with("已调用打开") || f.starts_with("前台应用") || f == "已滚动"
        });
        if only_navigation
            && (grounding::wants_reply(goal)
                || policy::output_requested(goal)
                || policy::any(
                    &goal.to_ascii_lowercase(),
                    &[
                        "比较",
                        "对比",
                        "分析",
                        "整理",
                        "汇总",
                        "总结",
                        "compare ",
                        "summarize ",
                    ],
                ))
        {
            return Self::Unclear;
        }
        Self::Supported
    }
}

impl Execution {
    pub(super) async fn assess(
        &self,
        goal: &str,
        claimed: &str,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Finding> {
        if policy::sensitive(goal) || self.private.load(Ordering::Acquire) {
            return Ok(Finding::Unclear);
        }
        let facts = self.audit.lock().facts();
        if facts.is_empty() {
            return Ok(Finding::Unclear);
        }
        let items: Vec<_> = facts
            .iter()
            .enumerate()
            .map(|(i, text)| (i + 1, text))
            .collect();
        let result = self
            .reason(
                Role::Review,
                settings,
                json!({"goal":goal,"receipts":items,"answer_chars":claimed.trim().chars().count()}),
                spoken,
            )
            .await;
        self.check()?;
        let finding = match result {
            Ok(data) => Finding::check(data, goal, &facts),
            Err(e)
                if e.downcast_ref::<serde_json::Error>().is_some()
                    || doudive_ark::responses::temporarily_unavailable(&e) =>
            {
                Finding::Unclear
            }
            Err(e) => return Err(e),
        };
        measure!(
            self.diagnostic(),
            "goal_review",
            facts = facts.len(),
            supported = finding == Finding::Supported,
            missing = matches!(finding, Finding::Missing(_))
        );
        Ok(finding)
    }
}
