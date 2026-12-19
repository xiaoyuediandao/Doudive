//! Process-local templates. Retain only a keyed fingerprint of the command
//! shape, typed slots and spans. Never cache user values, app names, URLs,
//! AX identifiers, coordinates, proofs, check results, authorizations or text.
use super::planner::{Proposal, Step};
use std::collections::{hash_map::RandomState, VecDeque};
use std::hash::BuildHasher;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::orchestrator) struct Skills {
    seed: RandomState,
    entries: VecDeque<(u64, Instant, Vec<Op>)>,
}

struct Span {
    part: usize,
    start: usize,
    len: Option<usize>,
}
enum Op {
    App(Span),
    Visit(Span, Span),
    Read(Span, Span),
    Visible(Span),
    Field(Span, Span),
    Press(Span),
    Answer,
    Save,
}
struct Shape<'a> {
    key: u64,
    parts: Vec<&'a str>,
}

impl<'a> Shape<'a> {
    fn parse(goal: &'a str, seed: &RandomState) -> Option<Self> {
        if goal.len() > 3200 || super::policy::sensitive(goal) {
            return None;
        }
        let mut parts = Vec::new();
        let mut rest = goal;
        let mut pattern = String::new();
        while let Some((at, c)) = rest
            .char_indices()
            .find(|&(i, c)| matches!(c, '“' | '「' | '"') || rest[i..].starts_with("https://"))
        {
            let (open, end, close) = if c == 'h' {
                let url = rest[at..]
                    .split(|c: char| {
                        !c.is_ascii() || c.is_ascii_whitespace() || ",;\"'<>[](){}".contains(c)
                    })
                    .next()?
                    .trim_end_matches('.');
                (at, at + url.len(), 0)
            } else {
                let right = match c {
                    '“' => '”',
                    '「' => '」',
                    _ => '"',
                };
                let open = at + c.len_utf8();
                (open, open + rest[open..].find(right)?, right.len_utf8())
            };
            if open >= end || parts.len() >= 32 {
                return None;
            }
            pattern.push_str(&rest[..open]);
            pattern.push(if c == 'h' { '\x01' } else { '\x02' });
            parts.push(&rest[..open]);
            parts.push(&rest[open..end]);
            let after = &rest[end..end + close];
            pattern.push_str(after);
            rest = &rest[end + close..];
        }
        pattern.push_str(rest);
        parts.push(rest);
        Some(Self {
            key: seed.hash_one(pattern),
            parts,
        })
    }
    fn bind(&self, text: &str) -> Option<Span> {
        let mut hits = self.parts.iter().enumerate().filter_map(|(part, v)| {
            if part % 2 == 1 {
                return (*v == text).then_some(Span {
                    part,
                    start: 0,
                    len: None,
                });
            }
            let start = v.find(text)?;
            (v.matches(text).count() == 1).then_some(Span {
                part,
                start,
                len: Some(text.len()),
            })
        });
        let result = hits.next()?;
        hits.next().is_none().then_some(result)
    }
    fn resolve(&self, s: &Span) -> Option<String> {
        let v = *self.parts.get(s.part)?;
        Some(
            v.get(s.start..s.len.map_or(v.len(), |n| s.start + n))?
                .to_owned(),
        )
    }
    fn compile(&self, s: &Step) -> Option<Op> {
        Some(match s {
            Step::App { target } => Op::App(self.bind(target)?),
            Step::Visit { target, url } => Op::Visit(self.bind(target)?, self.bind(url)?),
            Step::Read { target, url } => Op::Read(self.bind(target)?, self.bind(url)?),
            Step::Visible { target } => Op::Visible(self.bind(target)?),
            Step::Press { target } => Op::Press(self.bind(target)?),
            Step::Field { target, value } => Op::Field(self.bind(target)?, self.bind(value)?),
            Step::Answer {} => Op::Answer,
            Step::Save {} => Op::Save,
        })
    }
    fn fill(&self, op: &Op) -> Option<Step> {
        Some(match op {
            Op::App(t) => Step::App {
                target: self.resolve(t)?,
            },
            Op::Visit(t, u) => Step::Visit {
                target: self.resolve(t)?,
                url: self.resolve(u)?,
            },
            Op::Read(t, u) => Step::Read {
                target: self.resolve(t)?,
                url: self.resolve(u)?,
            },
            Op::Visible(t) => Step::Visible {
                target: self.resolve(t)?,
            },
            Op::Press(t) => Step::Press {
                target: self.resolve(t)?,
            },
            Op::Field(t, v) => Step::Field {
                target: self.resolve(t)?,
                value: self.resolve(v)?,
            },
            Op::Answer => Step::Answer {},
            Op::Save => Step::Save {},
        })
    }
}

impl Skills {
    pub(super) fn lookup(&self, goal: &str) -> Option<Proposal> {
        let shape = Shape::parse(goal, &self.seed)?;
        let (_, _, recipe) = self
            .entries
            .iter()
            .find(|(key, at, _)| *key == shape.key && at.elapsed() < Duration::from_secs(1800))?;
        Some(Proposal {
            steps: recipe
                .iter()
                .map(|op| shape.fill(op))
                .collect::<Option<Vec<_>>>()?,
        })
    }
    pub(super) fn forget(&mut self, goal: &str) {
        if let Some(shape) = Shape::parse(goal, &self.seed) {
            self.entries.retain(|(key, _, _)| *key != shape.key);
        }
    }
    pub(super) fn remember(&mut self, goal: &str, draft: &Proposal) -> bool {
        let Some(shape) = Shape::parse(goal, &self.seed) else {
            return false;
        };
        let Some(recipe) = draft
            .steps
            .iter()
            .map(|s| shape.compile(s))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        self.entries.retain(|(key, _, _)| *key != shape.key);
        self.entries.push_front((shape.key, Instant::now(), recipe));
        self.entries.truncate(24);
        true
    }
}
