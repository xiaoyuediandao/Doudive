//! The existing guarded GUI driver can operate on an unfamiliar interface.
//! It receives a list of outstanding observations, not an executable macro.
//! Inputs are still committed by the one foreground controller.
use super::*;
use doudive_ark::types::FieldEdit;
use doudive_macos_sys::{AxSnapshot, ReadableElement};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    App(String),
    Field(String, String),
    Press(String),
    Visible(String),
}
impl Signal {
    pub fn label(&self) -> &'static str {
        match self {
            Self::App(_) => "核对应用",
            Self::Field(..) => "回读字段",
            Self::Visible(_) => "核对界面",
            Self::Press(_) => "核对点击",
        }
    }
    fn name(&self) -> &str {
        match self {
            Self::App(n) | Self::Field(n, _) | Self::Visible(n) | Self::Press(n) => n,
        }
    }
    pub(super) fn read(&self, s: &AxSnapshot) -> bool {
        if s.incomplete || s.app_pid <= 0 || policy::handoff(s) {
            return false;
        }
        match self {
            Self::App(n) => s.app_name.eq_ignore_ascii_case(n),
            Self::Field(n, value) => field(s, n).is_some_and(|e| e.value == *value),
            Self::Visible(n) => s.elements.iter().any(|e| {
                !e.occluded && (e.title == *n || (e.role == "AXStaticText" && e.value == *n))
            }),
            Self::Press(_) => false,
        }
    }
}
fn field<'a>(s: &'a AxSnapshot, label: &str) -> Option<&'a ReadableElement> {
    let mut matches = s.elements.iter().filter(|e| {
        matches!(e.role.as_str(), "AXTextArea" | "AXTextField")
            && e.title.trim_end_matches([':', '：']) == label
    });
    let e = matches.next()?;
    (matches.next().is_none() && !e.occluded && e.value != "[secure]").then_some(e)
}

impl Journey {
    /// A later edit can reset an earlier field. Require simultaneous
    /// readback before finishing a form, even on a resumed task.
    pub(super) fn form_current(&self, view: Option<&AxSnapshot>) -> bool {
        if !self
            .plan
            .steps
            .iter()
            .all(|g| matches!(g.criterion, Goal::Screen(Signal::Field(..))))
        {
            return true;
        }
        view.is_some_and(|s| {
            self.plan
                .steps
                .iter()
                .all(|g| matches!(&g.criterion,Goal::Screen(check) if check.read(s)))
        })
    }
    pub(super) fn sample(&mut self, s: &AxSnapshot) -> Result<usize> {
        let before = self.status().0;
        // Disjoint fields may all be verified by one snapshot. An
        // outstanding input cannot be verified by looking at a proposal.
        loop {
            let Some((i, signal)) =
                self.agenda
                    .ready()
                    .find_map(|i| match &self.plan.steps[i].criterion {
                        Goal::Screen(check) if check.read(s) => Some((i, check.clone())),
                        _ => None,
                    })
            else {
                break;
            };
            let attempt = self.agenda.begin(i)?;
            self.agenda.verify(attempt, Proof::Screen(signal))?;
        }
        Ok(self.status().0 - before)
    }
    fn status_line(&self) -> String {
        let mut list = Vec::new();
        for (g, _, p) in self.agenda.entries() {
            let Goal::Screen(signal) = g else {
                continue;
            };
            list.push((signal.label(), signal.name(), p.is_some()));
        }
        let (done, total) = self.status();
        let details = serde_json::to_string(&list).unwrap_or_default();
        format!("[本机验收 {done}/{total}] 下列各项为类型、原指令名称、是否已有回执。{details}。只处理尚缺的结果。新画面与记录有冲突时先核对。不得重做已经生效的操作。")
    }

    /// A fully bound literal form can run without a screen-model round trip.
    /// Match the *whole* user instruction locally, including every literal.
    /// Only freshly identified, empty, unambiguous editors are eligible.
    pub(super) fn local_form(
        &self,
        goal: &str,
        s: &AxSnapshot,
        preferred: Option<&str>,
    ) -> Option<Vec<FieldEdit>> {
        if s.incomplete || policy::handoff(s) || s.web.as_ref().is_some_and(|w| w.in_dialog) {
            return None;
        }
        let mut lines = goal.lines().filter(|l| !l.trim().is_empty());
        if !matches!(
            lines.next()?.trim().trim_end_matches([':', '：']),
            "填写" | "填写表单" | "填写以下字段" | "填入" | "Fill" | "Fill these fields"
        ) {
            return None;
        }
        let mut actions = Vec::new();
        let mut targets = std::collections::HashSet::new();
        for (g, _, proof) in self.agenda.entries() {
            let Goal::Screen(Signal::Field(label, value)) = g else {
                return None;
            };
            let (name, literal) = lines.next()?.split_once([':', '：', '='])?;
            let literal = literal.trim();
            let quoted = [('“', '”'), ('「', '」'), ('"', '"')]
                .iter()
                .find_map(|&(l, r)| literal.strip_prefix(l)?.strip_suffix(r));
            if name.trim() != label
                || quoted != Some(value)
                || !targets.insert(label)
                || !value
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-".contains(c))
                || value.starts_with(['+', '-', '='])
            {
                return None;
            }
            let e = field(s, label)?;
            if proof.is_some() {
                if e.value != *value {
                    return None;
                }
                continue;
            }
            if !e.enabled || !e.value.is_empty() {
                return None;
            }
            let edit = FieldEdit {
                id: e.id.clone(),
                value: value.clone(),
            };
            if Some(label.as_str()) == preferred {
                actions.insert(0, edit);
            } else {
                actions.push(edit);
            }
        }
        (lines.next().is_none() && targets.len() >= 2 && targets.len() <= 10).then_some(actions)
    }
}

#[derive(Default)]
pub(in crate::orchestrator) struct Monitor {
    pub(super) active: bool,
    resume: bool,
    broad: bool,
    misses: u8,
    remaining: usize,
    local_issued: bool,
    audited: bool,
    missing: Option<String>,
    repair: String,
}
impl Monitor {
    pub(super) fn tracked(resume: bool) -> Self {
        Self {
            resume,
            active: true,
            remaining: usize::MAX,
            ..Default::default()
        }
    }
    pub(super) fn fallback(goal: &str) -> Self {
        Self {
            broad: compound(goal) && !policy::sensitive(goal),
            ..Default::default()
        }
    }
    pub fn outstanding(&self) -> bool {
        self.active && self.remaining > 0
    }
    pub fn planning(&self) -> bool {
        self.active || self.broad
    }
    pub fn admit_scene(&mut self, job: &Execution, scene: &desktop::Scene) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let ok = job.journey(|j| {
            if self.resume && j.screen_origin.as_ref().is_some_and(|b| !b.contains(scene)) {
                return false;
            }
            if let Some(bound) = events::Bound::from(scene) {
                j.screen_origin = Some(bound);
            }
            true
        })?;
        if !ok {
            return job.pause_for_page("请返回原窗口和文档后继续，尚未执行新操作");
        }
        self.resume = false;
        Ok(())
    }
    pub fn inspect(&mut self, job: &Execution, goal: &str, scene: &desktop::Scene) -> Result<()> {
        if !self.planning() {
            return Ok(());
        }
        let Some(s) = scene.controls.as_ref().filter(|s| {
            scene
                .surface
                .as_ref()
                .is_some_and(|w| w.identifies(s.app_pid))
        }) else {
            job.feed.events().clear();
            return Ok(());
        };
        if self.broad {
            job.audit.lock().observe(s, goal);
            return Ok(());
        }
        if !job.journey(|j| j.reconcile(s))?? {
            return job.pause_for_page("上次点击结果还无法确认，未重新点击。请核对界面");
        }
        let (added, captured, (done, total)) = job.journey(|j| {
            let captured = job.feed.events().drain(j, scene)?;
            let added = j.sample(s)? + captured;
            job.feed.events().arm(j, scene);
            Ok::<_, anyhow::Error>((added, captured, j.status()))
        })??;
        if captured > 0 {
            measure!(job.diagnostic(), "observed_outcome", count = captured);
        }
        if added > 0 {
            bridge::append_log(&format!("已从界面核实 {done}/{total} 项"));
            self.misses = 0;
            self.repair.clear();
        }
        job.feed.progress(done, total);
        self.remaining = total - done;
        Ok(())
    }
    pub fn applied(&mut self, job: &Execution, goal: &str, a: &AgentAction) {
        if self.broad {
            self.audited = false;
            job.audit.lock().committed(a, goal);
        }
    }
    pub fn append(&self, job: &Execution, prompt: &mut String) -> Result<()> {
        if self.active {
            prompt.push('\n');
            prompt.push_str(&job.journey(|j| j.status_line())?);
        }
        if !self.repair.is_empty() {
            prompt.push('\n');
            prompt.push_str(&self.repair);
        }
        if self.planning() {
            job.feed.append(prompt);
        }
        Ok(())
    }
    pub fn premature(&mut self, job: &Execution, goal: &str) -> Result<String> {
        job.skills.lock().forget(goal);
        self.misses += 1;
        measure!(
            job.diagnostic(),
            "premature_finish",
            remaining = self.remaining,
            attempt = self.misses
        );
        if self.misses >= 3 {
            return job
                .pause_for_page("还有目标未核实，已保存已完成的步骤，暂时交还控制")
                .map(|_| String::new());
        }
        let status = if self.active {
            job.journey(|j| j.status_line())?
        } else if let Some(span) = self.missing.take() {
            format!("原指令中尚缺结果的部分 {span:?}。")
        } else {
            "还没有足够的本机回执证明整个目标已完成。".to_owned()
        };
        self.repair = if self.misses == 1 {
            "上次结束建议缺少回执。先观察缺失项，不要重复输入。"
        } else {
            "两次未能确认。仅为缺失项改用其他定位方式，检查滚动区域、遮挡或重名。禁止重新开始。"
        }
        .to_owned();
        self.repair = format!("{status}\n{}", self.repair);
        bridge::append_log("仍有结果未核实，继续处理缺失项");
        Ok(self.repair.clone())
    }
    pub fn needs_review(&self) -> bool {
        self.broad && !self.audited
    }
    pub async fn review(
        &mut self,
        job: &Execution,
        goal: &str,
        claim: &str,
        settings: &Settings,
        spoken: bool,
    ) -> Result<bool> {
        if !self.needs_review() {
            return Ok(true);
        }
        let finding = job.assess(goal, claim, settings, spoken).await?;
        job.require_surface().await?;
        self.audited = finding == audit::Finding::Supported;
        if let audit::Finding::Missing(span) = finding {
            self.missing = Some(span);
        }
        Ok(self.audited)
    }
    pub fn finish(&self, job: &Execution, goal: &str) -> Result<()> {
        if self.active {
            if !job.journey(|j| j.agenda.complete())? {
                return job.pause_for_page("仍有未完成的目标，已保留执行记录");
            }
            let latest = job.observation.lock().clone();
            if !job.journey(|j| j.form_current(latest.as_ref()))? {
                return job.pause_for_page("有字段在填写后变化，未重复写入，请核对当前表单");
            }
            job.graduate(goal)?;
        }
        Ok(())
    }
    pub fn form(
        &mut self,
        job: &Execution,
        goal: &str,
        s: &AxSnapshot,
    ) -> Result<Option<ToolInvocation>> {
        if !self.active || self.local_issued {
            return Ok(None);
        }
        let preferred = job.feed.focus();
        let Some(fields) = job.journey(|j| j.local_form(goal, s, preferred.as_deref()))? else {
            return Ok(None);
        };
        self.local_issued = true;
        if fields.is_empty() {
            return Ok(None);
        }
        Ok(Some(ToolInvocation {
            call_id: String::new(),
            name: "gui_form".into(),
            arguments_raw: String::new(),
            action: AgentAction::Form { fields },
        }))
    }
    pub fn local_complete(&self) -> bool {
        self.local_issued && !self.outstanding()
    }
}
