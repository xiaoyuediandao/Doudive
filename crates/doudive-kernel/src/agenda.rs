//! Goal progress. Models suggest criteria, but only the host can instantiate
//! a criterion and produce its evidence. Neither an issued input nor a
//! provider's completion event can satisfy a dependency.
use std::sync::Arc;

pub const MAX_MILESTONES: usize = 32;

/// Immutable across retries and changes of strategy. Keep volatile handles
/// (mouse coordinates, AX objects, browser tabs, credentials) in the host.
pub trait Criterion {
    type Proof;
    fn accepts(&self, proof: &Self::Proof) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Milestone<C> {
    pub criterion: C,
    /// Zero based indices in topological order. All parents are required.
    pub after: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Ready,
    /// Read-only inspection after an uncertain input or interruption.
    Inspect,
    /// Ask for a new method for this criterion only.
    Repair,
    Held,
    Verified,
    Denied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// A read failed, or dispatch was definitively refused before any input.
    NoEffect,
    /// A side effect may already have occurred. No automatic replay.
    Uncertain,
    /// Waiting for a person. Continuing is not approval for another effect.
    Human,
    /// Policy refusal. No planner is allowed to retry this operation.
    Denied,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AgendaError {
    #[error("任务计划的步骤数无效")]
    Size,
    #[error("任务依赖错误")]
    Dependency,
    #[error("当前步骤尚不可执行")]
    NotReady,
    #[error("执行回执已过期")]
    Stale,
    #[error("回执与预期结果不一致")]
    WrongProof,
}

/// Unique per lease, including across different agendas and resumes.
#[derive(Debug)]
pub struct Attempt {
    id: Arc<()>,
    index: usize,
    phase: Phase,
}
impl Attempt {
    pub fn index(&self) -> usize {
        self.index
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
}

struct Entry<C: Criterion> {
    goal: Milestone<C>,
    phase: Phase,
    active: Option<Arc<()>>,
    issued: bool,
    misses: u8,
    repairs: u8,
    proof: Option<C::Proof>,
}

pub struct Agenda<C: Criterion> {
    steps: Vec<Entry<C>>,
    repairs_left: u8,
}

impl<C: Criterion> Agenda<C> {
    pub fn new(plan: Vec<Milestone<C>>, max_repairs: u8) -> Result<Self, AgendaError> {
        if !(1..=MAX_MILESTONES).contains(&plan.len()) {
            return Err(AgendaError::Size);
        }
        for (i, step) in plan.iter().enumerate() {
            if step.after.len() > i
                || step
                    .after
                    .iter()
                    .enumerate()
                    .any(|(pos, &p)| p >= i || step.after[..pos].contains(&p))
            {
                return Err(AgendaError::Dependency);
            }
        }
        let steps = plan
            .into_iter()
            .map(|goal| Entry {
                goal,
                phase: Phase::Ready,
                active: None,
                issued: false,
                misses: 0,
                repairs: 0,
                proof: None,
            })
            .collect();
        Ok(Self {
            steps,
            repairs_left: max_repairs,
        })
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&C, Phase, Option<&C::Proof>)> {
        self.steps
            .iter()
            .map(|e| (&e.goal.criterion, e.phase, e.proof.as_ref()))
    }
    pub fn complete(&self) -> bool {
        self.steps.iter().all(|e| e.proof.is_some())
    }

    /// At most one effect can be waiting for a receipt. Restoring its
    /// index must force inspection before any later input.
    pub fn unverified_effect(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|e| e.issued && e.proof.is_none())
    }

    /// The owner may narrow an accepted request before the last effect
    /// has been issued. Topological order makes this a leaf. Dropping its
    /// reservation invalidates just that ticket, preserving other work,
    /// proofs and repair budgets. Never treat cancellation as a receipt.
    pub fn withdraw_terminal(&mut self, index: usize) -> Result<(), AgendaError> {
        let entry = self.steps.last().ok_or(AgendaError::Size)?;
        if index == 0
            || index != self.steps.len() - 1
            || entry.issued
            || entry.proof.is_some()
            || entry.phase != Phase::Ready
        {
            return Err(AgendaError::NotReady);
        }
        self.steps.pop();
        Ok(())
    }

    pub fn ready(&self) -> impl Iterator<Item = usize> + '_ {
        // A held or denied goal blocks its descendants through missing
        // proofs. Independent observers can still finish. issue() retains
        // exclusive ownership of all unverified effects.
        self.steps.iter().enumerate().filter_map(move |(i, e)| {
            (!matches!(e.phase, Phase::Held | Phase::Denied)
                && e.active.is_none()
                && e.proof.is_none()
                && e.goal.after.iter().all(|&j| self.steps[j].proof.is_some()))
            .then_some(i)
        })
    }
    pub fn begin(&mut self, index: usize) -> Result<Attempt, AgendaError> {
        if !self.ready().any(|i| i == index) {
            return Err(AgendaError::NotReady);
        }
        let entry = &mut self.steps[index];
        let id = Arc::new(());
        entry.active = Some(id.clone());
        Ok(Attempt {
            id,
            index,
            phase: entry.phase,
        })
    }
    fn validate(&self, a: &Attempt) -> Result<(), AgendaError> {
        if self
            .steps
            .get(a.index)
            .and_then(|e| e.active.as_ref())
            .is_some_and(|id| Arc::ptr_eq(id, &a.id))
        {
            Ok(())
        } else {
            Err(AgendaError::Stale)
        }
    }

    /// Mark immediately before the side effect. Outstanding observational
    /// work may run concurrently, but effects have one owner at a time.
    pub fn issue(&mut self, a: &Attempt) -> Result<(), AgendaError> {
        self.validate(a)?;
        if a.phase == Phase::Inspect || self.steps.iter().any(|e| e.issued && e.proof.is_none()) {
            return Err(AgendaError::NotReady);
        }
        self.steps[a.index].issued = true;
        Ok(())
    }
    /// The GUI driver only proposes an effect. If the task needs a
    /// readback instead, leave it available for a subsequent observer.
    pub fn begin_input(&mut self, index: usize) -> Result<Attempt, AgendaError> {
        let a = self.begin(index)?;
        if let Err(reason) = self.issue(&a) {
            self.steps[index].active = None;
            return Err(reason);
        }
        Ok(a)
    }

    /// Only the input owner may report that a preflight rejected this
    /// particular operation before any input. Neither timeout nor a lost
    /// receipt qualifies, and a resumed inspector cannot clear the mark.
    pub fn rejected_before_input(&mut self, a: Attempt) -> Result<(), AgendaError> {
        self.validate(&a)?;
        let e = &mut self.steps[a.index];
        if !e.issued || a.phase == Phase::Inspect {
            return Err(AgendaError::NotReady);
        }
        e.issued = false;
        e.active = None;
        Ok(())
    }

    pub fn verify(&mut self, a: Attempt, proof: C::Proof) -> Result<(), AgendaError> {
        self.validate(&a)?;
        let e = &mut self.steps[a.index];
        e.active = None;
        if !e.goal.criterion.accepts(&proof) {
            e.phase = Phase::Held;
            return Err(AgendaError::WrongProof);
        }
        e.proof = Some(proof);
        e.phase = Phase::Verified;
        Ok(())
    }

    /// Bounded recovery. NoEffect from a failed read cannot annul the
    /// issue marker of an earlier operation.
    pub fn fail(&mut self, a: Attempt, cause: Failure) -> Result<Phase, AgendaError> {
        self.validate(&a)?;
        let e = &mut self.steps[a.index];
        e.active = None;
        e.misses = e.misses.saturating_add(1);
        e.issued |= cause == Failure::Uncertain;
        e.phase = match cause {
            Failure::Denied => Phase::Denied,
            Failure::Human => Phase::Held,
            _ if e.misses == 1 => Phase::Inspect,
            _ if !e.issued && e.repairs == 0 && self.repairs_left > 0 => {
                e.repairs += 1;
                self.repairs_left -= 1;
                Phase::Repair
            }
            _ => Phase::Held,
        };
        Ok(e.phase)
    }

    /// A resume revokes every in-flight ticket, including slow readers.
    /// Successful siblings and spent repair credits survive.
    pub fn resume(&mut self) {
        for e in &mut self.steps {
            let running = e.active.take().is_some();
            if running || e.phase == Phase::Held {
                e.phase = if e.issued {
                    Phase::Inspect
                } else if e.repairs > 0 {
                    Phase::Repair
                } else {
                    Phase::Ready
                };
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use AgendaError::*;

    #[derive(Clone, Copy)]
    struct Expect(u8);
    impl Criterion for Expect {
        type Proof = u8;
        fn accepts(&self, p: &u8) -> bool {
            self.0 == *p
        }
    }
    fn step(id: u8, after: &[usize]) -> Milestone<Expect> {
        Milestone {
            criterion: Expect(id),
            after: after.to_vec(),
        }
    }
    fn graph() -> Agenda<Expect> {
        Agenda::new(
            vec![step(1, &[]), step(2, &[]), step(3, &[0, 1]), step(4, &[2])],
            1,
        )
        .unwrap()
    }
    #[test]
    fn a_revoked_last_outcome_does_not_grant_or_cancel_any_other_outcome() {
        let mut g = graph();
        let active = g.begin(0).unwrap();
        assert_eq!(g.withdraw_terminal(2), Err(NotReady));
        assert_eq!(g.withdraw_terminal(usize::MAX), Err(NotReady));
        g.withdraw_terminal(3).unwrap();
        assert!(!g.complete());
        g.issue(&active).unwrap();
        g.verify(active, 1).unwrap();
        g.resume();
        assert_eq!(g.ready().collect::<Vec<_>>(), [1]);
        let other = g.begin(1).unwrap();
        g.verify(other, 2).unwrap();
        let last = g.begin(2).unwrap();
        g.withdraw_terminal(2).unwrap();
        assert_eq!(g.issue(&last), Err(Stale));
        assert_eq!(g.verify(last, 3), Err(Stale));
        assert!(g.complete());
        assert_eq!(g.withdraw_terminal(1), Err(NotReady));
        assert_eq!(g.entries().len(), 2);
    }

    #[test]
    fn withdrawal_never_erases_a_possible_side_effect_or_the_entire_agenda() {
        let mut g = Agenda::new(vec![step(1, &[]), step(2, &[])], 0).unwrap();
        let last = g.begin_input(1).unwrap();
        assert_eq!(g.withdraw_terminal(1), Err(NotReady));
        g.resume();
        assert_eq!(g.withdraw_terminal(1), Err(NotReady));
        assert_eq!(g.verify(last, 2), Err(Stale));
        assert_eq!(g.begin(1).unwrap().phase(), Phase::Inspect);
        let mut one = Agenda::new(vec![step(1, &[])], 0).unwrap();
        assert_eq!(one.withdraw_terminal(0), Err(NotReady));
        assert!(!one.complete());
    }
    #[test]
    fn malformed_graphs_are_never_started() {
        for bad in [
            vec![],
            vec![step(0, &[0])],
            vec![step(0, &[1]), step(1, &[0])],
            vec![step(0, &[]), step(1, &[]), step(2, &[0, 0])],
            vec![step(0, &[]); MAX_MILESTONES + 1],
        ] {
            assert!(Agenda::new(bad, 1).is_err());
        }
    }
    #[test]
    fn independent_readers_one_writer_and_no_shortcut_to_completion() {
        let mut g = graph();
        let a = g.begin(0).unwrap();
        let b = g.begin(1).unwrap();
        assert_eq!(g.begin(1).unwrap_err(), NotReady);
        assert!(g.begin(2).is_err() && g.begin(3).is_err());
        g.issue(&a).unwrap();
        assert_eq!(g.issue(&b), Err(NotReady));
        g.verify(b, 2).unwrap();
        assert!(g.ready().next().is_none());
        g.verify(a, 1).unwrap();
        let c = g.begin(2).unwrap();
        assert_eq!(g.verify(c, 4), Err(WrongProof));
        assert!(!g.complete() && g.ready().next().is_none());
        g.resume();
        for i in 2..=3 {
            let a = g.begin(i).unwrap();
            g.verify(a, i as u8 + 1).unwrap();
        }
        assert!(g.complete());
        assert!(g.begin(1).is_err());
    }
    #[test]
    fn cancellation_after_dispatch_only_allows_inspection() {
        let mut g = graph();
        let a = g.begin(0).unwrap();
        g.issue(&a).unwrap();
        let b = g.begin(1).unwrap();
        g.resume();
        let fresh = g.begin(0).unwrap();
        assert_eq!(g.verify(a, 1), Err(Stale));
        assert_eq!(g.verify(b, 2), Err(Stale));
        assert_eq!(fresh.phase(), Phase::Inspect);
        assert_eq!(g.issue(&fresh), Err(NotReady));
        assert_eq!(g.fail(fresh, Failure::NoEffect), Ok(Phase::Inspect));
        let next = g.begin(0).unwrap();
        assert_eq!(g.fail(next, Failure::NoEffect), Ok(Phase::Held));
        g.resume();
        let last = g.begin(0).unwrap();
        assert_eq!(g.issue(&last), Err(NotReady));
        g.verify(last, 1).unwrap();
        assert_eq!(g.ready().collect::<Vec<_>>(), [1]);
    }
    #[test]
    fn a_blocked_branch_does_not_freeze_its_siblings_or_unlock_dependents() {
        for cause in [Failure::Human, Failure::Denied] {
            let mut g = graph();
            let first = g.begin_input(0).unwrap();
            g.fail(first, cause).unwrap();
            assert_eq!(g.ready().collect::<Vec<_>>(), [1]);
            let sibling = g.begin(1).unwrap();
            assert_eq!(g.issue(&sibling), Err(NotReady));
            g.verify(sibling, 2).unwrap();
            assert!(g.begin(2).is_err() && g.begin(3).is_err());
            assert!(!g.complete());
            g.resume();
            if cause == Failure::Human {
                assert_eq!(g.begin(0).unwrap().phase(), Phase::Inspect);
            } else {
                assert!(g.ready().next().is_none());
            }
        }
    }

    #[test]
    fn local_repair_is_bounded_and_cannot_change_the_contract() {
        let mut g = graph();
        let b = g.begin(1).unwrap();
        g.verify(b, 2).unwrap();
        for expected in [Phase::Inspect, Phase::Repair, Phase::Held] {
            let a = g.begin(0).unwrap();
            assert_eq!(g.fail(a, Failure::NoEffect), Ok(expected));
        }
        assert_eq!(g.entries().nth(1).unwrap().2, Some(&2));
        g.resume();
        let a = g.begin(0).unwrap();
        g.verify(a, 1).unwrap();
        let c = g.begin(2).unwrap();
        g.fail(c, Failure::Denied).unwrap();
        g.resume();
        assert!(g.ready().next().is_none() && !g.complete());
    }
}
