//! Single, unambiguous, reversible UI requests handled on this Mac.
//! Partial words only warm the AX tree. This module never supplies a plan,
//! takes an ambiguous match or changes write permissions.
use crate::live_runner::{dispatch_live_action_raw, LiveConfirmGate, WriteDispatchContext};
use crate::openai_live_runner as runner;
use crate::orchestrator::{direct_key, direct_scroll, simple_click_label, Execution};
use crate::task_ledger::{CheckStage, SceneIdentity, TurnCapability, WriteDecision};
use crate::DoudiveRuntime;
use doudive_ark::AgentAction;
use doudive_bridge as bridge;
use doudive_config::{OperatingMode, Settings};
use doudive_macos_sys::{AxEngine, AxSnapshot};
use doudive_vision::DisplayGeometry;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedReceiver;

fn key(goal: &str) -> Option<&'static str> {
    direct_key(goal).filter(|k| {
        matches!(
            *k,
            "cmd [" | "cmd ]" | "cmd t" | "cmd =" | "cmd -" | "cmd up" | "cmd down"
        )
    })
}

pub(crate) fn reversible_navigation(goal: &str) -> bool {
    direct_scroll(goal).is_some() || key(goal).is_some()
}

pub(crate) fn simple_label(goal: &str) -> Option<String> {
    let label = simple_click_label(goal)?;
    let lower = label.to_ascii_lowercase();
    let sensitive = [
        "确认",
        "同意",
        "允许",
        "接受",
        "支付",
        "付款",
        "订阅",
        "发送",
        "提交",
        "删除",
        "移除",
        "清空",
        "授权",
        "转账",
        "购买",
        "注销",
        "退出",
        "登录",
        "拒绝",
        "保存",
        "安装",
        "重置",
        "分享",
        "发布",
        "取消",
        "下单",
        "续费",
        "开通",
        "执行",
        "运行",
        "密码",
        "验证码",
        "批准",
        "上传",
        "下载",
        "覆盖",
        "submit",
        "delete",
        "remove",
        "sign",
        "install",
        "reset",
        "confirm",
        "publish",
        "apply",
        "allow",
        "grant",
        "send",
        "continue",
        "pay",
        "order",
        "checkout",
        "subscribe",
        "purchase",
        "transfer",
        "share",
        "authorize",
        "agree",
        "save",
        "accept",
        "approve",
        "buy",
        "discard",
        "cancel",
    ];
    (label.chars().count() >= 2
        && !sensitive.iter().any(|s| lower.contains(s))
        && !matches!(
            lower.as_str(),
            "ok" | "确定" | "好" | "继续" | "下一步" | "完成" | "是" | "yes"
        ))
    .then_some(label)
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
            | "上一条"
            | "下一条"
    )
}
fn exact_label(scene: &Scene, label: &str) -> bool {
    safe_label(label)
        && scene.ax.instant_voice_target(label).is_some_and(|e| {
            e.title.trim() == label
                && matches!(
                    e.role.as_str(),
                    "AXButton" | "AXTab" | "AXLink" | "AXMenuItem"
                )
        })
}

/// An exact, unique control completes the Live phrase. Only the idle
/// delay changes. Actual dispatch still needs a fresh hit and a ticket.
#[allow(dead_code)]
pub(crate) fn understood(rt: &DoudiveRuntime, text: &str) -> bool {
    let Some(label) = simple_label(text.trim()) else {
        return false;
    };
    rt.speech_scene
        .lock()
        .as_ref()
        .is_some_and(|s| s.at.elapsed() < Duration::from_secs(4) && exact_label(s, &label))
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
    let label = simple_label(primary)?;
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
            || !exact_label(scene, alt)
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

/// A named navigation control already found during speech. Only a few
/// unambiguously navigational labels can proceed on the device transcript
/// alone. Everything else still needs the Live instruction.
pub(crate) fn bind_navigation(rt: &DoudiveRuntime, text: &str) -> Option<Arc<Scene>> {
    let label = simple_label(text);
    let reversible = reversible_navigation(text);
    if !reversible && !safe_label(label.as_deref()?) {
        return None;
    }
    let prefs = rt.settings.read();
    if prefs.operating_mode != OperatingMode::Live
        || !prefs.enable_ax_tree
        || crate::safety::ask_each(&prefs.custom_instructions)
        || crate::page_read::fixed_view(&prefs.custom_instructions)
        || crate::task_ledger::derive_turn_capability(prefs.operating_mode, text)
            != TurnCapability::ExecuteAuthorized
    {
        return None;
    }
    drop(prefs);
    let mut slot = rt.speech_scene.lock();
    let scene = slot.as_ref()?;
    if scene.at.elapsed() >= Duration::from_secs(4)
        || scene.observation != rt.interrupt.observation_epoch()
        || scene.epoch != rt.task_ledger.share_epoch()
    {
        return None;
    }
    if !reversible && !exact_label(scene, label.as_deref()?) {
        return None;
    }
    if key(text).is_some() && (!crate::page_read::browser(&scene.bundle) || scene.ax.web.is_none())
    {
        return None;
    }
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
}

impl Scene {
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

    #[allow(dead_code)]
    fn action(&self, goal: &str, label: Option<&str>) -> Option<AgentAction> {
        if let Some(label) = label {
            let e = self.ax.instant_voice_target(label)?;
            if !e.title.trim().eq_ignore_ascii_case(label)
                || !matches!(
                    e.role.as_str(),
                    "AXButton" | "AXMenuItem" | "AXLink" | "AXTab" | "AXRadioButton"
                )
                || e.value == "[secure]"
                || e.x1 < 0
                || e.y1 < 0
                || e.x2 > 1000
                || e.y2 > 1000
                || !(e.x1..e.x2).contains(&e.cx)
                || !(e.y1..e.y2).contains(&e.cy)
            {
                return None;
            }
            if self.ax.web.as_ref().is_some_and(|w| w.in_dialog) {
                return None;
            }
            let action = AgentAction::Click {
                x: e.cx as f64,
                y: e.cy as f64,
                target: e.title.clone(),
            };
            let risk = crate::evaluate_local_risk(&action);
            return (!risk.suspicious && !risk.hard_block_confirm).then_some(action);
        }
        if let Some((direction, amount)) = direct_scroll(goal) {
            let [l, t, r, b] = self
                .ax
                .web
                .as_ref()
                .filter(|w| !w.in_dialog)
                .map(|p| p.bounds)
                .or_else(|| {
                    if cfg!(test) {
                        return None;
                    }
                    let (x, y, w, h) = bridge::frontmost_window_rect()?;
                    let (l, t) = self.geom.logical_to_norm(x, y);
                    let (r, b) = self.geom.logical_to_norm(x + w, y + h);
                    Some([l as i32, t as i32, r as i32, b as i32])
                })?
                .map(f64::from);
            if r - l < 90. || b - t < 100. {
                return None;
            }
            let x = l + (r - l) * 0.51;
            let y = t + (b - t) * 0.58;
            return Some(AgentAction::Scroll {
                x,
                y,
                direction: direction.into(),
                amount,
            });
        }
        if !crate::page_read::browser(&self.bundle)
            || self.ax.web.as_ref().is_none_or(|w| w.in_dialog)
            || self.ax.elements.iter().any(|e| {
                e.focused
                    && matches!(
                        e.role.as_str(),
                        "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField"
                    )
            })
        {
            return None;
        }
        Some(AgentAction::Hotkey {
            keys: key(goal)?.into(),
            description: "浏览器导航".to_owned(),
        })
    }

    #[allow(dead_code)]
    fn valid_hit(&self, rt: &DoudiveRuntime, action: &AgentAction) -> bool {
        if !self.current(rt) {
            return false;
        }
        #[cfg(test)]
        if rt.test_action_intercept.lock().is_some() {
            return rt
                .test_ax_override
                .lock()
                .as_ref()
                .is_some_and(|ax| Arc::ptr_eq(&self.ax, ax));
        }
        match action {
            AgentAction::Click { x, y, target } => {
                let Some(e) = self.ax.instant_voice_target(target) else {
                    return false;
                };
                let (sx, sy) =
                    crate::live_runner::snap_to_ax_center(*x, *y, target, Some(&self.ax));
                if (sx - *x).abs() > 1. || (sy - *y).abs() > 1. {
                    return false;
                }
                self.handles.control_identity(e).is_some_and(|ctrl| {
                    ctrl.visible_at(
                        self.geom.norm_to_logical(sx, sy),
                        self.ax.app_pid,
                        &e.role,
                        &e.title,
                    )
                })
            }
            AgentAction::Scroll { x, y, .. } => {
                let (lx, ly) = self.geom.norm_to_logical(*x, *y);
                doudive_macos_sys::hit_test(lx, ly).is_some_and(|h| {
                    h.pid == self.ax.app_pid
                        && !matches!(
                            h.role.as_str(),
                            "AXSlider" | "AXIncrementor" | "AXComboBox" | "AXSecureTextField"
                        )
                })
            }
            AgentAction::Hotkey { .. } => {
                self.ax.document.as_ref().is_some_and(|d| d.original_tab())
            }
            _ => false,
        }
    }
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

/// This handles only the literal click/scroll/key endpoint. A multi-step
/// request, a potentially consequential label or a stale hit stays with the
/// normal agent. An uncertain OS result is never repeated via a model retry.
#[allow(dead_code)]
pub(crate) async fn try_action(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
    pref: &str,
    loop_id: u64,
    inbox: &UnboundedReceiver<String>,
) -> bool {
    let ledger = &exec.task_ledger;
    if settings.operating_mode != OperatingMode::Live
        || !settings.enable_ax_tree
        || ledger.current_capability() != TurnCapability::ExecuteAuthorized
        || crate::safety::ask_each(pref)
        || crate::safety::ask_each(goal)
        || crate::page_read::fixed_view(goal)
        || crate::page_read::fixed_view(pref)
        || ledger.is_speech_frozen()
        || exec.token.load(Ordering::Acquire)
        || !inbox.is_empty()
        || ledger.is_send_authorized()
    {
        return false;
    }
    let label = simple_label(goal);
    if label.is_none() && !reversible_navigation(goal) {
        return false;
    }
    let start = Instant::now();
    let rt = exec.runtime_arc();
    let bound = exec.voice_scene.clone();
    let cached = if bound.is_none() {
        rt.speech_scene.lock().take()
    } else {
        None
    };
    let name = goal.to_owned();
    let Some((scene, action, prepared)) = tokio::task::spawn_blocking(move || {
        let (scene, prepared) = if let Some(bound) = bound {
            if !bound.current(&rt) {
                return None;
            }
            (bound, true)
        } else if let Some(scene) = cached.filter(|s| s.current(&rt)) {
            (Arc::new(scene), true)
        } else {
            (Arc::new(Scene::capture(&rt)?), false)
        };
        let action = scene.action(&name, label.as_deref())?;
        scene
            .valid_hit(&rt, &action)
            .then_some((scene, action, prepared))
    })
    .await
    .ok()
    .flatten() else {
        return false;
    };
    if ledger.current_goal() != goal || !inbox.is_empty() || ledger.is_speech_frozen() {
        return false;
    }
    let pid = Some(scene.ax.app_pid);
    let bundle = Some(scene.bundle.as_str());
    let view = Some(scene.ax.as_ref());
    let window = Some(scene.window);
    ledger.observe_scene_identity(&SceneIdentity {
        front_pid: pid,
        front_bundle: Some(scene.bundle.clone()),
        window_id: window,
        window_sig: runner::compute_base_window_signature(pid, bundle),
        ax_struct_sig: runner::compute_ax_struct_signature(view),
        recipient_sig: runner::extract_recipient_sig(view),
        web_messaging: runner::detect_web_messaging(view),
        focus_ambiguous: false,
        focused_editable_value: None,
    });
    let ticket = ledger.prepare_write_ticket_with_context(
        &action,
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
        return false;
    }
    let (rt, tok, commit, expected, submitted) = (
        exec.runtime_arc(),
        exec.token.clone(),
        ticket.clone(),
        scene.clone(),
        action.clone(),
    );
    let gate = LiveConfirmGate::none()
        .with_final_commit(Arc::new(move || {
            anyhow::ensure!(
                expected.valid_hit(&rt, &submitted),
                "目标已变化，已拦截旧指令"
            );
            rt.task_ledger
                .authorize_write_full(&commit, CheckStage::BeforeCommit, pid, window, &tok)
                .map(|_| ())
        }))
        .with_dispatch_ctx(WriteDispatchContext {
            ledger: ledger.clone(),
            interrupt: exec.interrupt.clone(),
            owner_token: exec.token.clone(),
            text_ledger: exec.text_ledger_handle(),
            ticket: ticket.clone(),
            cursor_mode: settings.cursor_mode,
        });
    let stage = crate::task_ledger::classify_action_stage(&action, bundle, goal);
    ledger.set_working_stage(stage);
    bridge::set_status(bridge::PillStatusCode::Executing, stage.pill_label());
    let intercept = exec.test_action_intercept.lock().clone();
    let before = start.elapsed().as_millis();
    let outcome = if let Some(dispatch) = intercept {
        crate::live_runner::enforce_live_action_guard_with(
            &action,
            settings.operating_mode,
            &exec.token,
            &gate,
            || pid,
            || None,
        )
        .await
        .and_then(|_| {
            ledger.authorize_write_full(&ticket, CheckStage::FinalCommit, pid, window, &exec.token)
        })
        .and_then(|_| dispatch(&action))
    } else {
        dispatch_live_action_raw(
            &exec.frames,
            exec.token.clone(),
            &action,
            settings.action_speed,
            settings.operating_mode,
            Some(scene.ax.clone()),
            gate,
        )
        .await
    };
    let mut slot = exec.agent_inbox.lock();
    if slot.as_ref().is_none_or(|(id, _)| *id != loop_id)
        || exec.token.load(Ordering::Acquire)
        || !inbox.is_empty()
        || ledger.is_speech_frozen()
        || ledger.current_ids().1 != ticket.intent_rev
        || ledger.takeover_epoch() != ticket.takeover_epoch
    {
        return false;
    }
    match outcome {
        Ok(receipt) => {
            ledger.record_write_outcome(&ticket, &action.short_description(), Ok(&receipt));
            if let Ok(label) = ledger
                .evaluate_completion()
                .and_then(|proof| ledger.commit_verified_done_proof(&proof, false))
            {
                *slot = None;
                drop(slot);
                exec.voice_receipt("navigation_verified");
                bridge::set_status(bridge::PillStatusCode::Executing, label);
                bridge::append_log(&format!("[PERF] local_navigation=1 prepared={prepared} dispatch_ms={before} receipt_ms={} requests=0",start.elapsed().as_millis()));
                return true;
            }
        }
        Err(error) => ledger.record_write_outcome(
            &ticket,
            &action.short_description(),
            Err(&error.to_string()),
        ),
    }
    ledger.mark_paused("刚才的操作未能核实，已停止重复操作");
    true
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
