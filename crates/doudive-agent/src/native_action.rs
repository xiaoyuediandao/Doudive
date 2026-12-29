//! Single, unambiguous, reversible UI requests handled on this Mac.
//! Partial words only warm the AX tree. This module never supplies a plan,
//! takes an ambiguous match or changes write permissions.
use crate::orchestrator::{direct_key, direct_scroll, simple_click_label};
use crate::task_ledger::TurnCapability;
use crate::DoudiveRuntime;
use doudive_bridge as bridge;
use doudive_config::OperatingMode;
use doudive_macos_sys::{AxEngine, AxSnapshot};
use doudive_vision::DisplayGeometry;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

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
