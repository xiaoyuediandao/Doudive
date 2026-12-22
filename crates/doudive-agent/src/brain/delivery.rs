//! The task owns its output permission. A user can narrow it before a
//! proposal, during a read, while issuance is blocked, or during a pause.
//! No model, document, tool reply or resume command can grant it back.
use super::*;
use briefing::Vendor;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(in crate::orchestrator) enum Limit {
    NoFile,
    Sources(usize),
    Only([Option<Vendor>; 3]),
}

fn punctuation(c: char) -> bool {
    c.is_whitespace() || "，。！、,.!；;".contains(c)
}

fn optional<'a>(s: &'a str, prefixes: &[&str]) -> &'a str {
    prefixes.iter().find_map(|p| s.strip_prefix(p)).unwrap_or(s)
}

// Parse an entire restrictive clause. A quoted command, a question, a
// different object or a further instruction must not be silently consumed.
fn no_file(raw: &str) -> bool {
    let s = raw.trim_matches(punctuation);
    let s = optional(s, &["麻烦你", "请你", "请", "please "]).trim_start();
    if s.is_ascii() {
        let Some(verb) = ["don't ", "do not ", "no need to "]
            .iter()
            .find_map(|p| s.strip_prefix(p))
        else {
            return false;
        };
        return matches!(
            verb,
            "save"
                | "save it"
                | "save the file"
                | "save a file"
                | "save to disk"
                | "write a file"
                | "write to disk"
                | "create a file"
                | "export the file"
        );
    }
    let s = optional(s, &["现在", "暂时", "这次"]);
    let s = optional(s, &["先"]);
    let Some(rest) = ["不要", "不用", "不需要", "无需", "别", "禁止", "取消", "不"]
        .iter()
        .find_map(|n| s.strip_prefix(n))
    else {
        return false;
    };
    let rest = optional(rest, &["再", "继续"]);
    let Some(verb) = [
        "保存", "另存", "存到", "写入", "写进", "创建", "新建", "生成", "导出", "写", "存",
    ]
    .iter()
    .find(|s| rest.starts_with(**s)) else {
        return false;
    };
    let target = rest[verb.len()..].trim_end_matches(['了', '吧', '啊']);
    if target.is_empty() {
        return matches!(*verb, "保存" | "另存" | "导出");
    }
    let target = optional(target, &["到", "为", "成", "进"]);
    let target = optional(target, &["一个", "一份", "这个", "这份"]);
    let target = optional(target, &["markdown", "md"]).trim();
    matches!(
        target,
        "文件" | "文件里" | "文件中" | "文档" | "文档中" | "文档里" | "报告"
    )
}

impl Limit {
    // Parse a closed list, never text from a page or an unrecognized suffix.
    fn vendors(raw: &str) -> Option<Self> {
        if raw.len() > 160 || raw.contains(['?', '？', '\n', '\r']) {
            return None;
        }
        let normalized = raw.trim_matches(punctuation).to_ascii_lowercase();
        let mut rest = normalized.as_str();
        let mut names = [None; 3];
        for i in 0..3 {
            let (v, tail) = Vendor::at_start(rest)?;
            if names.contains(&Some(v)) {
                return None;
            }
            names[i] = Some(v);
            rest = tail.trim_matches(punctuation);
            let mut suffix = rest;
            for (count, word) in [(1, "一家"), (2, "两家"), (3, "三家")] {
                if let Some(tail) = rest.strip_prefix(word) {
                    if i + 1 != count {
                        return None;
                    }
                    suffix = tail.trim_start_matches(punctuation);
                    break;
                }
            }
            let suffix = optional(suffix, &["的结果", "的资料", "的内容", "的官网", "官网"]);
            if suffix.is_empty() || no_file(suffix) {
                return Some(Self::Only(names));
            }
            rest = optional(rest, &["以及", "和", "与", "及"]).trim_start_matches(punctuation);
        }
        None
    }
    pub(in crate::orchestrator) fn read(raw: &str) -> Option<Self> {
        if raw.len() > 160 || raw.contains(['?', '？', '\n', '\r']) {
            return None;
        }
        let s = raw.trim_matches(punctuation).to_ascii_lowercase();
        if no_file(&s) {
            return Some(Self::NoFile);
        }
        // A count refers to the whole current set, never an arbitrary
        // subset. Do not guess which sources to drop if it differs.
        let group = s.strip_prefix("只看").or_else(|| s.strip_prefix("只查"))?;
        if let Some(only) = Self::vendors(group) {
            return Some(only);
        }
        let group = optional(group, &["这"]);
        let (count, tail) = group.split_once("家")?;
        let count = match count {
            "一" => 1,
            "两" | "二" => 2,
            "三" => 3,
            "四" => 4,
            "五" => 5,
            n => n.parse::<usize>().ok().filter(|n| (1..=32).contains(n))?,
        };
        let tail = optional(tail, &["的结果", "的内容", "的资料", "结果"]);
        (tail.is_empty() || no_file(tail)).then_some(Self::Sources(count))
    }

    fn covers(self, plan: &Plan) -> bool {
        if self == Self::NoFile {
            return true;
        }
        let mut sources = Vec::new();
        for s in &plan.steps {
            if let Goal::Read(page) = &s.criterion {
                let Some(origin) = page.original else {
                    return false;
                };
                if !sources.contains(&origin.vendor) {
                    sources.push(origin.vendor);
                }
            }
        }
        match self {
            Self::NoFile => true,
            Self::Sources(n) => sources.len() == n,
            Self::Only(names) => {
                sources.len() == names.iter().flatten().count()
                    && sources.iter().all(|v| names.contains(&Some(*v)))
            }
        }
    }
}

impl Plan {
    pub(in crate::orchestrator) fn catalog(goal: &str) -> Option<Self> {
        if let Some(plan) = Self::catalog_subject(goal) {
            return Some(plan);
        }
        if goal.len() > 800
            || goal.contains(['?', '？', '\n', '\r'])
            || !focus::plain_request(goal)
            || crate::safety::ask_each(goal)
            || policy::sensitive(goal)
        {
            return None;
        }
        // ASR may omit all punctuation. Keep the original request for
        // review. The remaining subject must compile in its entirety.
        let mut result = None;
        for (i, c) in goal.char_indices().rev().take(48) {
            if !"只先请麻现暂这不别无禁取dDnNpP".contains(c) {
                continue;
            }
            let Some(limit) = Limit::read(&goal[i..]) else {
                continue;
            };
            let head = goal[..i].trim_end_matches(punctuation);
            let Some(mut plan) = Self::catalog_subject(head) else {
                continue;
            };
            if !limit.covers(&plan) {
                return None;
            }
            if plan.saves() {
                plan.publication_index()?;
                plan.steps.pop();
            }
            if result.as_ref().is_some_and(|other| other != &plan) {
                return None;
            }
            result = Some(plan);
        }
        result
    }

    fn publication_index(&self) -> Option<usize> {
        let at = self.steps.len().checked_sub(1)?;
        (at > 0
            && self.steps[at].criterion == Goal::Publish
            && !self.steps[..at]
                .iter()
                .any(|m| m.criterion == Goal::Publish)
            && self.steps[at].after.as_slice() == [at - 1])
        .then_some(at)
    }
}

impl Journey {
    fn revoke_file(&mut self) -> bool {
        let Some(at) = self.plan.publication_index() else {
            return false;
        };
        if self.agenda.withdraw_terminal(at).is_err() {
            return false;
        }
        self.plan.steps.pop();
        true
    }

    pub(super) fn apply_delivery(&mut self, audit: &Audit) -> Result<()> {
        ensure!(!audit.scope_changed, "资料范围已变化，请重新指定要查的来源");
        if audit.withhold_file && self.plan.saves() {
            ensure!(self.revoke_file(), "已撤回保存要求，无法安全修改计划");
        }
        Ok(())
    }

    pub(super) fn withdrawn(&self, ticket: &Attempt) -> bool {
        self.agenda.complete() && !self.plan.saves() && ticket.index() == self.plan.steps.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Update {
    Omit,
    ScopeChanged,
    Issued,
}

// Compile a strictly smaller, read-only version of a bound catalog plan.
// Preserve exact prior proofs. Any write, candidate host or unrecognized
// source disqualifies automatic narrowing.
fn narrowed(
    work: &focus::Work,
    names: [Option<Vendor>; 3],
    settings: &Settings,
) -> Option<(String, Journey)> {
    let previous = work.journey.as_ref();
    let catalog;
    let original = match previous {
        Some(j) if j.candidate.is_none() && j.public_read() && j.plan.proposed_hosts.is_empty() => {
            &j.plan
        }
        Some(_) => return None,
        None => {
            catalog = Plan::catalog(work.goal.as_deref()?)?;
            &catalog
        }
    };
    let chosen = names.into_iter().flatten().collect::<Vec<_>>();
    if chosen.is_empty() {
        return None;
    }
    let mut selected = Plan {
        browser: original.browser.clone(),
        ..Default::default()
    };
    let mut matched = Vec::new();
    let mut topics = Vec::new();
    let mut format = None;
    let mut visit = false;
    for step in &original.steps {
        match &step.criterion {
            Goal::Visit(_) => visit = true,
            Goal::Read(page) => {
                let source = page.original?;
                if !chosen.contains(&source.vendor) {
                    continue;
                }
                if !matched.contains(&source.vendor) {
                    matched.push(source.vendor);
                }
                if !topics.contains(&source.topic) {
                    topics.push(source.topic);
                }
                let opened = original
                    .steps
                    .iter()
                    .any(|s| matches!(&s.criterion,Goal::Visit(p) if p == page));
                selected.visit(page.clone(), true, opened);
            }
            Goal::Describe { format: f, .. } => format = Some(*f),
            Goal::Publish => {}
            _ => return None,
        }
    }
    if matched.len() != chosen.len() {
        return None;
    }
    let mut format = format?;
    if matched.len() == 1 && format == report::Format::Comparison {
        format = report::Format::Summary;
    }
    selected.respect_source_order(work.goal.as_deref()?);
    selected.finish_reading(report::Output {
        save: false,
        format,
    });
    let topic = match topics.as_slice() {
        [briefing::Topic::Models] => "模型",
        [briefing::Topic::Services] => "服务",
        _ => "模型和服务",
    };
    let browser = if visit {
        format!(
            "用{}访问官网，",
            original.browser.as_deref().unwrap_or("浏览器")
        )
    } else {
        String::new()
    };
    let verb = match format {
        report::Format::Comparison => "比较",
        report::Format::ModelList => "列出",
        _ => "总结",
    };
    let sources = matched
        .iter()
        .map(|v| v.name())
        .collect::<Vec<_>>()
        .join("、");
    let text = format!("请{browser}{verb}{sources}最新发布的{topic}");
    let mut next = Journey::new(selected, settings, false, false).ok()?;
    if let Some(old) = previous {
        for (i, s) in next.plan.steps.iter().enumerate() {
            let page = match &s.criterion {
                Goal::Read(p) | Goal::Visit(p) => p,
                _ => continue,
            };
            if let Some(item) = old.extracts.iter().find(|e| e.address == page.address) {
                if !next.extracts.iter().any(|e| e.address == item.address) {
                    next.extracts.push(item.clone());
                }
            }
            let (index, (_, _, proof)) = old
                .agenda
                .entries()
                .enumerate()
                .find(|(_, (g, _, _))| *g == &s.criterion)?;
            if let Some(proof) = proof {
                let a = next.agenda.begin(i).ok()?;
                next.agenda.verify(a, proof.clone()).ok()?;
            } else if old.agenda.unverified_effect() == Some(index) {
                next.agenda.begin_input(i).ok()?;
                next.agenda.resume();
            }
        }
    }
    Some((text, next))
}

fn revise(work: &mut focus::Work, limit: Limit) -> Option<Update> {
    let covered = if let Some(job) = work.journey.as_mut() {
        if !job.plan.saves() && (limit == Limit::NoFile || !job.public_read()) {
            return None;
        }
        if job.plan.saves() && !job.revoke_file() {
            return Some(Update::Issued);
        }
        limit.covers(&job.plan)
    } else {
        let goal = work.goal.as_deref()?;
        if !policy::explicit_save(goal) && (limit == Limit::NoFile || Plan::catalog(goal).is_none())
        {
            return None;
        }
        limit == Limit::NoFile || Plan::catalog(goal).is_some_and(|plan| limit.covers(&plan))
    };
    let mut audit = work.audit.lock();
    audit.withhold_file = true;
    audit.scope_changed |= !covered;
    Some(if covered {
        Update::Omit
    } else {
        Update::ScopeChanged
    })
}

impl focus::Work {
    // Resuming reuses receipts. A clarification needs new receipts, but
    // cannot restore a withdrawn effect from the original goal text.
    pub(in crate::orchestrator) fn next_audit(
        &self,
        goal: Option<&str>,
        amendment: bool,
    ) -> Arc<Mutex<Audit>> {
        if !amendment {
            return Arc::default();
        }
        if goal.is_some() && goal == self.goal.as_deref() {
            return self.audit.clone();
        }
        Arc::new(Mutex::new(self.audit.lock().restrictions()))
    }
}

impl DoudiveRuntime {
    pub(in crate::orchestrator) fn restrict_delivery(
        self: &Arc<Self>,
        text: &str,
        stamp: focus::Stamp,
        session: Option<&AtomicBool>,
    ) -> bool {
        let Some(limit) = Limit::read(text).or_else(|| {
            let slot = self.active_task.lock();
            let awaiting = slot.audit.lock().scope_changed;
            awaiting.then(|| Limit::vendors(text)).flatten()
        }) else {
            return false;
        };
        self.apply_limit(limit, stamp, session)
    }

    pub(in crate::orchestrator) fn apply_limit(
        self: &Arc<Self>,
        limit: Limit,
        stamp: focus::Stamp,
        session: Option<&AtomicBool>,
    ) -> bool {
        let mut slot = self.active_task.lock();
        if (!stamp.occupied && !stamp.paused)
            || stamp != slot.stamp()
            || session.is_some_and(|s| !s.load(Ordering::Acquire))
        {
            return true;
        }
        let was_ambiguous = slot.audit.lock().scope_changed;
        let Some(result) = revise(&mut slot, limit) else {
            return false;
        };
        if let Limit::Only(names) = limit {
            if result != Update::Issued && (result == Update::ScopeChanged || was_ambiguous) {
                let settings = self.settings.read().clone();
                if let Some((goal, mut next)) = narrowed(&slot, names, &settings) {
                    next.credentials = Some(self.ark.read().credential_epoch());
                    // Old downloads and pending results have no authority in
                    // the new scope, including late replies to the old writer.
                    self.interrupt.cancel();
                    if let Some(old) = slot.handle.take() {
                        old.abort();
                    }
                    self.clear_recovery();
                    slot.goal = Some(goal.clone());
                    slot.journey = Some(next);
                    slot.audit.lock().scope_changed = false;
                    slot.planning = false;
                    slot.pause();
                    let resume = slot.stamp();
                    let held = slot.wait_for_continue;
                    drop(slot);
                    self.conversation.lock().take();
                    self.nack_context.lock().take();
                    bridge::append_log("已按新范围保留匹配的材料，已撤销未执行的保存");
                    if !held {
                        self.redirect(goal, session, resume, true);
                    }
                    return true;
                }
            }
        }
        let pending = if result != Update::Issued {
            self.prepare_persist(&mut slot)
        } else {
            recovery::PendingRecovery::None
        };
        if result == Update::ScopeChanged && stamp.occupied {
            self.interrupt.cancel();
            self.takeover.notify_one();
        }
        let progress = slot.journey.as_ref().map(Journey::status);
        if let (Some(feed), Some((done, total))) = (&slot.feed, progress) {
            feed.progress(done, total);
        }
        drop(slot);
        self.flush_recovery(pending);
        measure!(
            self.diagnostic(),
            "delivery_change",
            voice = session.is_some(),
            withheld = result != Update::Issued,
            scope_changed = result == Update::ScopeChanged,
            paused = stamp.paused,
            remaining = progress.map_or(0, |(n, total)| total.saturating_sub(n))
        );
        bridge::append_log(match result {
            Update::Omit if stamp.paused => "已取消保存步骤，任务仍暂停",
            Update::Omit => "已取消保存步骤，继续整理并直接显示结果",
            Update::ScopeChanged => "已撤销未执行的保存，请指定要查的来源",
            Update::Issued => "保存已开始，无法撤回，请核对下载目录",
        });
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const SAVE:&str="打开浏览器访问火山、阿里、腾讯的官网，然后浏览他们最新发布的模型和服务，做一下横向的对比，写个文件到我的下载目录，用md格式吧。";
    const READ: &str = "请比较腾讯云和阿里最新上架了哪些模型";
    fn original() -> Journey {
        let plan = Plan::catalog(SAVE).unwrap();
        assert!(plan.saves());
        Journey::new(plan, &Settings::default(), false, false).unwrap()
    }

    #[test]
    fn a_named_subset_never_adds_a_vendor_or_restores_publication() {
        let mut work = focus::Work::default();
        work.goal = Some(SAVE.to_string());
        work.journey = Some(original());
        let limit = Limit::read("只看火山和腾讯，先不要保存").unwrap();
        assert_eq!(revise(&mut work, limit), Some(Update::ScopeChanged));
        let Limit::Only(names) = limit else { panic!() };
        let (goal, reduced) = narrowed(&work, names, &Settings::default()).unwrap();
        assert!(goal.contains("火山") && goal.contains("腾讯") && !goal.contains("阿里"));
        assert!(!reduced.plan.saves() && limit.covers(&reduced.plan));
        assert!(reduced
            .plan
            .steps
            .iter()
            .all(|step| !step.criterion.label().contains("阿里")));
        assert_eq!(Limit::read("只看两家"), Some(Limit::Sources(2)));
        assert_eq!(Limit::read("只看火山和腾讯两家"), Some(limit));
        for raw in [
            "只看火山两家",
            "只查腾讯和阿里三家",
            "只看火山然后发送",
            "只看阿里和",
            "只看腾讯和腾讯",
            "只看阿里？",
            "他说只看火山",
        ] {
            assert_eq!(Limit::read(raw), None, "{raw}");
        }
    }

    #[test]
    fn only_an_explicit_limit_can_change_the_requested_delivery() {
        for raw in [
            "先不要保存到文件里。",
            "不要创建文件",
            "请先别写入文档",
            "这次不用导出",
            "Do not save it.",
            "please don't save a file",
        ] {
            assert_eq!(Limit::read(raw), Some(Limit::NoFile), "{raw}");
        }
        for raw in [
            "不要取消保存",
            "先不要保存吗",
            "不要保存？",
            "你说不要保存",
            "输入“不要保存”",
            "不要保存我的密码",
            "别写错文件名",
            "不要保存到桌面，要保存到下载目录",
            "不保存就不行",
            "不要保存。然后继续发送",
            "he said do not save it",
            "shouldn't we save it?",
            "stop",
        ] {
            assert_eq!(Limit::read(raw), None, "{raw}");
        }
    }

    #[test]
    fn the_same_clause_narrows_a_complete_goal_and_cannot_omit_a_source() {
        let both = Plan::catalog(READ).unwrap();
        assert!(!both.saves());
        for end in [
            "，先不要保存到文件里。",
            "只看这两家的结果先不要保存到文件里",
            "，请不要创建文件",
        ] {
            assert_eq!(
                Plan::catalog(&format!("{READ}{end}")).as_ref(),
                Some(&both),
                "{end}"
            );
        }
        for end in [
            "，只看这三家的结果先不要保存到文件里",
            "，还有一家不记得名字，不要保存",
            "，不要打开网页，只看这两家的结果，先不要保存到文件里",
            "，先不要保存，之后提交",
            "，先不要保存？",
        ] {
            assert!(Plan::catalog(&format!("{READ}{end}")).is_none(), "{end}");
        }
        let saved = Plan::catalog(SAVE).unwrap();
        let amended = Plan::catalog(&format!("{SAVE}先别保存")).unwrap();
        assert!(!amended.saves());
        assert_eq!(amended.steps, saved.steps[..saved.steps.len() - 1]);
    }

    #[test]
    fn a_change_during_a_read_keeps_the_ticket_receipts_and_pending_inquiries() {
        let mut work = focus::Work::default();
        work.goal = Some(SAVE.into());
        let mut j = original();
        let (t, step) = j.next(None).unwrap().unwrap();
        let Goal::Visit(page) = step else {
            panic!("visit expected")
        };
        j.agenda.issue(&t).unwrap();
        let before = j.status();
        work.journey = Some(j);
        assert_eq!(revise(&mut work, Limit::NoFile), Some(Update::Omit));
        assert!(work.audit.lock().withhold_file);
        let j = work.journey.as_mut().unwrap();
        j.agenda.verify(t, Proof::Visited(page.address)).unwrap();
        assert_eq!(j.status(), (1, before.1 - 1));
        j.agenda.resume();
        assert!(!j.plan.saves());
        assert_eq!(j.status(), (1, before.1 - 1));
        assert!(j.result().is_none());
        let mut retry = original();
        retry.apply_delivery(&work.audit.lock()).unwrap();
        assert_eq!(retry.plan, j.plan);
    }

    #[test]
    fn a_limit_during_planning_is_sticky_but_does_not_cross_into_a_new_request() {
        let mut work = focus::Work::default();
        work.goal = Some(SAVE.into());
        assert_eq!(revise(&mut work, Limit::NoFile), Some(Update::Omit));
        let mut planned = original();
        planned.apply_delivery(&work.audit.lock()).unwrap();
        assert!(!planned.plan.saves());
        work.invalidate();
        let mut fresh = original();
        fresh.apply_delivery(&work.audit.lock()).unwrap();
        assert!(fresh.plan.saves());
        work.journey = Some(fresh);
        assert_eq!(
            revise(&mut work, Limit::Sources(2)),
            Some(Update::ScopeChanged)
        );
        assert!(work.audit.lock().scope_changed);
        assert!(original().apply_delivery(&work.audit.lock()).is_err());
    }

    #[test]
    fn only_a_new_task_resets_withdrawal_and_only_resume_reuses_proofs() {
        let mut work = focus::Work::default();
        work.goal = Some(SAVE.into());
        assert_eq!(revise(&mut work, Limit::NoFile), Some(Update::Omit));
        let resumed = work.next_audit(Some(SAVE), true);
        assert!(Arc::ptr_eq(&resumed, &work.audit));
        let amended = work.next_audit(Some(&format!("{SAVE} 补充一下，按时间排序")), true);
        assert!(!Arc::ptr_eq(&amended, &work.audit));
        work.audit.lock().scope_changed = true;
        assert!(!amended.lock().scope_changed);
        assert!(work.next_audit(Some(READ), true).lock().scope_changed);
        work.invalidate();
        work.audit = amended;
        let mut replanned = original();
        replanned.apply_delivery(&work.audit.lock()).unwrap();
        assert!(!replanned.plan.saves());
        let replacement = work.next_audit(Some(SAVE), false);
        let mut fresh = original();
        fresh.apply_delivery(&replacement.lock()).unwrap();
        assert!(fresh.plan.saves());
    }

    #[test]
    fn the_last_reservation_can_be_revoked_but_an_issued_file_cannot_be_forgotten() {
        for issue in [false, true] {
            let mut plan = Plan::default();
            plan.add(Goal::Foreground("Maps".into()), vec![]);
            plan.add(Goal::Publish, vec![0]);
            let mut j = Journey::new(plan, &Settings::default(), false, false).unwrap();
            let first = j.agenda.begin_input(0).unwrap();
            j.agenda
                .verify(first, Proof::Foreground("Maps".into()))
                .unwrap();
            let a = j.agenda.begin(1).unwrap();
            if issue {
                j.agenda.issue(&a).unwrap();
            }
            assert_eq!(j.revoke_file(), !issue);
            assert_eq!(j.withdrawn(&a), !issue);
            j.agenda.resume();
            assert_eq!(j.agenda.complete(), !issue);
            if issue {
                assert_eq!(j.agenda.begin(1).unwrap().phase(), Phase::Inspect);
                assert!(!j.revoke_file());
            } else {
                assert!(j.agenda.issue(&a).is_err());
            }
        }
    }
}
