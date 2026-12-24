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
use doudive_config::{resolve_gemini_api_key, OperatingMode, Settings};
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
        "[NET] 启动原生全双工视频流后端 · {} ({})",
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
                    bridge::append_log(&format!("[ACT] Live · {desc}"));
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
                            bridge::append_log(&format!("[WARN] Live 动作失败: {err}"));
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
        settings.operating_mode,
        None,
    )
    .await
}

/// Actions whose effect depends on screen coordinates from the frame the model saw.
/// After the screen changes, a queued pointer action is stale; keyboard actions are not.
pub(crate) fn is_pointer_action(action: &AgentAction) -> bool {
    matches!(
        action,
        AgentAction::Click { .. }
            | AgentAction::DoubleClick { .. }
            | AgentAction::RightClick { .. }
            | AgentAction::LongPress { .. }
            | AgentAction::ModifierClick { .. }
            | AgentAction::Hover { .. }
            | AgentAction::Drag { .. }
            | AgentAction::Scroll { .. }
            | AgentAction::Fill { .. }
            | AgentAction::Select { .. }
            | AgentAction::Form { .. }
            | AgentAction::AxPress { .. }
            | AgentAction::AxSetValue { .. }
    )
}

fn element_by_id<'a>(
    snap: Option<&'a doudive_macos_sys::AxSnapshot>,
    id: &str,
) -> Option<&'a doudive_macos_sys::ReadableElement> {
    snap?
        .elements
        .iter()
        .find(|e| e.id == id && e.enabled && !e.occluded)
}

fn labels_agree(label: &str, title: &str) -> bool {
    let (l, t) = (label.trim().to_lowercase(), title.trim().to_lowercase());
    l.is_empty() || t.is_empty() || l.contains(&t) || t.contains(&l)
}

/// Resolves a model-proposed normalized `[0..1000]` point + target label to the exact verified
/// AX element `[x1, y1, x2, y2]` bounds when the model referenced an element ID (`e12 ...`)
/// or exact enabled control title nearby.
pub(crate) fn resolve_ax_bounds(
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<(f64, f64, f64, f64)> {
    let snap = ax_snap?;
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let first_tok = trimmed.split_whitespace().next().unwrap_or("");
    let mut label = trimmed;
    if first_tok.starts_with('e')
        && first_tok.len() >= 2
        && first_tok[1..].chars().all(|c| c.is_ascii_digit())
    {
        label = trimmed[first_tok.len()..].trim();
        // AX ids are positional per snapshot. Only trust the id when the title the model
        // wrote still matches, otherwise it may point at a different control.
        if let Some(el) = element_by_id(Some(snap), first_tok) {
            if labels_agree(label, &el.title) {
                return Some((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64));
            }
        }
        if label.is_empty() {
            return None;
        }
    }
    // Secondary match: unique enabled control with exact title within 45/1000 normalized radius
    // (~90 logical px) so nearby unrelated controls never hijack a visual click.
    let mut best: Option<((f64, f64, f64, f64), f64)> = None;
    for el in snap
        .elements
        .iter()
        .filter(|e| e.enabled && !e.occluded && e.role != "AXStaticText")
    {
        if !el.title.is_empty() && el.title.eq_ignore_ascii_case(label) {
            let d = (el.cx as f64 - x).hypot(el.cy as f64 - y);
            if d <= 45.0 && best.is_none_or(|b| d < b.1) {
                best = Some(((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64), d));
            }
        }
    }
    best.map(|(bounds, _)| bounds)
}

/// Snaps a model-proposed normalized `[0..1000]` point onto the exact verified AX element center
/// when the model referenced an element ID (`e12 ...`) or exact enabled control title nearby.
pub(crate) fn snap_to_ax_center(
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64) {
    resolve_ax_bounds(x, y, target, ax_snap)
        .map(|(x1, y1, x2, y2)| ((x1 + x2) * 0.5, (y1 + y2) * 0.5))
        .unwrap_or((x, y))
}

/// Maps `annotate_callout` style names onto the bridge `DDGuideStyle` enum values.
pub(crate) fn callout_style_code(style: &str) -> i32 {
    match style.trim().to_ascii_lowercase().as_str() {
        "frame" => 0,
        "arrow" => 1,
        "circle" => 2,
        "check" => 4,
        _ => 3, // DDGuideBoth: target outline + animated leader arrow + Tips pill
    }
}

/// Computes the logical `[left, top, right, bottom]` rect and snapped normalized center `(nx, ny)`
/// for a callout target, preferring verified AX element bounds over a compact default rect.
pub(crate) fn callout_logical_rect(
    geom: doudive_vision::DisplayGeometry,
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> ([f64; 4], (f64, f64)) {
    if let Some((nx1, ny1, nx2, ny2)) = resolve_ax_bounds(x, y, target, ax_snap) {
        let (lx1, ly1) = geom.norm_to_logical(nx1, ny1);
        let (lx2, ly2) = geom.norm_to_logical(nx2, ny2);
        let l = lx1.min(lx2);
        let r = lx1.max(lx2);
        let t = ly1.min(ly2);
        let b = ly1.max(ly2);
        if r - l >= 6.0 && b - t >= 6.0 {
            return ([l, t, r, b], ((nx1 + nx2) * 0.5, (ny1 + ny2) * 0.5));
        }
    }
    let (lx, ly) = geom.norm_to_logical(x, y);
    ([lx - 19.0, ly - 15.0, lx + 19.0, ly + 15.0], (x, y))
}

/// Collects nearby visible AX element rects in logical coordinates (excluding the target itself)
/// so `doudive_overlay_point` places the walkthrough Tips bubble in clear open space.
pub(crate) fn collect_callout_obstacles(
    geom: doudive_vision::DisplayGeometry,
    target_rect: [f64; 4],
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Vec<[f64; 4]> {
    let Some(snap) = ax_snap else {
        return Vec::new();
    };
    let [tl, tt, tr, tb] = target_rect;
    let mut out = Vec::with_capacity(48);
    for el in snap.elements.iter().filter(|e| !e.occluded) {
        let (lx1, ly1) = geom.norm_to_logical(el.x1 as f64, el.y1 as f64);
        let (lx2, ly2) = geom.norm_to_logical(el.x2 as f64, el.y2 as f64);
        let (l, r, t, b) = (lx1.min(lx2), lx1.max(lx2), ly1.min(ly2), ly1.max(ly2));
        if r - l < 4.0 || b - t < 4.0 {
            continue;
        }
        // Skip the target element itself or huge container panels (>45% of display area).
        let area = (r - l) * (b - t);
        if area > geom.logical_width * geom.logical_height * 0.45 {
            continue;
        }
        let same_as_target = (l - tl).abs() < 8.0
            && (t - tt).abs() < 8.0
            && (r - tr).abs() < 8.0
            && (b - tb).abs() < 8.0;
        if same_as_target {
            continue;
        }
        out.push([l, t, r, b]);
        if out.len() >= 48 {
            break;
        }
    }
    out
}

fn prepare_pointer_pass_through(lx: f64, ly: f64) -> bridge::PillPassThrough {
    if bridge::PillPassThrough::avoid(lx, ly) {
        std::thread::sleep(Duration::from_millis(28));
    }
    bridge::PillPassThrough::acquire()
}

/// Enforces local hard-block safety rules (extreme destructive shell commands
/// and model-supplied `{{vault:...}}` placeholders) across every Live / Realtime
/// / Gemini action before any OS input event is posted.
pub(crate) fn check_live_action_safety(action: &AgentAction) -> Result<()> {
    let risk = crate::safety::evaluate_local_risk(action);
    if risk.hard_block_confirm {
        anyhow::bail!("本地安全规则已拦截（{}）", risk.reason);
    }
    let contains_vault = |s: &str| s.to_ascii_lowercase().contains("{{vault:");
    match action {
        AgentAction::TypeText { content, .. }
        | AgentAction::Fill { content, .. }
        | AgentAction::Select {
            option: content, ..
        }
        | AgentAction::AxSetValue { value: content, .. } => {
            anyhow::ensure!(!contains_vault(content), "不能使用模型提供的凭据占位符");
        }
        AgentAction::Form { fields } => {
            for field in fields {
                anyhow::ensure!(
                    !contains_vault(&field.value),
                    "不能使用模型提供的凭据占位符"
                );
                let field_risk = crate::safety::evaluate_local_risk(&AgentAction::TypeText {
                    content: field.value.clone(),
                    submit: false,
                });
                if field_risk.hard_block_confirm {
                    anyhow::bail!("本地安全规则已拦截（{}）", field_risk.reason);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) async fn dispatch_live_action_raw(
    frames: &doudive_vision::FrameHub,
    token: std::sync::Arc<std::sync::atomic::AtomicBool>,
    action: &AgentAction,
    speed: doudive_config::ActionSpeed,
    mode: OperatingMode,
    ax_snap: Option<std::sync::Arc<doudive_macos_sys::AxSnapshot>>,
) -> Result<String> {
    if matches!(mode, OperatingMode::Live | OperatingMode::Background)
        && action.is_mutating_os_action()
    {
        check_live_action_safety(action)?;
    }
    let geom = frames
        .latest()
        .map(|f| f.geometry)
        .context("无可用屏幕几何信息")?;
    let action = action.clone();
    let bundle = bridge::frontmost_bundle_id();
    let prev_front_pid = bridge::frontmost_app_info().map(|(pid, _)| pid);
    let before_open_sig = if matches!(action, AgentAction::OpenApp { .. }) {
        frames
            .latest()
            .map(|f| f.luma_sig.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    if let AgentAction::Wait { ms } = action {
        tokio::time::sleep(Duration::from_millis(ms.clamp(20, 3000))).await;
        return Ok(format!("Waited {ms}ms"));
    }
    if let Some(out) = draw_overlay_action(&action, geom, ax_snap.as_deref()) {
        return Ok(out);
    }
    match mode {
        OperatingMode::DryRun if action.is_mutating_os_action() => {
            preview_action(&action, geom);
            return Ok(format!(
                "Dry-Run preview rendered (not executed): {}",
                action.short_description()
            ));
        }
        OperatingMode::Guide if action.is_mutating_os_action() => {
            return Ok("Guide mode does not drive mouse or keyboard. Use annotate_* tools.".into());
        }
        _ => {}
    }

    let abort_flag = token.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let ctl = InputController::new(token, None);
        let snap_ref = ax_snap.as_deref();
        match action {
            AgentAction::Click { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                let hit = bridge::activate_window_at(lx, ly);
                let hit_mirror = hit
                    .as_ref()
                    .is_some_and(|(_, b)| b == "com.apple.ScreenContinuity");
                if hit.as_ref().is_some_and(|(switched, _)| *switched) {
                    std::thread::sleep(Duration::from_millis(if hit_mirror { 90 } else { 55 }));
                }
                let is_canvas = hit_mirror
                    || bundle.as_deref() == Some("com.apple.ScreenContinuity")
                    || snap_ref.is_none_or(|s| s.elements.len() <= 2);
                bridge::overlay_click_ripple(lx, ly);
                if is_canvas {
                    ctl.click_canvas(lx, ly, speed)?;
                } else {
                    ctl.click(lx, ly, speed)?;
                }
                Ok(format!("Clicked {target} at ({sx:.0},{sy:.0})"))
            }
            AgentAction::DoubleClick { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                if let Some((true, b)) = bridge::activate_window_at(lx, ly) {
                    std::thread::sleep(Duration::from_millis(
                        if b == "com.apple.ScreenContinuity" {
                            90
                        } else {
                            55
                        },
                    ));
                }
                bridge::overlay_click_ripple(lx, ly);
                ctl.double_click(lx, ly, speed)?;
                Ok(format!("Double-clicked {target}"))
            }
            AgentAction::RightClick { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                let hit = bridge::activate_window_at(lx, ly);
                let hit_mirror = hit
                    .as_ref()
                    .is_some_and(|(_, b)| b == "com.apple.ScreenContinuity");
                if hit.as_ref().is_some_and(|(switched, _)| *switched) {
                    std::thread::sleep(Duration::from_millis(if hit_mirror { 90 } else { 55 }));
                }
                let is_canvas = hit_mirror
                    || bundle.as_deref() == Some("com.apple.ScreenContinuity")
                    || snap_ref.is_none_or(|s| s.elements.len() <= 2);
                bridge::overlay_click_ripple(lx, ly);
                if is_canvas {
                    ctl.right_click(lx, ly, doudive_config::ActionSpeed::Deliberate)?;
                } else {
                    ctl.right_click(lx, ly, speed)?;
                }
                Ok(format!("Right-clicked {target}"))
            }
            AgentAction::LongPress {
                x,
                y,
                duration_ms,
                right_button,
                target,
            } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                if let Some((true, b)) = bridge::activate_window_at(lx, ly) {
                    std::thread::sleep(Duration::from_millis(
                        if b == "com.apple.ScreenContinuity" {
                            90
                        } else {
                            55
                        },
                    ));
                }
                bridge::overlay_click_ripple(lx, ly);
                ctl.long_press(lx, ly, duration_ms, right_button, speed)?;
                Ok(format!(
                    "Long-pressed {target} ({} {}ms) at ({sx:.0},{sy:.0})",
                    if right_button { "right" } else { "left" },
                    duration_ms
                ))
            }
            AgentAction::ModifierClick {
                x,
                y,
                modifiers,
                target,
            } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                let hit = bridge::activate_window_at(lx, ly);
                let hit_mirror = hit
                    .as_ref()
                    .is_some_and(|(_, b)| b == "com.apple.ScreenContinuity");
                if hit.as_ref().is_some_and(|(switched, _)| *switched) {
                    std::thread::sleep(Duration::from_millis(if hit_mirror { 90 } else { 55 }));
                }
                let cur_bundle = bridge::frontmost_bundle_id().or(bundle);
                bridge::overlay_click_ripple(lx, ly);
                ctl.modifier_click(lx, ly, &modifiers, speed, cur_bundle.as_deref())?;
                Ok(format!(
                    "{}+clicked {target} at ({sx:.0},{sy:.0})",
                    modifiers.join("+")
                ))
            }
            AgentAction::Hover { x, y, target } => {
                let (sx, sy) = snap_to_ax_center(x, y, &target, snap_ref);
                let (lx, ly) = geom.norm_to_logical(sx, sy);
                let _pass = prepare_pointer_pass_through(lx, ly);
                if let Some((true, b)) = bridge::activate_window_at(lx, ly) {
                    std::thread::sleep(Duration::from_millis(
                        if b == "com.apple.ScreenContinuity" {
                            90
                        } else {
                            55
                        },
                    ));
                }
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
                if let Some((true, b)) = bridge::activate_window_at(sx, sy) {
                    std::thread::sleep(Duration::from_millis(
                        if b == "com.apple.ScreenContinuity" { 90 } else { 55 },
                    ));
                }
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
                if let Some((true, b)) = bridge::activate_window_at(lx, ly) {
                    std::thread::sleep(Duration::from_millis(
                        if b == "com.apple.ScreenContinuity" { 90 } else { 55 },
                    ));
                }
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
                let hit = bridge::activate_window_at(lx, ly);
                let hit_mirror = hit
                    .as_ref()
                    .is_some_and(|(_, b)| b == "com.apple.ScreenContinuity");
                let is_mirror =
                    hit_mirror || bundle.as_deref() == Some("com.apple.ScreenContinuity");
                // Pre-stage macOS pasteboard BEFORE clicking into iPhone Mirroring so Apple
                // Universal Clipboard propagates to iOS in parallel with window focus & tap settle.
                let mut staged_at = if is_mirror && bridge::stage_clipboard_for_paste(&content) {
                    Some(Instant::now())
                } else {
                    None
                };
                if hit.as_ref().is_some_and(|(switched, _)| *switched) {
                    std::thread::sleep(Duration::from_millis(if hit_mirror { 90 } else { 55 }));
                }
                let is_canvas = is_mirror || snap_ref.is_none_or(|s| s.elements.len() <= 2);
                bridge::overlay_click_ripple(lx, ly);
                if is_canvas {
                    ctl.click_canvas(lx, ly, speed)?;
                    std::thread::sleep(Duration::from_millis(if is_mirror { 190 } else { 65 }));
                } else {
                    ctl.click(lx, ly, speed)?;
                    std::thread::sleep(Duration::from_millis(35));
                }
                let front_pid = bridge::frontmost_app_info().map(|(pid, _)| pid);
                let cur_bundle = bridge::frontmost_bundle_id();
                let mirror_now =
                    cur_bundle.as_deref() == Some("com.apple.ScreenContinuity") || is_mirror;
                let effective_bundle = cur_bundle.as_deref().or(if is_mirror {
                    Some("com.apple.ScreenContinuity")
                } else {
                    None
                });
                if mirror_now && staged_at.is_none() && bridge::stage_clipboard_for_paste(&content)
                {
                    staged_at = Some(Instant::now());
                }
                if let Some(t0) = staged_at {
                    let pid = front_pid.unwrap_or(0);
                    // Ensure at least 550ms elapsed since NSPasteboard write so Universal Clipboard
                    // finishes syncing to iPhone (most of which already overlapped the tap settle).
                    let remain_ms = 550u64.saturating_sub(t0.elapsed().as_millis() as u64).max(80);
                    let via = ctl.paste_staged_clipboard(
                        replace,
                        false,
                        remain_ms,
                        front_pid,
                        effective_bundle,
                        || pid > 0 && bridge::trigger_menu_cmd(pid, 'A'),
                        || pid > 0 && bridge::trigger_menu_cmd(pid, 'V'),
                    )?;
                    bridge::append_log(&format!(
                        "[ACT] iPhone 镜像填充 ({sx:.0},{sy:.0}) · sync={}ms · {via}",
                        t0.elapsed().as_millis()
                    ));
                } else {
                    ctl.fill_text_live(&content, replace, false, front_pid)?;
                }
                Ok(format!(
                    "Filled {} chars at ({sx:.0},{sy:.0})",
                    content.chars().count()
                ))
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
                if let Some((true, b)) = bridge::activate_window_at(lx, ly) {
                    std::thread::sleep(Duration::from_millis(
                        if b == "com.apple.ScreenContinuity" {
                            90
                        } else {
                            55
                        },
                    ));
                }
                bridge::overlay_click_ripple(lx, ly);
                ctl.click(lx, ly, speed)?;
                Ok(format!(
                    "Opened selector {target} for option {option} at ({sx:.0},{sy:.0}); inspect updated frame and click the visible option"
                ))
            }
            AgentAction::TypeText { content, submit } => {
                let front_pid = bridge::frontmost_app_info().map(|(pid, _)| pid);
                let cur_bundle = bridge::frontmost_bundle_id();
                if cur_bundle.as_deref() == Some("com.apple.ScreenContinuity")
                    && bridge::stage_clipboard_for_paste(&content)
                {
                    let pid = front_pid.unwrap_or(0);
                    let via = ctl.paste_staged_clipboard(
                        false,
                        submit,
                        500,
                        front_pid,
                        Some("com.apple.ScreenContinuity"),
                        || false,
                        || pid > 0 && bridge::trigger_menu_cmd(pid, 'V'),
                    )?;
                    bridge::append_log(&format!("[ACT] iPhone 镜像键入 · sync=500ms · {via}"));
                } else {
                    ctl.fill_text_live(&content, false, submit, front_pid)?;
                }
                Ok(format!("Typed {} chars", content.chars().count()))
            }
            AgentAction::Hotkey { keys, .. } => {
                let cur_bundle = bridge::frontmost_bundle_id().or(bundle);
                ctl.press_hotkey(&keys, cur_bundle.as_deref())?;
                Ok(format!("Pressed {keys}"))
            }
            AgentAction::KeyHold { keys, hold_ms, .. } => {
                let cur_bundle = bridge::frontmost_bundle_id().or(bundle);
                ctl.press_hotkey_hold(&keys, hold_ms, cur_bundle.as_deref())?;
                Ok(format!("Held {keys} for {hold_ms}ms"))
            }
            AgentAction::KeySequence {
                keys, interval_ms, ..
            } => {
                let cur_bundle = bridge::frontmost_bundle_id().or(bundle);
                let count = ctl.press_key_sequence(&keys, interval_ms, cur_bundle.as_deref())?;
                Ok(format!("Pressed {count} keys ({})", keys.join("→")))
            }
            AgentAction::OpenApp { app_name } => {
                let (target_pid, resolved_name) =
                    if let Some((pid, name)) = bridge::open_or_activate_app(&app_name) {
                        (Some(pid), name)
                    } else {
                        let canonical = bridge::system_app_name(&app_name);
                        let target = canonical.as_deref().unwrap_or(&app_name);
                        if let Err(err) = ctl.open_app(target) {
                            if let Some(cands) = bridge::suggest_similar_apps(&app_name) {
                                anyhow::bail!(
                                    "未找到「{app_name}」；本机相近已安装应用：{cands}（请核对后直接用准确名称打开）"
                                );
                            }
                            return Err(err);
                        }
                        (None, target.to_owned())
                    };
                // Wait for macOS app activation / Space-switch animation to bring the target
                // window into foreground before the next step captures a screenshot.
                let deadline = Instant::now() + Duration::from_millis(850);
                while Instant::now() < deadline {
                    if abort_flag.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some((cur_pid, _)) = bridge::frontmost_app_info() {
                        let switched = match target_pid {
                            Some(pid) if pid > 0 => cur_pid == pid,
                            _ => prev_front_pid.is_some_and(|old| cur_pid != old),
                        };
                        if switched {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(35));
                }
                Ok(format!("Opened and activated app {resolved_name}"))
            }
            AgentAction::OpenUrl { url, browser } => {
                ctl.open_url(&url, browser.as_deref())?;
                Ok(format!("Opened {url}"))
            }
            AgentAction::AxPress {
                element_id,
                fallback_x,
                fallback_y,
                target,
            } => {
                let (nx, ny) = match element_by_id(snap_ref, &element_id) {
                    Some(el) => (el.cx as f64, el.cy as f64),
                    None => (
                        fallback_x.context("控件编号已失效且没有备用坐标")?,
                        fallback_y.context("控件编号已失效且没有备用坐标")?,
                    ),
                };
                let (lx, ly) = geom.norm_to_logical(nx, ny);
                let _pass = prepare_pointer_pass_through(lx, ly);
                bridge::overlay_click_ripple(lx, ly);
                ctl.click(lx, ly, speed)?;
                Ok(format!("Pressed {target}"))
            }
            AgentAction::AxSetValue {
                element_id,
                value,
                fallback_x,
                fallback_y,
                ..
            } => {
                let (nx, ny) = match element_by_id(snap_ref, &element_id) {
                    Some(el) => (el.cx as f64, el.cy as f64),
                    None => (
                        fallback_x.context("控件编号已失效且没有备用坐标")?,
                        fallback_y.context("控件编号已失效且没有备用坐标")?,
                    ),
                };
                let (lx, ly) = geom.norm_to_logical(nx, ny);
                let _pass = prepare_pointer_pass_through(lx, ly);
                ctl.click(lx, ly, speed)?;
                let front_pid = bridge::frontmost_app_info().map(|(pid, _)| pid);
                ctl.fill_text_live(&value, true, false, front_pid)?;
                Ok(format!("Set {element_id} to {} chars", value.chars().count()))
            }
            AgentAction::Form { fields } => {
                let mut report = Vec::with_capacity(fields.len());
                for field in fields {
                    let Some(el) = element_by_id(snap_ref, &field.id) else {
                        report.push(format!("{}: not found in the current AX_TREE", field.id));
                        continue;
                    };
                    let (lx, ly) = geom.norm_to_logical(el.cx as f64, el.cy as f64);
                    let _pass = prepare_pointer_pass_through(lx, ly);
                    match el.role.as_str() {
                        "AXCheckBox" | "AXRadioButton" | "AXSwitch" | "AXToggle" => {
                            let want = matches!(
                                field.value.trim().to_lowercase().as_str(),
                                "true" | "1" | "yes" | "on" | "checked" | "是" | "勾选" | "选中" | "开" | "开启"
                            );
                            let now = el.checked.unwrap_or(el.value == "1");
                            if want != now {
                                ctl.click(lx, ly, speed)?;
                            }
                            report.push(format!("{}: {}", field.id, if want { "on" } else { "off" }));
                        }
                        "AXPopUpButton" | "AXMenuButton" => {
                            ctl.click(lx, ly, speed)?;
                            report.push(format!(
                                "{}: menu opened; pick \"{}\" from the visible menu next (remaining fields not processed)",
                                field.id, field.value
                            ));
                            break;
                        }
                        _ => {
                            ctl.click(lx, ly, speed)?;
                            let front_pid = bridge::frontmost_app_info().map(|(pid, _)| pid);
                            ctl.fill_text_live(&field.value, true, false, front_pid)?;
                            report.push(format!("{}: filled", field.id));
                        }
                    }
                }
                Ok(format!("Form: {}", report.join("; ")))
            }
            other => Ok(format!(
                "Skipped unsupported live action: {}",
                other.short_description()
            )),
        }
    })
    .await
    .context("join live action worker")??;
    if !before_open_sig.is_empty() {
        let _ = frames.wait_for_settle(&before_open_sig, 40, 70, 320).await;
    }
    Ok(res)
}

/// Overlay-only tools (Guide mode & Live callout annotations) never touch the OS input stream.
fn draw_overlay_action(
    action: &AgentAction,
    geom: doudive_vision::DisplayGeometry,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<String> {
    let out = match action {
        AgentAction::AnnotateCallout {
            x,
            y,
            target,
            tip,
            style,
            spotlight,
            step_number,
            ..
        } => {
            let (rect, (nx, ny)) = callout_logical_rect(geom, *x, *y, target, ax_snap);
            bridge::overlay_add_callout(
                rect,
                callout_style_code(style),
                step_number.unwrap_or(0),
                *spotlight,
                tip,
            );
            return Some(format!("Callout displayed at ({nx:.0},{ny:.0}): {tip}"));
        }
        AgentAction::AnnotateCircle {
            x,
            y,
            radius,
            label,
        } => {
            let (lx, ly) = geom.norm_to_logical(*x, *y);
            bridge::overlay_add_circle(lx, ly, *radius, label);
            "Circle annotation displayed"
        }
        AgentAction::AnnotateBox {
            x1,
            y1,
            x2,
            y2,
            label,
        } => {
            let (a, b) = geom.norm_to_logical(*x1, *y1);
            let (c, d) = geom.norm_to_logical(*x2, *y2);
            bridge::overlay_add_box(a, b, c, d, label, false);
            "Box annotation displayed"
        }
        AgentAction::AnnotateArrow {
            from_x,
            from_y,
            to_x,
            to_y,
            label,
        } => {
            let (a, b) = geom.norm_to_logical(*from_x, *from_y);
            let (c, d) = geom.norm_to_logical(*to_x, *to_y);
            bridge::overlay_add_arrow(a, b, c, d, label);
            "Arrow annotation displayed"
        }
        AgentAction::AnnotateSpotlight {
            x1,
            y1,
            x2,
            y2,
            label,
        } => {
            let (a, b) = geom.norm_to_logical(*x1, *y1);
            let (c, d) = geom.norm_to_logical(*x2, *y2);
            bridge::overlay_add_spotlight(a, b, c, d, label);
            "Spotlight annotation displayed"
        }
        AgentAction::AnnotateNote { x, y, text } => {
            let (lx, ly) = geom.norm_to_logical(*x, *y);
            bridge::overlay_add_note(lx, ly, text);
            "Floating note displayed"
        }
        AgentAction::SetOverlayTheme {
            bg_hex,
            text_hex,
            accent_hex,
        } => {
            bridge::overlay_set_theme(bg_hex, text_hex, accent_hex.as_deref().unwrap_or("auto"));
            "Overlay theme updated"
        }
        AgentAction::ClearAnnotations => {
            bridge::overlay_clear();
            "Annotations cleared"
        }
        _ => return None,
    };
    Some(out.to_owned())
}

/// Dry-Run: show where the action would land without injecting any OS event.
fn preview_action(action: &AgentAction, geom: doudive_vision::DisplayGeometry) {
    match action {
        AgentAction::Click { x, y, target }
        | AgentAction::Fill { x, y, target, .. }
        | AgentAction::Select { x, y, target, .. }
        | AgentAction::DoubleClick { x, y, target }
        | AgentAction::RightClick { x, y, target }
        | AgentAction::LongPress { x, y, target, .. }
        | AgentAction::ModifierClick { x, y, target, .. }
        | AgentAction::Hover { x, y, target } => {
            let (lx, ly) = geom.norm_to_logical(*x, *y);
            bridge::overlay_move_cursor(lx, ly, true);
            bridge::overlay_add_box(
                lx - 26.0,
                ly - 18.0,
                lx + 26.0,
                ly + 18.0,
                &format!("[Dry-Run] {target}"),
                true,
            );
            bridge::overlay_click_ripple(lx, ly);
        }
        AgentAction::Drag {
            start_x,
            start_y,
            end_x,
            end_y,
            target,
        } => {
            let (a, b) = geom.norm_to_logical(*start_x, *start_y);
            let (c, d) = geom.norm_to_logical(*end_x, *end_y);
            bridge::overlay_add_arrow(a, b, c, d, &format!("[Dry-Run] 拖拽 {target}"));
        }
        other => bridge::overlay_add_note(
            geom.logical_width * 0.5 - 120.0,
            96.0,
            &format!("[Dry-Run] {}", other.short_description()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::check_live_action_safety;
    use doudive_ark::types::FieldEdit;
    use doudive_ark::AgentAction;

    #[test]
    fn live_safety_gate_blocks_destructive_commands_and_vault_placeholders() {
        for blocked in [
            AgentAction::TypeText {
                content: "rm -rf /".into(),
                submit: false,
            },
            AgentAction::Fill {
                x: 100.0,
                y: 100.0,
                target: "终端".into(),
                content: "dd if=/dev/zero of=/dev/disk0".into(),
                replace: true,
            },
            AgentAction::TypeText {
                content: "secret={{vault:prod_token}}".into(),
                submit: false,
            },
            AgentAction::Fill {
                x: 100.0,
                y: 100.0,
                target: "密钥".into(),
                content: "{{VAULT:api}}".into(),
                replace: true,
            },
            AgentAction::Form {
                fields: vec![FieldEdit {
                    id: "e1".into(),
                    value: "mkfs.ext4 /dev/sda".into(),
                }],
            },
            AgentAction::Form {
                fields: vec![FieldEdit {
                    id: "e2".into(),
                    value: "{{vault:pw}}".into(),
                }],
            },
        ] {
            assert!(
                check_live_action_safety(&blocked).is_err(),
                "must block {blocked:?}"
            );
        }

        for allowed in [
            AgentAction::LongPress {
                x: 200.0,
                y: 300.0,
                duration_ms: 700,
                right_button: false,
                target: "图标".into(),
            },
            AgentAction::ModifierClick {
                x: 200.0,
                y: 300.0,
                modifiers: vec!["cmd".into()],
                target: "链接".into(),
            },
            AgentAction::KeyHold {
                keys: "w".into(),
                hold_ms: 800,
                description: "前进".into(),
            },
            AgentAction::TypeText {
                content: "普通搜索文本".into(),
                submit: true,
            },
        ] {
            assert!(
                check_live_action_safety(&allowed).is_ok(),
                "must allow {allowed:?}"
            );
        }
    }
}
