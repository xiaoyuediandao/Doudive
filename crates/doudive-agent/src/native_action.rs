//! Single, unambiguous, reversible UI requests handled on this Mac.
//! Partial words only warm the AX tree. This module never supplies a plan,
//! takes an ambiguous match or changes write permissions.
use crate::openai_live_runner as runner;
use crate::orchestrator::{direct_key, direct_scroll, simple_click_label, Execution};
use crate::task_ledger::{
    CheckStage, EgressKind, SceneIdentity, SyscallOutcome, TurnCapability, WriteDecision,
    WriteTicket,
};
use crate::DoudiveRuntime;
use doudive_ark::AgentAction;
use doudive_bridge as bridge;
use doudive_config::{CursorMode, OperatingMode, Settings};
use doudive_macos_sys::{AxEngine, AxSnapshot, CursorSyncFn, InputController, ReadableElement};
use doudive_vision::DisplayGeometry;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

mod steering;
pub(crate) use steering::{NavigationReceipt, Steering, SteeringCapture};

fn key(goal: &str) -> Option<&'static str> {
    direct_key(goal).filter(|k| {
        matches!(
            *k,
            "cmd [" | "cmd ]" | "cmd r" | "cmd t" | "cmd =" | "cmd -" | "cmd up" | "cmd down"
        )
    })
}

pub(crate) fn reversible_navigation(goal: &str) -> bool {
    direct_scroll(goal).is_some() || key(goal).is_some()
}

pub(crate) fn simple_label(goal: &str) -> Option<String> {
    simple_click_label(goal).filter(|label| safe_label(label))
}

fn safe_label(label: &str) -> bool {
    matches!(
        label,
        "设置"
            | "帮助"
            | "目录"
            | "返回"
            | "上一页"
            | "下一页"
            | "首页"
            | "搜索"
            | "查找"
            | "详情"
            | "详细信息"
            | "更多"
            | "偏好设置"
            | "前进"
            | "主页"
            | "概览"
            | "概述"
            | "帮助中心"
            | "更多信息"
            | "返回顶部"
            | "回到顶部"
            | "上一条"
            | "下一条"
    )
}

fn exact_control<'a>(scene: &'a Scene, label: &str) -> Option<&'a ReadableElement> {
    if !safe_label(label) || scene.ax.incomplete {
        return None;
    }
    scene.ax.instant_voice_target(label).filter(|e| {
        e.title.trim() == label
            && matches!(
                e.role.as_str(),
                "AXButton" | "AXTab" | "AXLink" | "AXMenuItem"
            )
            && e.value != "[secure]"
            && e.x1 >= 0
            && e.y1 >= 0
            && e.x2 <= 1000
            && e.y2 <= 1000
            && (e.x1..e.x2).contains(&e.cx)
            && (e.y1..e.y2).contains(&e.cy)
    })
}

/// An exact, unique control completes the Live phrase. Only the idle
/// delay changes. Actual dispatch still needs a fresh hit and a ticket.
pub(crate) fn understood(rt: &DoudiveRuntime, text: &str) -> bool {
    let Some(label) = simple_label(text.trim()) else {
        return false;
    };
    rt.speech_scene.lock().as_ref().is_some_and(|s| {
        s.at.elapsed() < Duration::from_secs(4) && exact_control(s, &label).is_some()
    })
}

/// Prefer a spelling *actually returned by the local decoder* only
/// when the last character of an otherwise identical control name differs.
/// The original must be absent from a complete, unambiguous view. No
/// phonetic search, inferred synonym or changed verb can authorize a click.
pub(crate) fn disambiguate(
    rt: &DoudiveRuntime,
    primary: &str,
    choices: &[String],
) -> Option<String> {
    if choices.is_empty() {
        return None;
    }
    let label = simple_click_label(primary)?;
    // Never change one valid navigation command into a different one.
    if safe_label(&label)
        || matches!(label.as_str(), "上一步" | "下一步")
        || label.chars().count() < 2
    {
        return None;
    }
    let prefix = primary.strip_suffix(&label)?;
    let head = label.strip_suffix(label.chars().last()?)?;
    let slot = rt.speech_scene.lock();
    let scene = slot.as_ref()?;
    if scene.ax.incomplete || scene.ax.elements.iter().any(|e| e.title.contains(&label)) {
        return None;
    }
    let mut match_name = None;
    for choice in choices {
        let Some(alt) = choice.strip_prefix(prefix) else {
            continue;
        };
        if !alt
            .strip_prefix(head)
            .is_some_and(|rest| rest.chars().count() == 1)
            || exact_control(scene, alt).is_none()
            || simple_label(choice).as_deref() != Some(alt)
        {
            continue;
        }
        if match_name.as_ref().is_some_and(|old| old != choice) {
            return None;
        }
        match_name = Some(choice.clone());
    }
    match_name
}

fn permitted(settings: &Settings, pref: &str) -> bool {
    settings.operating_mode == OperatingMode::Live
        && settings.enable_ax_tree
        && !settings.require_wake_word
        && !crate::safety::ask_each(pref)
        && !crate::page_read::fixed_view(pref)
}

/// Bind the final transcript to the exact action in the original observation.
/// A later request cannot use the same scene to choose a different control.
pub(crate) fn bind_navigation(rt: &DoudiveRuntime, text: &str) -> Option<Arc<Scene>> {
    let display = navigation_display(rt, text)?;
    bind_scene(rt, text, display, &mut rt.speech_scene.lock())
}

fn navigation_display(rt: &DoudiveRuntime, text: &str) -> Option<Option<u32>> {
    let prefs = rt.settings.read();
    if !permitted(&prefs, &rt.effective_custom_instructions(&prefs))
        || !rt.task_ledger.is_screen_share_active()
        || text.contains(['?', '？'])
        || crate::safety::ask_each(text)
        || crate::page_read::fixed_view(text)
        || crate::task_ledger::derive_turn_capability(prefs.operating_mode, text)
            != TurnCapability::ExecuteAuthorized
    {
        return None;
    }
    Some(prefs.locked_display_id)
}

fn bind_scene(
    rt: &DoudiveRuntime,
    text: &str,
    display: Option<u32>,
    slot: &mut Option<Scene>,
) -> Option<Arc<Scene>> {
    let scene = slot.as_mut()?;
    if scene.at.elapsed() >= Duration::from_secs(4)
        || scene.observation != rt.interrupt.observation_epoch()
        || scene.epoch != rt.task_ledger.share_epoch()
        || display.is_some_and(|id| id != scene.geom.display_id)
        || scene.ax.web.as_ref().is_some_and(|w| w.in_dialog)
        || (scene.ax.web.is_some() && scene.ax.document.is_none() && !cfg!(test))
    {
        return None;
    }
    let action = scene.navigation(text)?;
    *scene.bound.get_mut() = Some((text.to_owned(), action));
    slot.take().map(Arc::new)
}

pub(crate) struct Scene {
    pub(crate) ax: Arc<AxSnapshot>,
    pub(crate) handles: AxEngine,
    pub(crate) geom: DisplayGeometry,
    bundle: String,
    window: u32,
    epoch: u64,
    observation: u64,
    at: Instant,
    bound: parking_lot::Mutex<Option<(String, AgentAction)>>,
}

impl Scene {
    fn navigation(&self, text: &str) -> Option<AgentAction> {
        if let Some((direction, amount)) = direct_scroll(text) {
            // Never pick an arbitrary pane on a multi-column desktop.
            let bounds = if let Some(web) = &self.ax.web {
                web.bounds
            } else {
                let mut panes = self
                    .ax
                    .elements
                    .iter()
                    .filter(|e| e.role == "AXScrollArea" && e.enabled && !e.occluded);
                let pane = panes.next()?;
                if self.ax.incomplete || panes.next().is_some() {
                    return None;
                }
                [pane.x1, pane.y1, pane.x2, pane.y2]
            };
            let [l, t, r, b] = bounds.map(f64::from);
            return (l >= 0.
                && t >= 0.
                && r <= 1000.
                && b <= 1000.
                && r - l >= 90.
                && b - t >= 100.)
                .then(|| AgentAction::Scroll {
                    x: (l + r) / 2.,
                    y: t + (b - t) * 0.58,
                    direction: direction.into(),
                    amount,
                });
        }
        if let Some(keys) = key(text) {
            return (crate::page_read::browser(&self.bundle)
                && self.ax.web.is_some()
                && !self.ax.incomplete
                && !self.ax.elements.iter().any(|e| {
                    e.focused
                        && (e.is_text_editor()
                            || matches!(e.role.as_str(), "AXComboBox" | "AXSecureTextField"))
                }))
            .then(|| AgentAction::Hotkey {
                keys: keys.into(),
                description: "浏览器导航".into(),
            });
        }
        let e = exact_control(self, &simple_label(text)?)?;
        Some(AgentAction::Click {
            x: e.cx.into(),
            y: e.cy.into(),
            target: e.title.trim().into(),
        })
    }

    /// Pointer motion can expose another control. Check the retained AX object
    /// after hover, inside the input controller's final mouse-down callback.
    fn dispatch(
        &self,
        rt: &DoudiveRuntime,
        owner: &Arc<AtomicBool>,
        ticket: &WriteTicket,
        action: &AgentAction,
        loop_id: u64,
    ) -> Option<bool> {
        let ledger = &rt.task_ledger;
        let pid = Some(self.ax.app_pid);
        let window = Some(self.window);
        let pointer = !matches!(action, AgentAction::Hotkey { .. });
        let permit = rt
            .interrupt
            .input_flag_for_epoch(owner, pointer, ticket.takeover_epoch)?;
        let in_scope = || {
            let surface = runner::build_egress_surface(
                rt,
                pid,
                Some(self.bundle.clone()),
                window,
                Some(self.geom.display_id),
            );
            ledger
                .verify_egress(EgressKind::AxContext, &surface, Some(self.epoch))
                .is_ok()
        };
        if !self.current(rt)
            || rt.user_speaking.load(Ordering::Acquire)
            || ledger.is_speech_frozen()
            || !in_scope()
        {
            return None;
        }
        let mut inflight = None;
        let mut commit = |still_hit: &dyn Fn() -> bool| {
            if !in_scope()
                || !self.current(rt)
                || !still_hit()
                || rt.user_speaking.load(Ordering::Acquire)
                || permit.load(Ordering::Acquire)
                || rt
                    .agent_inbox
                    .lock()
                    .as_ref()
                    .is_none_or(|(id, _)| *id != loop_id)
                || ledger.share_epoch() != self.epoch
                || !rt.interrupt.is_owner_active(owner)
            {
                return false;
            }
            let settings = rt.settings.read();
            if !permitted(&settings, &rt.effective_custom_instructions(&settings))
                || settings
                    .locked_display_id
                    .is_some_and(|id| id != self.geom.display_id)
            {
                return false;
            }
            inflight = ledger
                .begin_inflight_syscall(ticket, pid, window, owner)
                .ok();
            inflight.is_some()
        };
        let intercept = rt.test_action_intercept.lock().clone();
        let result = if let Some(dispatch) = intercept {
            if !commit(&|| {
                rt.test_ax_override
                    .lock()
                    .as_ref()
                    .is_some_and(|ax| Arc::ptr_eq(ax, &self.ax))
            }) {
                return None;
            }
            dispatch(action)
        } else {
            if cfg!(test) {
                return None;
            }
            let (speed, mode) = {
                let settings = rt.settings.read();
                (settings.action_speed, settings.cursor_mode)
            };
            let cursor: Option<CursorSyncFn> = match mode {
                CursorMode::Secondary => {
                    Some(Arc::new(|x, y| bridge::overlay_move_cursor(x, y, true)))
                }
                CursorMode::System => None,
            };
            let ctl = InputController::new(permit.clone(), cursor)
                .with_policy_abort(ticket.input_revoked.clone())
                .with_extra_abort(Some(owner.clone()));
            let _pass = pointer.then(bridge::PillPassThrough::acquire);
            match action {
                AgentAction::Click { x, y, target } => {
                    let e = exact_control(self, target)?;
                    let control = self.handles.control_identity(e)?;
                    let (x, y) = self.geom.norm_to_logical(*x, *y);
                    ctl.guarded_click(x, y, speed, || {
                        commit(&|| control.matches_hit(x, y, &e.role, target))
                    })
                    .map(|()| bridge::overlay_click_ripple(x, y))
                }
                AgentAction::Scroll {
                    x,
                    y,
                    direction,
                    amount,
                } => {
                    let (x, y) = self.geom.norm_to_logical(*x, *y);
                    let anchor = doudive_macos_sys::ax::hit_anchor(x, y)?;
                    if anchor.hit.pid != self.ax.app_pid
                        || !matches!(
                            anchor.hit.role.as_str(),
                            "AXScrollArea"
                                | "AXWebArea"
                                | "AXGroup"
                                | "AXStaticText"
                                | "AXLink"
                                | "AXImage"
                                | "AXList"
                                | "AXRow"
                                | "AXCell"
                                | "AXTable"
                        )
                    {
                        return None;
                    }
                    let slot = &rt.interruptible_action_abort;
                    {
                        let mut active = slot.lock();
                        if active.is_some() || owner.load(Ordering::Acquire) {
                            return None;
                        }
                        *active = Some(permit.clone());
                    }
                    let result = ctl.scroll_if((x, y), direction, *amount, speed, || {
                        commit(&|| anchor.at(x, y))
                    });
                    slot.lock().take_if(|flag| Arc::ptr_eq(flag, &permit));
                    result
                }
                AgentAction::Hotkey { keys, .. }
                    if commit(&|| {
                        self.ax.document.is_some()
                            && doudive_macos_sys::focused_text().is_some_and(|f| {
                                f.pid == self.ax.app_pid && !f.secure && !f.editable
                            })
                    }) =>
                {
                    ctl.press_hotkey(keys, Some(&self.bundle))
                }
                _ => return None,
            }
            .map(|()| action.short_description())
        };
        let token = inflight?;
        let ok = result.is_ok();
        let outcome = match result {
            Ok(receipt) => SyscallOutcome::Completed(receipt),
            Err(err) => SyscallOutcome::DispatchedUncertain(err.to_string()),
        };
        ledger.finish_inflight_syscall(token, &action.short_description(), outcome);
        Some(ok)
    }

    pub(crate) fn waiting_browser(&self) -> Option<(i32, u32, Instant)> {
        if self.ax.web.is_some()
            || !crate::page_read::browser(&self.bundle)
            || self.at.elapsed() > Duration::from_secs(3)
        {
            return None;
        }
        Some((
            self.ax.app_pid,
            self.window,
            self.handles.renderer_ready_at(self.ax.app_pid)?,
        ))
    }

    pub(crate) fn capture(rt: &DoudiveRuntime) -> Option<Self> {
        #[cfg(test)]
        if let Some(scene) = rt.test_scene_override.lock().clone() {
            return Some(Self {
                ax: rt.test_ax_override.lock().clone()?,
                handles: AxEngine::new(),
                geom: rt.frames.latest().map(|f| f.geometry).unwrap_or_default(),
                bundle: scene.front_bundle?,
                window: scene.window_id?,
                epoch: rt.task_ledger.share_epoch(),
                observation: rt.interrupt.observation_epoch(),
                at: Instant::now(),
                bound: Default::default(),
            });
        }
        if cfg!(test) {
            return None;
        }
        let at = Instant::now();
        let epoch = rt.task_ledger.share_epoch();
        let observation = rt.interrupt.observation_epoch();
        let geom = rt.frames.latest()?.geometry;
        let (pid, name) = bridge::frontmost_app_info()?;
        let bundle = bridge::frontmost_bundle_id()?;
        let window = bridge::frontmost_window_id()?;
        #[cfg(feature = "desktop-check")]
        if !rt.fixture_target_matches(pid) {
            return None;
        }
        if pid == std::process::id() as i32
            || crate::task_ledger::is_privacy_blocked_bundle(Some(&bundle))
        {
            return None;
        }
        let handles = rt.live_ax.isolated_read();
        let ax =
            Arc::new(handles.capture_frontmost_bounded(Some(pid), Some(&name), geom, 110, 115));
        if ax.app_pid != pid || ax.web.as_ref().is_some_and(|p| p.in_dialog) {
            return None;
        }
        let scene = Self {
            ax,
            handles,
            geom,
            bundle,
            window,
            epoch,
            observation,
            at,
            bound: Default::default(),
        };
        scene.current(rt).then_some(scene)
    }
    pub(crate) fn current(&self, rt: &DoudiveRuntime) -> bool {
        if self.epoch != rt.task_ledger.share_epoch()
            || self.observation != rt.interrupt.observation_epoch()
            || self.at.elapsed() > Duration::from_secs(5)
            || self.ax.document.as_ref().is_some_and(|d| !d.original_tab())
        {
            return false;
        }
        #[cfg(test)]
        if let Some(s) = rt.test_scene_override.lock().as_ref() {
            return s.front_pid == Some(self.ax.app_pid)
                && s.window_id == Some(self.window)
                && s.front_bundle.as_ref() == Some(&self.bundle)
                && !s.focus_ambiguous
                && !s.screen_has_sensitive_window;
        }
        !cfg!(test)
            && rt.frames.latest().is_some_and(|f| f.geometry == self.geom)
            && bridge::frontmost_window_id() == Some(self.window)
            && bridge::frontmost_app_info().is_some_and(|(pid, _)| pid == self.ax.app_pid)
            && bridge::frontmost_bundle_id().as_deref() == Some(self.bundle.as_str())
    }
}

fn navigation_ticket(
    exec: &Execution,
    scene: &Scene,
    action: &AgentAction,
    goal: &str,
) -> Option<WriteTicket> {
    let ledger = &exec.task_ledger;
    if crate::safety::check_observed_commit(action, Some(&scene.ax), Some(ledger)).is_err() {
        return None;
    }
    let pid = Some(scene.ax.app_pid);
    let window = Some(scene.window);
    let bundle = Some(scene.bundle.as_str());
    let view = Some(scene.ax.as_ref());
    ledger.observe_scene_identity(&SceneIdentity {
        front_pid: pid,
        front_bundle: Some(scene.bundle.clone()),
        window_id: window,
        window_sig: runner::compute_base_window_signature(pid, bundle),
        ax_struct_sig: runner::compute_ax_struct_signature(view),
        recipient_sig: runner::extract_recipient_sig(view),
        web_messaging: runner::detect_web_messaging(view),
        ..Default::default()
    });
    let ticket = ledger.prepare_write_ticket_with_context(
        action,
        pid,
        bundle,
        runner::classify_focused_input(view),
    );
    if ticket.is_send_action
        || !matches!(
            ledger.authorize_write_full(&ticket, CheckStage::BeforeStart, pid, window, &exec.token),
            Ok(WriteDecision::Proceed)
        )
    {
        return None;
    }
    let stage = crate::task_ledger::classify_action_stage(action, bundle, goal);
    ledger.set_working_stage(stage);
    bridge::set_status(bridge::PillStatusCode::Executing, stage.pill_label());
    Some(ticket)
}

/// Consume a single finalized command. Never retarget, even after an
/// uncertain delivery, and never promote an ordinary typed turn.
pub(crate) async fn try_action(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
    pref: &str,
    loop_id: u64,
    inbox: &tokio::sync::mpsc::UnboundedReceiver<String>,
) -> bool {
    let Some(scene) = exec.voice_scene.clone() else {
        return false;
    };
    let Some((bound, action)) = scene.bound.lock().take() else {
        return false;
    };
    let ledger = &exec.task_ledger;
    let risk = crate::safety::evaluate_local_risk(&action);
    if bound != goal
        || !permitted(settings, pref)
        || !inbox.is_empty()
        || exec.token.load(Ordering::Acquire)
        || exec.user_speaking.load(Ordering::Acquire)
        || ledger.is_speech_frozen()
        || ledger.current_goal() != goal
        || ledger.current_capability() != TurnCapability::ExecuteAuthorized
        || ledger.is_send_authorized()
        || risk.suspicious
        || risk.hard_block_confirm
    {
        return false;
    }
    let Some(ticket) = navigation_ticket(exec, &scene, &action, goal) else {
        return false;
    };
    let rt = exec.runtime_arc();
    let token = exec.token.clone();
    let expected = (ticket.task_id, ticket.intent_rev, ticket.scene_rev);
    let epochs = (scene.epoch, ticket.takeover_epoch);
    let sent =
        tokio::task::spawn_blocking(move || scene.dispatch(&rt, &token, &ticket, &action, loop_id))
            .await;
    let mut slot = exec.agent_inbox.lock();
    if matches!(sent, Ok(None))
        || slot.as_ref().is_none_or(|(id, _)| *id != loop_id)
        || !inbox.is_empty()
        || ledger.current_ids() != expected
        || exec.token.load(Ordering::Acquire)
    {
        return false;
    }
    if matches!(sent, Ok(Some(true))) && !exec.user_speaking.load(Ordering::Acquire) {
        let proof = ledger.evaluate_completion().ok().filter(|p| {
            (p.task_id, p.intent_rev, p.scene_rev) == expected
                && (p.share_epoch, p.takeover_epoch) == epochs
        });
        if let Some(label) = proof.and_then(|p| ledger.commit_verified_done_proof(&p, false).ok()) {
            *slot = None;
            drop(slot);
            exec.voice_receipt("navigation_verified");
            bridge::set_status(bridge::PillStatusCode::Executing, label);
            return true;
        }
    }
    ledger.mark_paused("刚才的操作未能核实，已暂停，请检查当前页面");
    true
}

/// Once per utterance, no locks held during a potentially slow AX request.
pub(crate) fn prime(rt: &Arc<DoudiveRuntime>, alive: &Arc<AtomicBool>) {
    if cfg!(test)
        || rt.is_task_running()
        || !rt.settings.read().enable_ax_tree
        || !rt.task_ledger.is_screen_share_active()
    {
        return;
    }
    let (rt, alive) = (rt.clone(), alive.clone());
    tokio::task::spawn_blocking(move || {
        let Some(scene) = Scene::capture(&rt) else {
            return;
        };
        let mut slot = rt.speech_scene.lock();
        if alive.load(Ordering::Acquire) && slot.as_ref().is_none_or(|s| s.at < scene.at) {
            *slot = Some(scene);
        }
    });
}

#[test]
fn quick_actions_never_accept_a_send_or_compound_edit() {
    assert_eq!(simple_label("点一下设置").as_deref(), Some("设置"));
    assert!(reversible_navigation("往下翻一页"));
    assert!(reversible_navigation("返回上一页"));
    for s in [
        "粘贴",
        "取消订阅",
        "别往下滚",
        "请发送",
        "点击付款",
        "帮我点确认",
        "点一下保存",
        "点一下设置然后发给小明",
        "帮我点这个",
        "请点发送按钮",
        "点一下删除",
    ] {
        assert!(
            !reversible_navigation(s) && simple_label(s).is_none(),
            "{s}"
        );
    }
}
