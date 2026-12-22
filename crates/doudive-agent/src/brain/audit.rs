//! Independent completion review for goals outside native programs. The
//! judge can point to local evidence or to a missing span of the user's
//! request. Its answer can never supply an instruction, URL or input.
use super::*;
use doudive_ark::responses::Role;
use doudive_macos_sys::AxSnapshot;
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};

// A reviewer may predict a displayed result from the request. It never
// receives arbitrary screen text, even when guessing a value incorrectly.
// Keep fingerprints only in memory and only for the current native window.
#[derive(Default)]
struct DisplayChanges {
    salt: RandomState,
    initial: HashSet<u64>,
    current: HashSet<u64>,
    // Values that were already visible immediately before the last
    // delivered press. A difference from the original screen alone is
    // insufficient to count a second press as progress.
    before_press: Option<HashSet<u64>>,
    pid: Option<i32>,
    entered: bool,
    // Only the last verified, short replacement in this window. Unlike
    // numeric display matching, this must compare the exact bytes.
    replacement: Option<u64>,
}

impl DisplayChanges {
    fn key(&self, value: &str) -> Option<u64> {
        let v = value.trim();
        if v.is_empty() || v.len() > 256 || v.contains(['\n', '@']) || policy::sensitive(v) {
            return None;
        }
        // Match thousands groups without equating arbitrary punctuation,
        // a decimal separator or a partial number with an entire result.
        if let Some((whole, rest)) = v.split_once(',') {
            if (1..=3).contains(&whole.len())
                && whole.bytes().all(|b| b.is_ascii_digit())
                && rest
                    .split(',')
                    .all(|part| part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))
            {
                return Some(self.salt.hash_one(v.replace(',', "")));
            }
        }
        Some(self.salt.hash_one(v))
    }

    fn observe(&mut self, s: &AxSnapshot) {
        self.current.clear();
        if s.incomplete || s.web.is_some() || s.app_pid <= 0 || policy::handoff(s) {
            self.pid = None;
            self.entered = false;
            self.before_press = None;
            self.replacement = None;
            return;
        }
        let values = s
            .elements
            .iter()
            .filter(|e| e.role == "AXStaticText" && !e.occluded && e.value != "[secure]")
            .filter_map(|e| {
                self.key(if e.title.is_empty() {
                    &e.value
                } else {
                    &e.title
                })
            })
            .collect::<HashSet<_>>();
        if self.pid != Some(s.app_pid) || !self.entered {
            self.pid = Some(s.app_pid);
            self.entered = false;
            self.before_press = None;
            self.replacement = None;
            self.initial = values;
        } else {
            self.current = values.difference(&self.initial).copied().collect();
        }
    }
    fn matches(&self, expected: &str) -> bool {
        self.key(expected)
            .is_some_and(|key| self.current.contains(&key))
    }
}

#[derive(Default)]
pub(in crate::orchestrator) struct Audit {
    // Same-task, memory-only marker. It conveys no target or permission.
    // The first tool ticket consumes it, including an uncertain outcome.
    entry_pending: bool,
    // A rejected checklist contains no authority. Remember only that a
    // fresh description may be needed if the user resumes before entry.
    pub(super) rejected_checklist: bool,
    facts: VecDeque<String>,
    pub(super) guide: flow::Guide,
    pub(super) dependency: Option<dependency::Expectation>,
    pub(super) transition: Option<dependency::Transition>,
    pub(super) rechecked: bool,
    pub(super) last_result: Option<String>,
    pub(super) visits: witness::Visits,
    // The original task owns this even when the actor is restarted.
    // No screen text, issue id or suggested action crosses a pause.
    pub(super) failure_note: Option<witness::FailureNote>,
    pub(super) selected: alternatives::Selected,
    pub(super) feedback: observations::Feedback,
    // This ledger contains object identities and local checks only. Carry
    // it across a pause of the same instruction, never across a new goal.
    pub(in crate::orchestrator) edits: kernel::edit::Ledger,
    pub(super) batch: Option<(events::Bound, panel::Batch)>,
    pub(super) pending_review: Option<witness::PendingReview>,
    displays: DisplayChanges,
    // This restriction follows the task through a pause or a fresh plan.
    // Neither model evidence nor a resume request can remove it.
    pub(in crate::orchestrator) withhold_file: bool,
    pub(in crate::orchestrator) scope_changed: bool,
}
fn safe(s: &str) -> bool {
    (2..=96).contains(&s.chars().count())
        && !s.contains(['@', '\n', '\r', '\t', '<', '>', '{', '}', '=', '?'])
        && !policy::sensitive(s)
}
impl Audit {
    pub(super) fn may_enter(&self, resumed: bool) -> bool {
        (!resumed || self.entry_pending)
            && self.feedback.latest() == 0
            && !self.visits.has_prior_state()
            && !self.selected.pending()
            && self.dependency.is_none()
            && self.transition.is_none()
            && self.batch.is_none()
            && self.pending_review.is_none()
            && !self.scope_changed
    }
    pub(super) fn wait_for_entry(&mut self) {
        self.entry_pending = self.may_enter(false);
    }
    pub(super) fn can_repair_entry(&self) -> bool {
        self.rejected_checklist && self.guide.first().is_none() && self.may_enter(true)
    }
    pub(in crate::orchestrator) fn blocked(&mut self, why: Rejection) {
        self.feedback.refused(why);
    }
    pub(in crate::orchestrator) fn begin_feedback(
        &mut self,
        action: doudive_kernel::Action,
    ) -> usize {
        self.entry_pending = false;
        self.rejected_checklist = false;
        self.pending_review = None;
        self.feedback.begin(action)
    }
    pub(in crate::orchestrator) fn end_feedback(
        &mut self,
        n: usize,
        evidence: doudive_kernel::Evidence,
        error: Option<&anyhow::Error>,
    ) {
        self.feedback.end(n, evidence);
        if let Some(error) = error {
            self.feedback.explain(n, error);
        }
    }
    pub(in crate::orchestrator) fn recent_progress(&self) -> String {
        let notes = self
            .facts
            .iter()
            .rev()
            .filter(|s| s.starts_with("已") && safe(s))
            .take(4)
            .map(String::as_str)
            .collect::<Vec<_>>();
        if notes.is_empty() {
            String::new()
        } else {
            format!(
                "。最近的操作记录为{}",
                notes.into_iter().rev().collect::<Vec<_>>().join("、")
            )
        }
    }
    pub(in crate::orchestrator) fn reset_blocked(&self) -> bool {
        self.feedback.reset_blocked
    }
    pub(in crate::orchestrator) fn revising(&self, s: &AxSnapshot, goal: &str) -> bool {
        self.guide.revising(s, goal) || self.feedback.repair_anchor()
    }
    // Independent actions cannot represent a stateful sequence with
    // repeated inputs. Only the stage planner or a fresh individual
    // decision may propose a press on this panel.
    pub(in crate::orchestrator) fn panel_pending(&self, s: &AxSnapshot) -> bool {
        self.guide
            .for_window(s, &self.visits)
            .is_some_and(|w| !w.display.is_empty())
    }
    pub(in crate::orchestrator) fn waited(&mut self, changed: bool, elapsed_ms: u64) {
        self.feedback.waited(changed, elapsed_ms);
    }
    pub(in crate::orchestrator) fn can_resume_edit(&self, goal: &str) -> bool {
        !self.scope_changed
            && self.pending_review.is_none()
            && self.batch.is_none()
            && !self.selected.pending()
            && !policy::sensitive(goal)
            && !forms::matching::private_context(goal)
            && self.feedback.safe_to_offer_edit()
    }
    pub(in crate::orchestrator) fn picker_unconfirmed(&mut self, n: usize) {
        self.feedback.picker_unconfirmed(n);
    }
    /// Eligibility for a new planning request is unrelated to whether a
    /// real, interrupted task needs to survive for an explicit resume.
    pub(in crate::orchestrator) fn resumable(&self, goal: &str) -> bool {
        !goal.trim().is_empty()
            && !policy::sensitive(goal)
            && (self.feedback.latest() > 0
                || self.feedback.needs_review()
                || self.guide.len() > 0
                || self.batch.is_some()
                || self.pending_review.is_some())
    }
    pub(super) fn display_matches(&self, value: &str) -> bool {
        self.displays.matches(value)
    }
    pub(super) fn new_after_press(&self, value: &str) -> bool {
        self.feedback.press_observed()
            && self.displays.before_press.as_ref().is_some_and(|before| {
                self.displays.key(value).is_some_and(|key| {
                    self.displays.current.contains(&key) && !before.contains(&key)
                })
            })
    }

    pub(super) fn matches_entry(&self, value: &str) -> bool {
        self.displays.replacement.is_some_and(|key| {
            self.feedback.checked_entry() && key == self.displays.salt.hash_one(value)
        })
    }

    // Read-only preflight. A rejected duplicate does not grant completion,
    // replace an input ticket, or authorize an action in another editor.
    pub(super) fn repeated_replacement(&self, action: &AgentAction, s: &AxSnapshot) -> bool {
        let AgentAction::Fill {
            x,
            y,
            content,
            replace: true,
            ..
        } = action
        else {
            return false;
        };
        if s.incomplete
            || s.web.is_some()
            || s.document.is_some()
            || policy::handoff(s)
            || self.displays.pid != Some(s.app_pid)
            || !self.matches_entry(content)
        {
            return false;
        }
        let mut editors = s
            .elements
            .iter()
            .filter(|e| e.is_text_editor() && e.covers(*x, *y));
        editors
            .next()
            .is_some_and(|e| e.enabled && !e.occluded && e.value == *content)
            && editors.next().is_none()
    }

    // A prior job may have produced the exact same final label. The
    // intermediate display was proven absent before the final click.
    pub(super) fn witnessed(&mut self, value: &str) {
        if let Some(key) = self.displays.key(value) {
            self.displays.current.insert(key);
        }
    }

    pub(super) fn reset_display(&mut self) {
        self.displays = DisplayChanges::default();
        self.feedback.reset_waits();
        self.failure_note = None;
    }

    pub(super) fn restrictions(&self) -> Self {
        Self {
            withhold_file: self.withhold_file,
            scope_changed: self.scope_changed,
            ..Self::default()
        }
    }

    pub(super) fn record(&mut self, row: String) {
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
        if matches!(a, OpenApp { .. } | OpenUrl { .. }) {
            self.transition = None;
            self.reset_display();
        } else if matches!(
            a,
            Click { .. }
                | AxPress { .. }
                | DoubleClick { .. }
                | Hotkey { .. }
                | TypeText { .. }
                | Form { .. }
                | Fill { .. }
                | AxSetValue { .. }
                | Edit { .. }
        ) {
            self.displays.entered = true;
            self.displays.before_press = matches!(a, Click { .. } | AxPress { .. })
                .then(|| std::mem::take(&mut self.displays.current));
            self.displays.current.clear();
            self.displays.replacement = match a {
                Fill {
                    content,
                    replace: true,
                    ..
                } if self.feedback.checked_entry() && witness::quote_allowed(content) => {
                    Some(self.displays.salt.hash_one(content.as_str()))
                }
                _ => None,
            };
        }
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
            Select { .. } => ("已请求选择", grounding::target_label(a).unwrap_or_default()),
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
        let short_button = kind == "已点击"
            && label.chars().count() == 1
            && label.chars().all(char::is_alphanumeric);
        self.record(if (safe(label) || short_button) && goal.contains(label) {
            format!("{kind} {label}")
        } else {
            kind.to_owned()
        });
    }
    pub(super) fn observe(&mut self, s: &AxSnapshot, goal: &str) {
        self.visits.revisit(s);
        self.displays.observe(s);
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
    // A successful response may omit the empty explanation. No default
    // for the verdict, the receipt list or any individual receipt.
    #[serde(default)]
    missing: String,
    #[serde(default)]
    expected: String,
}
impl Judgment {
    fn can_reformat(data: &Value, tried: bool) -> bool {
        !tried
            && data.get("complete") != Some(&Value::Bool(false))
            && !data
                .get("missing")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.trim().is_empty())
    }
    // Only a protocol failure can request an in-place reformat. A semantic
    // rejection or a mismatched prediction goes back to the live scene.
    fn read(
        data: Value,
        count: usize,
        earlier: Option<usize>,
        current: Option<usize>,
    ) -> std::result::Result<Self, &'static str> {
        // Reject positional arrays (accepted by serde for some structs).
        // Never echo a model-supplied field name or value into the log.
        if !data.is_object() || !data["complete"].is_boolean() {
            return Err("复核缺少明确的布尔结论");
        }
        if !data["evidence"].is_array() {
            return Err("复核未提供回执编号数组");
        }
        if data.get("expected").is_some_and(|v| !v.is_string())
            || data.get("missing").is_some_and(|v| !v.is_string())
        {
            return Err("预期值和缺项必须是字符串");
        }
        let j: Self =
            serde_json::from_value(data).map_err(|_| "复核出现额外字段或非整数回执编号")?;
        if !j.complete || !j.missing.trim().is_empty() {
            return Ok(j);
        }
        if j.evidence.is_empty() || j.evidence.iter().any(|&n| n == 0 || n > count) {
            return Err("复核编号为空或超出回执范围");
        }
        if j.evidence.len() > count
            || j.evidence
                .iter()
                .enumerate()
                .any(|(i, n)| j.evidence[..i].contains(n))
        {
            return Err("同一回执编号被引用多次");
        }
        if earlier.is_some_and(|n| !j.evidence.contains(&n)) {
            return Err("缺少先前窗口的回执编号");
        }
        if current.is_some_and(|n| !j.evidence.contains(&n)) {
            return Err("缺少当前窗口的回执编号");
        }
        Ok(j)
    }
}

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Finding {
    Supported,
    Missing(String),
    Unclear,
}
impl Finding {
    #[cfg(test)]
    pub(super) fn check(data: Value, goal: &str, facts: &[String]) -> Self {
        Self::verify(data, goal, facts, &DisplayChanges::default())
    }
    #[cfg(test)]
    fn verify(data: Value, goal: &str, facts: &[String], displays: &DisplayChanges) -> Self {
        match Judgment::read(data, facts.len(), None, None) {
            Ok(j) => Self::decide(j, goal, facts, displays),
            Err(_) => Self::Unclear,
        }
    }
    fn decide(r: Judgment, goal: &str, facts: &[String], displays: &DisplayChanges) -> Self {
        let missing = r.missing.trim();
        if !r.complete && (2..=90).contains(&missing.chars().count()) && goal.contains(missing) {
            return Self::Missing(missing.to_owned());
        }
        if !r.complete
            || (!r.expected.is_empty() && !displays.matches(&r.expected))
            || !missing.is_empty()
        {
            return Self::Unclear;
        }
        let navigation = |&i: &usize| {
            let f = &facts[i - 1];
            f.starts_with("已调用打开") || f.starts_with("前台应用") || f == "已滚动"
        };
        let only_navigation = r.evidence.iter().all(navigation);
        if !only_navigation
            && r.evidence
                .iter()
                .all(|i| navigation(i) || facts[*i - 1].starts_with("已请求选择"))
        {
            return Self::Unclear;
        }
        if only_navigation {
            let launches: Vec<_> = facts
                .iter()
                .filter_map(|row| row.strip_prefix("已调用打开应用 ").map(str::to_owned))
                .collect();
            if (!launches.is_empty() && compound(goal) && !planner::app_list(goal, &launches))
                || grounding::wants_reply(goal)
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
                )
            {
                return Self::Unclear;
            }
        }
        Self::Supported
    }
}

impl Execution {
    pub(super) async fn assess(
        &self,
        goal: &str,
        claimed: &str,
        verified: &witness::Witness,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Finding> {
        if policy::sensitive(goal) || self.private.load(Ordering::Acquire) {
            return Ok(Finding::Unclear);
        }
        let (facts, earlier) = {
            let audit = self.audit.lock();
            let mut facts = audit.facts();
            audit.selected.receipt(&mut facts);
            let earlier = audit.visits.receipt(&mut facts);
            verified.add_to(&mut facts, &audit);
            (facts, earlier)
        };
        if facts.is_empty() {
            return Ok(Finding::Unclear);
        }
        let items: Vec<_> = facts
            .iter()
            .enumerate()
            .map(|(i, text)| (i + 1, text))
            .collect();
        let (display_changed, work, events, needs_result, fresh, echo) = {
            let audit = self.audit.lock();
            (
                !audit.displays.current.is_empty(),
                audit.guide.summary(),
                audit.feedback.recent(),
                audit.guide.needs_result()
                    || audit.selected.pending()
                    || audit.last_result.is_some(),
                verified
                    .labels()
                    .iter()
                    .filter(|v| audit.display_matches(v))
                    .count(),
                verified.labels().iter().any(|v| audit.matches_entry(v)),
            )
        };
        if verified.count() > 0 {
            if verified.has_revision() {
                bridge::append_log("本轮复核已附选区修订和全文一致的回执");
            }
            bridge::append_log(&format!(
                "本轮复核拿到 {} 条只读文字和 {} 项控件状态 · 新出现 {fresh} 条 · 与输入匹配{}",
                verified.content_count(),
                verified.count() - verified.content_count() - usize::from(verified.has_revision()),
                if echo { "是" } else { "否" }
            ));
        }
        if needs_result && verified.content_count() == 0 && !verified.has_revision() {
            bridge::append_log("当前阶段缺少只读结果，已要求按新画面复查");
            return Ok(Finding::Unclear);
        }
        let current = (verified.count() > 0).then_some(facts.len());
        let mut correction = None;
        let finding = loop {
            let mut input = json!({"goal":goal,"receipts":items,"answer_chars":claimed.trim().chars().count(),"display_changed":display_changed,"work":work,"events":events,"current":current,"earlier":earlier});
            if verified.has_revision() {
                input["edit_verified"] = json!(true);
            }
            if let Some(note) = correction {
                input["correction"] = json!(note);
                input["required_if_complete"] =
                    json!(earlier.into_iter().chain(current).collect::<Vec<_>>());
            }
            let result = self.reason(Role::Review, settings, input, spoken).await;
            self.check()?;
            let data = match result {
                Ok(data) => data,
                Err(e) if e.is::<serde_json::Error>() => Value::Null,
                Err(e) if doudive_ark::responses::temporarily_unavailable(&e) => {
                    bridge::append_log("复核服务暂不可用，保留现场，未重发操作");
                    return Err(e.context(continuity::Exhausted(
                        "复核服务暂不可用，请稍后继续核实结果",
                    )));
                }
                Err(e) if self.audit.lock().pending_review.is_some() => {
                    return Err(e.context(continuity::Exhausted(
                        "复核请求未完成，已保留现场。请核对模型连接后继续",
                    )));
                }
                Err(e) => return Err(e),
            };
            // The format budget belongs to this set of receipts. A missing
            // item in an earlier window did not consume it for the new view.
            let may_correct = settings.model_speed != ModelSpeed::Fastest
                && settings.adaptive_recovery
                && Judgment::can_reformat(&data, correction.is_some());
            let judgment = match Judgment::read(data, facts.len(), earlier, current) {
                Ok(r) => r,
                Err(reason) if may_correct => {
                    self.require_surface().await?;
                    if self.private.load(Ordering::Acquire) {
                        break Finding::Unclear;
                    }
                    bridge::append_log(&format!("{reason}，只重新核对同一份回执，不动界面"));
                    correction = Some(reason);
                    continue;
                }
                Err(reason) => {
                    // A protocol error is not evidence of an unfinished
                    // operation. Do not ask the actor to fix the UI.
                    return Err(continuity::Attention(format!(
                        "{reason}，已保留进度。继续时先核对原窗口，未重发操作"
                    ))
                    .into());
                }
            };
            let check_display = !judgment.expected.is_empty();
            let verified = Finding::decide(judgment, goal, &facts, &self.audit.lock().displays);
            if check_display && verified == Finding::Supported {
                bridge::append_log("已核对当前窗口中新出现的结果值");
            } else if verified != Finding::Supported {
                bridge::append_log(if matches!(verified, Finding::Missing(_)) {
                    "独立复核指出原目标仍有缺项"
                } else if check_display {
                    "复核预期值或证据与最新显示不一致"
                } else {
                    "独立复核未能确认当前结果"
                });
            }
            break verified;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::forms::tests::{control, view};

    #[test]
    fn format_correction_is_limited_to_one_per_assessment_and_never_overrules_a_gap() {
        let omitted = json!({"complete":true,"evidence":[3]});
        assert!(Judgment::read(omitted.clone(), 3, Some(2), Some(3)).is_err());
        assert!(Judgment::can_reformat(&omitted, false));
        assert!(!Judgment::can_reformat(&omitted, true));
        for missing in [
            json!({"complete":false}),
            json!({"complete":true, "missing":"剩余要求"}),
        ] {
            assert!(!Judgment::can_reformat(&missing, false));
        }
        assert!(Judgment::read(
            json!({"complete":true,"evidence":[2,3]}),
            3,
            Some(2),
            Some(3)
        )
        .is_ok());
    }

    #[test]
    fn clicking_a_menu_trigger_does_not_prove_a_selection() {
        let facts = ["已调用打开应用 Archive".into(), "已请求选择 目录".into()];
        assert_eq!(
            Finding::check(
                json!({"complete":true,"evidence":[1,2],"missing":""}),
                "选择目录下的设计稿",
                &facts
            ),
            Finding::Unclear
        );
    }
    #[test]
    fn retries_only_suppress_a_verified_exact_replacement_at_the_observed_editor() {
        use crate::orchestrator::brain::tests::fixture;
        let mut s = fixture(&[("AXTextField", "Left", ""), ("AXTextField", "Right", "old")]);
        let fill = |y, text: &str, replace| AgentAction::Fill {
            x: 150.,
            y,
            target: "Left".into(),
            content: text.into(),
            replace,
        };
        let mut a = Audit::default();
        let input = fill(100., "Lake", true);
        a.observe(&s, "");
        assert!(!a.repeated_replacement(&input, &s));
        let n = a.begin_feedback(doudive_kernel::Action::Enter);
        a.end_feedback(n, doudive_kernel::Evidence::Verified, None);
        a.committed(&input, "");
        assert!(!a.repeated_replacement(&input, &s));
        s.elements[0].value = "Lake".into();
        a.observe(&s, "");
        assert!(a.repeated_replacement(&input, &s));
        assert!(!a.repeated_replacement(&fill(100., "lake", true), &s));
        assert!(!a.repeated_replacement(&fill(150., "Lake", true), &s));
        assert!(!a.repeated_replacement(&fill(100., "Lake", false), &s));
        assert!(!a.repeated_replacement(&fill(100., "Lake ", true), &s));
        s.elements[0].occluded = true;
        assert!(!a.repeated_replacement(&input, &s));
        s.elements[0].occluded = false;
        s.elements.push(s.elements[0].clone());
        assert!(!a.repeated_replacement(&input, &s));
        s.elements.pop();
        s.incomplete = true;
        assert!(!a.repeated_replacement(&input, &s));
        s.incomplete = false;
        s.app_pid += 1;
        a.observe(&s, "");
        assert!(!a.matches_entry("Lake"));
        assert!(!a.repeated_replacement(&input, &s));
    }
    #[test]
    fn a_short_task_keeps_its_receipts_without_a_decomposition() {
        let mut audit = Audit::default();
        let goal = "把图例移到右侧";
        assert!(!compound(goal));
        let planned = "图层按颜色排序";
        assert!(compound(planned));
        assert!(!audit.resumable(planned));
        assert!(!audit.resumable(goal));
        audit.blocked(Rejection::TargetMismatch);
        assert!(audit.resumable(goal));
        let id = audit.begin_feedback(doudive_kernel::Action::Press);
        audit.end_feedback(id, doudive_kernel::Evidence::Delivered, None);
        assert!(audit.resumable(goal));
        assert!(audit.resumable(planned));
        assert!(!audit.resumable("") && !audit.resumable("输入密码"));
    }

    #[test]
    fn optional_explanation_never_supplies_a_verdict_receipt_or_prediction() {
        let read = |v| Judgment::read(v, 3, Some(2), Some(3));
        let full = json!({"complete":true,"evidence":[2,3]});
        let facts = vec![
            "已输入".into(),
            "上一窗口的只读结果".into(),
            "当前内容".into(),
        ];
        let mut a = Audit::default();
        let check = |j, a: &Audit| Finding::decide(j, "核实结果", &facts, &a.displays);
        assert_eq!(check(read(full).unwrap(), &a), Finding::Supported);
        let predicted = || read(json!({"complete":true,"evidence":[2,3],"expected":"97"})).unwrap();
        assert_eq!(check(predicted(), &a), Finding::Unclear);
        a.witnessed("97");
        assert_eq!(check(predicted(), &a), Finding::Supported);
        let no = read(json!({"complete":false,"evidence":[]})).unwrap();
        assert_eq!(check(no, &a), Finding::Unclear);
        let conflict = read(json!({"complete":true,"evidence":[2,3],"missing":"结果"})).unwrap();
        assert_eq!(check(conflict, &a), Finding::Unclear);
        for bad in [
            json!(null),
            json!([true, [2, 3], ""]),
            json!({"evidence":[2,3]}),
            json!({"complete":true}),
            json!({"complete":"true","evidence":[2,3]}),
            json!({"complete":true,"evidence":[2]}),
            json!({"complete":true,"evidence":[3]}),
            json!({"complete":true,"evidence":["2",3]}),
            json!({"complete":true,"evidence":[2,3],"expected":97}),
            json!({"complete":true,"evidence":[2,3],"missing":null}),
            json!({"complete":true,"evidence":[2,3],"untrusted-command":"private.text"}),
        ] {
            let error = read(bad).err().expect("must refuse malformed reviews");
            assert!(!error.contains("private.text") && !error.contains("untrusted-command"));
        }
    }

    #[test]
    fn proof_of_an_earlier_step_is_not_a_current_result() {
        let read = |ids: Value| {
            Judgment::read(
                json!({"complete":true,"evidence":ids,"missing":""}),
                3,
                Some(1),
                Some(3),
            )
        };
        for invalid in [
            json!([1, 2]),
            json!([1, "3"]),
            json!([2, 3]),
            json!([1, 3, 3]),
            json!([1, 0, 3]),
            json!([1, 3, 4]),
            json!([]),
        ] {
            assert!(read(invalid).is_err());
        }
        assert!(read(json!([1, 3])).is_ok());
        let declined = Judgment::read(
            json!({"complete":false,"evidence":[],"missing":"尚缺内容"}),
            3,
            Some(1),
            Some(3),
        )
        .unwrap();
        assert!(!declined.complete);
        assert!(Judgment::read(
            json!({"complete":true,"evidence":[1,3],"missing":"","action":"retype"}),
            3,
            Some(1),
            Some(3)
        )
        .is_err());
    }

    #[test]
    fn launching_a_program_cannot_substitute_for_the_work_inside_it() {
        let goal = "先打开 Preview，然后依次按 7、9 并确认显示的结果";
        let mut audit = Audit::default();
        audit.committed(
            &AgentAction::OpenApp {
                app_name: "Preview".into(),
            },
            goal,
        );
        let claim = json!({"complete":true, "evidence":[1], "missing":""});
        assert_eq!(
            Finding::check(claim.clone(), goal, &audit.facts()),
            Finding::Unclear
        );
        assert_eq!(
            Finding::check(claim, "打开 Preview", &audit.facts()),
            Finding::Supported
        );
        for key in ["7", "9", "3"] {
            audit.committed(
                &AgentAction::Click {
                    x: 31.,
                    y: 75.,
                    target: key.into(),
                },
                goal,
            );
        }
        assert_eq!(
            audit.facts(),
            vec!["已调用打开应用 Preview", "已点击 7", "已点击 9", "已点击"]
        );
    }

    #[test]
    fn a_predicted_outcome_needs_a_new_visible_read_only_value_in_the_same_app() {
        let mut a = Audit::default();
        let mut s = view(vec![
            control("AXStaticText", "70", 400, 310),
            control("AXTextField", "112", 420, 220),
        ]);
        s.web = None;
        let goal = "计算并显示结果";
        let check = |a: &Audit, expected: &str| {
            Finding::verify(
                json!({"complete":true,"evidence":[1],"missing":"","expected":expected}),
                goal,
                &a.facts(),
                &a.displays,
            )
        };
        a.observe(&s, goal);
        a.committed(
            &AgentAction::Click {
                x: 320.,
                y: 230.,
                target: "完成".into(),
            },
            goal,
        );
        a.observe(&s, goal);
        assert_eq!(check(&a, "70"), Finding::Unclear);
        assert_eq!(check(&a, "112"), Finding::Unclear);
        s.elements[0].title = "1,440".into();
        a.observe(&s, goal);
        assert_eq!(check(&a, "1440"), Finding::Supported);
        assert_eq!(check(&a, "440"), Finding::Unclear);
        assert!(!a.facts().iter().any(|f| f.contains("440")));
        s.elements[0].occluded = true;
        a.observe(&s, goal);
        assert_eq!(check(&a, "1440"), Finding::Unclear);
        s.elements[0].occluded = false;
        s.app_pid += 1;
        a.observe(&s, goal);
        assert_eq!(check(&a, "1440"), Finding::Unclear);
    }
}
