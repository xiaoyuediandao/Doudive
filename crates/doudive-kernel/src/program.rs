use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use thiserror::Error;

/// A reference to a control in this observation. A literal name can
/// designate a later control only across a proven reveal boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Press,
    Editor,
    Menu,
    Toggle,
    Radio,
    Unsupported,
}

/// id is ephemeral, key is assigned by the platform using retained
/// object equality. A title or rectangle is never a substitute for a key.
#[derive(Clone)]
pub struct Control {
    pub key: u64,
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub enabled: bool,
    /// For a toggle this is "on" or "off". None means unreadable.
    pub value: Option<String>,
}

pub struct Observation {
    pub version: u64,
    pub controls: Vec<Control>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum Fault {
    #[error("invalid program")]
    Invalid,
    #[error("control not uniquely identified")]
    Ambiguous,
    #[error("control not available for this operation")]
    Unavailable,
    #[error("target or prior value changed")]
    Changed,
    #[error("a pending action cannot be issued again")]
    Outstanding,
    #[error("program retired")]
    Retired,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// These are fresh, observation-local IDs, never IDs of a past frame.
    Set(Vec<Step>),
    Press(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Dispatch(Command),
    Observe,
    /// This program has no remaining actions. It cannot declare that
    /// the user's task is done.
    Exhausted,
}

#[derive(Clone, Copy)]
pub enum Delivery {
    Issued,
    Rejected,
    Uncertain,
}

#[derive(Clone)]
enum Target {
    Bound(Control),
    Reveal(String),
}

struct Intent {
    target: Target,
    desired: Option<String>,
}

enum Phase {
    Ready,
    Reserved,
    Reading,
    Retired,
}

/// A single consumer owns the cursor. A decision reserves its input
/// immediately. Only a receipt followed by newer evidence can advance it.
/// Dropping it or reporting ambiguity discards the uncommitted suffix.
pub struct Program {
    intents: Vec<Intent>,
    phase: Phase,
    start: usize,
    end: usize,
    version: u64,
    candidate: Vec<Control>,
    issued: usize,
}

fn validate(c: &Control, value: Option<&str>) -> Result<(), Fault> {
    if !c.enabled || c.key == 0 || c.id.is_empty() {
        return Err(Fault::Unavailable);
    }
    let ok = match (c.kind, value) {
        (Kind::Press, None) => !c.label.is_empty(),
        (Kind::Editor | Kind::Menu, Some(_)) => c.value.is_some(),
        (Kind::Radio, Some("on")) | (Kind::Toggle, Some("on" | "off")) => {
            matches!(c.value.as_deref(), Some("on" | "off"))
        }
        _ => false,
    };
    ok.then_some(()).ok_or(Fault::Invalid)
}

fn unique<'a>(mut items: impl Iterator<Item = &'a Control>) -> Result<Option<&'a Control>, Fault> {
    let first = items.next();
    if items.next().is_some() {
        return Err(Fault::Ambiguous);
    }
    Ok(first)
}

impl Plan {
    pub const LIMIT: usize = 12;

    pub fn validate(&self) -> Result<(), Fault> {
        let mut seen = HashSet::new();
        let mut bytes = 0;
        if !(2..=Self::LIMIT).contains(&self.steps.len()) {
            return Err(Fault::Invalid);
        }
        for s in &self.steps {
            if s.target.trim() != s.target
                || s.target.is_empty()
                || s.target.len() > 300
                || s.target.chars().any(char::is_control)
                || !seen.insert(&s.target)
            {
                return Err(Fault::Invalid);
            }
            if let Some(v) = &s.value {
                bytes += v.len();
                if bytes > 8192 || v.len() > 4096 || v.is_empty() || v.chars().any(char::is_control)
                {
                    return Err(Fault::Invalid);
                }
            }
        }
        Ok(())
    }

    /// Validate the entire proposal before allowing the first action.
    /// An already visible series of buttons has to be specified in order
    /// by the user, and retain live object identity across every press.
    /// Otherwise a press invalidates all ids and a later control must be
    /// a new, strictly scoped reveal.
    pub fn bind(&self, goal: &str, initial: &Observation) -> Result<Program, Fault> {
        self.validate()?;
        let mut intents = Vec::with_capacity(self.steps.len());
        let mut after_press = false;
        let mut keys = HashSet::new();
        let siblings = self.steps.iter().all(|s| {
            s.value.is_none()
                && initial
                    .controls
                    .iter()
                    .any(|c| c.id == s.target && c.kind == Kind::Press)
        });
        let mut remaining = goal;
        for s in &self.steps {
            let id_like = s
                .target
                .strip_prefix('e')
                .is_some_and(|tail| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()));
            let target = if !after_press || siblings {
                let c = match unique(initial.controls.iter().filter(|c| c.id == s.target))? {
                    Some(c) => c,
                    None if !id_like
                        && s.target.chars().count() >= 2
                        && goal.contains(&s.target) =>
                    {
                        unique(initial.controls.iter().filter(|c| c.label == s.target))?
                            .ok_or(Fault::Unavailable)?
                    }
                    _ => return Err(Fault::Unavailable),
                };
                if siblings {
                    if c.label.chars().count() < 2
                        || c.label.chars().any(char::is_control)
                        || initial
                            .controls
                            .iter()
                            .filter(|v| v.label == c.label)
                            .count()
                            != 1
                    {
                        return Err(Fault::Ambiguous);
                    }
                    remaining = remaining.split_once(&c.label).ok_or(Fault::Invalid)?.1;
                }
                validate(c, s.value.as_deref())?;
                if !keys.insert(c.key) {
                    return Err(Fault::Ambiguous);
                }
                Target::Bound(c.clone())
            } else {
                if id_like
                    || !goal.contains(&s.target)
                    || s.target.chars().count() < 2
                    || initial
                        .controls
                        .iter()
                        .any(|c| c.label == s.target || c.id == s.target)
                    || s.value.as_ref().is_some_and(|v| !goal.contains(v))
                {
                    return Err(Fault::Invalid);
                }
                Target::Reveal(s.target.clone())
            };
            after_press |= s.value.is_none();
            intents.push(Intent {
                target,
                desired: s.value.clone(),
            });
        }
        Ok(Program {
            intents,
            phase: Phase::Ready,
            start: 0,
            end: 0,
            version: initial.version,
            candidate: Vec::new(),
            issued: 0,
        })
    }
}

impl Program {
    pub fn observed(&self) -> usize {
        self.start
    }
    pub fn issued(&self) -> usize {
        self.issued
    }
    pub fn length(&self) -> usize {
        self.intents.len()
    }

    /// Evidence is scoped to this program and its originating window.
    /// The caller must reject a change of authority before entering here.
    pub fn decide(&mut self, view: &Observation, changed: bool) -> Result<Decision, Fault> {
        let result = self.advance(view, changed);
        if result.is_err() {
            self.phase = Phase::Retired;
        }
        result
    }

    pub fn receipt(&mut self, outcome: Delivery) -> Result<(), Fault> {
        if !matches!(self.phase, Phase::Reserved) {
            self.phase = Phase::Retired;
            return Err(Fault::Outstanding);
        }
        match outcome {
            Delivery::Issued => {
                self.issued += 1;
                self.phase = Phase::Reading;
            }
            Delivery::Rejected | Delivery::Uncertain => self.phase = Phase::Retired,
        }
        Ok(())
    }

    fn advance(&mut self, view: &Observation, changed: bool) -> Result<Decision, Fault> {
        match self.phase {
            Phase::Retired => return Err(Fault::Retired),
            Phase::Reserved => return Err(Fault::Outstanding),
            _ => {}
        }
        if view.version < self.version
            || (view.version == self.version
                && (matches!(self.phase, Phase::Reading) || !self.candidate.is_empty()))
        {
            return Ok(Decision::Observe);
        }
        self.version = view.version;
        if matches!(self.phase, Phase::Reading) {
            for completed in &self.intents[self.start..self.end] {
                if let Some(want) = &completed.desired {
                    let Target::Bound(prev) = &completed.target else {
                        return Err(Fault::Invalid);
                    };
                    let current = resolve(view, prev)?;
                    if current.value.as_ref() != Some(want) {
                        return if current.value == prev.value {
                            Ok(Decision::Observe)
                        } else {
                            Err(Fault::Changed)
                        };
                    }
                } else if !changed {
                    return Ok(Decision::Observe);
                }
            }
            self.start = self.end;
            self.phase = Phase::Ready;
        }
        if self.start == self.intents.len() {
            return Ok(Decision::Exhausted);
        }
        let press = self.intents[self.start].desired.is_none();
        self.end = if press {
            self.start + 1
        } else {
            self.start
                + self.intents[self.start..]
                    .iter()
                    .take_while(|s| s.desired.is_some())
                    .count()
        };
        // One stable observation is not enough to bind a previously
        // absent (name-only) control. Require two independent reads.
        let mut fresh = Vec::new();
        for item in &self.intents[self.start..self.end] {
            if let Target::Reveal(label) = &item.target {
                let Some(c) = unique(view.controls.iter().filter(|c| c.label == *label))? else {
                    if !self.candidate.is_empty() {
                        return Err(Fault::Changed);
                    }
                    return Ok(Decision::Observe);
                };
                validate(c, item.desired.as_deref())?;
                fresh.push(c);
            }
        }
        if !fresh.is_empty() {
            if self.candidate.is_empty() {
                self.candidate = fresh.iter().map(|c| (*c).clone()).collect();
                return Ok(Decision::Observe);
            }
            if self.candidate.len() != fresh.len()
                || self
                    .candidate
                    .iter()
                    .zip(&fresh)
                    .any(|(a, b)| a.key != b.key || a.value != b.value || a.kind != b.kind)
            {
                return Err(Fault::Changed);
            }
            self.candidate.clear();
            let mut seen = HashSet::new();
            for (item, c) in self.intents[self.start..self.end].iter_mut().zip(fresh) {
                if !seen.insert(c.key) {
                    return Err(Fault::Ambiguous);
                }
                item.target = Target::Bound(c.clone());
            }
        }
        let mut ops = Vec::new();
        for item in &self.intents[self.start..self.end] {
            let Target::Bound(prev) = &item.target else {
                return Err(Fault::Invalid);
            };
            let now = resolve(view, prev)?;
            if let Some(want) = &item.desired {
                if now.value != prev.value && now.value.as_ref() != Some(want) {
                    return Err(Fault::Changed);
                }
                if now.value.as_ref() == Some(want) {
                    continue;
                }
            } else {
                // A later name cannot silently bind to an unrelated
                // control that already existed before this press.
                for later in &self.intents[self.end..] {
                    if let Target::Bound(bound) = &later.target {
                        // Do not allow a vanished object to re-enter a batch
                        // at a later step under its old label.
                        resolve(view, bound)?;
                    }
                    if let Target::Reveal(name) = &later.target {
                        if view.controls.iter().any(|c| c.label == *name) {
                            return Err(Fault::Ambiguous);
                        }
                    }
                }
            }
            ops.push(Step {
                target: now.id.clone(),
                value: item.desired.clone(),
            });
        }
        if ops.is_empty() {
            self.start = self.end;
            return self.advance(view, changed);
        }
        self.phase = Phase::Reserved;
        Ok(Decision::Dispatch(if press {
            Command::Press(ops.remove(0).target)
        } else {
            Command::Set(ops)
        }))
    }
}

fn resolve<'a>(view: &'a Observation, old: &Control) -> Result<&'a Control, Fault> {
    let c = unique(view.controls.iter().filter(|c| c.key == old.key))?.ok_or(Fault::Changed)?;
    if c.kind != old.kind || c.label != old.label || !c.enabled || c.id.is_empty() {
        return Err(Fault::Changed);
    }
    Ok(c)
}
