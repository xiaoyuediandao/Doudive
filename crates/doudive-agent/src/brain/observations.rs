//! Task-scoped tool feedback, including on stateless turns and resume.
//! The actor sees the current frame separately. This summary never carries
//! a field value, error payload, screen text, pointer, id or instruction.
use super::*;
use doudive_kernel::{Action, Evidence};
use doudive_macos_sys::AxSnapshot;
use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};

/// Preflight failures have no tool receipt. Preserve a bounded explanation
/// for the next model turn even when the service has no conversation cache.
/// Do not recycle tool arguments, raw errors or model text as instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::orchestrator) enum Rejection {
    ViewChanged,
    TargetMismatch,
    PendingEffect,
    MissingArrival,
    UnlistedDestination,
    OtherRow,
    SkippedInput,
    ChangedOptions,
    UnverifiedPlan,
    RepeatedTransfer,
    RepeatedPress,
    RepeatedEntry,
    MissingAnchor,
    EditCondition(kernel::edit::SelectionIssue),
    InvalidArguments(doudive_ark::types::CallIssue),
    MissingQuote,
    UnchangedQuote,
    UnconfirmedSelection,
    MissingDependency,
    QuoteChanged,
}

impl Rejection {
    pub(in crate::orchestrator) fn guidance(self) -> &'static str {
        match self {
            Self::EditCondition(issue) => issue.guidance(),
            Self::InvalidArguments(issue) => issue.guidance(),
            Self::MissingQuote => "缺少原窗口可核实的内容。仍在原应用，用当前帧实际出现的只读编号同时引用对象和结果，在 gui_open_app 的 observed_ids 提交。不要再填写。",
            Self::UnchangedQuote => "引用缺少操作后新出现的内容。核对页面上的结果、提示或报错，只在达到要求时用本帧 observed_ids 引用对象和真实变化。不要重做输入。",
            Self::UnconfirmedSelection => "尚未读到与本轮选择一致的完整记录。请在原应用核对实际选中项和结果，不要重选已生效的项目。",
            Self::MissingDependency => "当前引用没有印证上一阶段要求的对象。核对前段回执和这次的实际结果，不要沿用旧内容或重发已执行的操作。",
            Self::QuoteChanged => "等待期间原窗口或内容有变化，未切换应用。放弃原来的编号，按当前帧核对目标、实际结果与新错误，不要重做已经生效的操作。",
            Self::ViewChanged => "原观察已过期。只依据这一帧的应用、窗口和控件重新定位。",
            Self::TargetMismatch => "控件的名称、位置或可用状态不匹配。核对当前控件编号和完整名称，不能沿用旧坐标。",
            Self::PendingEffect => "前一步效果待核实。先核对当前结果，不要重复输入或清除。",
            Self::UnlistedDestination => "没有切换应用。阶段中已列出用户指定的目标。回到原应用核对缺项时，直接使用本轮任务清单中的应用原名，不要用条目、标签页、资料来源或猜出的别名启动应用。",
            Self::OtherRow => "当前输入有一个逐字匹配的候选，但选中的是另一项。先核对原始要求与同名项的选中状态，再看正文。不能把近似条目、搜索框或未选行当作对应正文。无需重填或改设置。",
            Self::MissingArrival => "尚未进入用户指定的应用。请只用 gui_open_app 打开原文中点名的应用，核实窗口后再操作。",
            Self::SkippedInput => "本次未点击。当前只读显示与已按的前缀一致，但提议跳过或重复了尚未完成的输入。按原文逐项核对剩余顺序和重复次数，核实下一项再操作。不要跳到末键、清除或重放已有输入。",
            Self::ChangedOptions => "选择未通过当前候选核对。按最新数据和原始约束重新判断。",
            Self::UnverifiedPlan => "连续计划未通过核对。按原始要求和已核实的回执重新判断，从当前状态只走一步，勿清除或重放。",
            Self::RepeatedTransfer => "同一状态下已反复切换这两个应用，没有新增进展。先看之前的窗口回执和当前应用。不要再切换。若全部满足，引用当前结果申请结束，否则只处理未完成项。",
            Self::RepeatedPress => "相同内容和状态下已操作过同一目标，换坐标或换称呼无法解决。检查当前选中项、正文或报错。若已完成，直接引用当前证据。标题选中但缺正文时，优先检查可用的阅读范围或另一条能核实同一对象的路径。不要为了刷新而选错行、重填或重开。",
            Self::RepeatedEntry => "这个输入框已有刚核实的完整值，未再聚焦或输入。先读当前结果及具体内容，引用只读编号交给复核。若确实有错误，只处理仍缺的要求。",
            Self::MissingAnchor => kernel::edit::NEED_ANCHOR,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Sample {
    pid: i32,
    dialog: bool,
    controls: u64,
    display: u64,
    visible: usize,
}

#[derive(Serialize)]
struct Event {
    n: usize,
    tool: &'static str,
    delivery: &'static str,
    observation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available: Option<usize>,
}
#[derive(Default)]
pub(super) struct Feedback {
    salt: RandomState,
    recent: VecDeque<Event>,
    current: Option<Sample>,
    // While input is settling we can retain the last complete sample
    // for comparison. It is not evidence of a new quiet observation.
    fresh_sample: bool,
    // A wait is not an action. Count only observed quiet intervals on
    // this surface, without creating a ticket or overwriting a receipt.
    quiet_waits: u16,
    quiet_ms: u64,
    awaiting: bool,
    issued_at: Option<Instant>,
    next: usize,
    pub(super) reset_blocked: bool,
    prior_input: bool,
    prior_write_risk: bool,
    refused: Option<(Rejection, u8)>,
    // Used only to suppress a repeated prediction. Never permission to
    // open an app. Scope is this task's last few confirmed transitions.
    departures: VecDeque<(Sample, String)>,
}

impl Feedback {
    fn sample(&self, s: &AxSnapshot) -> Option<Sample> {
        if s.incomplete || s.app_pid <= 0 || policy::handoff(s) {
            return None;
        }
        let mut labels = Vec::new();
        let mut controls = Vec::new();
        for e in s.elements.iter().filter(|e| !e.occluded) {
            if e.role == "AXStaticText" {
                labels.push((&e.title, &e.value));
            } else {
                controls.push((&e.role, &e.title, e.enabled, e.checked));
            }
        }
        Some(Sample {
            pid: s.app_pid,
            dialog: s.web.as_ref().is_some_and(|w| w.in_dialog),
            controls: self.salt.hash_one(&controls),
            display: self.salt.hash_one(&labels),
            visible: controls.len(),
        })
    }
    pub fn observe(&mut self, s: Option<&AxSnapshot>) {
        let current = s.and_then(|s| self.sample(s));
        self.fresh_sample = current.is_some();
        if current.is_none() || self.current != current {
            self.reset_waits();
        }
        if self.awaiting {
            if let Some(event) = self.recent.back_mut() {
                event.observation = match (self.current, current) {
                    (_, None) => "incomplete",
                    (_, Some(c)) if c.dialog => "dialog",
                    (None, _) => "new_view",
                    (Some(a), Some(b)) if a.pid != b.pid => "app_changed",
                    (Some(a), Some(b)) if a.controls != b.controls => "controls_changed",
                    (Some(a), Some(b)) if a.display != b.display => "display_changed",
                    _ => "no_change_seen",
                };
                event.available = current.map(|s| s.visible);
            }
            // A very fast sample can arrive before an asynchronous UI
            // update. Keep observing for a short period, never delaying
            // an input or attributing later unrelated changes indefinitely.
            self.awaiting = self
                .issued_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
                && self.recent.back().is_some_and(|e| {
                    e.delivery != "not_applied"
                        && matches!(e.observation, "incomplete" | "no_change_seen")
                });
        }
        if current.is_some() || !self.awaiting {
            self.current = current;
        }
    }

    pub(super) fn reset_waits(&mut self) {
        self.quiet_waits = 0;
        self.quiet_ms = 0;
    }
    pub fn waited(&mut self, changed: bool, elapsed_ms: u64) {
        if changed || !self.fresh_sample {
            self.reset_waits();
        } else {
            self.quiet_waits = self.quiet_waits.saturating_add(1);
            self.quiet_ms = self.quiet_ms.saturating_add(elapsed_ms);
        }
    }

    pub fn refused(&mut self, why: Rejection) {
        let count = match self.refused {
            Some((prev, n)) if prev == why => n.saturating_add(1),
            _ => 1,
        };
        self.refused = Some((why, count));
    }
    pub fn begin(&mut self, action: Action) -> usize {
        self.reset_waits();
        self.fresh_sample = false;
        self.refused = None;
        if !matches!(action, Action::Navigate | Action::Move) {
            self.departures.clear();
        }
        self.next += 1;
        if self.recent.len() == 12 {
            if let Some(e) = self.recent.pop_front() {
                self.prior_input |= e.possible_input();
                self.prior_write_risk |= e.write_risk();
            }
        }
        self.recent.push_back(Event {
            n: self.next,
            tool: match action {
                Action::Press => "press",
                Action::Choose => "choose",
                Action::Enter => "enter",
                Action::Navigate => "navigate",
                Action::Move => "move",
                Action::Keys => "keys",
                Action::Scroll => "scroll",
                Action::Drag => "drag",
            },
            delivery: "uncertain",
            observation: "pending",
            reason: None,
            available: None,
        });
        self.awaiting = true;
        self.issued_at = Some(Instant::now());
        self.next
    }
    pub fn departed(&mut self, s: &AxSnapshot, to: String) {
        if let Some(state) = self.sample(s) {
            if self.departures.len() == 8 {
                self.departures.pop_front();
            }
            self.departures.push_back((state, to));
        }
    }
    pub fn repeats(&self, s: &AxSnapshot, to: &str) -> bool {
        if self.departures.len() < 2 {
            return false;
        }
        self.sample(s).is_some_and(|state| {
            self.departures
                .iter()
                .filter(|(from, app)| *from == state && app == to)
                .nth(1)
                .is_some()
        })
    }
    pub fn end(&mut self, n: usize, evidence: Evidence) {
        if let Some(e) = self.recent.iter_mut().find(|e| e.n == n) {
            e.delivery = match evidence {
                Evidence::Delivered | Evidence::Changed => "issued",
                Evidence::Verified => "input_checked",
                Evidence::Rejected => "not_applied",
                Evidence::Uncertain => "uncertain",
            };
        }
    }
    pub fn explain(&mut self, n: usize, error: &anyhow::Error) {
        let Some(event) = self.recent.iter_mut().find(|event| event.n == n) else {
            return;
        };
        event.reason = Some(if error.is::<doudive_macos_sys::input::PostedText>() {
            "text_sent_unverified"
        } else if error.is::<doudive_macos_sys::input::UnconfirmedLaunch>() {
            "launch_unconfirmed"
        } else if error.is::<crate::safety::UnrequestedReset>() {
            self.reset_blocked = true;
            "reset_not_authorized"
        } else if let Some(b) = error.downcast_ref::<doudive_macos_sys::input::InputBarrier>() {
            b.tag()
        } else if error.is::<doudive_macos_sys::input::StaleClick>() {
            "target_changed_before_input"
        } else if error.is::<doudive_macos_sys::input::SelectionCovered>() {
            "selection_covered_after_input"
        } else if event.delivery == "not_applied" {
            "target_unavailable"
        } else {
            "effect_unknown"
        });
    }
    pub(in crate::orchestrator) fn picker_unconfirmed(&mut self, n: usize) {
        if let Some(e) = self
            .recent
            .iter_mut()
            .find(|e| e.n == n && e.tool == "choose" && e.delivery == "issued")
        {
            e.reason = Some("option_not_verified");
        }
    }
    pub fn started(&self) -> bool {
        self.prior_input || self.recent.iter().any(Event::possible_input)
    }
    // A new edit offer is never a recovery path for a write that could
    // already have landed. A navigation on its own is not a text entry.
    pub fn safe_to_offer_edit(&self) -> bool {
        !self.prior_write_risk && !self.recent.iter().any(Event::write_risk)
    }
    pub fn repair_anchor(&self) -> bool {
        matches!(
            self.refused,
            Some((
                Rejection::MissingAnchor
                    | Rejection::InvalidArguments(doudive_ark::types::CallIssue::Revision),
                _
            ))
        )
    }
    // The independent reader may learn only that its own schema or
    // quotation was invalid. Never disclose the actor's chosen order,
    // rank, proposed text or a disagreement with its conclusion.
    pub fn rule_format_issue(&self) -> bool {
        use kernel::edit::SelectionIssue::{Format, Quote};
        matches!(
            self.refused,
            Some((Rejection::EditCondition(Format | Quote), _))
        )
    }
    // Only hints for the current actor, never authorisation to finish.
    // A refused proposal need not erase the last actual effect.
    pub fn effect_in_view(&self) -> bool {
        self.recent
            .iter()
            .rev()
            .find(|e| e.delivery != "not_applied" && e.tool != "move")
            .is_some_and(|e| {
                matches!(e.tool, "enter" | "press" | "choose" | "keys")
                    && matches!(e.delivery, "issued" | "input_checked")
                    && !matches!(
                        e.observation,
                        "incomplete" | "app_changed" | "dialog" | "pending"
                    )
            })
    }
    pub fn checked_entry(&self) -> bool {
        self.recent
            .iter()
            .rev()
            .find(|e| e.delivery != "not_applied" && e.tool != "move")
            .is_some_and(|e| e.tool == "enter" && e.delivery == "input_checked")
    }
    /// Complexity can emerge while performing even a two-word instruction.
    /// Do not add a planning round trip to an uneventful single gesture.
    pub fn needs_review(&self) -> bool {
        self.refused.is_some()
            || self.recent.iter().any(|e| {
                matches!(e.delivery, "not_applied" | "uncertain")
                    || matches!(e.observation, "dialog" | "unexpected_display")
            })
            || self
                .recent
                .iter()
                .filter(|e| e.possible_input())
                .nth(1)
                .is_some()
            || (self.prior_input && self.recent.iter().any(Event::possible_input))
    }
    /// Both controls and display can change in one sample. The caller
    /// must also prove the new value and its position in the task.
    pub fn press_observed(&self) -> bool {
        self.recent.back().is_some_and(|e| {
            e.tool == "press"
                && matches!(e.delivery, "issued" | "input_checked")
                && matches!(
                    e.observation,
                    "controls_changed" | "display_changed" | "expected_display_verified"
                )
        })
    }
    /// AX can see a new digit or short label when the pixel delta for
    /// the entire display rounds to zero. This affects only the stall
    /// budget, never whether an action or goal is considered verified.
    pub fn display_responded(&self) -> bool {
        self.recent.back().is_some_and(|event| {
            event.tool == "press"
                && matches!(event.delivery, "issued" | "input_checked")
                && matches!(
                    event.observation,
                    "display_changed" | "expected_display_verified"
                )
        })
    }
    pub fn unexpected(&mut self) {
        self.awaiting = false;
        if let Some(e) = self
            .recent
            .back_mut()
            .filter(|e| e.delivery != "not_applied")
        {
            e.observation = "unexpected_display";
        }
    }
    pub fn verified(&mut self, n: usize) {
        if n == self.next {
            self.awaiting = false;
        }
        if let Some(e) = self
            .recent
            .iter_mut()
            .find(|e| e.n == n && e.delivery != "not_applied")
        {
            e.observation = "expected_display_verified";
        }
    }
    pub fn latest(&self) -> usize {
        self.next
    }
    pub fn recent(&self) -> Value {
        serde_json::to_value(
            self.recent
                .iter()
                .skip(self.recent.len().saturating_sub(6))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default()
    }
    pub fn append(&self, out: &mut String) {
        if self.quiet_waits != 0 {
            out.push_str(&format!("\n[等待反馈] 上次输入或界面变化后已等待 {} 次，实际 {} 毫秒，等待期间未检测到明显变化。核对当前只读结果、提示、焦点和加载迹象。有加载依据才继续等待。结果可能已在页面中，已输入的内容不要再填。时间和界面静止都不能证明完成。",self.quiet_waits,self.quiet_ms));
        }
        if let Some((reason, count)) = self.refused {
            let data =
                serde_json::json!({"reason": reason,"consecutive":count,"delivery":"not_applied"});
            out.push_str(&format!(
                "\n[上次提议在执行前被拦截] {data}。{} 调整方法，不能把未执行的提议当作进度。",
                reason.guidance()
            ));
        }
        if self.recent.is_empty() {
            return;
        }
        out.push_str(&format!("\n[最近操作及现场反馈] {}。issued 仅发出，input_checked 只验输入。uncertain 先观察、不能重发。not_applied 需换方法。界面变化本身不证明成功。遇到报错、弹窗或未变化，放弃旧坐标，按最新画面判断并只修正缺项。",self.recent()));
        if self
            .recent
            .iter()
            .rev()
            .filter(|e| e.tool != "move" && e.delivery != "not_applied")
            .take(3)
            .filter(|e| e.tool == "scroll")
            .count()
            == 3
        {
            out.push_str("\n[连续滚动] 看本页是否仍在接近目标。要广泛查阅时继续按新增内容判断覆盖范围。只找一个已知对象时，若进展慢，优先找当前应用提供的查找、筛选或定位方式，核对实际获得焦点的输入框，避免只滚动不读结果。");
        }
        if let Some(why) = self.recent.back().and_then(|v| v.reason) {
            out.push_str(match why {
                "focus_not_verified" | "field_changed_before_text" | "not_an_editor" =>
                    "\n[未写入] 核对当前窗口和可写控件。若目标可见，按最新文本框的 id 和中心位置用 gui_fill。不要盲发键盘操作、清空或改用下拉选择。",
                "state_control" | "not_a_picker" =>
                    "\n[未点击] 动作和实际控件类型冲突。用这一帧的角色和选中状态重新判断。普通输入框只能填写，状态控件只在确需变更时操作。",
                "outside_requested_window" =>
                    "\n[未点击] 坐标已越过指定窗口。请读当前窗口的实际结果，禁止用窗口外坐标切换应用。需要换应用时使用 gui_open_app。",
                "control_name_mismatch" =>
                    "\n[未点击] 指向的控件和所报名称不一致。先检查已有结果和选中状态，仍有缺项才按当前 AX_TREE 的完整名称和中心操作。",
                "other_editor_still_focused" =>
                    "\n[未点击] 检查是否仍处于编辑状态。内容已正确时不要再输入。若当前应用支持安全移出焦点，可用 Tab 退出编辑再观察。不要按回车提交、清除、盲点空白或重复点原位置。",
                "container_instead_of_control" =>
                    "\n[未点击] 命中的不是指定控件。比较最新画面和层级，确认焦点、浮层和滚动位置。保持原目标，从可用菜单或其他可验证的方法重新定位，禁止在现场不变时重试同一点。",
                "no_live_target" =>
                    "\n[未点击] 当前落点无法确认所属控件。先观察窗口、弹层和页面是否还在变化。不要连续重试失效的坐标。",
                "editor_hit_unverified" =>
                    "\n[未写入] 原位置无法核实为输入框。若没有展开或获得焦点，先用应用内能确认的定位功能（可用 gui_hotkey 调用已知的聚焦命令）。焦点、布局都没变时不要在同一位置重试点击或填写。重新观察后再按最新编号填写，不能盲打文字或改动无关选项。",
                "inactive_editor_container" =>
                    "\n[输入框未聚焦] 实际命中容器或提示文字。更换编号、点击或再填原位置无法取得焦点。先用 gui_hotkey 调用当前应用已知的对应定位命令，或使用能确认的应用菜单命令。检查焦点和控件变化，确认后再填写。禁止盲发文字或更改无关选项。",
                "launch_unconfirmed" =>
                    "\n[窗口未核实] 先确认用户原话、原窗口与已完成的阶段。系统没有确认刚才的切换。只核实尚缺的对象，不要重放已做的输入或拿页面里的名称启动别的应用。",
                "covered_point" =>
                    "\n[未操作] 系统命中另一个进程。先核对最新目标窗口。可用原应用内已知的查找或定位功能获取焦点，重新读取当前控件后再操作。不能向遮挡窗口输入，不能重复猜坐标或改动无关选项。没有可靠路径就保留任务。",
                "option_not_verified" =>
                    "\n[待核实] 已操作触发器，但选项没有得到确认。先观察展开状态与选择结果，不要重复触发或直接结束。",
                _ => "",
            });
        }
        if self.reset_blocked {
            out.push_str("\n[本任务约束] 清空、重置或丢弃的提议已被拦下，未发生。不要重试或改用快捷键、新建窗口等方式绕过。若上一项已结束且应用支持直接开始新的输入，从原窗口开始。已有未完成内容时先保护它。");
        }
    }
}

impl Event {
    fn write_risk(&self) -> bool {
        self.delivery == "uncertain"
            || matches!(self.tool, "enter" | "keys") && self.possible_input()
    }
    fn possible_input(&self) -> bool {
        self.delivery != "not_applied" && !matches!(self.tool, "navigate" | "move" | "scroll")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::brain::tests::fixture;
    #[test]
    fn adaptive_waits_preserve_receipts_and_do_not_follow_a_new_surface() {
        let mut f = Feedback::default();
        let mut s = fixture(&[("AXStaticText", "idle", "")]);
        f.observe(Some(&s));
        let n = f.begin(Action::Enter);
        f.end(n, Evidence::Verified);
        f.observe(Some(&s));
        f.waited(false, 620);
        f.observe(Some(&s));
        f.waited(false, 450);
        let mut note = String::new();
        f.append(&mut note);
        assert!(note.contains("2 次") && note.contains("1070 毫秒") && !note.contains("idle"));
        assert_eq!(f.latest(), n);
        assert!(f.checked_entry());
        f.waited(true, 5);
        assert_eq!(f.quiet_waits, 0);
        f.waited(false, 11);
        s.elements[0].title = "next".into();
        f.observe(Some(&s));
        assert_eq!(f.quiet_ms, 0);
        f.waited(false, 12);
        s.app_pid += 1;
        f.observe(Some(&s));
        assert_eq!(f.quiet_waits, 0);
        f.waited(false, 13);
        f.begin(Action::Press);
        assert_eq!(f.quiet_ms, 0);
        f.observe(None);
        f.waited(false, 14);
        assert_eq!(f.quiet_ms, 0);
    }
    #[test]
    fn repeated_scroll_is_a_strategy_hint_not_a_quota() {
        let mut f = Feedback::default();
        for i in 0..6 {
            let n = f.begin(Action::Scroll);
            f.end(n, Evidence::Delivered);
            let mut text = String::new();
            f.append(&mut text);
            assert_eq!(text.contains("连续滚动"), i >= 2);
        }
        let n = f.begin(Action::Press);
        f.end(n, Evidence::Delivered);
        let mut text = String::new();
        f.append(&mut text);
        assert!(!text.contains("连续滚动"));
    }
    #[test]
    fn repeated_transitions_do_not_block_new_information_or_a_new_effect() {
        let mut f = Feedback::default();
        let a = fixture(&[("AXTab", "Light", "")]);
        let mut b = fixture(&[("AXStaticText", "Blue", "")]);
        b.app_pid += 1;
        for _ in 0..2 {
            f.departed(&a, "b".into());
            f.departed(&b, "a".into());
        }
        assert!(f.repeats(&a, "b"));
        assert!(!f.repeats(&a, "c"));
        b.elements[0].title = "Red".into();
        assert!(!f.repeats(&b, "a"));
        let mut updated = a.clone();
        updated.elements[0].checked = Some(false);
        assert!(!f.repeats(&updated, "b"));
        f.begin(Action::Enter);
        assert!(!f.repeats(&a, "b"));
    }
    #[test]
    fn tool_capability_rejections_and_pending_choices_are_distinct() {
        use doudive_macos_sys::input::InputBarrier;
        let mut f = Feedback::default();
        for b in [
            InputBarrier::Unfocused,
            InputBarrier::FieldChanged,
            InputBarrier::NeedsPicker,
            InputBarrier::NeedsEditor,
            InputBarrier::StateControl,
            InputBarrier::OutsideWindow,
            InputBarrier::ConflictingControl,
            InputBarrier::EditorHit,
            InputBarrier::InactiveEditor,
            InputBarrier::FocusedEditorBehindAction,
            InputBarrier::ContainerHit,
            InputBarrier::MissingHit,
            InputBarrier::CoveredPoint,
        ] {
            let n = f.begin(Action::Enter);
            f.end(n, Evidence::Rejected);
            f.explain(n, &anyhow::Error::new(b).context("private-screen-value"));
            let mut out = String::new();
            f.append(&mut out);
            assert!(out.contains(b.tag()) && !out.contains("private-screen-value"));
            assert!(!f.started());
        }
        let n = f.begin(Action::Choose);
        f.end(n, Evidence::Delivered);
        f.picker_unconfirmed(n);
        let mut out = String::new();
        f.append(&mut out);
        assert!(f.started() && out.contains("option_not_verified") && out.contains("已操作触发器"));
    }
    #[test]
    fn trimming_feedback_keeps_the_same_write_decision() {
        for (action, result, safe) in [
            (Action::Press, Evidence::Verified, true),
            (Action::Press, Evidence::Uncertain, false),
            (Action::Enter, Evidence::Rejected, true),
            (Action::Enter, Evidence::Verified, false),
            (Action::Keys, Evidence::Delivered, false),
        ] {
            let mut f = Feedback::default();
            let n = f.begin(action);
            f.end(n, result);
            for _ in 0..20 {
                assert_eq!(f.safe_to_offer_edit(), safe);
                let n = f.begin(Action::Navigate);
                f.end(n, Evidence::Delivered);
            }
        }
    }
    #[test]
    fn resumption_does_not_reoffer_an_unverified_or_completed_write() {
        for action in [Action::Enter, Action::Keys] {
            let mut f = Feedback::default();
            let n = f.begin(Action::Navigate);
            f.end(n, Evidence::Delivered);
            assert!(f.safe_to_offer_edit());
            let n = f.begin(action);
            assert!(!f.safe_to_offer_edit());
            f.end(n, Evidence::Rejected);
            assert!(f.safe_to_offer_edit());
            for state in [Evidence::Uncertain, Evidence::Delivered, Evidence::Verified] {
                f.end(n, state);
                assert!(!f.safe_to_offer_edit());
            }
            for _ in 0..14 {
                let m = f.begin(Action::Move);
                f.end(m, Evidence::Delivered);
            }
            assert!(!f.safe_to_offer_edit());
        }
    }

    #[test]
    fn review_depends_on_outcomes_even_without_a_planning_keyword() {
        let mut f = Feedback::default();
        for action in [
            Action::Navigate,
            Action::Move,
            Action::Press,
            Action::Scroll,
        ] {
            let n = f.begin(action);
            f.end(n, Evidence::Delivered);
            assert!(!f.needs_review());
        }
        let n = f.begin(Action::Choose);
        f.end(n, Evidence::Delivered);
        assert!(f.needs_review());
        for evidence in [Evidence::Rejected, Evidence::Uncertain] {
            let mut g = Feedback::default();
            let n = g.begin(Action::Press);
            g.end(n, evidence);
            assert!(g.needs_review());
        }
    }
    #[test]
    fn preflight_is_visible_across_stateless_calls_but_never_counts_as_input() {
        let mut f = Feedback::default();
        f.refused(Rejection::TargetMismatch);
        f.refused(Rejection::TargetMismatch);
        let mut text = String::new();
        f.append(&mut text);
        assert!(text.contains("target_mismatch") && text.contains("\"consecutive\":2"));
        assert!(!f.started() && f.recent().as_array().unwrap().is_empty());
        let id = f.begin(Action::Scroll);
        f.end(id, Evidence::Delivered);
        f.refused(Rejection::ViewChanged);
        let mut next = String::new();
        f.append(&mut next);
        assert!(!next.contains("target_mismatch") && next.contains("view_changed"));
        assert_eq!(f.recent()[0]["delivery"], "issued");
        assert_eq!(f.latest(), 1);
        f.begin(Action::Press);
        assert!(f.refused.is_none());
    }
    #[test]
    fn a_reader_never_learns_another_decisions_answer_or_disagreement() {
        use kernel::edit::SelectionIssue::*;
        let mut f = Feedback::default();
        for issue in [
            Changed,
            Field,
            Single,
            Unclear,
            Format,
            Quote,
            Order,
            Rank,
            Tied,
            Name,
            Anchor,
            Replacement,
        ] {
            f.refused(Rejection::EditCondition(issue));
            assert_eq!(f.rule_format_issue(), matches!(issue, Format | Quote));
            let mut prompt = String::new();
            f.append(&mut prompt);
            assert!(prompt.contains("not_applied") && prompt.contains(issue.guidance()));
            assert!(prompt.contains("edit_condition"));
            assert!(f.safe_to_offer_edit() && !f.started());
        }
        f.refused(Rejection::EditCondition(Format));
        assert!(f.rule_format_issue());
        f.begin(Action::Enter);
        assert!(!f.rule_format_issue());
    }
    #[test]
    fn delayed_results_replace_a_provisional_no_change_but_not_verified_evidence() {
        let mut s = fixture(&[("AXStaticText", "Initial", "")]);
        let mut f = Feedback::default();
        f.observe(Some(&s));
        let n = f.begin(Action::Press);
        f.end(n, Evidence::Delivered);
        f.observe(Some(&s));
        assert_eq!(f.recent()[0]["observation"], "no_change_seen");
        assert!(!f.display_responded());
        s.elements[0].title = "Updated".into();
        f.observe(Some(&s));
        assert_eq!(f.recent()[0]["observation"], "display_changed");
        assert!(f.display_responded());
        let delivery = f.recent()[0]["delivery"].clone();
        assert_eq!(delivery, "issued");
        f.verified(n);
        f.observe(None);
        assert_eq!(f.recent()[0]["observation"], "expected_display_verified");
        let n = f.begin(Action::Press);
        f.end(n, Evidence::Rejected);
        s.elements[0].title = "Unrelated change".into();
        f.observe(Some(&s));
        assert!(!f.display_responded());
    }
    #[test]
    fn refusal_outlives_the_recent_window_but_does_not_mean_the_input_was_issued() {
        let mut feedback = Feedback::default();
        let n = feedback.begin(Action::Press);
        feedback.end(n, Evidence::Rejected);
        feedback.explain(n, &crate::safety::UnrequestedReset.into());
        assert_eq!(feedback.recent()[0]["reason"], "reset_not_authorized");
        for _ in 0..16 {
            let n = feedback.begin(Action::Move);
            feedback.end(n, Evidence::Delivered);
        }
        let mut msg = String::new();
        feedback.append(&mut msg);
        assert!(msg.contains("本任务约束") && !feedback.started());
        let n = feedback.begin(Action::Press);
        feedback.end(n, Evidence::Uncertain);
        feedback.explain(n, &anyhow::anyhow!("test-private-error-value"));
        assert!(!feedback.recent().to_string().contains("private-error"));
        assert!(feedback.started());
        for _ in 0..16 {
            feedback.begin(Action::Move);
        }
        assert!(feedback.started());
    }
    #[test]
    fn observations_distinguish_dispatch_from_effect_and_never_copy_private_rows() {
        let mut f = Feedback::default();
        let mut s = fixture(&[
            ("AXButton", "筛选", ""),
            ("AXStaticText", "旧值", ""),
            ("AXTextField", "姓名", "不可记录"),
        ]);
        f.observe(Some(&s));
        let n = f.begin(Action::Press);
        f.end(n, Evidence::Delivered);
        assert_eq!(f.recent()[0]["delivery"], "issued");
        assert_eq!(f.recent()[0]["observation"], "pending");
        s.elements[1].title = "新值".into();
        f.observe(Some(&s));
        assert_eq!(f.recent()[0]["observation"], "display_changed");
        let n = f.begin(Action::Choose);
        f.end(n, Evidence::Rejected);
        f.observe(Some(&s));
        assert_eq!(f.recent()[1]["delivery"], "not_applied");
        assert_eq!(f.recent()[1]["observation"], "no_change_seen");
        let _cancelled = f.begin(Action::Press);
        f.observe(None);
        assert_eq!(f.recent()[2]["delivery"], "uncertain");
        assert_eq!(f.recent()[2]["observation"], "incomplete");
        s.app_pid += 1;
        f.observe(Some(&s));
        assert_eq!(f.recent()[2]["observation"], "app_changed");
        let msg = f.recent().to_string();
        for row in ["新值", "旧值", "姓名", "不可记录", "筛选"] {
            assert!(!msg.contains(row));
        }
        for _ in 0..40 {
            f.begin(Action::Move);
        }
        assert_eq!(f.recent.len(), 12);
        assert_eq!(f.recent().as_array().unwrap().len(), 6);
    }
}
