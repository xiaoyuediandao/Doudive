//! Task-level control. A planner may describe desired observations. Only
//! local adapters can issue effects, collect proofs or accept a result.
//! Desktop controls/frames and remote response ids never go in this state.
use super::*;
use doudive_kernel::agenda::{Agenda, Attempt, Criterion, Failure, Milestone, Phase};
use research::briefing::{self, Source};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[path = "brain/alternatives.rs"]
mod alternatives;
#[path = "brain/audit.rs"]
mod audit;
#[path = "brain/delivery.rs"]
mod delivery;
#[path = "brain/dependency.rs"]
mod dependency;
#[path = "brain/events.rs"]
mod events;
#[path = "brain/flow.rs"]
mod flow;
#[path = "brain/initial.rs"]
mod initial;
#[path = "brain/observations.rs"]
mod observations;
#[path = "brain/panel.rs"]
mod panel;
#[path = "brain/planner.rs"]
mod planner;
#[path = "brain/policy.rs"]
mod policy;
#[path = "brain/press.rs"]
mod press;
#[path = "brain/reactions.rs"]
mod reactions;
#[path = "brain/reader.rs"]
mod reader;
#[path = "brain/recovery.rs"]
mod recovery;
#[path = "brain/report.rs"]
mod report;
#[path = "brain/runner.rs"]
mod runner;
#[path = "brain/screen.rs"]
mod screen;
#[path = "brain/search.rs"]
mod search;
#[path = "brain/skills.rs"]
mod skills;
#[path = "brain/sources.rs"]
mod sources;
#[cfg(test)]
#[path = "brain/tests.rs"]
mod tests;
#[path = "brain/voice_plan.rs"]
mod voice_plan;
#[path = "brain/witness.rs"]
mod witness;
#[path = "brain/writer.rs"]
mod writer;
pub(super) use voice_plan::VoicePlan;
pub(super) use witness::{QuoteTurn, Readback};

pub(super) use audit::Audit;
pub(super) use delivery::Limit as DeliveryLimit;
pub(super) use events::Events;
pub(super) use flow::mentions_app;
pub(super) use observations::Rejection;
pub(super) use panel::Turn as SceneTurn;
pub(super) use planner::compound;
#[cfg(test)]
pub(super) use policy::disclosure;
pub(super) use policy::{handoff, positive, sensitive};
pub(super) use screen::{AfterResponse, Monitor};
pub(super) use skills::Skills;
pub(super) fn same_view(before: &desktop::Scene, after: &desktop::Scene) -> bool {
    events::Bound::from(before).is_some_and(|origin| origin.contains(after))
}

/// Public resources can be obtained from explicit user URLs, the browser
/// or a built-in collection. Only the last can use an anonymous HTTP client.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Page {
    address: String,
    label: String,
    original: Option<Source>,
    query: Option<search::Query>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Goal {
    Foreground(String),
    Visit(Page),
    Read(Page),
    Describe {
        sources: Vec<String>,
        format: report::Format,
    },
    Publish,
    Screen(screen::Signal),
}

#[derive(Clone, Serialize, Deserialize)]
struct Extract {
    #[serde(default)]
    survey: search::Survey,
    models: Vec<briefing::Model>,
    hits: Vec<search::Hit>,
    label: String,
    address: String,
    text: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Draft {
    answer: String,
    markdown: String,
    cited: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
enum Proof {
    Foreground(String),
    Visited(String),
    Read(Extract),
    Written(PathBuf),
    Draft(Draft),
    #[serde(skip)]
    Screen(screen::Signal),
}

impl Criterion for Goal {
    type Proof = Proof;
    fn accepts(&self, p: &Proof) -> bool {
        match (self, p) {
            (Self::Foreground(app), Proof::Foreground(actual)) => app.eq_ignore_ascii_case(actual),
            (Self::Visit(page), Proof::Visited(actual)) => page.address == *actual,
            (Self::Read(page), Proof::Read(fact)) => {
                page.address == fact.address
                    && !fact.text.trim().is_empty()
                    && (page.query.is_none()
                        || (fact.survey.finished && search::valid_partial(page, fact)))
            }
            (Self::Describe { sources, .. }, Proof::Draft(d)) => {
                !sources.is_empty()
                    && d.cited == *sources
                    && !d.answer.trim().is_empty()
                    && d.markdown.starts_with("# ")
            }
            (Self::Publish, Proof::Written(p)) => {
                p.is_absolute() && p.extension().is_some_and(|e| e == "md")
            }
            (Self::Screen(expected), Proof::Screen(actual)) => expected == actual,
            _ => false,
        }
    }
}

impl Goal {
    fn label(&self) -> String {
        match self {
            Self::Foreground(_) => "核对前台应用".into(),
            Self::Visit(page) if page.query.is_some() => format!("站内搜索 · {}", page.label),
            Self::Visit(page) => format!("核对页面 · {}", page.label),
            Self::Read(page) => format!("读取正文 · {}", page.label),
            Self::Describe { .. } => "整理并核对出处".into(),
            Self::Publish => "保存并回读文件".into(),
            Self::Screen(signal) => signal.label().into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(super) struct Plan {
    steps: Vec<Milestone<Goal>>,
    browser: Option<String>,
    // Proposed roots are never permission. Check each exact host on
    // first use. An approval is never persisted as a skill.
    proposed_hosts: Vec<String>,
}
impl Plan {
    fn add(&mut self, criterion: Goal, after: Vec<usize>) -> usize {
        let id = self.steps.len();
        self.steps.push(Milestone { criterion, after });
        id
    }
    fn visit(&mut self, page: Page, read: bool, browser: bool) {
        let visit = browser.then(|| {
            let prev = self
                .steps
                .iter()
                .rposition(|s| matches!(s.criterion, Goal::Visit(_) | Goal::Foreground(_)));
            self.add(Goal::Visit(page.clone()), prev.into_iter().collect())
        });
        if read {
            self.add(Goal::Read(page), visit.into_iter().collect());
        }
    }
    fn respect_source_order(&mut self, goal: &str) {
        if planner::unordered(goal) {
            for step in &mut self.steps {
                if matches!(step.criterion, Goal::Visit(_)) {
                    // Only remove an artificial serial order among independent
                    // sources. Each Read still requires its own Visit.
                    step.after.clear();
                }
            }
        }
    }
    fn finish_reading(&mut self, report: report::Output) {
        let (after, addresses): (Vec<usize>, Vec<String>) = self
            .steps
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match &s.criterion {
                Goal::Read(p) => Some((i, p.address.clone())),
                _ => None,
            })
            .unzip();
        let summary = self.add(
            Goal::Describe {
                sources: addresses,
                format: report.format,
            },
            after,
        );
        if report.save {
            self.add(Goal::Publish, vec![summary]);
        }
    }
    fn saves(&self) -> bool {
        self.steps.iter().any(|s| s.criterion == Goal::Publish)
    }
    fn on_screen(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.criterion, Goal::Screen(_)))
    }
    fn independent(&self) -> bool {
        !self.steps.is_empty()
            && self.steps.iter().all(|s| {
                matches!(
                    &s.criterion,
                    Goal::Read(Page {
                        original: Some(_),
                        ..
                    }) | Goal::Describe { .. }
                )
            })
    }
    fn effects(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| {
                matches!(
                    s.criterion,
                    Goal::Visit(_)
                        | Goal::Foreground(_)
                        | Goal::Publish
                        | Goal::Screen(screen::Signal::Press(_))
                )
            })
            .count()
    }
}

/// Lifetime is the active goal, plus the user's existing explicit pause
/// window. A resume gets a new owner and fresh observations.
pub(super) struct Journey {
    plan: Plan,
    agenda: Agenda<Goal>,
    extracts: Vec<Extract>,
    writer: writer::Writer,
    published: Arc<Mutex<Option<PathBuf>>>,
    candidate: Option<PathBuf>,
    restored: bool,
    approved_hosts: Vec<String>,
    expanded: bool,
    settings: policy::ScopeKey,
    credentials: Option<std::sync::Weak<()>>,
    learned: bool,
    assisted: bool,
    recipe: Option<planner::Proposal>,
    screen_origin: Option<events::Bound>,
    awaiting: Option<(usize, screen::Signal)>,
}
impl Journey {
    fn new(plan: Plan, settings: &Settings, learned: bool, assisted: bool) -> Result<Self> {
        ensure!(
            plan.effects() <= settings.max_steps_per_turn,
            "任务超过单轮操作上限"
        );
        let agenda = Agenda::new(plan.steps.clone(), 3)?;
        Ok(Self {
            plan,
            agenda,
            extracts: Vec::new(),
            writer: Default::default(),
            published: Arc::default(),
            candidate: None,
            restored: false,
            approved_hosts: Vec::new(),
            expanded: false,
            settings: policy::ScopeKey::new(settings),
            credentials: None,
            learned,
            assisted,
            recipe: None,
            screen_origin: None,
            awaiting: None,
        })
    }
    fn status(&self) -> (usize, usize) {
        (
            self.agenda
                .entries()
                .filter(|(_, _, p)| p.is_some())
                .count(),
            self.plan.steps.len(),
        )
    }
    // Only an all-public read can rebind to an already running browser.
    // User-defined UI input still requires the original window.
    pub(super) fn public_read(&self) -> bool {
        !self.plan.steps.is_empty()
            && self.plan.steps.iter().all(|step| {
                matches!(
                    step.criterion,
                    Goal::Visit(_) | Goal::Read(_) | Goal::Describe { .. } | Goal::Publish
                )
            })
    }
    pub(super) fn can_pause(&self) -> bool {
        !self.agenda.complete()
            && !self.plan.on_screen()
            && self
                .agenda
                .entries()
                .all(|(_, phase, _)| phase != Phase::Denied)
    }
    pub(super) fn held_progress(&self) -> Option<String> {
        let (goal, _, _) = self
            .agenda
            .entries()
            .find(|(_, phase, _)| *phase == Phase::Held)?;
        let (done, total) = self.status();
        Some(format!("已核实 {done}/{total} 项 · {}待确认", goal.label()))
    }
    pub(super) fn paused_progress(&self) -> Option<String> {
        self.held_progress().or_else(|| {
            let (g, _, _) = self.agenda.entries().find(|(_, _, p)| p.is_none())?;
            let (done, total) = self.status();
            Some(format!("已核实 {done}/{total} 项 · {}待确认", g.label()))
        })
    }
    pub(super) fn partial(&self) -> String {
        let (done, total) = self.status();
        let mut lines = vec![format!("已核实 {done}/{total} 项")];
        if let Some(draft) = self.proof() {
            lines.push(draft.answer.clone());
        } else if self.public_read() {
            for (goal, _, proof) in self.agenda.entries() {
                let Goal::Read(page) = goal else {
                    continue;
                };
                let data = match proof {
                    Some(Proof::Read(fact)) => Some(fact),
                    _ => self
                        .extracts
                        .iter()
                        .find(|e| e.address == page.address && e.survey.finished),
                };
                if let Some(fact) = data {
                    let excerpt = fact.text.trim().chars().take(180).collect::<String>();
                    if !excerpt.is_empty() {
                        lines.push(format!("{} · {excerpt}", fact.label));
                    }
                }
            }
        }
        let missing = self
            .agenda
            .entries()
            .filter(|(_, _, p)| p.is_none())
            .map(|(g, _, _)| {
                let name = match g {
                    Goal::Screen(s) => s.name(),
                    Goal::Foreground(s) => s,
                    _ => return g.label(),
                };
                if policy::sensitive(name) {
                    return g.label();
                }
                format!(
                    "{}「{}」",
                    g.label(),
                    name.chars().take(36).collect::<String>()
                )
            })
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            lines.push(format!("未完成 · {}", missing.join("、")));
        }
        lines.join("\n")
    }
    fn proof(&self) -> Option<&Draft> {
        self.agenda.entries().find_map(|(_, _, p)| match p {
            Some(Proof::Draft(d)) => Some(d),
            _ => None,
        })
    }
    fn result(&self) -> Option<String> {
        if !self.agenda.complete() {
            return None;
        }
        let mut output = self.proof().map_or_else(String::new, |d| d.answer.clone());
        for (_, _, proof) in self.agenda.entries() {
            if let Some(Proof::Written(path)) = proof {
                output.insert_str(
                    0,
                    &format!("已保存到下载目录 · {}\n", path.file_name()?.to_str()?),
                );
            }
        }
        Some(output)
    }
}

impl Execution {
    fn journey<T>(&self, f: impl FnOnce(&mut Journey) -> T) -> Result<T> {
        let mut slot = self.active_task.lock();
        self.check()?;
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()),
            "任务已切换"
        );
        let j = slot.journey.as_mut().context("没有可接续的计划")?;
        ensure!(
            j.credentials
                .as_ref()
                .is_some_and(|epoch| epoch.ptr_eq(&self.ark.read().credential_epoch())),
            "凭据已切换，请重新下达任务"
        );
        ensure!(
            j.settings == policy::ScopeKey::new(&self.settings.read()),
            "设置已变化，请重新下达任务"
        );
        Ok(f(j))
    }
}
