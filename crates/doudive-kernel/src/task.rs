use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Press,
    Enter,
    Choose,
    Move,
    Scroll,
    Drag,
    Keys,
    Navigate,
}

/// Observing a change is strictly weaker than verifying an intended value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Delivered,
    Changed,
    Verified,
    Rejected,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Normal,
    Refresh,
    Reassess,
    Halt,
}

/// Captured when an untrusted stream starts predicting against a view.
/// A response can never grant itself another input simply by queuing
/// several well-formed messages before the first OS event has landed.
#[derive(Clone, Copy, Debug)]
pub struct Proposal {
    revision: u64,
    serial: u64,
}

#[derive(Debug)]
pub struct Ticket(u64);

#[derive(Clone, Copy, Debug)]
struct Entry {
    action: Action,
    outcome: Evidence,
    scene: Option<u64>,
}

// A limited user instruction authorizes only one family of gestures.
// This is a ceiling, never a loop count. A resumed controller shares
// this counter, but cannot inherit stale observations or tickets.
#[derive(Clone, Debug)]
pub struct Allowance {
    action: Action,
    left: std::sync::Arc<std::sync::atomic::AtomicU16>,
}
impl Allowance {
    pub fn new(action: Action, maximum: u16) -> Self {
        Self {
            action,
            left: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(maximum)),
        }
    }
    pub fn remaining(&self) -> u16 {
        self.left.load(std::sync::atomic::Ordering::Acquire)
    }
    fn reserve(&self, action: Action, units: u16) -> bool {
        use std::sync::atomic::Ordering;
        action == self.action
            && units > 0
            && self
                .left
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                    v.checked_sub(units)
                })
                .is_ok()
    }
    fn refund(&self, units: u16) {
        self.left
            .fetch_add(units, std::sync::atomic::Ordering::AcqRel);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Halt {
    InvalidTicket,
    MissingReceipt,
}

/// The planner and realtime paths share the same single-writer contract.
/// No model response, text, image or application-specific data is stored.
#[derive(Default)]
pub struct Task {
    history: VecDeque<Entry>,
    revision: u64,
    signature: Option<u64>,
    pending: Option<(u64, Action, u16)>,
    allowance: Option<Allowance>,
    serial: u64,
    delivered: u64,
    friction: u8,
    halted: Option<Halt>,
}

impl Task {
    pub fn bounded(allowance: Allowance) -> Self {
        Self {
            allowance: Some(allowance),
            ..Self::default()
        }
    }
    pub fn allowance(&self) -> Option<&Allowance> {
        self.allowance.as_ref()
    }
    pub fn exhausted(&self) -> bool {
        self.allowance.as_ref().is_some_and(|c| c.remaining() == 0)
    }
    /// Only the input owner adopts an observation. A background camera
    /// sample cannot silently retarget the owner's outstanding work.
    pub fn observe(&mut self, signature: Option<u64>) -> u64 {
        self.revision += 1;
        if let Some(current) = signature {
            if let Some(last) = self.history.back_mut() {
                if last.outcome == Evidence::Delivered && last.scene.is_some_and(|s| s != current) {
                    last.outcome = Evidence::Changed;
                    self.friction = 0;
                }
            }
        }
        self.signature = signature;
        self.revision
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn proposal(&self) -> Proposal {
        Proposal {
            revision: self.revision,
            serial: self.serial,
        }
    }

    /// One ordinary tool per view, or a single type continuation bound
    /// to the original editor by the host. Explicit programs claim each
    /// leaf separately, under their stronger readback protocol.
    pub fn admits(&self, origin: Proposal, pinned_text: bool) -> bool {
        if self.halted.is_some()
            || self.pending.is_some()
            || self.exhausted()
            || self.revision != origin.revision
        {
            return false;
        }
        self.serial == origin.serial
            || (pinned_text
                && origin.serial.checked_add(1) == Some(self.serial)
                && self.history.back().is_some_and(|last| {
                    last.action == Action::Press && last.outcome == Evidence::Delivered
                }))
    }

    pub fn delivered(&self) -> u64 {
        self.delivered
    }

    /// Claims are single-use and tied to a specific view. Rejecting a
    /// stale proposal does not forfeit any earlier input receipts.
    pub fn claim(&mut self, revision: u64, action: Action) -> Option<Ticket> {
        self.claim_weighted(revision, action, 1)
    }

    pub fn claim_weighted(&mut self, revision: u64, action: Action, units: u16) -> Option<Ticket> {
        if self.halted.is_some()
            || self.pending.is_some()
            || revision != self.revision
            || units == 0
        {
            return None;
        }
        if self
            .allowance
            .as_ref()
            .is_some_and(|c| !c.reserve(action, units))
        {
            return None;
        }
        self.serial += 1;
        self.pending = Some((self.serial, action, units));
        Some(Ticket(self.serial))
    }

    pub fn settle(&mut self, ticket: Ticket, outcome: Evidence) {
        let Some((seq, action, units)) = self.pending.take().filter(|(seq, _, _)| *seq == ticket.0)
        else {
            self.halted = Some(Halt::InvalidTicket);
            return;
        };
        if seq != self.serial {
            self.halted = Some(Halt::InvalidTicket);
            return;
        }
        if outcome == Evidence::Rejected {
            if let Some(c) = &self.allowance {
                c.refund(units);
            }
        }
        if self.history.len() == 24 {
            self.history.pop_front();
        }
        self.history.push_back(Entry {
            action,
            outcome,
            scene: self.signature,
        });
        if matches!(
            outcome,
            Evidence::Delivered | Evidence::Changed | Evidence::Verified
        ) {
            self.delivered += 1;
        }
        match outcome {
            Evidence::Uncertain => self.halted = Some(Halt::MissingReceipt),
            Evidence::Verified | Evidence::Changed => self.friction = 0,
            Evidence::Rejected => self.impasse(),
            Evidence::Delivered => {}
        }
    }

    /// Call only when the host observed a previously absent, named
    /// postcondition on the original surface. Stale proofs, broken ticket
    /// sequences and other actions must never release the writer. The
    /// original press already consumed its allowance.
    pub fn verify_last_press(&mut self, origin: Proposal) -> bool {
        if self.halted != Some(Halt::MissingReceipt)
            || self.pending.is_some()
            || self.revision != origin.revision
            || origin.serial.checked_add(1) != Some(self.serial)
        {
            return false;
        }
        let Some(entry) = self
            .history
            .back_mut()
            .filter(|e| e.action == Action::Press && e.outcome == Evidence::Uncertain)
        else {
            return false;
        };
        entry.outcome = Evidence::Verified;
        self.halted = None;
        self.delivered += 1;
        self.friction = 0;
        true
    }

    /// Only a failed proposal or lack of progress after the application
    /// has had time to update warrants increasing the recovery budget.
    pub fn impasse(&mut self) {
        self.friction = self.friction.saturating_add(1);
    }
    pub fn recovery(&self) -> Recovery {
        if self.halted.is_some() {
            Recovery::Halt
        } else if self.friction >= 2 {
            Recovery::Reassess
        } else if self.friction > 0 {
            Recovery::Refresh
        } else {
            Recovery::Normal
        }
    }

    pub fn receipts(&self) -> impl DoubleEndedIterator<Item = (Action, Evidence)> + '_ {
        self.history.iter().map(|e| (e.action, e.outcome))
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_verified_missing_press_receipt_is_single_use_and_never_refunds_the_press() {
        let quota = Allowance::new(Action::Press, 2);
        let mut t = Task::bounded(quota.clone());
        let r = t.observe(Some(47));
        let old = t.proposal();
        let first = t.claim(r, Action::Press).unwrap();
        t.settle(first, Evidence::Delivered);
        let origin = t.proposal();
        let second = t.claim(r, Action::Press).unwrap();
        t.settle(second, Evidence::Uncertain);
        assert!(!t.verify_last_press(old));
        assert_eq!(t.recovery(), Recovery::Halt);
        assert!(t.verify_last_press(origin));
        assert!(!t.verify_last_press(origin));
        assert_eq!(t.delivered(), 2);
        assert_eq!(t.recovery(), Recovery::Normal);
        assert_eq!(quota.remaining(), 0);
        assert!(t.claim(r, Action::Press).is_none());
    }

    #[test]
    fn a_press_receipt_cannot_unlock_an_unverified_write_or_a_broken_ticket() {
        for kind in [Action::Enter, Action::Press] {
            let mut t = Task::default();
            let origin = t.proposal();
            let ticket = t.claim(0, kind).unwrap();
            t.settle(ticket, Evidence::Uncertain);
            if kind == Action::Press {
                t.settle(Ticket(1), Evidence::Delivered);
            }
            assert!(!t.verify_last_press(origin));
            assert_eq!(t.recovery(), Recovery::Halt);
        }
    }

    #[test]
    fn one_writer_survives_replans_and_does_not_accept_stale_generations() {
        let mut t = Task::default();
        let r = t.observe(Some(13));
        let f = t.observe(Some(17));
        assert!(t.claim(r, Action::Press).is_none());
        let ticket = t.claim(f, Action::Press).unwrap();
        assert!(t.claim(f, Action::Press).is_none());
        t.settle(ticket, Evidence::Delivered);
        t.observe(Some(17));
        assert_eq!(t.receipts().next_back().unwrap().1, Evidence::Delivered);
        t.observe(Some(18));
        assert_eq!(t.receipts().next_back().unwrap().1, Evidence::Changed);
        let prior = t.claim(t.revision(), Action::Keys).unwrap();
        t.settle(prior, Evidence::Uncertain);
        let new = t.observe(Some(55));
        assert!(t.claim(new, Action::Keys).is_none());
        assert_eq!(t.recovery(), Recovery::Halt);
    }
    #[test]
    fn buffered_calls_cannot_reuse_the_view_even_if_screen_has_not_changed() {
        for action in [Action::Press, Action::Enter, Action::Drag, Action::Keys] {
            let mut t = Task::default();
            let r = t.observe(Some(8));
            let origin = t.proposal();
            assert!(t.admits(origin, false));
            let token = t.claim(r, action).unwrap();
            assert!(!t.admits(origin, true));
            t.settle(token, Evidence::Delivered);
            assert!(!t.admits(origin, false));
            assert_eq!(t.admits(origin, true), action == Action::Press);
            if action == Action::Press {
                let second = t.claim(r, Action::Enter).unwrap();
                t.settle(second, Evidence::Verified);
                assert!(!t.admits(origin, true));
                assert_eq!(t.delivered(), 2);
            }
            let invalid = t.proposal();
            t.observe(Some(8));
            assert!(!t.admits(invalid, true));
            let fresh = t.proposal();
            let prior = t.delivered();
            let token = t.claim(t.revision(), action).unwrap();
            t.settle(token, Evidence::Rejected);
            assert!(!t.admits(fresh, true));
            assert_eq!(prior, t.delivered());
        }
    }
    #[test]
    fn recover_only_after_evidence_and_hold_bounded_metadata() {
        let mut t = Task::default();
        for _ in 0..1000 {
            let r = t.observe(None);
            let b = t.claim(r, Action::Move).unwrap();
            t.settle(b, Evidence::Rejected);
        }
        assert_eq!(t.recovery(), Recovery::Reassess);
        assert_eq!(t.receipts().count(), 24);
        let b = t.claim(t.revision(), Action::Enter).unwrap();
        t.settle(b, Evidence::Verified);
        assert_eq!(t.recovery(), Recovery::Normal);
    }

    #[test]
    fn a_fresh_view_and_even_a_fresh_owner_cannot_restore_a_consumed_allowance() {
        let cap = Allowance::new(Action::Press, 1);
        let mut first = Task::bounded(cap.clone());
        let one = first.observe(Some(14));
        assert!(first.claim_weighted(one, Action::Press, 2).is_none());
        assert!(first.claim(one, Action::Keys).is_none());
        let ok = first.claim(one, Action::Press).unwrap();
        let mut resumed = Task::bounded(cap.clone());
        assert!(resumed.claim(0, Action::Press).is_none());
        first.settle(ok, Evidence::Delivered);
        first.observe(Some(16));
        assert!(first.exhausted());
        assert!(!first.admits(first.proposal(), true));
        assert!(first.claim(first.revision(), Action::Press).is_none());
        assert!(resumed.claim(0, Action::Press).is_none());
        assert_eq!(cap.remaining(), 0);
    }

    #[test]
    fn only_a_known_rejection_frees_a_reservation() {
        let cap = Allowance::new(Action::Drag, 2);
        let mut t = Task::bounded(cap.clone());
        let rejected = t.claim(0, Action::Drag).unwrap();
        t.settle(rejected, Evidence::Rejected);
        assert_eq!(cap.remaining(), 2);
        let accepted = t.claim(0, Action::Drag).unwrap();
        t.settle(accepted, Evidence::Verified);
        assert_eq!(cap.remaining(), 1);
        let unknown = t.claim(0, Action::Drag).unwrap();
        t.settle(unknown, Evidence::Uncertain);
        assert_eq!(t.recovery(), Recovery::Halt);
        assert_eq!(cap.remaining(), 0);
        let mut resumed = Task::bounded(cap);
        assert!(resumed.claim(0, Action::Drag).is_none());
    }

    #[test]
    fn cancellation_during_an_input_never_leaks_credit_to_a_new_owner() {
        let cap = Allowance::new(Action::Scroll, 1);
        let mut t = Task::bounded(cap.clone());
        let _pending = t.claim(0, Action::Scroll).unwrap();
        drop(t);
        assert_eq!(cap.remaining(), 0);
    }
}
