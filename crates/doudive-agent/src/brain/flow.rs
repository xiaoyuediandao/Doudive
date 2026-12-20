//! An open-ended job can have a checklist even when no native recipe
//! covers it. A checklist is not a tool request. Keep only exact pieces
//! of the user's goal. Replans and window changes cannot replace them.
use super::*;
use doudive_macos_sys::AxSnapshot;
use serde_json::json;

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Stage {
    pub part: String,
    pub app: String,
    #[serde(default)]
    pub display: String,
    #[serde(default)]
    pub buttons: bool,
    // A request to inspect content is a requirement for proof. It can
    // never authorize a control, keyboard shortcut or application switch.
    #[serde(default)]
    pub content: bool,
    // Advisory only. This can restrict available operations in an
    // existing body. It cannot grant a target, edit or completion.
    #[serde(default)]
    pub revision: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Guide {
    work: Vec<Stage>,
    #[serde(skip)]
    confirmed: Vec<bool>,
}

fn separators(c: char) -> bool {
    c.is_whitespace() || "。！；、，,;!".contains(c)
}

/// Use the same local alias resolution for a data handoff and a later
/// resume. A partial bundle name inside a longer word is not a request.
pub(in crate::orchestrator) fn mentions_app(goal: &str, name: &str) -> bool {
    if !planner::app_name(name) {
        return false;
    }
    let system = bridge::system_app_name(name);
    hints(goal).iter().any(|n| {
        n.eq_ignore_ascii_case(name)
            || system
                .as_ref()
                .is_some_and(|base| bridge::system_app_name(n).as_ref() == Some(base))
    })
}

/// Deduplicate localized and canonical names, ignoring shorter strings
/// embedded inside other names. A hint is not an instruction to open.
pub(super) fn hints(goal: &str) -> Vec<String> {
    let mut names = bridge::app_mentions(goal)
        .into_iter()
        .filter(|n| planner::app_name(n))
        .filter_map(|n| {
            let identity = bridge::system_app_name(&n)
                .or_else(|| bridge::running_native_pid(&n).map(|pid| format!("pid:{pid}")))?;
            let edge = |c: char| c.is_ascii_alphanumeric() || "_-./".contains(c);
            let offset = goal.match_indices(&n).find_map(|(i, _)| {
                (!goal[..i].ends_with(edge) && !goal[i + n.len()..].starts_with(edge)).then_some(i)
            })?;
            Some((offset, n, identity))
        })
        .collect::<Vec<_>>();
    names.sort_by_key(|(i, n, _)| (*i, std::cmp::Reverse(n.len())));
    let mut used = std::collections::HashSet::new();
    let mut end = 0;
    names
        .into_iter()
        .filter_map(|(i, n, identity)| {
            if i < end {
                return None;
            }
            end = i + n.len();
            used.insert(identity).then_some(n)
        })
        .collect()
}

impl Guide {
    /// Let the model group adjacent pieces by number when verbatim copying
    /// is unreliable. The application owns the text, including whitespace,
    /// qualifiers and punctuation. A boundary by itself authorizes nothing.
    pub fn pieces(goal: &str) -> Vec<&str> {
        if goal.contains(['“', '”', '「', '」', '"', '\'', '《', '》', '`', '/']) {
            return Vec::new();
        }
        let pieces: Vec<_> = goal
            .split_inclusive(['，', '。', '；', '！', ';', ',', '!', '\n'])
            .collect();
        if (2..=24).contains(&pieces.len())
            && pieces
                .iter()
                .all(|v| !v.trim_matches(separators).is_empty())
        {
            pieces
        } else {
            Vec::new()
        }
    }
    /// A second request should not depend on the model transcribing the
    /// very words it failed to copy. Quoted data, paths and unsplittable
    /// input can be labeled as one opaque span for a single known app.
    /// Never use this to bind different programs to a shared stage.
    pub fn retry_pieces<'a>(goal: &'a str, names: &[String]) -> Vec<&'a str> {
        if names.is_empty() || goal.trim_matches(separators).is_empty() {
            return Vec::new();
        }
        let pieces = Self::pieces(goal);
        if pieces.is_empty() && names.len() == 1 {
            vec![goal]
        } else {
            pieces
        }
    }
    pub fn materialize(mut value: Value, pieces: &[&str], names: &[String]) -> Option<Value> {
        let work = value.get_mut("work")?.as_array_mut()?;
        if work.is_empty() || work.len() > 12 {
            return None;
        }
        let mut previous = None::<String>;
        let mut start = 0;
        for stage in work {
            let item = stage.as_object_mut()?;
            if !pieces.is_empty() {
                let end = usize::try_from(item.remove("through")?.as_u64()?).ok()?;
                if item.contains_key("part") || end <= start || end > pieces.len() {
                    return None;
                }
                item.insert("part".into(), Value::String(pieces[start..end].concat()));
                start = end;
            } else if item.contains_key("through") {
                return None;
            }
            let part = item.get("part")?.as_str()?;
            let app = item.get("app")?.as_str()?;
            // Both encodings can echo an app into a qualifier. Only
            // remove a repeated, locally known name. Do not transfer a
            // prediction or discard any text. read() verifies every byte
            // of the clauses against the user's original request.
            if !app.is_empty() && !part.contains(app) {
                if previous.as_deref() != Some(app)
                    || !names.iter().any(|name| name == app)
                    || item.get("buttons")?.as_bool()?
                    || !item.get("display")?.as_str()?.is_empty()
                    || names.iter().any(|name| part.contains(name.as_str()))
                {
                    return None;
                }
                item.insert("app".into(), json!(""));
            } else {
                previous = Some(app.to_owned());
            }
            // A number here is only a model prediction. Readback is still
            // mandatory before it can appear in any receipt.
            if let Some(display) = item.get_mut("display").filter(|d| d.is_number()) {
                *display = Value::String(display.to_string());
            }
        }
        (start == pieces.len()).then_some(value)
    }

    /// The planner can omit an application field. Only recover it from
    /// the user's own explicit opening clause and local identities.
    pub fn bind_openings(&mut self, names: &[String]) {
        for stage in &mut self.work {
            if stage.app.is_empty() {
                if let Some(open) = Stage::explicit(&stage.part, names) {
                    stage.app = open.app;
                }
            }
        }
    }
    /// Do not accelerate a merged stage that contains a second app.
    /// Ambiguous mentions can always be handled by the screen actor.
    pub fn separates(&self, names: &[String]) -> bool {
        names.len() < 2
            || self.work.iter().all(|s| {
                names
                    .iter()
                    .filter(|n| s.part.contains(n.as_str()))
                    .nth(1)
                    .is_none()
            })
    }
    pub fn predictable(&self) -> usize {
        self.work
            .iter()
            .filter(|w| w.buttons && !w.display.is_empty() && !w.app.is_empty())
            .count()
    }
    pub fn read(value: Value, goal: &str) -> Option<Self> {
        let mut guide = serde_json::from_value::<Self>(value).ok()?;
        if !(1..=12).contains(&guide.work.len()) || policy::sensitive(goal) {
            return None;
        }
        let mut rest = goal;
        for stage in &mut guide.work {
            let part = stage.part.trim_matches(separators);
            if part.is_empty()
                || !stage.app.is_empty()
                    && (!planner::app_name(&stage.app) || !part.contains(&stage.app))
            {
                return None;
            }
            rest = rest.trim_start_matches(separators).strip_prefix(part)?;
            stage.part = part.to_owned();
            // This is a prediction, never a fact or a tool argument.
            if stage.content || stage.revision {
                stage.buttons = false;
            }
            if !stage.buttons || !safe_display(&stage.display) {
                stage.display.clear();
            }
        }
        if !rest.trim_matches(separators).is_empty() {
            return None;
        }
        guide.confirmed = vec![false; guide.work.len()];
        Some(guide)
    }
    pub fn len(&self) -> usize {
        self.work.len()
    }
    /// Negative evidence only. A complete list of explicitly named apps
    /// lets us challenge a guessed name. An open-ended stage may require
    /// another tool. Do not require a name from a fixed catalogue.
    pub(super) fn guessed_destination(&self, name: &str) -> bool {
        let folded = name.to_ascii_lowercase();
        self.work.len() > 1
            && self.work.iter().all(|stage| {
                !stage.app.is_empty() && !stage.part.to_ascii_lowercase().contains(&folded)
            })
            && bridge::system_app_name(name).is_none()
            && bridge::running_native_pid(name).is_none()
    }
    pub fn first(&self) -> Option<&Stage> {
        self.work
            .iter()
            .zip(&self.confirmed)
            .find_map(|(s, done)| (!done).then_some(s))
    }
    /// Only the original first stage can identify an entry point. A later
    /// pending stage is never a reason to discard a completed handoff.
    pub(super) fn entry_app(&self) -> Option<&str> {
        let app = self.work.first()?.app.as_str();
        (!app.is_empty() && !self.confirmed.iter().any(|done| *done)).then_some(app)
    }
    /// An empty guide means no plan, not a completed plan. A handoff
    /// can mark a later panel as verified while a prior stage is pending.
    pub fn final_display(&self) -> Option<&str> {
        let end = self.work.last()?;
        (self.confirmed.len() == self.work.len()
            && self.confirmed.iter().all(|ok| *ok)
            && safe_display(&end.display))
        .then_some(end.display.as_str())
    }
    /// Only a candidate for independent review. Earlier read-only stages
    /// still need actual, non-revoked receipts and reviewer acceptance.
    pub(super) fn display_for_review(&self, visits: &witness::Visits) -> Option<&Stage> {
        let last = self.work.last()?;
        (last.buttons
            && !last.app.is_empty()
            && safe_display(&last.display)
            && self.confirmed.last() == Some(&true)
            && visits.has_prior_state()
            && self.pending_index(visits).is_none())
        .then_some(last)
    }
    // A name from the user's own stage, never the title of a background
    // window. A single program can implement several requested stages.
    pub fn source_app(&self, s: &AxSnapshot) -> Option<&str> {
        self.work
            .iter()
            .map(|w| w.app.as_str())
            .find(|app| !app.is_empty() && desktop::names_app(s, app))
    }
    pub(super) fn revising(&self, s: &AxSnapshot, goal: &str) -> bool {
        if let Some(name) = self
            .source_app(s)
            .filter(|name| self.state_stage(name).is_some())
        {
            return self.review_edit(name);
        }
        self.work.len() <= 1
            && (self.first().is_some_and(|w| w.revision) || document::requested(goal))
    }
    /// A prediction is not a source. A preceding stage becomes a
    /// possible source only after independently verifying its display.
    pub fn adjacent(&self) -> Option<(usize, &Stage, &Stage)> {
        let index = self.confirmed.iter().position(|v| !*v)?;
        let source = self.work.get(index.checked_sub(1)?)?;
        let next = self.work.get(index)?;
        (self.needs_result()
            && !next.buttons
            && safe_display(&source.display)
            && source.app != next.app)
            .then_some((index, source, next))
    }
    /// An observed transition carries data into the adjacent stage. It
    /// does not certify that the earlier stage met every user constraint.
    pub fn following(&self, source: &AxSnapshot) -> Option<Stage> {
        let i = self.confirmed.iter().position(|v| !*v)?;
        let prev = self.work.get(i)?;
        if !prev.app.is_empty() && !desktop::names_app(source, &prev.app) {
            return None;
        }
        let next = self.work.get(i + 1)?;
        (!self.confirmed[i + 1] && next.display.is_empty()).then(|| next.clone())
    }
    pub fn confirm_panel(&mut self, part: &str, value: &str, visits: &witness::Visits) {
        if let Some(i) = self.pending_index(visits) {
            if self.work[i].part == part && self.work[i].buttons && safe_display(value) {
                self.confirmed[i] = true;
                return;
            }
        }
        let Some(i) = self.confirmed.iter().position(|v| !*v) else {
            return;
        };
        if self.work[i].part == part {
            self.confirm(part);
        } else if self.work.get(i + 1).is_some_and(|v| v.part == part)
            && !self.confirmed[i + 1]
            && safe_display(value)
        {
            self.work[i + 1].display = value.to_owned();
            self.confirmed[i + 1] = true;
        }
    }
    pub fn confirm(&mut self, part: &str) {
        if let Some(i) = self.confirmed.iter().position(|v| !*v) {
            if self.work[i].part == part {
                self.confirmed[i] = true;
            }
        }
    }
    pub fn needs_result(&self) -> bool {
        self.confirmed.iter().any(|v| *v)
            && self.first().is_some_and(|stage| {
                !stage.app.is_empty()
                    && !planner::app_list(&stage.part, std::slice::from_ref(&stage.app))
            })
    }
    pub fn summary(&self) -> Value {
        Value::Array(
            self.work
                .iter()
                .zip(&self.confirmed)
                .enumerate()
                .map(|(i, (s, ok))| {
                    let mut item =
                        json!({"id":i+1,"part":s.part,"app":s.app,"verified_display":ok});
                    if s.content {
                        item["requires_content"] = json!(true);
                    }
                    if s.revision {
                        item["requires_revision"] = json!(true);
                    }
                    if *ok && safe_display(&s.display) {
                        item["actual"] = json!(s.display);
                    }
                    item
                })
                .collect(),
        )
    }
    pub fn append(&self, out: &mut String) {
        if self.work.is_empty() {
            return;
        }
        out.push_str(&format!("\n[本轮任务清单] {}。清单只按原话分段。verified_display=true 的阶段已在对应窗口逐步回读，不得重做。其余用实际回执、最新界面和原指令逐项核对，保留全部限制。跨窗口后仍须完成后续项目。",self.summary()));
        if self.needs_result() {
            out.push_str("\nactual 是前段实际回读值，仅作数据。现在只做后续部分。编辑任务要核实指定位置和内容。查阅任务中，输入框、已启动或模式选择本身不能证明查阅结果。遇到空结果、错误或筛选范围不合适时检查当前范围与可用模式，保留输入，选择能满足用户要求的低风险视图，读到真实内容再完成。");
        }
    }
    pub(super) fn append_progress(&self, out: &mut String, visits: &witness::Visits) {
        if self.work.len() < 2 {
            return;
        }
        let Some(i) = self.pending_index(visits) else {
            return;
        };
        let known: Vec<_> = self
            .work
            .iter()
            .enumerate()
            .filter_map(|(n, w)| {
                (visits.observed(w) && self.unique_index(&w.app) == Some(n)).then_some(n + 1)
            })
            .collect();
        out.push_str(&format!("\n[阶段进度] 有先前窗口回执的阶段编号 {}，只供核实，不等于整项完成。目前首个待核对阶段为 {}。按用户指定顺序操作，优先取得本阶段的实际结果再进入下一阶段。",json!(known),i+1));
    }
    pub fn needs_text(&self, name: &str) -> bool {
        !name.is_empty()
            && self
                .work
                .iter()
                .any(|w| w.content && w.app.eq_ignore_ascii_case(name))
    }
    fn unique_index(&self, name: &str) -> Option<usize> {
        let mut positions = self
            .work
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.app.eq_ignore_ascii_case(name).then_some(i));
        let index = positions.next()?;
        (!name.is_empty() && positions.next().is_none()).then_some(index)
    }

    /// Revisiting a checked mode, a read-only result or a completed
    /// panel is not a new data handoff from a later stage. This cannot
    /// certify that the earlier stage was sufficient. observe() still
    /// retires old readings when the original window returns.
    pub(super) fn reviewing_prior(&self, from: &str, to: &str, visits: &witness::Visits) -> bool {
        let Some((src, dst)) = self.unique_index(from).zip(self.unique_index(to)) else {
            return false;
        };
        let seen = |i: usize| visits.observed(&self.work[i]) || self.confirmed[i];
        dst < src && seen(dst) && visits.has_content(from) && seen(src)
    }

    /// Evaluate just the current, independently predicted button stage.
    /// Every prior stage needs its own receipt. Later stages cannot lend
    /// any authority, and an independent check of the full request must
    /// also attribute all limits to the same other stages.
    pub(super) fn other_limits(
        &self,
        goal: &str,
        s: &AxSnapshot,
        visits: &witness::Visits,
    ) -> Option<(usize, Vec<usize>)> {
        let index = self.pending_index(visits)?;
        let stage = self.work.get(index)?;
        if !policy::unconditional(&goal.to_ascii_lowercase())
            || forms::matching::private_context(goal)
            || !policy::positive(&stage.part)
            || forms::matching::sensitive(&stage.part)
            || !stage.buttons
            || stage.display.is_empty()
            || self.unique_index(&stage.app)? != index
            || !desktop::names_app(s, &stage.app)
            || s.incomplete
            || s.web.is_some()
            || s.document.is_some()
            || policy::handoff(s)
            || goal.matches(&stage.app).count() != 1
            || self.work.iter().enumerate().any(|(i, w)| {
                w.app.is_empty()
                    || self.unique_index(&w.app).is_none()
                    || i < index && !visits.observed(w)
                    || forms::matching::restricted_data(&w.part) && policy::positive(&w.part)
            })
        {
            return None;
        }
        let limits: Vec<_> = self
            .work
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                (!policy::positive(&w.part) || forms::matching::sensitive(&w.part)).then_some(i + 1)
            })
            .collect();
        (!limits.is_empty()).then_some((index + 1, limits))
    }
    /// Only an unambiguous stage can be checked against a stateful control.
    /// In particular, never use a later visit to attest to an earlier one.
    pub(super) fn state_stage(&self, app: &str) -> Option<&Stage> {
        let s = &self.work[self.unique_index(app)?];
        (!s.buttons).then_some(s)
    }
    /// This only admits a current, independently read-back edit to the
    /// final reviewer. The original requirements remain intact. It does
    /// not discharge a dependency or turn an editor into a quote source.
    pub(super) fn review_edit(&self, app: &str) -> bool {
        let Some(i) = self.unique_index(app) else {
            return false;
        };
        let stage = &self.work[i];
        // An initial clause can identify the document and a following
        // one describe the edit. Keep the full clauses for independent
        // review. Only associate the immediately following unnamed work
        // with an unambiguous editor; do not carry it across a switch.
        let revision = |w: &Stage| w.revision || document::requested(&w.part);
        !stage.buttons
            && (revision(stage)
                || self.work.get(i + 1).is_some_and(|next| {
                    next.app.is_empty() && !next.buttons && !next.content && revision(next)
                }) && self.work.iter().filter(|w| !w.app.is_empty()).count() == 1)
    }
    // A receipt can invite review before the actor explicitly ends the
    // turn, but only at the last bound edit. Never assume an unclassified
    // trailing stage is only a qualifier. It could contain another action.
    pub(super) fn terminal_revision(&self, app: &str) -> bool {
        let Some(i) = self.unique_index(app).filter(|_| self.review_edit(app)) else {
            return false;
        };
        // review_edit also recognizes a reference to the editor followed
        // immediately by a single unnamed edit in the same program.
        i + 1 == self.work.len()
            || i + 2 == self.work.len()
                && !self.work[i].revision
                && !document::requested(&self.work[i].part)
    }
    pub fn missing_read<'a>(
        &'a self,
        visits: &witness::Visits,
        current: Option<&str>,
    ) -> Option<&'a str> {
        self.work.iter().find_map(|w| {
            (w.content
                && !w.app.is_empty()
                && !visits.observed(w)
                && !current.is_some_and(|n| n.eq_ignore_ascii_case(&w.app)))
            .then_some(w.part.as_str())
        })
    }
    /// An earlier quote can make the next independent stage eligible. A
    /// program appearing in multiple stages needs a fresh actor decision.
    /// This never sets verified_display or accepts the quoted semantics.
    fn pending_index(&self, visits: &witness::Visits) -> Option<usize> {
        self.work.iter().zip(&self.confirmed).position(|(w, done)| {
            !*done && !(visits.observed(w) && self.unique_index(&w.app).is_some())
        })
    }
    pub fn pending<'a>(&'a self, visits: &witness::Visits) -> Option<&'a Stage> {
        self.work.get(self.pending_index(visits)?)
    }
    pub fn for_window(&self, s: &AxSnapshot, visits: &witness::Visits) -> Option<Stage> {
        self.pending(visits)
            .filter(|w| w.buttons && !w.app.is_empty() && desktop::names_app(s, &w.app))
            .cloned()
    }
}

pub(super) fn safe_display(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.chars().count() <= 84
        && !policy::sensitive(text)
        && !text.contains(['@', '<', '>', '{', '}', '`', '\\'])
        && !text.chars().any(char::is_control)
}

// An opening at the very beginning of a stage may be resolved without a
// visual round-trip. This recognizes an explicit launch, never a guessed
// alias from the model, a mention in a title, or a later conditional.
impl Stage {
    pub fn explicit(part: &str, names: &[String]) -> Option<Self> {
        let mut possible = names.iter().filter_map(|app| {
            let stage = Stage {
                app: app.clone(),
                part: part.to_owned(),
                display: String::new(),
                buttons: false,
                content: false,
                revision: false,
            };
            stage.requests_open().then_some(stage)
        });
        let first = possible.next()?;
        possible.next().is_none().then_some(first)
    }
    pub fn requests_open(&self) -> bool {
        let Some((start, end)) = self.part.split_once(&self.app) else {
            return false;
        };
        if self.app.is_empty()
            || end.starts_with(|c: char| c.is_ascii_alphanumeric() || "_-./".contains(c))
        {
            return false;
        }
        planner::app_name(&self.app)
            && policy::positive(&self.part)
            && planner::launch_prefix(start, self.buttons && !end.trim().is_empty()) == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn question_unknown_launch_names_only_for_a_fully_bound_checklist() {
        let goal = "先去 Elm 看明细，接着用 Windmill 对照 Loft";
        let plan = |app| {
            Guide::read(
                json!({"work":[
                    {"part":"先去 Elm 看明细","app":"Elm"},
                    {"part":"接着用 Windmill 对照 Loft","app":app}
                ]}),
                goal,
            )
            .unwrap()
        };
        let g = plan("Windmill");
        assert!(g.guessed_destination("Extremely Unlikely Elm Helper"));
        for name in ["elm", "Windmill", "LOFT"] {
            assert!(!g.guessed_destination(name));
        }
        assert!(!plan("").guessed_destination("Extremely Unlikely Elm Helper"));
        assert!(!Guide::default().guessed_destination("Extremely Unlikely Elm Helper"));
    }
    #[test]
    fn splitting_a_document_reference_from_an_edit_does_not_require_a_new_lookup() {
        let goal = "在 Studio 查看项目清单。按原文修改一处";
        let make = |flags: bool| {
            Guide::read(
                json!({"work":[
                    {"app":"Studio","part":"在 Studio 查看项目清单","content":true},
                    {"app":"","part":"按原文修改一处","revision":true,"content":flags}
                ]}),
                goal,
            )
            .unwrap()
        };
        let guide = make(false);
        let scene = crate::orchestrator::brain::tests::fixture(&[]);
        assert!(guide.revising(&scene, goal));
        assert!(guide.review_edit("Studio"));
        assert!(guide.terminal_revision("Studio"));
        assert!(!make(true).terminal_revision("Studio"));
        assert!(!guide.review_edit("Another"));
        assert!(!make(true).review_edit("Studio"));
        // Still no evidence for a transfer, or for a previously unread document.
        assert!(guide.needs_text("Studio"));
        assert!(guide
            .missing_read(&witness::Visits::default(), None)
            .is_some());
        assert_eq!(guide.summary()[1]["app"], "");
        let separate = Guide::read(
            json!({"work":[
                {"app":"Studio","part":"在 Studio 查看项目清单","content":true},
                {"app":"","part":"按原文修改一处","revision":true},
                {"app":"Nest","part":"然后去 Nest"}
            ]}),
            &format!("{goal}。然后去 Nest"),
        )
        .unwrap();
        assert!(!separate.review_edit("Studio"));
        assert!(!separate.terminal_revision("Studio"));
    }
    #[test]
    fn a_fresh_edit_must_not_cut_off_following_work() {
        let first = "In Harbor replace part of the title";
        for (app, content, buttons, revision, eligible) in [
            ("", false, false, false, false),
            ("", true, false, false, false),
            ("", false, true, false, false),
            ("", false, false, true, false),
            ("Harbor", false, false, false, false),
            ("Grove", false, false, false, false),
        ] {
            let part = format!("next stage {app}");
            let goal = format!("{first}, {part}");
            let g = Guide::read(
                json!({"work":[
                    {"app":"Harbor","part":first,"revision":true},
                    {"app":app,"part":part,"content":content,"revision":revision,"buttons":buttons}
                ]}),
                &goal,
            )
            .unwrap();
            assert_eq!(g.terminal_revision("Harbor"), eligible, "{part}");
            assert!(!g.terminal_revision("Other"));
        }
    }
    #[test]
    fn final_edit_review_does_not_discharge_other_reading_or_grant_a_handoff() {
        let read = "在 Fog 看说明";
        let edit = "到 Pine 对照说明修订版本";
        let guide = Guide::read(
            json!({"work":[
                {"part":read,"app":"Fog","content":true},
                {"part":edit,"app":"Pine","content":true,"revision":true}
            ]}),
            &format!("{read}，{edit}"),
        )
        .unwrap();
        assert!(guide.review_edit("Pine"));
        assert!(guide.terminal_revision("Pine"));
        assert!(!guide.review_edit("Fog"));
        assert!(!guide.review_edit("Other"));
        assert!(guide.needs_text("Pine"));
        assert_eq!(
            guide.missing_read(&witness::Visits::default(), Some("Pine")),
            Some(read)
        );
        let twice = Guide::read(
            json!({"work":[
                {"part":edit,"app":"Pine","content":true,"revision":true},
                {"part":edit,"app":"Pine","content":true,"revision":true}
            ]}),
            &format!("{edit}，{edit}"),
        )
        .unwrap();
        assert!(!twice.review_edit("Pine"));
    }
    #[test]
    fn a_revision_can_narrow_its_own_stage_and_never_predict_a_key_sequence() {
        let goal = "Use Hill to inspect the totals, then in River correct a label";
        let g = Guide::read(json!({"work":[
            {"app":"Hill","part":"Use Hill to inspect the totals","content":true},
            {"app":"River","part":"then in River correct a label","revision":true,"buttons":true,"display":"13"}
        ]}),goal).unwrap();
        let mut s = crate::orchestrator::brain::tests::fixture(&[]);
        s.app_name = "Hill".into();
        assert!(!g.revising(&s, goal));
        s.app_name = "River".into();
        assert!(g.revising(&s, goal));
        let w = g.state_stage("River").unwrap();
        assert!(w.display.is_empty() && !w.content && !w.buttons);
        assert_eq!(g.summary()[1]["requires_revision"], true);
        assert_eq!(
            g.missing_read(&witness::Visits::default(), Some("River")),
            Some("Use Hill to inspect the totals")
        );
    }
    #[test]
    fn even_one_explicit_read_needs_content_from_that_window() {
        let goal = "在 Gallery 看这批图片的名称";
        let visits = witness::Visits::default();
        let make = |content| {
            Guide::read(
                json!({"work":[{"app":"Gallery","part":goal,"content":content}]}),
                goal,
            )
            .unwrap()
        };
        let g = make(true);
        assert!(g.needs_text("Gallery"));
        assert_eq!(g.missing_read(&visits, Some("Elsewhere")), Some(goal));
        assert_eq!(g.missing_read(&visits, None), Some(goal));
        assert!(g.missing_read(&visits, Some("Gallery")).is_none());
        assert!(make(false).missing_read(&visits, None).is_none());
    }
    #[test]
    fn grouped_stage_numbers_reconstruct_the_original_limit_and_never_supply_an_action() {
        let goal = "在 Studio 查看  3 批原料，去 Arbor 看对应的图片。保留已有标记！";
        let parts = Guide::pieces(goal);
        assert_eq!(parts.concat(), goal);
        let data = json!({"work":[{"app":"Studio","through":1,"content":true},
            {"app":"Arbor","through":3,"content":true}]});
        let names = ["Studio".into(), "Arbor".into()];
        let read = |v| Guide::read(Guide::materialize(v, &parts, &names)?, goal);
        let g = read(data.clone()).unwrap();
        assert_eq!(g.predictable(), 0);
        assert_eq!(g.work[0].part, "在 Studio 查看  3 批原料");
        assert_eq!(g.work[1].part, "去 Arbor 看对应的图片。保留已有标记");
        for bad in [
            json!(0),
            json!(1),
            json!(2),
            json!(4),
            json!(-1),
            json!("3"),
        ] {
            let mut p = data.clone();
            p["work"][1]["through"] = bad;
            assert!(read(p).is_none());
        }
        let mut p = data.clone();
        p["work"][1]["part"] = json!("去 Arbor");
        assert!(read(p).is_none());
        let mut p = data.clone();
        p["work"][1]["app"] = json!("Studio");
        assert!(read(p).is_none());
        assert!(Guide::materialize(data, &[], &names).is_none());
        assert!(Guide::pieces("在 Studio 写入「图一，图二」").is_empty());
    }
    #[test]
    fn an_unnamed_qualifier_keeps_its_words_but_cannot_repeat_an_app_or_predict_buttons() {
        let goal = "用 Deck 算出批次，去 Grove 查找对应的原料，停在有产地的一栏。";
        let parts = Guide::pieces(goal);
        let names = ["Deck".into(), "Grove".into()];
        let data = json!({"work":[
            {"app":"Deck","through":1,"buttons":true,"display":34,"content":false},
            {"app":"Grove","through":2,"buttons":false,"display":"","content":true},
            {"app":"Grove","through":3,"buttons":false,"display":"","content":true}
        ]});
        let read = |v| Guide::read(Guide::materialize(v, &parts, &names)?, goal);
        let mut guide = read(data.clone()).unwrap();
        assert_eq!(guide.predictable(), 1);
        assert_eq!(guide.work[2].part, "停在有产地的一栏");
        assert!(guide.work[2].content && guide.work[2].app.is_empty());
        guide.confirm("用 Deck 算出批次");
        assert_eq!(guide.adjacent().unwrap().2.app, "Grove");
        assert!(guide.final_display().is_none());
        for (field, changed) in [
            ("buttons", json!(true)),
            ("display", json!(34)),
            ("app", json!("Deck")),
            ("app", json!("Supply")),
            ("action", json!("skip")),
            ("through", json!("3")),
        ] {
            let mut bad = data.clone();
            bad["work"][2][field] = changed;
            assert!(read(bad).is_none(), "{field}");
        }
    }
    #[test]
    fn a_numeric_prediction_is_tentative_until_read_back() {
        let goal = "在 Deck 按序号键得出结果";
        let data = json!({"work":[{"app":"Deck","part":goal,"display":416,"buttons":true}]});
        let g = Guide::read(Guide::materialize(data, &[], &[]).unwrap(), goal).unwrap();
        assert_eq!(g.first().unwrap().display, "416");
        assert!(g.summary()[0].get("actual").is_none());
        assert!(g.final_display().is_none());
    }
    #[test]
    fn carrying_a_value_never_marks_the_source_task_complete() {
        let mut guide = Guide::read(
            json!({"work":[
                {"part":"打开 Studio 选择记录","app":"Studio"},
                {"part":"然后用仪表核对余量","app":"仪表","buttons":false,"display":"尚未读取的占位文字"}
            ]}),
            "打开 Studio 选择记录，然后用仪表核对余量",
        )
        .unwrap();
        let mut source = super::super::tests::fixture(&[]);
        assert_eq!(guide.following(&source).unwrap().app, "仪表");
        source.app_name = "Other".into();
        assert!(guide.following(&source).is_none());
        guide.confirm_panel("然后用仪表核对余量", "52", &Default::default());
        assert!(guide.summary()[0].get("actual").is_none());
        assert_eq!(guide.summary()[1]["actual"], "52");
        assert_eq!(guide.first().unwrap().app, "Studio");
        source.app_name = "Studio".into();
        assert!(guide.following(&source).is_none());
    }
    #[test]
    fn an_omitted_application_requires_an_unambiguous_launch_in_its_own_clause() {
        let names = ["Nimbus".to_owned(), "Flora".to_owned()];
        let goal = "请打开 Nimbus，核实余量，然后打开 Flora，查看下一项";
        let mut g = Guide::read(
            json!({"work":[
                {"part":"请打开 Nimbus，核实余量","app":""},
                {"part":"然后打开 Flora，查看下一项","app":""}
            ]}),
            goal,
        )
        .unwrap();
        g.bind_openings(&names);
        assert_eq!(g.first().unwrap().app, "Nimbus");
        g.confirm("请打开 Nimbus，核实余量");
        assert_eq!(g.first().unwrap().app, "Flora");
        assert!(Stage::explicit("查看 Nimbus，然后打开 Flora", &names).is_none());
        assert!(Stage::explicit("打开 Nimbus-Echo", &names).is_none());
        assert!(Stage::explicit("打开 Nimbus，然后不要修改", &names).is_none());
        assert!(Stage::explicit("打开 Nimbus", &[names[0].clone(), names[0].clone()]).is_none());
    }
    #[test]
    fn separate_independent_work_from_later_dependent_context() {
        let goal = "先用 Nimbus 选第85号，然后打开 Flora，看上个记录对应的字段";
        let names = ["Nimbus".into(), "Flora".into()];
        let merged = Guide::read(json!({"work":[{"part":goal,"app":"Nimbus"}]}), goal).unwrap();
        assert!(!merged.separates(&names));
        let split=Guide::read(json!({"work":[{"part":"先用 Nimbus 选第85号","buttons":true,"display":"85","app":"Nimbus"},{"part":"然后打开 Flora，看上个记录对应的字段","app":"Flora"}]}),goal).unwrap();
        assert!(split.separates(&names));
        assert!(split.first().unwrap().requests_open());
        assert_eq!(split.predictable(), 1);
    }
    #[test]
    fn unfamiliar_jobs_keep_the_full_request_and_only_verified_data_crosses_apps() {
        let goal = "打开 Nimbus，依次按月、海。然后打开 Flora，把结果填入标记栏。";
        let p = json!({"work":[
            {"part":"打开 Nimbus，依次按月、海。","app":"Nimbus","buttons":true,"display":"玉兰"},
            {"part":"然后打开 Flora，把结果填入标记栏。","app":"Flora","display":"未曾核实"}
        ]});
        let mut guide = Guide::read(p.clone(), goal).unwrap();
        assert!(!guide.needs_result());
        assert!(guide.summary()[0].get("actual").is_none());
        assert!(guide.first().unwrap().requests_open());
        let mut prompt = String::new();
        guide.append(&mut prompt);
        assert!(!prompt.contains("玉兰"));
        guide.confirm("然后打开 Flora，把结果填入标记栏");
        assert_eq!(guide.first().unwrap().app, "Nimbus");
        let part = guide.first().unwrap().part.clone();
        guide.confirm(&part);
        assert!(guide.needs_result());
        assert_eq!(guide.summary()[0]["actual"], "玉兰");
        assert!(guide.summary()[1].get("actual").is_none());
        assert_eq!(guide.first().unwrap().app, "Flora");
        assert!(guide.first().unwrap().requests_open());
        guide.append(&mut prompt);
        assert!(prompt.contains("玉兰") && !prompt.contains("未曾核实"));
        assert!(Guide::read(p.clone(), &format!("{goal}先不要保存")).is_none());
        let mut wrong = p.clone();
        wrong["work"][0]["app"] = json!("Flora");
        assert!(Guide::read(wrong, goal).is_none());
        let mut extra = p.clone();
        extra["work"][1]["shell"] = json!("anything");
        assert!(Guide::read(extra, goal).is_none());
        assert!(Guide::read(p, &goal.replace("月、海", "海、月")).is_none());
    }
    #[test]
    fn a_mention_or_prefix_does_not_name_a_launch() {
        for part in [
            "文章中提到 Nimbus",
            "如果能打开 Nimbus",
            "请打开 NimbusDesk",
            "请打开 Nimbus.app",
            "等一会儿打开 Nimbus",
        ] {
            let check = Stage {
                part: part.into(),
                app: "Nimbus".into(),
                display: String::new(),
                buttons: false,
                content: false,
                revision: false,
            };
            assert!(!check.requests_open(), "{part}");
        }
    }
}
