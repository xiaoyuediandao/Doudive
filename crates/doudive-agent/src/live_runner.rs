//! Native full-duplex live video + audio streaming runner (`LiveStreamBackend`).
//!
//! Drives a persistent bidirectional WebSocket session (e.g. Gemini 4 Live `v1beta`)
//! where ScreenCaptureKit desktop frames stream continuously in the background while
//! non-blocking tool invocations dispatch immediately onto the macOS input controller.

use crate::orchestrator::Execution;
use anyhow::{Context, Result};
use doudive_ark::{
    build_system_prompt, gemini_live, skydive_tools_schema, AgentAction, LiveEvent,
    LiveSessionConfig, LiveToolResponse, ToolScheduling,
};
use doudive_bridge::{self as bridge, PillStatusCode};
use doudive_config::{resolve_gemini_api_key, Settings};
use doudive_macos_sys::InputController;
use doudive_vision::{is_significant_change, luma_change_metrics};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Runs a desktop goal over the native full-duplex Gemini Live WebSocket backend.
pub(crate) async fn run_gemini_live_goal(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
) -> Result<()> {
    let (api_key, source) = resolve_gemini_api_key(None);
    anyhow::ensure!(
        !api_key.is_empty(),
        "已选择 Gemini Live 后端，但未找到 GEMINI_API_KEY。请运行 `doudive set-gemini-key <KEY>` 或设置环境变量 GEMINI_API_KEY"
    );

    bridge::set_status(PillStatusCode::Thinking, "连接实时视频流");
    bridge::append_log(&format!(
        "🌐 启动原生全双工视频流后端 · {} ({})",
        settings.gemini_live_model,
        source.label()
    ));

    let config = LiveSessionConfig {
        model: settings.gemini_live_model.clone(),
        mode: settings.operating_mode,
        system_prompt: build_system_prompt(settings.operating_mode, &settings.custom_instructions),
        tools: skydive_tools_schema(settings.operating_mode),
        enable_proactive_video: true,
        resume_handle: None,
    };

    let mut conn = gemini_live::connect(&api_key, config).await?;
    let transport = conn.transport.clone();

    // Wait briefly for an initial ScreenCaptureKit frame so the model sees the desktop immediately.
    let initial_frame = match exec.frames.latest() {
        Some(f) => Some(f),
        None => tokio::time::timeout(Duration::from_millis(1200), exec.frames.newer_than(0))
            .await
            .ok()
            .flatten(),
    };
    let mut initial_seq = 0u64;
    if let Some(frame) = initial_frame {
        initial_seq = frame.seq;
        let max_w = settings.model_speed.max_image_width();
        let quality = settings.model_speed.jpeg_quality();
        if let Ok(Ok(jpeg)) = tokio::task::spawn_blocking(move || frame.jpeg(max_w, quality)).await
        {
            let _ = transport.send_video_frame(jpeg);
        }
    }

    // Background adaptive desktop video pump (~3 FPS while pixels move, 15s keepalive when static).
    let frames = exec.frames.clone();
    let stop_token = exec.token.clone();
    let video_tx = transport.clone();
    let max_w = settings.model_speed.max_image_width();
    let quality = settings.model_speed.jpeg_quality();
    let video_pump = tokio::spawn(async move {
        let mut last_seq = initial_seq;
        let mut last_sig: Vec<u8> = frames
            .latest()
            .map(|f| f.luma_sig.clone())
            .unwrap_or_default();
        let mut last_sent = Instant::now();
        let min_interval = Duration::from_millis(320);
        let keepalive = Duration::from_secs(15);

        while !stop_token.load(Ordering::Acquire) {
            let wake = tokio::time::timeout(keepalive, frames.newer_than(last_seq)).await;
            if stop_token.load(Ordering::Acquire) {
                break;
            }
            let frame = match wake {
                Ok(Some(f)) => f,
                Ok(None) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                Err(_) => match frames.latest() {
                    Some(f) => f,
                    None => continue,
                },
            };
            last_seq = frame.seq;
            let moved = last_sig.is_empty() || {
                let (g, t) = luma_change_metrics(&last_sig, &frame.luma_sig);
                is_significant_change(g, t)
            };
            let elapsed = last_sent.elapsed();
            if !moved && elapsed < keepalive {
                continue;
            }
            if moved && elapsed < min_interval {
                tokio::time::sleep(min_interval - elapsed).await;
                if stop_token.load(Ordering::Acquire) {
                    break;
                }
            }
            let latest = frames.latest().unwrap_or(frame);
            last_seq = latest.seq;
            last_sig = latest.luma_sig.clone();
            let to_encode = latest.clone();
            if let Ok(Ok(jpeg)) =
                tokio::task::spawn_blocking(move || to_encode.jpeg(max_w, quality)).await
            {
                if video_tx.send_video_frame(jpeg).is_err() {
                    break;
                }
                last_sent = Instant::now();
            }
        }
    });

    // Send the live user goal over the open WebSocket.
    transport.send_text(goal)?;
    bridge::set_status(PillStatusCode::Thinking, "实时观看并执行");

    let mut steps = 0usize;
    let mut final_summary = String::new();
    let mut completed = false;
    let max_actions = settings.max_steps_per_turn.max(40);

    let run_result: Result<()> = loop {
        if exec.token.load(Ordering::Acquire) {
            break Err(anyhow::anyhow!("INTERRUPTED_BY_USER"));
        }
        let next = tokio::time::timeout(Duration::from_secs(45), conn.events.recv()).await;
        let event = match next {
            Ok(Some(ev)) => ev,
            Ok(None) => break Ok(()),
            Err(_) => {
                bridge::append_log("实时视频流空闲超时，结束本次任务");
                break Ok(());
            }
        };

        match event {
            LiveEvent::SetupComplete => {}
            LiveEvent::SessionResumption(_) => {}
            LiveEvent::GoAway { time_left } => {
                bridge::append_log(&format!(
                    "实时会话即将刷新 ({})",
                    time_left.as_deref().unwrap_or("soon")
                ));
            }
            LiveEvent::OutputTranscript { text, .. } | LiveEvent::TextDelta(text) => {
                if !text.trim().is_empty() {
                    final_summary.push_str(&text);
                }
            }
            LiveEvent::InputTranscript { .. } => {}
            LiveEvent::ToolCallCancelled(ids) => {
                bridge::append_log(&format!("实时会话取消了 {} 个未执行动作", ids.len()));
            }
            LiveEvent::TurnComplete { idle, .. } => {
                if completed && idle {
                    break Ok(());
                }
            }
            LiveEvent::Closed(reason) => {
                if completed {
                    break Ok(());
                }
                break Err(anyhow::anyhow!("Gemini Live 会话断开: {reason}"));
            }
            LiveEvent::ToolCalls(calls) => {
                let mut responses = Vec::with_capacity(calls.len());
                for call in calls {
                    if exec.token.load(Ordering::Acquire) {
                        break;
                    }
                    steps += 1;
                    if steps > max_actions {
                        bridge::append_log("已达单次任务最大动作上限，自动结束");
                        completed = true;
                        break;
                    }
                    if let AgentAction::Done { summary } = &call.action {
                        let reply = if summary.trim().is_empty() {
                            final_summary.trim().to_owned()
                        } else {
                            summary.trim().to_owned()
                        };
                        if !reply.is_empty() {
                            bridge::show_answer(&reply);
                        }
                        responses.push(LiveToolResponse {
                            id: call.id,
                            name: call.name,
                            output: "Task completed".into(),
                            scheduling: ToolScheduling::Silent,
                        });
                        completed = true;
                        break;
                    }

                    let desc = call.action.short_description();
                    bridge::set_status(PillStatusCode::Executing, &desc);
                    bridge::append_log(&format!("⚡ [Live] {desc}"));
                    let exec_res = dispatch_live_action(exec, &call.action, settings).await;

                    // Push the fresh post-action desktop frame immediately so the model sees
                    // the live visual result before or alongside the tool response.
                    if let Some(post_frame) = exec.frames.latest() {
                        if let Ok(Ok(jpeg)) =
                            tokio::task::spawn_blocking(move || post_frame.jpeg(max_w, quality))
                                .await
                        {
                            let _ = transport.send_video_frame(jpeg);
                        }
                    }

                    let (output, scheduling) = match exec_res {
                        Ok(msg) => (msg, ToolScheduling::Silent),
                        Err(err) => {
                            bridge::append_log(&format!("⚠️ [Live] 动作失败: {err}"));
                            (format!("ERROR: {err}"), ToolScheduling::Interrupt)
                        }
                    };
                    responses.push(LiveToolResponse {
                        id: call.id,
                        name: call.name,
                        output,
                        scheduling,
                    });
                }
                let _ = transport.send_tool_responses(responses);
                if completed {
                    break Ok(());
                }
            }
        }
    };

    video_pump.abort();
    transport.close();
    run_result
}

async fn dispatch_live_action(
    exec: &Execution,
    action: &AgentAction,
    settings: &Settings,
) -> Result<String> {
    dispatch_live_action_raw(
        &exec.frames,
        exec.token.clone(),
        action,
        settings.action_speed,
        None,
    )
    .await
}

/// Snaps a model-proposed normalized `[0..1000]` point onto the exact verified AX element center
/// when the model referenced an element ID (`e12 ...`) or exact enabled control title nearby.
pub(crate) fn snap_to_ax_center(
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64) {
    let Some(snap) = ax_snap else {
        return (x, y);
    };
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return (x, y);
    }
    let first_tok = trimmed.split_whitespace().next().unwrap_or("");
    if first_tok.starts_with('e')
        && first_tok.len() >= 2
        && first_tok[1..].chars().all(|c| c.is_ascii_digit())
    {
        if let Some(el) = snap
            .elements
            .iter()
            .find(|e| e.id == first_tok && e.enabled && !e.occluded)
        {
            return (el.cx as f64, el.cy as f64);
        }
    }
    // Secondary match: unique enabled control with exact title within 120/1000 normalized radius.
    let mut best: Option<(f64, f64, f64)> = None;
    for el in snap
        .elements
        .iter()
        .filter(|e| e.enabled && !e.occluded && e.role != "AXStaticText")
    {
        if !el.title.is_empty() && el.title.eq_ignore_ascii_case(trimmed) {
            let d = (el.cx as f64 - x).hypot(el.cy as f64 - y);
            if d <= 120.0 && best.is_none_or(|b| d < b.2) {
                best = Some((el.cx as f64, el.cy as f64, d));
            }
        }
    }
    best.map(|(bx, by, _)| (bx, by)).unwrap_or((x, y))
}

fn prepare_pointer_pass_through(lx: f64, ly: f64) -> bridge::PillPassThrough {
    if bridge::PillPassThrough::avoid(lx, ly) {
        std::thread::sleep(Duration::from_millis(28));
    }
    bridge::PillPassThrough::acquire()
}

pub(crate) async fn dispatch_live_action_raw(
    frames: &doudive_vision::FrameHub,
    token: std::sync::Arc<std::sync::atomic::AtomicBool>,
    action: &AgentAction,
    speed: doudive_config::ActionSpeed,
    ax_snap: Option<std::sync::Arc<doudive_macos_sys::AxSnapshot>>,
) -> Result<String> {
    let geom = frames
        .latest()
        .map(|f| f.geometry)
        .context("无可用屏幕几何信息")?;
    let action = action.clone();
    let bundle = bridge::frontmost_bundle_id();

    if let AgentAction::Wait { ms } = action {
        tokio::time::sleep(Duration::from_millis(ms.clamp(20, 3000))).await;
        return Ok(format!("Waited {ms}ms"));
    }

    tokio::task::spawn_blocking(move || -> Result<String> {
        let ctl = InputController::new(token, None);
        let snap_ref = ax_snap.as_deref();
        match action {
            AgentAction::Click { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.click(lx, ly, speed)?;
                Ok(format!("Clicked {target} at ({sx:.0},{sy:.0})"))
            }
            AgentAction::DoubleClick { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.double_click(lx, ly, speed)?;
                Ok(format!("Double-clicked {target}"))
            }
            AgentAction::RightClick { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.right_click(lx, ly, speed)?;
                Ok(format!("Right-clicked {target}"))
            }
            AgentAction::Hover { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.move_smooth(lx, ly, speed)?;
                Ok(format!("Hovered {target}"))
            }
            AgentAction::Drag {
                start_x,
                start_y,
                end_x,
                end_y,
                target,
            } => {
                let (ax0, ay0) = snap_to_ax_center(start_x, start_y, &target, snap_ref);
                let (sx, sy) = geom.norm_to_logical(ax0, ay0);
                let (ex, ey) = geom.norm_to_logical(end_x, end_y);
                let _pass = prepare_pointer_pass_through(sx, sy);
                ctl.drag(sx, sy, ex, ey, speed)?;
                Ok("Dragged".into())
            }
            AgentAction::Scroll {
                x,
                y,
                direction,
                amount,
            } => {
                let (lx, ly) = geom.norm_to_logical(x, y);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.scroll(lx, ly, &direction, amount, speed)?;
                Ok(format!("Scrolled {direction} {amount}"))
            }
            AgentAction::Fill {
                x,
                y,
                target,
                content,
                replace,
            } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.click(lx, ly, speed)?;
                ctl.fill_text_at(&content, replace, false, None)?;
                Ok(format!("Filled {} chars", content.chars().count()))
            }
            AgentAction::Select {
                x,
                y,
                target,
                option,
            } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.click(lx, ly, speed)?;
                Ok(format!(
                    "Opened selector {target} for option {option} at ({sx:.0},{sy:.0}); inspect updated frame and click the visible option"
                ))
            }
            AgentAction::TypeText { content, submit } => {
                ctl.type_text_at(&content, submit, None)?;
                Ok(format!("Typed {} chars", content.chars().count()))
            }
            AgentAction::Hotkey { keys, .. } => {
                ctl.press_hotkey(&keys, bundle.as_deref())?;
                Ok(format!("Pressed {keys}"))
            }
            AgentAction::KeySequence {
                keys, interval_ms, ..
            } => {
                let count = ctl.press_key_sequence(&keys, interval_ms, bundle.as_deref())?;
                Ok(format!("Pressed {count} keys ({})", keys.join("→")))
            }
            AgentAction::OpenApp { app_name } => {
                let canonical = bridge::system_app_name(&app_name);
                ctl.open_app(canonical.as_deref().unwrap_or(&app_name))?;
                Ok(format!("Opened app {app_name}"))
            }
            AgentAction::OpenUrl { url, browser } => {
                ctl.open_url(&url, browser.as_deref())?;
                Ok(format!("Opened {url}"))
            }
            other => Ok(format!(
                "Skipped unsupported live action: {}",
                other.short_description()
            )),
        }
    })
    .await
    .context("join live action worker")?
}
