//! Task-level control. A planner may describe desired observations. Only
//! local adapters can issue effects, collect proofs or accept a result.
//! Desktop controls/frames and remote response ids never go in this state.
use super::*;
use doudive_kernel::agenda::{Agenda, Attempt, Criterion, Failure, Milestone, Phase};
use research::briefing::{self, Source};
use std::path::PathBuf;

#[path = "brain/audit.rs"]
mod audit;
#[path = "brain/events.rs"]
mod events;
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
#[path = "brain/runner.rs"]
mod runner;
#[path = "brain/screen.rs"]
mod screen;
#[path = "brain/skills.rs"]
mod skills;
#[cfg(test)]
#[path = "brain/tests.rs"]
mod tests;
#[path = "brain/writer.rs"]
mod writer;

pub(super) use audit::Audit;
pub(super) use events::Events;
pub(super) use planner::compound;
pub(super) use policy::{disclosure, handoff, positive, sensitive};
pub(super) use screen::Monitor;
pub(super) use skills::Skills;

/// Public resources can be obtained from explicit user URLs, the browser
/// or a built-in collection. Only the last can use an anonymous HTTP client.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Page {
    address: String,
    label: String,
    original: Option<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Goal {
    Foreground(String),
    Visit(Page),
    Read(Page),
    Describe(Vec<String>),
    Publish,
    Screen(screen::Signal),
}

#[derive(Clone)]
struct Extract {
    label: String,
    address: String,
    text: String,
}
#[derive(Clone)]
struct Draft {
    answer: String,
    markdown: String,
    cited: Vec<String>,
}

enum Proof {
    Foreground(String),
    Visited(String),
    Read(Extract),
    Written(PathBuf),
    Draft(Draft),
    Screen(screen::Signal),
}

impl Criterion for Goal {
    type Proof = Proof;
    fn accepts(&self, p: &Proof) -> bool {
        match (self, p) {
            (Self::Foreground(app), Proof::Foreground(actual)) => app.eq_ignore_ascii_case(actual),
            (Self::Visit(page), Proof::Visited(actual)) => page.address == *actual,
            (Self::Read(page), Proof::Read(fact)) => {
                page.address == fact.address && !fact.text.trim().is_empty()
            }
            (Self::Describe(required), Proof::Draft(d)) => {
                !required.is_empty()
                    && d.cited == *required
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
    fn label(&self) -> &'static str {
        match self {
            Self::Foreground(_) => "核对前台应用",
            Self::Visit(_) => "核对页面",
            Self::Read(_) => "读取正文",
            Self::Describe(_) => "整理并核对出处",
            Self::Publish => "保存并回读文件",
            Self::Screen(signal) => signal.label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(super) struct Plan {
    steps: Vec<Milestone<Goal>>,
    browser: Option<String>,
    // Proposed roots are never permission. Ask about every one before
    // opening the first page. These names do not survive as a skill.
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
    fn finish_reading(&mut self, save: bool) {
        let (after, addresses): (Vec<usize>, Vec<String>) = self
            .steps
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match &s.criterion {
                Goal::Read(p) => Some((i, p.address.clone())),
                _ => None,
            })
            .unzip();
        let summary = self.add(Goal::Describe(addresses), after);
        if save {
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
                    }) | Goal::Describe(_)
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
