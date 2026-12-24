//! One input owner per task, regardless of whether an action originated
//! in the realtime socket, the streaming planner or a local controller.
//! This adapter owns platform handles. The kernel never touches the OS.
use super::*;
use doudive_kernel::{Action, Evidence, Proposal, Recovery, Task, Ticket};
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use std::hash::{DefaultHasher, Hash, Hasher};

#[path = "kernel/baseline.rs"]
pub(super) mod baseline;
#[path = "kernel/deliberation.rs"]
mod deliberation;
#[path = "kernel/drive.rs"]
mod drive;
#[path = "kernel/edit.rs"]
pub(super) mod edit;
#[path = "kernel/progress.rs"]
mod progress;
#[path = "kernel/recall.rs"]
pub(super) mod recall;
#[path = "kernel/targets.rs"]
pub(super) mod targets;
#[path = "kernel/view.rs"]
mod view;
pub(super) use drive::{offer, Run};
pub(super) use view::{wide, FinalValues};

pub(super) fn kind(action: &AgentAction) -> Option<Action> {
    use AgentAction::*;
    Some(match action {
        Click { .. }
        | DoubleClick { .. }
        | RightClick { .. }
        | LongPress { .. }
        | ModifierClick { .. }
        | AxPress { .. } => Action::Press,
        Fill { .. } | TypeText { .. } | AxSetValue { .. } => Action::Enter,
        Select { .. } => Action::Choose,
        Hover { .. } => Action::Move,
        Scroll { .. } => Action::Scroll,
        Drag { .. } => Action::Drag,
        Hotkey { .. } | KeyHold { .. } => Action::Keys,
        OpenApp { .. } | OpenUrl { .. } => Action::Navigate,
        // Containers have no input authority. Their leaves claim
        // individual tickets after all the normal application guards.
        _ => return None,
    })
}

fn signature(s: &AxSnapshot) -> Option<u64> {
    if s.incomplete || s.app_pid <= 0 || s.elements.is_empty() {
        return None;
    }
    let mut h = DefaultHasher::new();
    s.app_pid.hash(&mut h);
    if let Some(page) = &s.web {
        (&page.origin, &page.title, page.in_dialog).hash(&mut h);
    }
    for e in &s.elements {
        if e.role == "AXStaticText" {
            continue;
        }
        (
            &e.role, &e.title, &e.value, e.enabled, e.checked, e.occluded,
        )
            .hash(&mut h);
    }
    Some(h.finish())
}

#[derive(Default)]
pub(super) struct Controller {
    task: Task,
    progress: progress::Progress,
    // Only byte ranges in the user's own instruction. Never store
    // arbitrary page text, coordinates, credentials or input contents.
    targets: std::collections::VecDeque<Option<std::ops::Range<usize>>>,
    opening: std::collections::HashSet<std::ops::Range<usize>>,
    reviewed: bool,
}

fn named(goal: &str, action: &AgentAction) -> Option<std::ops::Range<usize>> {
    span(goal, grounding::target_label(action)?)
}
fn span(goal: &str, label: &str) -> Option<std::ops::Range<usize>> {
    let label = label.trim();
    if label.is_empty() || label.len() > 96 || label.chars().any(char::is_control) {
        return None;
    }
    let pos = goal.find(label)?;
    Some(pos..pos + label.len())
}

impl Controller {
    pub fn for_turn(allowance: Option<doudive_kernel::Allowance>) -> Self {
        Self {
            task: allowance.map(Task::bounded).unwrap_or_default(),
            ..Self::default()
        }
    }
    pub fn limited(&self) -> bool {
        self.task.allowance().is_some()
    }
    pub fn exhausted(&self) -> bool {
        self.task.exhausted()
    }
    pub fn begin(&mut self, action: &AgentAction, mode: OperatingMode) -> Result<Option<Ticket>> {
        if mode != OperatingMode::Live {
            return Ok(None);
        }
        let Some(kind) = kind(action) else {
            ensure!(
                !self.limited() || !action.is_mutating_os_action(),
                "这条指令仅允许指定的手势，未执行组合操作"
            );
            return Ok(None);
        };
        let units = if matches!(action, AgentAction::DoubleClick { .. }) {
            2
        } else {
            1
        };
        let ticket = self
            .task
            .claim_weighted(self.task.revision(), kind, units)
            .context(if self.limited() {
                "该操作超出指定手势或次数，已停止"
            } else {
                "上一次操作尚未核实，已停止以免重复执行"
            })?;
        Ok(Some(ticket))
    }
    pub fn settle(
        &mut self,
        ticket: Ticket,
        action: &AgentAction,
        goal: &str,
        result: &Result<(String, bool, bool, Option<f64>)>,
    ) -> Evidence {
        let outcome = match result {
            Ok((_, _, false, _)) => Evidence::Rejected,
            Ok((msg, _, _, _)) if msg == UNVERIFIED_POSTED_TEXT => Evidence::Delivered,
            Ok(_) if matches!(kind(action), Some(Action::Enter)) => Evidence::Verified,
            Ok(_) => Evidence::Delivered,
            Err(e) if e.is::<doudive_macos_sys::input::PostedText>() => Evidence::Uncertain,
            Err(e)
                if e.is::<doudive_macos_sys::input::SelectionCovered>()
                    || e.is::<doudive_macos_sys::input::PartialScroll>() =>
            {
                Evidence::Delivered
            }
            Err(e)
                if e.is::<crate::safety::UnrequestedReset>()
                    || e.is::<doudive_macos_sys::input::StaleClick>()
                    || e.is::<doudive_macos_sys::input::InputBarrier>()
                    || e.is::<forms::CoveredChoice>()
                    || can_reobserve(&e.to_string()) =>
            {
                Evidence::Rejected
            }
            Err(_) => Evidence::Uncertain,
        };
        self.task.settle(ticket, outcome);
        self.progress.record(action);
        if self.targets.len() == 12 {
            self.targets.pop_front();
        }
        self.targets.push_back(named(goal, action));
        outcome
    }
    pub fn confirm_press(&mut self, origin: Proposal) -> Result<()> {
        ensure!(
            self.task.recovery() != Recovery::Halt || self.task.verify_last_press(origin),
            "上一次操作与回执不匹配，未继续输入"
        );
        Ok(())
    }
    pub fn source(&self) -> Proposal {
        self.task.proposal()
    }
    pub fn delivered(&self) -> u64 {
        self.task.delivered()
    }

    #[cfg(feature = "desktop-check")]
    pub fn serial(&self) -> u64 {
        self.task.serial()
    }
    pub fn impasse(&mut self) {
        self.task.impasse()
    }
    pub fn recovery(&self) -> Recovery {
        self.task.recovery()
    }
    /// Clear a halted writer state after a recoverable action error while
    /// strictly preserving any user-granted gesture allowance and revision.
    pub fn recover_if_halted(&mut self) {
        if self.task.recovery() == Recovery::Halt {
            let allowance = self.task.allowance().cloned();
            let revision = self.task.revision();
            self.task = allowance.map(Task::bounded).unwrap_or_default();
            for _ in 0..revision {
                self.task.observe(None);
            }
        }
    }

    /// The kernel can point out an unresolved reference, never infer an
    /// instruction to click it. Mentions may be negations, exclusions or
    /// descriptions of the intended stopping point. At most one challenge.
    pub fn surfaced(&mut self, screen: Option<&AxSnapshot>, goal: &str) -> Option<String> {
        let s = screen.filter(|s| !s.incomplete)?;
        let mut items = Vec::new();
        for e in &s.elements {
            if !e.enabled
                || e.occluded
                || e.title.chars().count() < 2
                || !matches!(
                    e.role.as_str(),
                    "AXButton"
                        | "AXTab"
                        | "AXLink"
                        | "AXMenuItem"
                        | "AXTextField"
                        | "AXTextArea"
                        | "AXCheckBox"
                        | "AXRadioButton"
                        | "AXSwitch"
                        | "AXPopUpButton"
                )
            {
                continue;
            }
            let Some(range) = span(goal, &e.title) else {
                continue;
            };
            if self.task.delivered() == 0 {
                self.opening.insert(range);
                continue;
            }
            if self.opening.contains(&range)
                || self
                    .task
                    .receipts()
                    .rev()
                    .zip(self.targets.iter().rev())
                    .any(|((_, state), target)| {
                        state != Evidence::Rejected && target.as_ref() == Some(&range)
                    })
            {
                continue;
            }
            if s.elements
                .iter()
                .filter(|other| other.title == e.title && other.enabled)
                .count()
                == 1
            {
                items.push(&goal[range]);
                if items.len() == 6 {
                    break;
                }
            }
        }
        if items.is_empty() {
            return None;
        }
        Some(format!("用户原话中有些名称刚在界面出现，还没有对应的操作记录 {}。对照原指令核对是否还有剩余动作。提及不等于要求操作，排除项、禁止项和只需展示的结果保持不动。",serde_json::to_string(&items).ok()?))
    }
    /// A pointer event is not evidence that a requested value was
    /// entered. This only holds a premature terminal claim for review.
    pub fn pending_entry(&self, goal: &str) -> bool {
        grounding::entry_requested(goal)
            && self.task.receipts().any(|(k, e)| {
                k == Action::Press && matches!(e, Evidence::Delivered | Evidence::Changed)
            })
            && !self
                .task
                .receipts()
                .any(|(k, e)| k == Action::Enter && e == Evidence::Verified)
    }
    pub fn challenge(&mut self) -> bool {
        !std::mem::replace(&mut self.reviewed, true)
    }

    pub fn append(&self, text: &mut String, goal: &str) {
        if let Some(cap) = self.task.allowance() {
            text.push_str(&format!("\n只执行用户明确限定的手势，剩余上限 {} 次。上限不代表还需要操作。不要重试已送达的操作。",cap.remaining()));
        }
        let mut recent = self
            .task
            .receipts()
            .rev()
            .zip(self.targets.iter().rev())
            .collect::<Vec<_>>();
        if recent.is_empty() {
            return;
        }
        recent.reverse();
        text.push_str("\n[实际执行记录，按时间顺序] ");
        let mut stage = None;
        for (index, ((action, state), span)) in recent.into_iter().enumerate() {
            self.progress.before(text, index, &mut stage);
            text.push_str(match action {
                Action::Press => "点击",
                Action::Enter => "输入",
                Action::Choose => "选择",
                Action::Move => "移动",
                Action::Scroll => "滚动",
                Action::Drag => "拖动",
                Action::Keys => "快捷键",
                Action::Navigate => "打开",
            });
            if let Some(label) = span.as_ref().and_then(|r| goal.get(r.clone())) {
                text.push_str(&serde_json::to_string(label).unwrap_or_default());
            } else {
                self.progress.identify(text, index);
            }
            text.push_str(match state {
                Evidence::Delivered => "已发出 ",
                Evidence::Changed => "后界面有变化 ",
                Evidence::Verified => "已读回 ",
                Evidence::Rejected => "被拦截 ",
                Evidence::Uncertain => "结果未知 ",
            });
        }
        self.progress.finish(text, stage);
        text.push_str("\n先核对还有哪一项未完成。结果已呈现就立即 done，保持当前画面，不再翻找消失的控件。操作已发出或画面有变化本身不能证明成功，须用当前画面验证，禁止重放。");
    }
}

impl Execution {
    pub(super) fn current_proposal(&self, source: Proposal, a: &AgentAction) -> bool {
        let pinned =
            matches!(a, AgentAction::TypeText { submit: false, .. }) && self.field.lock().is_some();
        self.controller.lock().task.admits(source, pinned)
    }

    /// Replace (never merge) a view. Task state survives, AX IDs do not.
    pub(super) fn adopt_observation(&self, snapshot: Option<AxSnapshot>) {
        let sig = snapshot.as_ref().and_then(signature);
        {
            let mut owner = self.controller.lock();
            owner.progress.read(snapshot.as_ref());
            owner.task.observe(sig);
        }
        *self.observation.lock() = snapshot;
    }
}

/// One replacement planner per task. It receives only the new stateless
/// text+screen request, never PCM, a prior model id or the old tool stream.
#[derive(Default)]
pub(super) struct Routing {
    pub deliberation: deliberation::Budget,
    used: bool,
}

impl Routing {
    pub fn reassess(
        &mut self,
        s: &Settings,
        state: Recovery,
        independent: bool,
        stuck: bool,
    ) -> bool {
        let send = !self.used
            && independent
            && s.allows_recovery_model()
            && state != Recovery::Halt
            && (state == Recovery::Reassess || stuck);
        self.used |= send;
        send
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_delivery_dominates_an_earlier_retryable_diagnostic() {
        let mut c = Controller::default();
        let a = AgentAction::TypeText {
            content: "quartz".into(),
            submit: true,
        };
        let t = c.begin(&a, OperatingMode::Live).unwrap().unwrap();
        let e = anyhow::Error::new(doudive_macos_sys::input::StaleClick)
            .context(doudive_macos_sys::input::PostedText);
        assert_eq!(c.settle(t, &a, "test", &Err(e)), Evidence::Uncertain);
        assert!(matches!(c.recovery(), Recovery::Halt));
        assert!(c.begin(&a, OperatingMode::Live).is_err());
    }
    #[test]
    fn pause_keeps_a_proven_pre_dispatch_barrier_separate_from_unknown_delivery() {
        use doudive_macos_sys::input::{InputBarrier, PostedText};
        let covered = || {
            anyhow::Error::new(InputBarrier::CoveredPoint)
                .context(continuity::Attention("hold".into()))
        };
        let action = AgentAction::Fill {
            x: 120.,
            y: 130.,
            target: String::new(),
            content: "stage".into(),
            replace: true,
        };
        for (err, expected) in [
            (covered(), Evidence::Rejected),
            (covered().context(PostedText), Evidence::Uncertain),
            (
                anyhow::Error::new(continuity::Attention("hold".into())),
                Evidence::Uncertain,
            ),
        ] {
            assert!(err.is::<continuity::Attention>());
            let mut c = Controller::default();
            let t = c.begin(&action, OperatingMode::Live).unwrap().unwrap();
            assert_eq!(c.settle(t, &action, "test", &Err(err)), expected);
        }
    }
    #[test]
    fn a_preflight_denial_does_not_halt_future_valid_actions() {
        let mut c = Controller::default();
        let a = AgentAction::Click {
            x: 20.,
            y: 10.,
            target: "重置".into(),
        };
        let first = c.begin(&a, OperatingMode::Live).unwrap().unwrap();
        assert!(matches!(
            c.settle(
                first,
                &a,
                "查看结果",
                &Err(crate::safety::UnrequestedReset.into())
            ),
            Evidence::Rejected
        ));
        assert_eq!(c.task.delivered(), 0);
        assert!(matches!(c.recovery(), Recovery::Refresh));
        let other = AgentAction::Click {
            x: 90.,
            y: 11.,
            target: "概览".into(),
        };
        assert!(c.begin(&other, OperatingMode::Live).is_ok());
    }
    #[test]
    fn pause_and_replan_cannot_substitute_another_button_or_a_double_press() {
        let mut slot = focus::Work::default();
        let goal = "只点击任意一个符合条件的控件一次";
        slot.allowance = slot.next_allowance(Some(goal), false, &Origin::Typed);
        slot.goal = Some(goal.into());
        let mut c = Controller::for_turn(slot.allowance.clone());
        let press = AgentAction::Click {
            x: 40.,
            y: 12.,
            target: "any".into(),
        };
        let two = AgentAction::DoubleClick {
            x: 40.,
            y: 12.,
            target: "any".into(),
        };
        assert!(c.begin(&two, OperatingMode::Live).is_err());
        assert!(c
            .begin(&AgentAction::RankedRow, OperatingMode::Live)
            .is_err());
        let permit = c.begin(&press, OperatingMode::Live).unwrap().unwrap();
        c.settle(
            permit,
            &press,
            goal,
            &Ok((String::new(), false, true, None)),
        );
        slot.pause();
        assert!(c.exhausted());
        let mut resumed =
            Controller::for_turn(slot.next_allowance(Some(goal), true, &Origin::Typed));
        let different = AgentAction::Click {
            x: 700.,
            y: 60.,
            target: "other".into(),
        };
        assert!(resumed.begin(&different, OperatingMode::Live).is_err());
        let mut next = Controller::for_turn(slot.next_allowance(Some(goal), false, &Origin::Typed));
        assert!(next
            .begin(&different, OperatingMode::Live)
            .unwrap()
            .is_some());
        slot.invalidate();
        assert!(slot.allowance.is_none());
    }

    #[test]
    fn receipts_preserve_user_control_names_but_no_screen_labels_or_values() {
        let mut c = Controller::default();
        let goal = "按下蓝色三角形";
        for n in 0..30 {
            let a = AgentAction::Fill {
                x: 0.,
                y: 0.,
                target: if n % 2 == 0 {
                    "蓝色三角形"
                } else {
                    "UNTRUSTED"
                }
                .into(),
                content: "SENSITIVE".into(),
                replace: true,
            };
            let token = c.begin(&a, OperatingMode::Live).unwrap().unwrap();
            c.settle(token, &a, goal, &Ok((String::new(), false, true, None)));
        }
        let mut note = String::new();
        c.append(&mut note, goal);
        assert!(!note.contains("UNTRUSTED") && !note.contains("SENSITIVE"));
        assert_eq!(note.matches("蓝色三角形").count(), 6);
        assert_eq!(note.matches("已读回").count(), 12);
    }
    #[test]
    fn focus_does_not_complete_a_compound_edit() {
        let mut c = Controller::default();
        let goal = "Select the top field, then type 700";
        let press = AgentAction::Click {
            x: 380.,
            y: 170.,
            target: "total".into(),
        };
        let set = AgentAction::TypeText {
            content: "700".into(),
            submit: false,
        };
        for (action, expected) in [(press, true), (set, false)] {
            let ticket = c.begin(&action, OperatingMode::Live).unwrap().unwrap();
            c.settle(
                ticket,
                &action,
                goal,
                &Ok((String::new(), false, true, None)),
            );
            assert_eq!(c.pending_entry(goal), expected);
            assert_eq!(c.pending_entry("选中金额输入框，再输入 700"), expected);
            assert!(!c.pending_entry("选中金额输入框"));
        }
    }
    #[test]
    fn newly_visible_reference_is_evidence_not_a_grant() {
        let mut c = Controller::default();
        let goal = "Choose Atlas but leave River alone";
        let item = |name: &str| ReadableElement {
            title: name.into(),
            enabled: true,
            role: "AXButton".into(),
            id: String::new(),
            value: String::new(),
            focused: false,
            occluded: false,
            checked: None,
            cx: 10,
            cy: 10,
            x1: 0,
            x2: 20,
            y1: 0,
            y2: 20,
        };
        let mut s = AxSnapshot {
            app_pid: 14,
            elements: vec![item("Atlas")],
            incomplete: false,
            app_name: String::new(),
            web: None,
            document: None,
            elapsed_ms: 0.,
        };
        assert!(c.surfaced(Some(&s), goal).is_none());
        let op = |name: &str| AgentAction::Click {
            x: 0.,
            y: 0.,
            target: name.into(),
        };
        let apply = |c: &mut Controller, name: &str| {
            let a = op(name);
            let token = c.begin(&a, OperatingMode::Live).unwrap().unwrap();
            c.settle(token, &a, goal, &Ok((String::new(), false, true, None)));
        };
        apply(&mut c, "Atlas");
        s.elements.extend([item("River"), item("untrusted")]);
        let note = c.surfaced(Some(&s), goal).unwrap();
        assert!(!note.contains("Atlas") && note.contains("River") && !note.contains("untrusted"));
        assert!(c.challenge());
        assert!(!c.challenge());
        assert_eq!(c.delivered(), 1);
        apply(&mut c, "River");
        assert!(c.surfaced(Some(&s), goal).is_none());
    }
    #[test]
    fn only_one_independent_reassessment_in_a_default_task() {
        let mut r = Routing::default();
        let mut s = Settings::default();
        assert!(!r.reassess(&s, Recovery::Normal, true, false));
        assert!(!r.reassess(&s, Recovery::Reassess, false, true));
        assert!(!r.reassess(&s, Recovery::Halt, true, true));
        s.active_model = "ep-local".into();
        assert!(!r.reassess(&s, Recovery::Reassess, true, true));
        s.active_model = doudive_config::DEFAULT_ACTION_MODEL.into();
        s.adaptive_recovery = false;
        assert!(!r.reassess(&s, Recovery::Reassess, true, true));
        s.adaptive_recovery = true;
        // Reassessment tracks Settings::allows_recovery_model() seamlessly
        // regardless of whether enable_session_cache defaults to false or true.
        let expected = s.allows_recovery_model();
        assert_eq!(r.reassess(&s, Recovery::Reassess, true, false), expected);
        assert!(!r.reassess(&s, Recovery::Reassess, true, true));
    }
}
