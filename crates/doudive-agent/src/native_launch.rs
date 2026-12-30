//! Direct, reversible launches. Multi-action, ambiguous and instructional
//! requests stay in the normal executor. No model or screen data is needed.
use crate::live_runner::{dispatch_live_action_raw, LiveConfirmGate, WriteDispatchContext};
use crate::orchestrator::Execution;
use crate::task_ledger::{CheckStage, SanitizedStage, TurnCapability, WriteDecision};
use doudive_ark::AgentAction;
use doudive_bridge::{self as bridge, PillStatusCode};
use doudive_config::{OperatingMode, Settings};
use doudive_macos_sys::input::known_bundle_id;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedReceiver;

/// Only consume a complete, affirmative, single-target command.
fn literal(text: &str) -> Option<&str> {
    let mut input = text
        .trim()
        .trim_end_matches(['。', '！', '!', '？', '?', '.'])
        .trim();
    for prefix in [
        "能不能",
        "能否",
        "可以",
        "现在",
        "先",
        "你",
        "麻烦你",
        "麻烦",
        "请你",
        "请",
        "帮我",
        "给我",
        "现在",
        "先",
    ] {
        if let Some(rest) = input.strip_prefix(prefix) {
            input = rest.trim_start();
        }
    }
    let mut target = [
        "打开一下",
        "打开下",
        "打开",
        "启动",
        "切换到",
        "切到",
        "切回",
        "open ",
        "launch ",
    ]
    .iter()
    .find_map(|verb| input.strip_prefix(verb))
    .or_else(|| {
        let obj = input.strip_prefix('把')?.trim();
        ["打开一下", "打开", "调出来", "切到前台"]
            .iter()
            .find_map(|verb| obj.strip_suffix(verb))
    })?
    .trim();
    for tail in ["好吗", "可以吗", "吧", "一下"] {
        if let Some(rest) = target.strip_suffix(tail) {
            target = rest.trim_end();
        }
    }
    let name = target
        .strip_prefix('「')
        .and_then(|t| t.strip_suffix('」'))
        .unwrap_or(target);
    Some(name)
}

pub(crate) fn request(text: &str) -> Option<(&str, &'static str)> {
    let name = literal(text)?;
    known_bundle_id(name).map(|id| (name, id))
}

/// Share the literal app name with foreground verification. The
/// default browser is resolved asynchronously by Launch Services.
pub(crate) fn target(text: &str) -> Option<&str> {
    let name = literal(text)?;
    (known_bundle_id(name).is_some() || matches!(name, "浏览器" | "默认浏览器")).then_some(name)
}
pub(crate) fn eligible(text: &str) -> bool {
    target(text).is_some()
}

pub(crate) fn same_target(a: &str, b: &str) -> bool {
    let (Some(l), Some(r)) = (target(a), target(b)) else {
        return false;
    };
    known_bundle_id(l) == known_bundle_id(r)
}

pub(crate) struct Opened {
    pub(crate) name: String,
    pub(crate) bundle: String,
}

impl Opened {
    pub(crate) fn still_open(&self, requested: &str, front: Option<&str>) -> bool {
        front.is_some_and(|id| self.bundle.eq_ignore_ascii_case(id))
            && (known_bundle_id(requested).is_some_and(|id| self.bundle.eq_ignore_ascii_case(id))
                || (matches!(requested, "浏览器" | "默认浏览器")
                    && matches!(self.name.as_str(), "浏览器" | "默认浏览器")
                    && crate::page_read::browser(&self.bundle)))
    }
}

async fn resolve(text: &str) -> Option<(String, &'static str)> {
    if let Some((app, id)) = request(text) {
        return Some((app.to_owned(), id));
    }
    if !matches!(literal(text), Some("浏览器" | "默认浏览器")) || cfg!(test) {
        return None;
    }
    let app = tokio::task::spawn_blocking(|| bridge::system_app_name("浏览器"))
        .await
        .ok()??;
    let id = known_bundle_id(&app)?;
    crate::page_read::browser(id).then_some((app, id))
}

fn foreground(exec: &Execution) -> (Option<i32>, Option<String>) {
    if let Some(ov) = exec.test_scene_override.lock().as_ref() {
        return (ov.front_pid, ov.front_bundle.clone());
    }
    (
        bridge::frontmost_app_info().map(|(pid, _)| pid),
        bridge::frontmost_bundle_id(),
    )
}

/// A stale completion is discarded. Returning false lets the same inbox
/// process a correction, without dispatching the old launch again.
pub(crate) async fn try_launch(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
    preference: &str,
    owner: Option<(u64, &UnboundedReceiver<String>)>,
) -> bool {
    let Some((name, bundle)) = resolve(goal).await else {
        return false;
    };
    let ledger = &exec.task_ledger;
    let amended = || owner.is_some_and(|(_, inbox)| !inbox.is_empty());
    if !matches!(settings.operating_mode, OperatingMode::Live)
        || ledger.current_capability() != TurnCapability::ExecuteAuthorized
        || crate::safety::ask_each(preference)
        || amended()
        || ledger.is_speech_frozen()
        || exec.token.load(Ordering::Acquire)
    {
        return false;
    }
    let started = Instant::now();
    let (pid, front) = foreground(exec);
    let action = AgentAction::OpenApp { app_name: name };
    let ticket = ledger.prepare_write_ticket(&action, pid, front.as_deref());
    if ledger.current_goal() != goal || amended() {
        return false;
    }
    let already = front
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case(bundle));
    if !already {
        if !matches!(
            ledger.authorize_write(&ticket, CheckStage::BeforeStart, pid, &exec.token),
            Ok(WriteDecision::Proceed)
        ) {
            return false;
        }
        ledger.set_working_stage(SanitizedStage::OpeningApp);
        bridge::set_status(
            PillStatusCode::Executing,
            SanitizedStage::OpeningApp.pill_label(),
        );
        let guard = LiveConfirmGate::none().with_dispatch_ctx(WriteDispatchContext {
            ledger: ledger.clone(),
            interrupt: exec.interrupt.clone(),
            owner_token: exec.token.clone(),
            text_ledger: exec.text_ledger_handle(),
            ticket: ticket.clone(),
            cursor_mode: settings.cursor_mode,
        });
        let intercept = exec.test_action_intercept.lock().clone();
        let result = if let Some(dispatch) = intercept {
            ledger
                .authorize_write(&ticket, CheckStage::FinalCommit, pid, &exec.token)
                .and_then(|_| dispatch(&action))
        } else {
            dispatch_live_action_raw(
                &exec.frames,
                exec.token.clone(),
                &action,
                settings.action_speed,
                settings.operating_mode,
                None,
                guard,
            )
            .await
        };
        if ledger.current_ids().1 != ticket.intent_rev
            || amended()
            || ledger.is_speech_frozen()
            || exec.token.load(Ordering::Acquire)
        {
            return false;
        }
        if result.is_err() {
            ledger.mark_paused("未确认应用已到前台，请检查是否安装或切换到目标窗口。");
            return true;
        }
    }
    let (pid, actual) = foreground(exec);
    if actual
        .as_deref()
        .is_none_or(|a| !a.eq_ignore_ascii_case(bundle))
        || pid.is_none()
    {
        if ledger.current_ids().1 == ticket.intent_rev && !amended() && !ledger.is_speech_frozen() {
            ledger.mark_paused("应用还没有切到前台，请核对窗口后继续。");
            return true;
        }
        return false;
    }
    let mut slot = exec.agent_inbox.lock();
    if slot.as_ref().map(|(id, _)| *id) != owner.map(|(id, _)| id)
        || amended()
        || ledger.current_ids().1 != ticket.intent_rev
        || ledger.takeover_epoch() != ticket.takeover_epoch
        || ledger.is_speech_frozen()
        || exec.token.load(Ordering::Acquire)
    {
        return false;
    }
    ledger.observe_scene(pid, actual.as_deref(), 0);
    if !already {
        ledger.record_write_outcome(
            &ticket,
            &action.short_description(),
            Ok("Verified foreground bundle"),
        );
    }
    let result = ledger
        .verify_done_observation(&[], &[], None, None, actual.as_deref())
        .and_then(|()| ledger.evaluate_completion())
        .and_then(|proof| ledger.commit_verified_done_proof(&proof, amended()));
    if let Ok(label) = result {
        *slot = None;
        drop(slot);
        if !already {
            exec.voice_receipt("foreground_verified");
        }
        bridge::set_status(PillStatusCode::Executing, label);
        bridge::append_log(&format!(
            "[DONE] 本机打开应用 · 前台已核验 · {}ms · 无模型请求",
            started.elapsed().as_millis()
        ));
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_launch_requires_one_exact_name() {
        assert!(eligible("帮我打开默认浏览器"));
        assert!(!eligible("别打开浏览器"));
        assert!(!eligible("打开浏览器下载"));
        for goal in [
            "能不能帮我打开计算器？",
            "打开计算器。",
            "请打开一下计算器",
            "先帮我打开计算器",
            "帮我把计算器打开",
            "帮我打开计算器一下",
            "open Calculator",
        ] {
            assert_eq!(request(goal).unwrap().1, "com.apple.calculator");
            assert!(same_target(goal, "打开计算器"));
        }
        for goal in [
            "别打开计算器",
            "打开计算器再点一下",
            "告诉我怎么打开计算器",
            "打开计算器的网站",
            "打开计算",
            "打开微信设置",
            "打开项目.docx",
            "打开默认浏览器",
        ] {
            assert!(request(goal).is_none(), "{goal}");
        }
    }
}

#[test]
fn suppress_an_app_echo_only_while_the_verified_target_is_still_frontmost() {
    let receipt = Opened {
        name: "计算器".into(),
        bundle: "com.apple.calculator".into(),
    };
    assert!(receipt.still_open("计算器", Some("com.apple.calculator")));
    assert!(!receipt.still_open("系统设置", Some("com.apple.calculator")));
    assert!(!receipt.still_open("计算器", Some("desktop.fixture")));
    assert!(!receipt.still_open("计算器", None));
    let browser = Opened {
        name: "浏览器".into(),
        bundle: "com.apple.Safari".into(),
    };
    assert!(browser.still_open("默认浏览器", Some("com.apple.Safari")));
    assert!(!browser.still_open("浏览器", Some("com.google.Chrome")));
    assert!(!browser.still_open("计算器", Some("com.apple.Safari")));
}
