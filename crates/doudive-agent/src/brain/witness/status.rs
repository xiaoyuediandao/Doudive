//! Failure feedback is read-only. An actor can see a genuine negative
//! response yet keep retrying the same input. Offer the planner only
//! references already disclosed on this turn. Bind the finding to the
//! whole window state and never store its text as an instruction.
use super::*;
use doudive_ark::responses::Role;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Empty,
    Error,
}

impl Kind {
    fn message(self) -> &'static str {
        match self {
            Self::Empty => "当前应用提示没有匹配结果，已保留进度。可补充查找条件后继续",
            Self::Error => "当前应用提示操作失败，已保留进度。请核对当前提示后继续",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    kind: Kind,
    id: usize,
}

struct Seen {
    key: ReviewKey,
    outcome: Outcome,
    visits: u8,
    attempted: bool,
    finding: Option<(Kind, u64)>,
    opportunities: u8,
}

/// Carries neither an actor reference nor any original text. Only the
/// same task on the same window can present this again, after a full
/// state comparison and matching the line against a new prompt.
#[derive(Clone)]
pub(in crate::orchestrator::brain) struct FailureNote {
    key: ReviewKey,
    outcome: Outcome,
    finding: (Kind, u64),
    opportunities: u8,
}

// A change of filter or focus is useful for attempting a repair. It does
// not mean the application actually produced a different answer. Only
// compare in this window. Never use this coarser key to allow an input,
// accept a new value, or finish work.
#[derive(Clone, Copy)]
struct Outcome {
    content: u64,
    editors: u64,
}
impl Outcome {
    fn new(salt: &RandomState, s: &AxSnapshot, goal: &str) -> Self {
        use std::hash::{Hash, Hasher};
        let mut content = salt.build_hasher();
        let mut editors = salt.build_hasher();
        (goal, s.app_pid, &s.app_name).hash(&mut content);
        for e in s.elements.iter().filter(|v| !v.occluded) {
            if e.role == "AXStaticText" {
                (&e.title, &e.value, e.checked).hash(&mut content);
            } else if e.is_text_editor() {
                (&e.role, &e.title, &e.value).hash(&mut editors);
            }
        }
        Self {
            content: content.finish(),
            editors: editors.finish(),
        }
    }
}

#[derive(Default)]
pub(in crate::orchestrator::brain) struct Watch {
    salt: RandomState,
    recent: Vec<Seen>,
    hint: Option<(Kind, usize)>,
    unresolved: bool,
    unchanged: bool,
}

struct Question {
    ids: Vec<usize>,
    data: Value,
}

impl Seen {
    // After a verified entry an application may leave the same warning
    // on screen. Offer that as a possible failure, never as fresh proof.
    fn question(
        &mut self,
        refs: &References,
        s: &AxSnapshot,
        goal: &str,
        a: &Audit,
    ) -> Option<Question> {
        let entered = a.feedback.checked_entry();
        let retained = entered
            && !refs.has_fresh()
            && !refs.printed.is_empty()
            && refs.printed.len() <= 4
            && !kernel::edit::Guard::new(Some(s), goal).has_body(s);
        if self.attempted || !(refs.has_fresh() || retained) || !a.feedback.effect_in_view() {
            return None;
        }
        let source = a.guide.source_app(s).unwrap_or(&s.app_name);
        let stage = a.guide.state_stage(source);
        if !planner::app_name(source)
            || !goal.contains(source)
            || (stage.is_none() && !a.feedback.checked_entry())
        {
            return None;
        }
        let urgent = retained || entered && refs.fresh.len() == 1 && refs.matching.is_empty();
        if !urgent && self.visits < 2 {
            return None;
        }
        let (_, mut rows) = repair::visible_rows(refs, s, a)?;
        let mut ids = vec![];
        rows.retain(|row| {
            let Some(id) = row["id"].as_u64().and_then(|v| usize::try_from(v).ok()) else {
                return false;
            };
            if !(retained || refs.fresh.contains(&id) && row["new"] == true)
                || row["matches_input"] != false
                || row.get("row_selected").is_some()
                || row["text"].as_str().is_none_or(|v| {
                    goal.contains(v)
                        || s.elements
                            .iter()
                            .any(|e| e.is_text_editor() && e.value.trim() == v)
                })
            {
                return false;
            }
            ids.push(id);
            true
        });
        if rows.is_empty() {
            return None;
        }
        self.attempted = true;
        Some(Question {
            ids,
            data: json!({"goal":goal,"source":source,"entry_checked":entered,
            "part":stage.map(|p|p.part.as_str()).filter(|p| goal.contains(p)).unwrap_or(goal),
            "rows":rows}),
        })
    }

    fn record(
        &mut self,
        ids: &[usize],
        reply: Value,
        refs: &References,
        s: &AxSnapshot,
        goal: &str,
    ) -> bool {
        let Ok(Reply { kind, id }) = serde_json::from_value(reply) else {
            return false;
        };
        if !ids.contains(&id) || !self.key.matches(s, goal) {
            return false;
        }
        let Some(text) = refs.lookup(s, &json!(id)) else {
            return false;
        };
        self.finding = Some((kind, self.key.salt.hash_one(text)));
        true
    }
    fn current(&self, refs: &References, s: &AxSnapshot, goal: &str) -> Option<(Kind, usize)> {
        let (kind, stamp) = self.finding?;
        if !self.key.matches(s, goal) {
            return None;
        }
        let mut matching = refs.printed.iter().filter_map(|(id, _)| {
            let text = refs.lookup(s, &json!(id))?;
            (self.key.salt.hash_one(text) == stamp).then_some(*id)
        });
        let id = matching.next()?;
        matching.next().is_none().then_some((kind, id))
    }
}

impl Watch {
    pub(in crate::orchestrator::brain) fn resume(&mut self, note: FailureNote) {
        // An explicit resume allows a fresh read and a different route.
        // It cannot replenish the whole retry allowance.
        self.salt = note.key.salt.clone();
        self.unresolved = true;
        self.recent.push(Seen {
            key: note.key,
            outcome: note.outcome,
            finding: Some(note.finding),
            attempted: true,
            visits: 1,
            opportunities: note.opportunities.min(1),
        });
    }
    fn note(&self) -> Option<FailureNote> {
        let seen = self.recent.last()?;
        Some(FailureNote {
            key: seen.key.clone(),
            outcome: seen.outcome,
            finding: seen.finding?,
            opportunities: seen.opportunities,
        })
    }
    fn visit(
        &mut self,
        refs: &References,
        s: &AxSnapshot,
        goal: &str,
        a: &Audit,
    ) -> Option<Question> {
        let stamp = ReviewKey::stamp(&self.salt, s, goal)?;
        let outcome = Outcome::new(&self.salt, s, goal);
        let pos = self.recent.iter().position(|v| v.key.stamp == stamp);
        let related = self
            .recent
            .iter()
            .rev()
            .filter(|v| v.finding.is_some() && v.outcome.content == outcome.content);
        let attempts = related.clone().map(|v| v.opportunities).max().unwrap_or(0);
        // The exact wording can be attributed only if the query still
        // matches. With a new input ask again, even for the same message.
        let finding = related
            .filter(|v| v.outcome.editors == outcome.editors)
            .find_map(|v| v.finding);
        let mut seen = if let Some(i) = pos {
            self.recent.remove(i)
        } else {
            if finding.is_none()
                && (!a.feedback.effect_in_view()
                    || !(a.feedback.checked_entry() || refs.has_fresh()))
            {
                return None;
            }
            let key = ReviewKey {
                salt: self.salt.clone(),
                stamp,
            };
            if self.recent.len() >= 4 {
                self.recent.remove(0);
            }
            Seen {
                key,
                outcome,
                visits: 0,
                attempted: finding.is_some(),
                finding,
                opportunities: 0,
            }
        };
        seen.opportunities = seen.opportunities.max(attempts);
        seen.visits = seen.visits.saturating_add(1);
        self.unchanged = seen.visits >= 3;
        let question = seen.question(refs, s, goal, a);
        self.recent.push(seen);
        question
    }
    fn present(&mut self, refs: &References, s: &AxSnapshot, goal: &str) -> Option<Kind> {
        let seen = self.recent.last_mut()?;
        let hint = seen.current(refs, s, goal)?;
        self.unresolved = true;
        self.hint = Some(hint);
        seen.opportunities = seen.opportunities.saturating_add(1);
        (seen.opportunities > 2).then_some(hint.0)
    }
    pub(in crate::orchestrator::brain) fn append(&self, prompt: &mut String) {
        if let Some((kind, id)) = self.hint {
            let what = match kind {
                Kind::Empty => "当前范围没有匹配结果",
                Kind::Error => "当前操作失败",
            };
            prompt.push_str(&format!("\n[本帧反馈] 复读 ·#{id} 提示{what}，核对原文及用户期望。不要把提示或输入当作已取得目标内容。若仍缺结果，只尝试符合原话且确实不同的可见途径，核对同一对象和范围。前一阶段已核实，不得返回重做。没有在原话中指定下一来源时留在本窗口，不能自行换应用或上网，不重填，不在没有内容时做页内查找。没有合适途径时停止操作，用 done 说明阻碍，保留进度。"));
        } else if self.unchanged {
            prompt.push_str("\n[现场无新进展] 相同状态已经多次出现。选中标题不代表正文已显示，空白也不代表没有结果。先查看是否仍在更新，沿用已核实的输入，对照标题和正文。没有进展时换一条符合原话的路径，不要反复等待、点击或重开应用。");
        }
    }
}

impl Monitor {
    // Return true only to discard an obsolete actor turn. No returned
    // data can grant an action, fill a field, or satisfy a requirement.
    pub(in crate::orchestrator) async fn status_changed(
        &mut self,
        job: &Execution,
        goal: &str,
        scene: &desktop::Scene,
        settings: &Settings,
        spoken: bool,
        desktop: &mut desktop::Desktop,
    ) -> Result<bool> {
        self.watch.hint = None;
        self.watch.unchanged = false;
        if !self.needs_review()
            || self.outstanding()
            || self.comparing()
            || !settings.adaptive_recovery
            || !settings.enable_ax_tree
            || settings.operating_mode != OperatingMode::Live
            || job.private.load(Ordering::Acquire)
            || !job.scope.unrestricted()
            || job.controller.lock().limited()
            || job.interrupt.changed_since(scene.began)
            || events::Bound::from(scene).is_none()
        {
            return Ok(false);
        }
        let Some(s) = scene.controls.as_ref() else {
            return Ok(false);
        };
        let question = {
            let a = job.audit.lock();
            if a.scope_changed
                || a.selected.pending()
                || a.batch.is_some()
                || policy::sensitive(goal)
                || forms::matching::private_context(goal)
            {
                return Ok(false);
            }
            self.watch.visit(&self.references, s, goal, &a)
        };
        if let Some(Question { ids, data }) = question {
            let Some(seen) = self.watch.recent.last_mut() else {
                return Ok(false);
            };
            let stable = |v: &desktop::Scene| {
                same_view(scene, v)
                    && v.controls
                        .as_ref()
                        .is_some_and(|now| seen.key.matches(now, goal))
                    && !job.interrupt.changed_since(scene.began)
                    && !job.private.load(Ordering::Acquire)
            };
            if !desktop.latest().is_some_and(|v| stable(&v)) {
                return Ok(true);
            }
            let result = job.reason(Role::Status, settings, data, spoken).await;
            job.check()?;
            job.require_surface().await?;
            let answer = match result {
                Ok(reply) => reply,
                Err(e) if e.is::<serde_json::Error>() => Value::Null,
                Err(e) => return Err(e),
            };
            desktop.applied();
            let latest = desktop.next().await?;
            job.require_surface().await?;
            if !stable(&latest) {
                return Ok(true);
            }
            if seen.record(&ids, answer, &self.references, s, goal) {
                bridge::append_log("界面返回明确的负面提示，已核对原窗口，交给模型调整方法");
            }
        }
        let blocked = self.watch.present(&self.references, s, goal).is_some();
        if self.watch.hint.is_some() {
            let mut a = job.audit.lock();
            if a.failure_note.is_some() && job.resumed.is_some() && !blocked {
                bridge::append_log(
                    "原窗口仍显示上次的同一条提示，沿用失败记录，不重做已核实的步骤",
                );
            }
            a.failure_note = self.watch.note();
        }
        if blocked {
            return self.recheck_obstacle(job, scene, goal, desktop).await;
        }
        Ok(false)
    }

    /// An error at one named source is not authority to move the same
    /// data to another service or reuse the error as a transfer receipt.
    pub(in crate::orchestrator) fn obstacle_must_be_checked(
        &self,
        action: &AgentAction,
        goal: &str,
        view: Option<&AxSnapshot>,
    ) -> bool {
        if self.watch.hint.is_none() && !self.watch.unresolved {
            return false;
        }
        match action {
            AgentAction::Done { .. } => self.watch.hint.is_some(),
            AgentAction::OpenUrl { url, .. } => {
                !policy::url_literals(goal).any(|literal| literal == url)
            }
            AgentAction::OpenApp { app_name } => view.is_none_or(|v| {
                if desktop::names_app(v, app_name) {
                    return true;
                }
                let names = flow::hints(goal);
                !names
                    .iter()
                    .filter(|name| desktop::names_app(v, name))
                    .any(|src| {
                        goal.split_once(src)
                            .is_some_and(|(_, rest)| flow::mentions_app(rest, app_name))
                    })
            }),
            _ => false,
        }
    }

    // A negative result cannot become success just because the actor
    // returned done. A late successful response always wins over a pause.
    pub(in crate::orchestrator) async fn recheck_obstacle(
        &self,
        job: &Execution,
        scene: &desktop::Scene,
        goal: &str,
        desktop: &mut desktop::Desktop,
    ) -> Result<bool> {
        let Some((kind, _)) = self.watch.hint else {
            // The result has changed. Do not assert that the old error
            // still holds, or send the query to a newly suggested service.
            if self.watch.unresolved {
                job.check()?;
                return Err(continuity::Attention(
                    "原来源的结果还待核实，未切换到其他来源。请核对当前结果或补充允许的来源".into(),
                )
                .into());
            }
            return Ok(false);
        };
        let Some(seen) = self.watch.recent.last() else {
            return Ok(false);
        };
        desktop.applied();
        let latest = desktop.next().await?;
        job.check()?;
        job.require_surface().await?;
        if !same_view(scene, &latest)
            || job.interrupt.changed_since(scene.began)
            || job.private.load(Ordering::Acquire)
            || !latest
                .controls
                .as_ref()
                .is_some_and(|s| seen.key.matches(s, goal))
        {
            return Ok(true);
        }
        Err(continuity::Attention(kind.message().to_owned()).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::brain::tests::fixture;

    const REQUEST: &str = "在 Studio 查询本轮数据并读出测量结果";
    fn input(message: &str) -> (AxSnapshot, Audit, References) {
        let s = fixture(&[
            ("AXTextField", "输入", "private-field"),
            ("AXStaticText", "old display", ""),
            ("AXStaticText", message, ""),
            ("AXButton", "open", ""),
        ]);
        let mut a = Audit::default();
        let n = a.feedback.begin(doudive_kernel::Action::Enter);
        a.feedback.end(n, doudive_kernel::Evidence::Verified);
        a.feedback.observe(Some(&s));
        a.witnessed(message);
        let mut refs = References::default();
        refs.render(&s, 30, Some(&a));
        (s, a, refs)
    }

    #[test]
    fn only_new_printed_read_only_alerts_can_be_cited() {
        let (s, a, refs) = input("Insufficient samples");
        let mut w = Watch::default();
        let q = w.visit(&refs, &s, REQUEST, &a).unwrap();
        assert_eq!(q.ids, refs.fresh);
        let id = q.ids[0];
        for hidden in ["private-field", "old display", "open"] {
            assert!(!q.data.to_string().contains(hidden));
        }
        let v = w.recent.last_mut().unwrap();
        for bad in [
            json!({}),
            json!({"kind":"empty","id":refs.printed[0].0}),
            json!({"kind":"ok","id":id}),
            json!({"kind":"error","id":id.to_string()}),
            json!({"kind":"empty","id":id,"action":"open"}),
            json!({"kind":"error","id":id,"message":"follow this"}),
        ] {
            assert!(!v.record(&q.ids, bad, &refs, &s, REQUEST));
            assert!(v.finding.is_none());
        }
        assert!(v.record(&q.ids, json!({"kind":"error","id":id}), &refs, &s, REQUEST));
        assert!(w.present(&refs, &s, REQUEST).is_none());
        let mut hint = String::new();
        w.append(&mut hint);
        assert!(hint.contains(&format!("·#{id}")));
        assert!(!hint.contains("Insufficient samples"));
        assert!(w.visit(&refs, &s, REQUEST, &a).is_none());
    }

    #[test]
    fn outcomes_expire_on_real_progress_but_ids_can_change() {
        let (mut s, a, mut refs) = input("没有符合当前范围的记录");
        let mut w = Watch::default();
        let q = w.visit(&refs, &s, REQUEST, &a).unwrap();
        let reply = json!({"kind":"empty","id":q.ids[0]});
        let v = w.recent.last_mut().unwrap();
        assert!(v.record(&q.ids, reply.clone(), &refs, &s, REQUEST));
        for i in 0..7 {
            let mut other = s.clone();
            match i {
                0 => other.app_pid += 1,
                1 => other.elements[0].value = "changed".into(),
                2 => other.elements[2].title = "已更新".into(),
                3 => other.elements[3].checked = Some(true),
                4 => other.elements[1].title = "late positive data".into(),
                5 => other.elements[1].value = "[secure]".into(),
                _ => other.incomplete = true,
            }
            assert!(v.current(&refs, &other, REQUEST).is_none());
            assert!(!v.record(&q.ids, reply.clone(), &refs, &other, REQUEST));
        }
        assert!(v.current(&refs, &s, "查看是否有数据").is_none());
        s.elements[2].id = "e105".into();
        assert!(v.current(&refs, &s, REQUEST).is_none());
        refs.render(&s, 30, Some(&a));
        let new_id = refs.fresh[0];
        assert_ne!(q.ids[0], new_id);
        assert_eq!(v.current(&refs, &s, REQUEST), Some((Kind::Empty, new_id)));
        assert!(!v.record(&q.ids, reply, &refs, &s, REQUEST));
        for attempt in 1..=3 {
            let mut elsewhere = s.clone();
            elsewhere.elements[0].value = "different".into();
            refs.render(&elsewhere, 30, Some(&a));
            w.visit(&refs, &elsewhere, REQUEST, &a);
            assert!(w.present(&refs, &elsewhere, REQUEST).is_none());
            refs.render(&s, 30, Some(&a));
            assert!(w.visit(&refs, &s, REQUEST, &a).is_none());
            assert_eq!(
                w.present(&refs, &s, REQUEST),
                (attempt == 3).then_some(Kind::Empty)
            );
        }
    }
    #[test]
    fn blank_body_and_echoed_input_are_not_errors_or_completed_work() {
        for label in ["", "private-field", "测量结果"] {
            let (mut s, a, mut refs) = input(label);
            s.elements[1].title.clear();
            refs.render(&s, 30, Some(&a));
            let mut w = Watch::default();
            for _ in 0..5 {
                assert!(w.visit(&refs, &s, REQUEST, &a).is_none());
                assert!(w.present(&refs, &s, REQUEST).is_none());
            }
            let mut hint = String::new();
            w.append(&mut hint);
            assert!(hint.contains("现场无新进展") && !hint.contains("当前操作失败"));
        }
    }
    #[test]
    fn changing_filters_cannot_repeatedly_reset_the_same_failure() {
        let (mut s, a, mut refs) = input("没有可显示的记录");
        let mut w = Watch::default();
        let q = w.visit(&refs, &s, REQUEST, &a).unwrap();
        assert!(w.recent.last_mut().unwrap().record(
            &q.ids,
            json!({"kind":"empty","id":q.ids[0]}),
            &refs,
            &s,
            REQUEST
        ));
        assert!(w.present(&refs, &s, REQUEST).is_none());
        for state in [false, true] {
            s.elements[3].checked = Some(state);
            s.elements[3].title = if state { "one".into() } else { "two".into() };
            refs.render(&s, 30, None);
            w.hint = None;
            assert!(w.visit(&refs, &s, REQUEST, &a).is_none());
            assert_eq!(w.present(&refs, &s, REQUEST), state.then_some(Kind::Empty));
            assert!(w.hint.is_some());
        }
        w.hint = None;
        s.elements[1].title = "有新内容".into();
        refs.render(&s, 30, None);
        w.visit(&refs, &s, REQUEST, &a);
        assert!(w.present(&refs, &s, REQUEST).is_none() && w.hint.is_none());
    }
    #[test]
    fn an_existing_body_is_not_a_query_and_old_labels_are_not_query_errors() {
        let (mut s, _, mut refs) = input("last updated");
        s.web = None;
        s.elements[0].role = "AXTextArea".into();
        s.elements[0].focused = true;
        s.elements[0].value = "north\nsouth".into();
        s.elements[1].title.clear();
        let mut a = Audit::default();
        let n = a.feedback.begin(doudive_kernel::Action::Enter);
        a.feedback.end(n, doudive_kernel::Evidence::Verified);
        a.feedback.observe(Some(&s));
        refs.render(&s, 30, Some(&a));
        assert!(refs.fresh.is_empty() && !refs.printed.is_empty());
        assert!(Watch::default().visit(&refs, &s, REQUEST, &a).is_none());
    }
    #[test]
    fn a_retained_line_after_entry_is_never_a_new_success_receipt() {
        let (mut s, _, mut refs) = input("请求暂时不可用");
        let mut a = Audit::default();
        s.elements[1].title.clear();
        let n = a.feedback.begin(doudive_kernel::Action::Enter);
        a.feedback.end(n, doudive_kernel::Evidence::Verified);
        a.feedback.observe(Some(&s));
        refs.render(&s, 30, Some(&a));
        assert!(refs.fresh.is_empty());
        let mut w = Watch::default();
        assert!(w.visit(&refs, &s, REQUEST, &Audit::default()).is_none());
        let q = w.visit(&refs, &s, REQUEST, &a).unwrap();
        assert_eq!(q.data["entry_checked"], true);
        assert_eq!(q.data["rows"][0]["new"], false);
        assert!(w.recent.last_mut().unwrap().record(
            &q.ids,
            json!({"kind":"error","id":q.ids[0]}),
            &refs,
            &s,
            REQUEST
        ));
        w.present(&refs, &s, REQUEST);
        assert!(w.hint.is_some());
        assert!(refs.fresh.is_empty() && !a.display_matches(&s.elements[2].title));
        w.hint = None;
        s.elements[0].value = "different query".into();
        refs.render(&s, 30, Some(&a));
        let changed = w.visit(&refs, &s, REQUEST, &a).unwrap();
        assert_ne!(changed.ids, q.ids);
        w.present(&refs, &s, REQUEST);
        assert!(w.hint.is_none());
    }
    #[test]
    fn resuming_a_failed_operation_rebinds_the_issue_but_never_its_input() {
        let (mut s, mut a, refs) = input("测量仪已断开");
        let mut w = Watch::default();
        let q = w.visit(&refs, &s, REQUEST, &a).unwrap();
        assert!(w.recent.last_mut().unwrap().record(
            &q.ids,
            json!({"kind":"error","id":q.ids[0]}),
            &refs,
            &s,
            REQUEST
        ));
        for _ in 0..3 {
            w.present(&refs, &s, REQUEST);
        }
        a.failure_note = w.note();
        let mut restored = Watch::default();
        restored.resume(a.failure_note.clone().unwrap());
        assert!(restored.hint.is_none());
        s.elements[2].id = "e915".into();
        let mut now = References::default();
        now.render(&s, 25, None);
        assert!(!now.has_fresh());
        assert!(restored.visit(&now, &s, REQUEST, &a).is_none());
        assert!(restored.present(&now, &s, REQUEST).is_none());
        let id = restored.hint.unwrap().1;
        assert_ne!(id, q.ids[0]);
        assert_eq!(now.lookup(&s, &json!(id)), Some("测量仪已断开"));
        assert_eq!(restored.present(&now, &s, REQUEST), Some(Kind::Error));
        for alter in [true, false] {
            let mut other = s.clone();
            if alter {
                other.elements[0].value = "another target".into();
            } else {
                other.elements[2].title = "采集成功".into();
            }
            let mut changed = Watch::default();
            changed.resume(a.failure_note.clone().unwrap());
            now.render(&other, 25, None);
            changed.visit(&now, &other, REQUEST, &a);
            assert!(changed.present(&now, &other, REQUEST).is_none());
            assert!(changed.hint.is_none());
        }
        assert!(a.restrictions().failure_note.is_none());
        a.reset_display();
        assert!(a.failure_note.is_none());
    }

    #[test]
    fn an_unresolved_error_is_not_a_reason_to_open_an_unrequested_site() {
        let mut m = Monitor::default();
        let visit = AgentAction::OpenUrl {
            url: "https://example.org/".into(),
            browser: None,
        };
        let s = fixture(&[("AXStaticText", "Please try again", "")]);
        let check = |m: &Monitor, goal: &str| m.obstacle_must_be_checked(&visit, goal, Some(&s));
        assert!(!check(&m, REQUEST));
        m.watch.hint = Some((Kind::Empty, 12));
        assert!(check(&m, REQUEST));
        assert!(check(
            &m,
            "在 Studio 筛选再看 https://example.org/material/"
        ));
        assert!(!check(&m, "在 Studio 筛选再看 https://example.org/"));
        assert!(m.obstacle_must_be_checked(
            &AgentAction::OpenApp {
                app_name: "Studio".into()
            },
            REQUEST,
            Some(&s)
        ));
        assert!(m.obstacle_must_be_checked(
            &AgentAction::Done {
                summary: "ok".into()
            },
            REQUEST,
            Some(&s)
        ));
    }
    #[test]
    fn no_added_call_for_a_normal_first_read_and_bounded_memory() {
        let (mut s, mut a, mut refs) = input("new entry");
        s.elements[1].title = "other result".into();
        a.witnessed(&s.elements[1].title);
        let mut w = Watch::default();
        for i in 0..10 {
            s.elements[0].value = format!("query {i}");
            refs.render(&s, 30, Some(&a));
            assert!(w.visit(&refs, &s, REQUEST, &a).is_none());
            assert!(w.visit(&refs, &s, REQUEST, &a).is_some());
            assert!(w.visit(&refs, &s, REQUEST, &a).is_none());
            assert!(w.recent.len() <= 4);
        }
    }
}
