//! Determine the relation between two stages without seeing the second
//! window. A pre-existing result may be relevant, but opening it cannot
//! by itself prove that the requested item was found. This module can
//! request another observation or reject completion. It cannot issue input.
use super::*;
use doudive_ark::responses::Role;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Derived,
    Changed,
    Independent,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    kind: Kind,
    #[serde(default)]
    reference: String,
    #[serde(default)]
    expected: String,
    #[serde(default)]
    subject: String,
}

#[derive(Debug, PartialEq)]
enum Check {
    Term(String),
    NewResult,
    Independent,
}

impl Check {
    // Only a short plain value may be echoed as a hypothesis. The model
    // cannot nominate an application, an action, or any new permission.
    fn parse(next: &str, destination: &str, data: Value) -> Self {
        let Ok(d) = serde_json::from_value::<Decision>(data) else {
            return Self::NewResult;
        };
        let span = !destination.is_empty()
            && d.reference.contains(destination)
            && d.reference.trim() != destination
            && d.reference.chars().count() <= 180
            && !d.reference.chars().any(char::is_control)
            && next.matches(&d.reference).count() == 1;
        match d.kind {
            // Mere mention of an app is not evidence that its input
            // can be determined without the previous stage. A claim of
            // independence requires a separate verbatim subject there.
            Kind::Independent
                if d.expected.is_empty()
                    && span
                    && witness::quote_allowed(&d.subject)
                    && !destination.contains(&d.subject)
                    && !d.subject.contains(destination)
                    && d.reference
                        .split(destination)
                        .any(|piece| piece.contains(&d.subject))
                    && d.subject.chars().any(char::is_alphanumeric) =>
            {
                Self::Independent
            }
            Kind::Derived
                if span
                    && d.subject.is_empty()
                    && !d.reference.contains(&d.expected)
                    && flow::safe_display(&d.expected)
                    && d.expected.chars().count() <= 40
                    && d.expected
                        .chars()
                        .all(|c| c.is_alphanumeric() || " -'".contains(c))
                    && d.expected.chars().any(char::is_alphanumeric)
                    && !forms::matching::sensitive(&d.expected)
                    && !d
                        .expected
                        .split(|c: char| !c.is_ascii_digit())
                        .any(|n| n.len() >= 4) =>
            {
                Self::Term(d.expected)
            }
            _ => Self::NewResult,
        }
    }
}

// Preserve token boundaries. A prefix, a decimal fragment, or the
// last few digits of an unrelated identifier are not a match.
fn contains(label: &str, term: &str) -> bool {
    let value = label.to_lowercase();
    let target = term.to_lowercase();
    if value == target {
        return true;
    }
    let separator = |c: char| c.is_whitespace() || "()（）[]【】,，：:|“”·、".contains(c);
    !target.chars().any(|c| c.is_ascii_digit())
        && value.match_indices(&target).any(|(i, _)| {
            let rest = &value[i + target.len()..];
            (i == 0 || value[..i].ends_with(separator))
                && (rest.is_empty() || rest.starts_with(separator))
        })
}

pub(super) struct Expectation {
    index: usize,
    check: Check,
}

// A verified application change can occur without a usable plan. Retain
// only the source and destination names and refer to the revocable visit.
// The planner must not see the destination's current contents.
pub(super) struct Transition {
    from: String,
    to: String,
    check: Option<Check>,
}

// Both a planned pair and a switch discovered on screen can provide
// the same narrow evidence. No screenshot or editor content is forwarded.
#[derive(PartialEq, Debug)]
struct Link<'a> {
    index: Option<usize>,
    from: &'a str,
    to: &'a str,
    actual: &'a [String],
}

impl Link<'_> {
    fn request(&self, goal: &str) -> Value {
        json!({"previous": self.from, "actual": self.actual, "destination": self.to, "next": goal})
    }
}

impl Audit {
    pub(super) fn bind_transition(&mut self, from: &str, to: &str) {
        self.transition = None;
        if from.eq_ignore_ascii_case(to)
            || !self.visits.has_content(from)
            || !planner::app_name(to)
            || self.guide.adjacent().is_some()
            || self.guide.pending(&self.visits).is_some_and(|s| {
                s.app.eq_ignore_ascii_case(to) && s.buttons && !s.display.is_empty()
            })
        {
            return;
        }
        if self.guide.reviewing_prior(from, to, &self.visits) {
            bridge::append_log("回访已查阅的前段窗口，撤销旧引用，按原要求重新核对");
            return;
        }
        self.transition = Some(Transition {
            from: from.to_owned(),
            to: to.to_owned(),
            check: None,
        });
    }

    pub(super) fn can_leave_transition(&self, source: &str, labels: &[String]) -> bool {
        !self
            .transition
            .as_ref()
            .is_some_and(|t| t.to.eq_ignore_ascii_case(source))
            || self.unmatched_result(labels).is_none()
    }

    fn current_check(&self) -> Option<&Check> {
        if let Some(t) = &self.transition {
            if self.visits.has_content(&t.from) {
                // Missing, unsafe or invalid predictions can never validate a
                // restored page. Do not issue input to manufacture a change.
                return Some(t.check.as_ref().unwrap_or(&Check::NewResult));
            }
        }
        let (i, _, _) = self.guide.adjacent()?;
        self.dependency
            .as_ref()
            .filter(|d| d.index == i)
            .map(|d| &d.check)
    }
    fn link(&self) -> Option<Link<'_>> {
        if let Some(t) = &self.transition {
            return Some(Link {
                index: None,
                from: &t.from,
                to: &t.to,
                actual: self.visits.content(&t.from)?,
            });
        }
        let (index, source, next) = self.guide.adjacent()?;
        if source.app.is_empty()
            || next.app.is_empty()
            || forms::matching::sensitive(&source.display)
        {
            return None;
        }
        Some(Link {
            index: Some(index),
            from: &source.app,
            to: &next.app,
            actual: std::slice::from_ref(&source.display),
        })
    }
    pub(super) fn destination(&self) -> Option<&str> {
        self.link().map(|link| link.to)
    }
    // Only previously established evidence can name a derived value.
    // A matching token in an untouched part of an editor is insufficient.
    pub(super) fn edit_terms(&self, source: Option<&str>) -> Vec<&str> {
        let Some(link) = self
            .link()
            .filter(|link| source.is_some_and(|s| s.eq_ignore_ascii_case(link.to)))
        else {
            return Vec::new();
        };
        match self.current_check() {
            Some(Check::Term(term)) => vec![term],
            Some(Check::NewResult) => link
                .actual
                .iter()
                .filter(|v| flow::safe_display(v))
                .map(String::as_str)
                .collect(),
            _ => Vec::new(),
        }
    }
    pub(super) fn revision_fulfills(&self, actual: Option<&str>, source: Option<&str>) -> bool {
        actual.is_some_and(|v| self.edit_terms(source).contains(&v))
    }
    fn set_check(&mut self, index: Option<usize>, check: Check) {
        if let Some(index) = index {
            self.dependency = Some(Expectation { index, check });
        } else if let Some(t) = self.transition.as_mut() {
            t.check = Some(check);
        }
    }
    // Never steer an actor into typing a speculative value. The actor
    // already has the original request and verified prior receipts.
    pub(super) fn append_dependency(&self, prompt: &mut String) {
        if matches!(
            self.current_check(),
            Some(Check::Term(_) | Check::NewResult)
        ) {
            prompt.push_str("\n[跨窗口核对] 请依据原话和前段实际结果独立判断本轮对象，按要求核实结果。修订用原文位置及修改回执核对，已核实就申请结束。查阅需当前对象及其对应正文，不要用上次任务的旧内容、输入框或候选列表代替查阅结果。已有正确结果就用 observed_ids 引用对象与正文，不要重复填写或点击。");
        }
    }
    // A second opinion may challenge a mistaken prediction only when
    // a short value has both a verified replacement and a new read-only
    // occurrence. It must also be accompanied by a distinct fresh quote.
    // An unrelated page, a search box, or a restored label is insufficient.
    fn counterexample<'a>(&self, source: &str, labels: &'a [String]) -> Option<&'a str> {
        if self.rechecked
            || !matches!(self.current_check(), Some(Check::Term(_)))
            || self.unmatched_result(labels).is_none()
            || !self.destination()?.eq_ignore_ascii_case(source)
        {
            return None;
        }
        let candidate = labels
            .iter()
            .find(|v| self.matches_entry(v) && self.display_matches(v))?;
        (labels
            .iter()
            .any(|v| !v.eq_ignore_ascii_case(candidate) && self.display_matches(v))
            && witness::quote_allowed(candidate))
        .then_some(candidate)
        .map(String::as_str)
    }
    pub(super) fn unmatched_result(&self, labels: &[String]) -> Option<&'static str> {
        match self.current_check()? {
            Check::Term(v) if !labels.iter().any(|line|contains(line,v))=>Some("此刻未引用到本轮推导的对应对象。检查是否误用了其他任务的内容，引用目标和实际结果。若已匹配则仅补读证据，无需重复操作。"),
            Check::NewResult if !labels.iter().any(|v|self.display_matches(v))=>Some("缺少与本轮操作对应的新结果，不能用打开窗口时已有的记录交差。核对原要求，已完成的操作不要重做。"),
            _=>None
        }
    }
}

impl Execution {
    pub(super) async fn prepare_dependency(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
    ) -> Result<bool> {
        self.evaluate_link(goal, settings, spoken, None).await
    }

    // A correction is not a new action or an approval to finish. Even the
    // corrected value still goes through full review and another live read.
    pub(super) async fn evaluate_link(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
        challenge: Option<&witness::Witness>,
    ) -> Result<bool> {
        let (index, destination, input) = {
            let mut audit = self.audit.lock();
            if challenge.is_none()
                && audit
                    .transition
                    .as_ref()
                    .map_or_else(|| audit.current_check().is_some(), |t| t.check.is_some())
            {
                return Ok(false);
            }
            let Some(link) = audit.link() else {
                return Ok(false);
            };
            if self.private.load(Ordering::Acquire)
                || policy::sensitive(goal)
                || forms::matching::private_context(goal)
            {
                return Ok(false);
            }
            let index = link.index;
            let destination = link.to.to_owned();
            let mut input = link.request(goal);
            if let Some(proof) = challenge {
                let Some(key) = proof
                    .quoted_source()
                    .and_then(|name| audit.counterexample(name, proof.labels()))
                else {
                    return Ok(false);
                };
                input["candidate"] = json!(key);
                audit.rechecked = true;
            }
            (index, destination, input)
        };
        let answer = self.reason(Role::Dependency, settings, input, spoken).await;
        self.check()?;
        self.require_surface().await?;
        let check = match answer {
            Ok(data) => Check::parse(goal, &destination, data),
            Err(e) if e.is::<serde_json::Error>() => Check::NewResult,
            Err(e) => return Err(e),
        };
        let mut audit = self.audit.lock();
        if audit
            .link()
            .is_none_or(|l| l.index != index || l.to != destination)
        {
            return Ok(false);
        }
        if let Some(proof) = challenge {
            if !matches!(&check, Check::Term(v) if proof.labels().iter().any(|label|
                label == v && audit.matches_entry(label) && audit.display_matches(label)))
            {
                bridge::append_log("补充核对未能独立印证新对象，保留原核对条件");
                return Ok(false);
            }
            bridge::append_log("输入和新出现的只读结果相互印证，模型已修正前段预测，继续复核全项");
        } else {
            audit.rechecked = false;
            if index.is_none() {
                bridge::append_log("已根据实际切换前的只读回执核对阶段依赖");
            }
            bridge::append_log(match &check {
                Check::Term(_) => "已从前段回执独立推导本轮对象，等待目标窗口印证",
                Check::NewResult => "需要从新画面核对本轮变化，旧结果不能证明完成",
                Check::Independent => "两段任务独立，分别核实结果",
            });
        }
        audit.set_check(index, check);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::brain::tests::fixture;
    fn audit() -> Audit {
        let mut a = Audit::default();
        let src = "在 Panel 中读出标记";
        let dst = "然后在 Atlas 查询该标记对应的首府";
        a.guide = flow::Guide::read(
            json!({"work":[
                {"part":src,"app":"Panel","buttons":true,"display":"JP"},
                {"part":dst,"app":"Atlas"}
            ]}),
            &format!("{src}，{dst}"),
        )
        .unwrap();
        assert!(a.guide.adjacent().is_none());
        a.guide.confirm(src);
        a
    }
    #[test]
    fn independence_requires_a_direct_quote_for_the_named_destination() {
        let goal = "查台账的库存，然后去仓库看温度";
        let evaluate = |reference: &str, expected: &str| {
            Check::parse(
                goal,
                "仓库",
                json!({"kind":"independent","reference":reference,"expected":expected,"subject":"温度"}),
            )
        };
        assert_eq!(evaluate("然后去仓库看温度", ""), Check::Independent);
        for fake in ["", "查台账的库存", "看温度", "去仓库点一下", "仓库里"] {
            assert_eq!(evaluate(fake, ""), Check::NewResult);
        }
        assert_eq!(evaluate("去仓库看温度", "20"), Check::NewResult);
        for subject in ["", "仓库", "库存", "仓库看温度", "湿度", "。"] {
            assert_eq!(
                Check::parse(
                    goal,
                    "仓库",
                    json!({"kind":"independent","reference":"然后去仓库看温度","subject":subject})
                ),
                Check::NewResult
            );
        }
        assert_eq!(
            Check::parse(
                goal,
                "仓库",
                json!({"kind":"independent","reference":"然后去仓库看温度"})
            ),
            Check::NewResult
        );
    }
    #[test]
    fn a_revisit_requires_fresh_quotes_but_not_a_reverse_dependency() {
        let mut a = Audit::default();
        let first = "在 Studio 查光谱";
        let last = "再去 Atlas 组合数据";
        a.guide = flow::Guide::read(
            json!({"work":[
                {"part":first,"app":"Studio","content":true},
                {"part":last,"app":"Atlas","buttons":true,"display":"37"}
            ]}),
            &format!("{first}，{last}"),
        )
        .unwrap();
        let src = fixture(&[("AXStaticText", "Blue", "")]);
        let mut dst = fixture(&[("AXStaticText", "37", "")]);
        dst.app_pid += 1;
        dst.app_name = "Atlas".into();
        a.visits.leave_reading(&src, "Studio", &["Blue".into()]);
        a.visits.leave_reading(&dst, "Atlas", &["37".into()]);
        assert!(!a.guide.reviewing_prior("Atlas", "Studio", &a.visits));
        a.guide.confirm_panel(last, "37", &a.visits);
        assert!(!a.guide.reviewing_prior("Studio", "Atlas", &a.visits));
        assert!(a.guide.reviewing_prior("Atlas", "Studio", &a.visits));
        a.bind_transition("Atlas", "Studio");
        assert!(a.link().is_none());
        a.observe(&src, first);
        assert!(!a.visits.has_content("Studio"));
        assert!(!a.display_matches("Blue"));
        assert_eq!(a.guide.missing_read(&a.visits, None), Some(first));
        assert!(a.guide.missing_read(&a.visits, Some("Studio")).is_none());
        a.bind_transition("Atlas", "Studio");
        assert_eq!(a.current_check(), Some(&Check::NewResult));
        a.visits.leave_reading(&src, "Studio", &["Blue".into()]);
        a.guide = flow::Guide::read(
            json!({"work":[
                {"part":first,"app":"Studio","content":true},
                {"part":last,"app":"Atlas","content":true},
                {"part":"再去 Studio 查询组合结果","app":"Studio","content":true}
            ]}),
            &format!("{first}，{last}，再去 Studio 查询组合结果"),
        )
        .unwrap();
        assert!(!a.guide.reviewing_prior("Atlas", "Studio", &a.visits));
        a.bind_transition("Atlas", "Studio");
        assert_eq!(a.current_check(), Some(&Check::NewResult));
    }
    #[test]
    fn a_live_transition_binds_even_when_the_original_plan_was_unusable() {
        let mut a = Audit::default();
        let source = fixture(&[
            ("AXStaticText", "Status", ""),
            ("AXStaticText", "JP", ""),
            ("AXTextField", "filter", "private-query"),
        ]);
        let mut other = fixture(&[("AXStaticText", "Oslo", ""), ("AXStaticText", "Norway", "")]);
        other.app_pid += 1;
        other.app_name = "Atlas".into();
        a.visits
            .leave_reading(&source, "Studio", &["Status".into(), "JP".into()]);
        a.bind_transition("Studio", "Atlas");
        a.observe(&other, "");
        assert_eq!(a.guide.len(), 0);
        assert_eq!(a.current_check(), Some(&Check::NewResult));
        assert!(a
            .unmatched_result(&["Oslo".into(), "Norway".into()])
            .is_some());
        assert!(!a.can_leave_transition("Atlas", &["Oslo".into()]));
        let mut text = String::new();
        a.visits.append(&mut text);
        assert!(text.contains("JP") && !text.contains("private-query"));
        let check = Check::parse(
            "Read the code in Studio and find its capital in Atlas",
            "Atlas",
            json!({"kind":"derived","reference":"find its capital in Atlas","expected":"Tokyo"}),
        );
        a.transition.as_mut().unwrap().check = Some(check);
        assert!(a
            .unmatched_result(&["Oslo".into(), "Norway".into()])
            .is_some());
        assert!(a.unmatched_result(&["Tokyo".into()]).is_none());
        assert!(a.can_leave_transition("Atlas", &["Tokyo".into()]));
        // Observing the source again revokes the transition, even if the
        // same page has a label that still looks like a derived value.
        a.observe(&source, "");
        assert!(a.current_check().is_none());
        assert!(!a.visits.has_content("Studio"));
    }
    #[test]
    fn reconsideration_needs_a_verified_input_and_two_distinct_changes_in_the_destination() {
        let mut a = audit();
        a.set_check(Some(1), Check::Term("unexpected".into()));
        let mut s = fixture(&[
            ("AXTextField", "Lookup", ""),
            ("AXStaticText", "Earlier", ""),
            ("AXStaticText", "Weather", ""),
        ]);
        s.app_name = "Atlas".into();
        a.observe(&s, "");
        let action = AgentAction::Fill {
            x: 150.,
            y: 100.,
            target: "Lookup".into(),
            content: "Tokyo".into(),
            replace: true,
        };
        let n = a.begin_feedback(doudive_kernel::Action::Enter);
        a.end_feedback(n, doudive_kernel::Evidence::Verified, None);
        a.committed(&action, "");
        let rows = ["Tokyo".into(), "Kanto".into()];
        s.elements[0].value = "Tokyo".into();
        a.observe(&s, "");
        assert!(a.counterexample("Atlas", &rows).is_none());
        s.elements[1].title = "Tokyo".into();
        a.observe(&s, "");
        assert!(a
            .counterexample("Atlas", &["Tokyo".into(), "Weather".into()])
            .is_none());
        s.elements[2].title = "Kanto".into();
        a.observe(&s, "");
        assert!(a.counterexample("Atlas", &rows[..1]).is_none());
        assert!(a
            .counterexample("Atlas", &["Tokyo".into(), "Tokyo".into()])
            .is_none());
        assert!(a.counterexample("Atlas", &["Kanto".into()]).is_none());
        assert!(a.counterexample("Chart", &rows).is_none());
        assert_eq!(a.counterexample("Atlas", &rows), Some("Tokyo"));
        assert!(a.unmatched_result(&rows).is_some());
        a.rechecked = true;
        assert!(a.counterexample("Atlas", &rows).is_none());
        a.rechecked = false;
        a.reset_display();
        assert!(a.counterexample("Atlas", &rows).is_none());
    }
    #[test]
    fn a_fresh_source_and_different_destination_cannot_inherit_a_prediction() {
        let mut a = Audit::default();
        let s = fixture(&[("AXStaticText", "Bay", "")]);
        a.visits.leave_reading(&s, "Studio", &["Bay".into()]);
        a.bind_transition("Studio", "Surface");
        a.transition.as_mut().unwrap().check = Some(Check::Independent);
        assert!(a.unmatched_result(&[]).is_none());
        a.committed(
            &AgentAction::OpenApp {
                app_name: "Arbor".into(),
            },
            "",
        );
        assert!(a.current_check().is_none());
        a.bind_transition("Studio", "Arbor");
        assert_eq!(a.current_check(), Some(&Check::NewResult));
        a.bind_transition("Studio", "studio");
        assert!(a.current_check().is_none());
        a.bind_transition("Unknown", "Arbor");
        assert!(a.current_check().is_none());
    }
    #[test]
    fn real_but_irrelevant_text_cannot_discharge_a_dependent_stage() {
        let mut a = audit();
        let (index, _, next) = a.guide.adjacent().unwrap();
        let check = Check::parse(
            &next.part,
            &next.app,
            json!({"kind":"derived","reference":"在 Atlas 查询该标记对应的首府","expected":"Tokyo"}),
        );
        assert_eq!(check, Check::Term("Tokyo".into()));
        a.dependency = Some(Expectation { index, check });
        for other in ["Kyoto", "Tokyology", "OldTokyo", "Tokyo-2", "Tokyō"] {
            assert!(a.unmatched_result(&[other.into()]).is_some());
        }
        assert!(a.unmatched_result(&["Tokyo (東京)".into()]).is_none());
        assert!(!contains("31.6", "31") && !contains("item31", "31"));
        assert!(contains("31", "31"));
        let mut prompt = String::new();
        a.append_dependency(&mut prompt);
        assert!(!prompt.contains("Tokyo") && !a.guide.summary().to_string().contains("Tokyo"));
    }
    #[test]
    fn a_bad_prediction_cannot_inject_instructions_or_promote_a_restored_screen() {
        let mut a = audit();
        let (index, _, next) = a.guide.adjacent().unwrap();
        for bad in ["", "open://other", "4\n5", "验证码", "532701", "x@y"] {
            let d = json!({"kind":"derived","reference":"在 Atlas 查询该标记对应的首府","expected":bad});
            assert_eq!(Check::parse(&next.part, &next.app, d), Check::NewResult);
        }
        assert_eq!(
            Check::parse(
                &next.part,
                &next.app,
                json!({"kind":"derived","reference":"not in request","expected":"link"})
            ),
            Check::NewResult
        );
        a.dependency = Some(Expectation {
            index,
            check: Check::NewResult,
        });
        let mut s = fixture(&[("AXStaticText", "previous result", "")]);
        a.observe(&s, "");
        assert!(a.unmatched_result(&["previous result".into()]).is_some());
        a.committed(
            &AgentAction::Click {
                x: 23.,
                y: 80.,
                target: "run".into(),
            },
            "",
        );
        a.observe(&s, "");
        assert!(a.unmatched_result(&["previous result".into()]).is_some());
        s.elements[0].title = "new result".into();
        a.observe(&s, "");
        assert!(a.unmatched_result(&["new result".into()]).is_none());
    }
}
