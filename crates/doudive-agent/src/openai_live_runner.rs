//! Native OpenAI Realtime full-duplex desktop runner, Dual-Brain Streaming Ears,
//! and the Thin Skydive Direct Streaming Executor for flagship OpenAI models
//! (`gpt-6.1-terra`, `gpt-6.2-sol`, `gpt-6.3-astra`, `gpt-5.4`).
//!
//! Architecture principles (zero case-specific overfitting, universal across all macOS tasks):
//! 1. **Forced Tool Execution (`tool_choice: "required"` in Live mode)**:
//!    Every valid turn MUST invoke either a concrete OS tool (`gui_*`) or `done(summary)`.
//!    Eliminates passive text narration ("我继续控制……" with 0 actions) across ALL tasks.
//! 2. **No Premature `final=true` Task Termination**:
//!    Strips the legacy 1-step `final` shortcut so continuous/multi-step goals run fluidly
//!    until the model explicitly calls `done(summary)` or the user interrupts via voice/text/Esc.
//! 3. **True Streaming + High-FPS Motion Settle + AX Center Snapping + `PillPassThrough`**:
//!    - Holds `InteractionRate` (15–30fps) during active execution.
//!    - Dispatches each `ToolCallReady` immediately as it streams in (zero `pause_batch` stall).
//!    - Snaps coordinates to verified AX element centers and avoids/passes through Doudive's pill.
//!    - Waits for actual screen pixel settle (`wait_for_settle`) instead of blind sleeps.
//! 4. **Pre-Capture on `SpeechStarted` & Warm Session Reuse**:
//!    - Pre-encodes and pre-uploads the desktop snapshot off the `select!` loop while speaking.
//!    - Reuses a warm Realtime WebSocket across consecutive typed commands (idle auto-close 90s).

use crate::live_runner::dispatch_live_action_raw;
use crate::orchestrator::{DoudiveRuntime, Execution};
use anyhow::Result;
use doudive_ark::responses::InferenceOptions;
use doudive_ark::{
    build_system_prompt, openai_realtime, skydive_tools_schema, AdaptiveJpegProfile, AgentAction,
    LiveToolCall, MultimodalPart, OpenAiRealtimeConfig, OpenAiRealtimeEvent, OpenAiRealtimeSession,
    OpenAiRealtimeTransport, ResponsesTurnRequest, StreamEvent,
};
use doudive_bridge::{self as bridge, PillStatusCode};
use doudive_config::{
    resolve_openai_api_key, ActionSpeed, ModelSpeed, OperatingMode, SecretKey, Settings,
    DEFAULT_OPENAI_TRANSCRIBE_MODEL,
};
use doudive_macos_sys::{AxEngine, AxSnapshot};
use doudive_vision::{
    encode_frame_crop_jpeg, is_significant_change, luma_change_metrics, FrameHub,
};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Lightweight Realtime model used as streaming VAD + transcription ears
/// when driving a flagship OpenAI Responses model (`gpt-6.1-terra`, `gpt-6.2-sol`, etc.).
const STREAMING_EARS_MODEL: &str = "gpt-realtime-2.1-mini";

/// Internal AX deadline (ms) aligned cleanly with `AxEngine::capture_frontmost_bounded`
/// so heavy Electron/Chromium pages wake once per PID without leaving orphan threads.
const LIVE_AX_BUDGET_MS: u64 = 85;
const MAX_AX_CONTEXT_CHARS: usize = 2400;

/// Reuse warm typed Realtime sessions for up to 90s of inactivity to skip the 2–3s handshake.
const WARM_SESSION_TTL: Duration = Duration::from_secs(90);

/// Maximum continuous steps in one flagship streaming run before pausing safely.
const FLAGSHIP_MIN_STEP_BUDGET: usize = 120;

/// Sliding KV chain rebase interval so multi-step vision sessions never accumulate stale frames.
const FLAGSHIP_KV_REBASE_STEPS: usize = 10;

/// Builds the concise, action-first Realtime desktop control system prompt.
pub(crate) fn build_openai_realtime_prompt(
    mode: OperatingMode,
    custom_instructions: &str,
) -> String {
    let base = build_system_prompt(mode, custom_instructions);
    format!(
        "{base}\n\n[OpenAI 全双工实时桌面规则]\n\
         - 每次推理前你都会收到当前唯一最新桌面截图及 `[AX_TREE]`（含前台应用、网页标题/URL 与 0–1000 归一化控件坐标）。\n\
         - 【严禁空口描述】绝不要只输出文字假装已经操作！每一轮都必须调用具体工具：需要操作桌面就直接调 `gui_*`；仅当回答用户问题、任务已全部完成、用户要求停下或无关闲聊时，才调用 `done(summary=\"...\")`。\n\
         - 【持续自主完成】除非目标已经完整达成或用户打断，不要做完一两步就调用 `done` 停下等待催促；持续观察最新画面并连续推进直到任务真正结束。\n\
         - 点击和输入优先引用 `[AX_TREE]` 控件 id（如 `target=\"e12 提交\"`）以触发精确中心吸附；看不清细节立刻调 `gui_zoom(x1,y1,x2,y2)` 看原图局部放大。\n\
         - `done(summary)` 回复极简直接（1~2 句中文结论）；纯操作完成时 `summary` 留空或一句话确认。"
    )
}

/// Builds the concise universal prompt for the Thin Skydive Direct Streaming Executor.
fn build_flagship_custom_instructions(user_custom: &str) -> String {
    let core = "\
【持续自主执行原则】\n\
1. 每一轮必须调用工具：需要操作就直接调用 `gui_*`（同屏确定的连续动作可一次批量发出）；只有在用户目标已彻底达成、纯回答用户问题、用户要求停止，或明显无关闲聊时，才调用 `done(summary)`。\n\
2. 切勿在中间步骤停下或只做一两步就调用 `done` 等待用户催促——只要目标尚未完全达成，就持续依据最新画面与 `[AX_TREE]` 自主推进与纠错，直到任务真正完成或用户打断。\n\
3. 点击/输入控件时在 `target` 中带上 `[AX_TREE]` 的 `e编号`（如 `e14 搜索`），执行器会自动精确吸附控件中心；小字看不清可调用 `gui_zoom`。\n\
4. `done(summary)` 保持简洁（1~2 句中文结论，除非用户要求详述）；纯操作任务完成后 `summary` 留空或简短确认。";
    if user_custom.trim().is_empty() {
        core.to_owned()
    } else {
        format!("{core}\n用户偏好：{}", user_custom.trim())
    }
}

/// Computes 16-bar pill waveform amplitudes directly from raw 16 kHz mono f32 mic samples.
fn waveform_from_samples(samples: &[f32]) -> [f32; 16] {
    let mut bars = [0.0f32; 16];
    if samples.is_empty() {
        return bars;
    }
    let chunk = (samples.len() / 16).max(1);
    for (idx, bar) in bars.iter_mut().enumerate() {
        let start = (idx * chunk).min(samples.len());
        let end = ((idx + 1) * chunk).min(samples.len());
        if start < end {
            let sum_sq: f32 = samples[start..end].iter().map(|s| s * s).sum();
            let rms = (sum_sq / (end - start) as f32).sqrt();
            *bar = (rms * 7.5).clamp(0.0, 1.0);
        }
    }
    bars
}

#[derive(Clone)]
struct LiveSnapshot {
    seq: u64,
    luma_sig: Vec<u8>,
    jpeg: Arc<Vec<u8>>,
    ax_text: Option<String>,
    ax_snap: Option<Arc<AxSnapshot>>,
}

/// Captures ONE fresh RTT-adaptive desktop JPEG and bounded macOS foreground/AX tree in parallel.
/// Uses the persistent `live_ax` engine so Chromium/Electron `AXManualAccessibility` wakes once per PID
/// and internal deadlines prevent orphan threads.
async fn capture_live_desktop_snapshot(
    frames: &FrameHub,
    live_ax: &Arc<AxEngine>,
    rtt_ms: u64,
    enable_ax: bool,
) -> Option<LiveSnapshot> {
    let frame = match frames.latest() {
        Some(f) => f,
        None => tokio::time::timeout(Duration::from_millis(800), frames.newer_than(0))
            .await
            .ok()
            .flatten()?,
    };
    let seq = frame.seq;
    let luma_sig = frame.luma_sig.clone();
    let profile = AdaptiveJpegProfile::for_rtt_ms(rtt_ms);
    let geom = frame.geometry;
    let frame_for_jpeg = frame.clone();
    let ax_engine = live_ax.clone();

    let jpeg_fut = tokio::task::spawn_blocking(move || {
        frame_for_jpeg.jpeg(profile.max_width, profile.quality)
    });

    let ax_fut =
        tokio::task::spawn_blocking(move || -> (Option<String>, Option<Arc<AxSnapshot>>) {
            let own_pid = std::process::id() as i32;
            let front = bridge::frontmost_app_info();
            let fallback_label = front
                .as_ref()
                .filter(|(pid, _)| *pid != own_pid)
                .map(|(_, app)| format!("[当前前台应用: {app}]"));

            if !enable_ax {
                return (fallback_label, None);
            }
            let Some((pid, app)) = front.filter(|(pid, _)| *pid != own_pid) else {
                return (fallback_label, None);
            };
            let snap = ax_engine.capture_frontmost_bounded(
                Some(pid),
                Some(&app),
                geom,
                64,
                LIVE_AX_BUDGET_MS,
            );
            let mut text = snap.to_prompt_text(48);
            if text.chars().count() > MAX_AX_CONTEXT_CHARS {
                text = text.chars().take(MAX_AX_CONTEXT_CHARS).collect();
            }
            let ax_text = if text.trim().is_empty() {
                fallback_label
            } else {
                Some(text)
            };
            (ax_text, Some(Arc::new(snap)))
        });

    let (jpeg_res, ax_res) = tokio::join!(jpeg_fut, ax_fut);
    let jpeg = jpeg_res.ok()?.ok()?;
    let (ax_text, ax_snap) = ax_res.unwrap_or((None, None));
    Some(LiveSnapshot {
        seq,
        luma_sig,
        jpeg,
        ax_text,
        ax_snap,
    })
}

/// Reusable warm OpenAI Realtime session for typed commands when microphone is off.
pub(crate) struct WarmOpenAiRealtime {
    pub(crate) model: String,
    pub(crate) base_url: String,
    pub(crate) mode: OperatingMode,
    pub(crate) session: OpenAiRealtimeSession,
    pub(crate) last_used: Instant,
}

enum LiveUserCmd {
    Audio(Vec<f32>),
    Text(String),
    Shutdown,
}

struct ToolCompletion {
    generation: u64,
    call_id: String,
    is_done: bool,
    done_summary: String,
    output: String,
    post_snapshot: Option<LiveSnapshot>,
}

struct RunningTool {
    call_id: String,
    abort: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<()>,
}

struct ToolExecEnv {
    frames: FrameHub,
    live_ax: Arc<AxEngine>,
    speed: ActionSpeed,
    enable_ax: bool,
    rtt_ms: u64,
    ax_snap: Option<Arc<AxSnapshot>>,
}

/// Active OpenAI voice pipeline: either all-in-one full-duplex (`gpt-realtime-2.1*`)
/// or Dual-Brain Streaming Ears feeding the Thin Skydive Flagship Executor (`gpt-6.1-terra`, etc.).
pub(crate) enum OpenAiVoiceSession {
    FullDuplex(OpenAiLiveHandle),
    StreamingEars(OpenAiEarsHandle),
}

impl OpenAiVoiceSession {
    pub(crate) fn push_audio(&self, samples: Vec<f32>) {
        match self {
            Self::FullDuplex(h) => h.push_audio(samples),
            Self::StreamingEars(h) => h.push_audio(samples),
        }
    }

    pub(crate) fn inject_text(&self, text: String) -> bool {
        match self {
            Self::FullDuplex(h) => h.inject_text(text),
            Self::StreamingEars(_) => false,
        }
    }

    pub(crate) fn status_label(&self) -> &'static str {
        match self {
            Self::FullDuplex(_) => "OpenAI 全双工 · 聆听中",
            Self::StreamingEars(_) => "OpenAI 双脑实时 · 聆听中",
        }
    }
}

/// Handle to a persistent OpenAI Realtime voice + desktop-video full-duplex session.
pub(crate) struct OpenAiLiveHandle {
    cmd_tx: mpsc::UnboundedSender<LiveUserCmd>,
    alive: Arc<AtomicBool>,
    shared_abort: Arc<parking_lot::Mutex<Arc<AtomicBool>>>,
}

impl OpenAiLiveHandle {
    pub(crate) fn start(rt: Arc<DoudiveRuntime>, api_key: SecretKey, settings: Settings) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let shared_abort = Arc::new(parking_lot::Mutex::new(Arc::new(AtomicBool::new(false))));

        let alive_task = alive.clone();
        let abort_slot = shared_abort.clone();
        let handle = rt.rt_handle.clone();
        handle.spawn(async move {
            run_persistent_voice_session(rt, api_key, settings, cmd_rx, alive_task, abort_slot)
                .await;
        });

        Self {
            cmd_tx,
            alive,
            shared_abort,
        }
    }

    pub(crate) fn push_audio(&self, samples: Vec<f32>) {
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        bridge::set_waveform(&waveform_from_samples(&samples));
        let _ = self.cmd_tx.send(LiveUserCmd::Audio(samples));
    }

    /// Injects any typed user instruction directly into the live full-duplex WebSocket,
    /// immediately aborting any in-flight mouse/keyboard action (zero keyword filtering).
    pub(crate) fn inject_text(&self, text: String) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        self.shared_abort.lock().store(true, Ordering::Release);
        self.cmd_tx.send(LiveUserCmd::Text(text)).is_ok()
    }
}

impl Drop for OpenAiLiveHandle {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.shared_abort.lock().store(true, Ordering::Release);
        let _ = self.cmd_tx.send(LiveUserCmd::Shutdown);
    }
}

/// Dual-Brain Streaming Ears: low-latency OpenAI Realtime transcription WebSocket that
/// streams mic audio continuously, interrupts in-flight flagship tasks on `SpeechStarted`,
/// and feeds finalized transcripts straight into the Thin Skydive Flagship Executor.
pub(crate) struct OpenAiEarsHandle {
    cmd_tx: mpsc::UnboundedSender<LiveUserCmd>,
    alive: Arc<AtomicBool>,
}

impl OpenAiEarsHandle {
    pub(crate) fn start(rt: Arc<DoudiveRuntime>, api_key: SecretKey, settings: Settings) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_task = alive.clone();
        let handle = rt.rt_handle.clone();
        handle.spawn(async move {
            run_streaming_ears_session(rt, api_key, settings, cmd_rx, alive_task).await;
        });
        Self { cmd_tx, alive }
    }

    pub(crate) fn push_audio(&self, samples: Vec<f32>) {
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        bridge::set_waveform(&waveform_from_samples(&samples));
        let _ = self.cmd_tx.send(LiveUserCmd::Audio(samples));
    }
}

impl Drop for OpenAiEarsHandle {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let _ = self.cmd_tx.send(LiveUserCmd::Shutdown);
    }
}

fn spawn_tool_execution(
    generation: u64,
    call: LiveToolCall,
    env: ToolExecEnv,
    done_tx: mpsc::UnboundedSender<ToolCompletion>,
    abort: Arc<AtomicBool>,
) -> RunningTool {
    let ToolExecEnv {
        frames,
        live_ax,
        speed,
        enable_ax,
        rtt_ms,
        ax_snap,
    } = env;
    let abort_exec = abort.clone();
    let call_id = call.id.clone();

    let handle = tokio::spawn(async move {
        if let AgentAction::Done { summary } = &call.action {
            let _ = done_tx.send(ToolCompletion {
                generation,
                call_id: call.id,
                is_done: true,
                done_summary: summary.trim().to_owned(),
                output: "Task completed.".into(),
                post_snapshot: None,
            });
            return;
        }

        // Dismiss any lingering answer popup before moving mouse / clicking desktop controls.
        bridge::show_answer("");

        // On-demand native ROI zoom: crops the requested [0..1000] rectangle cleanly.
        if let AgentAction::ZoomRegion {
            x1,
            y1,
            x2,
            y2,
            reason,
        } = &call.action
        {
            bridge::set_status(PillStatusCode::Thinking, "局部放大核对");
            bridge::append_log(&format!(
                "🔍 [OpenAI 实时] 局部放大 ({x1:.0},{y1:.0})-({x2:.0},{y2:.0})"
            ));
            let (x1, y1, x2, y2) = (*x1, *y1, *x2, *y2);
            let reason = reason.clone();
            let crop_snap = if let Some(frame) = frames.latest() {
                let seq = frame.seq;
                let sig = frame.luma_sig.clone();
                tokio::task::spawn_blocking(move || {
                    encode_frame_crop_jpeg(&frame, x1, y1, x2, y2, 82)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .map(|bytes| LiveSnapshot {
                    seq,
                    luma_sig: sig,
                    jpeg: Arc::new(bytes),
                    ax_text: Some(format!(
                        "[局部放大 ROI=({x1:.0},{y1:.0})-({x2:.0},{y2:.0}) {reason}] 请据此看清文字或小按钮后直接执行。"
                    )),
                    ax_snap: ax_snap.clone(),
                })
            } else {
                None
            };
            let output = if crop_snap.is_some() {
                "Zoomed crop attached."
            } else {
                "ERROR: No frame available to zoom."
            };
            let _ = done_tx.send(ToolCompletion {
                generation,
                call_id: call.id,
                is_done: false,
                done_summary: String::new(),
                output: output.into(),
                post_snapshot: crop_snap,
            });
            return;
        }

        let desc = call.action.short_description();
        bridge::set_status(PillStatusCode::Executing, &desc);
        bridge::append_log(&format!("⚡ [OpenAI 实时] {desc}"));

        let before_sig = frames
            .latest()
            .map(|f| f.luma_sig.clone())
            .unwrap_or_default();

        let res =
            dispatch_live_action_raw(&frames, abort_exec.clone(), &call.action, speed, ax_snap)
                .await;
        if abort_exec.load(Ordering::Acquire) {
            return;
        }

        // Adaptive motion settle (min 25ms, quiet 45ms, cap 220ms) instead of blind waiting.
        if !before_sig.is_empty() && !matches!(call.action, AgentAction::Wait { .. }) {
            let _ = frames.wait_for_settle(&before_sig, 25, 45, 220).await;
        }
        if abort_exec.load(Ordering::Acquire) {
            return;
        }
        let post_snapshot =
            capture_live_desktop_snapshot(&frames, &live_ax, rtt_ms, enable_ax).await;
        let output = match res {
            Ok(msg) => msg,
            Err(err) => {
                bridge::append_log(&format!("⚠️ [OpenAI 实时] 动作失败: {err}"));
                format!(
                    "ERROR: {err}. Inspect the updated desktop frame and AX_TREE to self-correct."
                )
            }
        };

        let _ = done_tx.send(ToolCompletion {
            generation,
            call_id: call.id,
            is_done: false,
            done_summary: String::new(),
            output,
            post_snapshot,
        });
    });

    RunningTool {
        call_id,
        abort,
        handle,
    }
}

fn cancel_all_tools(
    running: &mut Option<RunningTool>,
    pending: &mut VecDeque<LiveToolCall>,
    transport: &OpenAiRealtimeTransport,
    reason: &str,
) {
    if let Some(active) = running.take() {
        active.abort.store(true, Ordering::Release);
        active.handle.abort();
        let _ = transport.send_tool_output(active.call_id, reason, false);
    }
    while let Some(queued) = pending.pop_front() {
        let _ = transport.send_tool_output(queued.id, reason, false);
    }
}

async fn run_persistent_voice_session(
    rt: Arc<DoudiveRuntime>,
    api_key: SecretKey,
    settings: Settings,
    mut cmd_rx: mpsc::UnboundedReceiver<LiveUserCmd>,
    alive: Arc<AtomicBool>,
    shared_abort: Arc<parking_lot::Mutex<Arc<AtomicBool>>>,
) {
    // Hold 15-30fps capture rate for the lifetime of the active full-duplex session.
    let _interaction = bridge::InteractionRate::request();

    bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 全双工");
    bridge::append_log(&format!(
        "🌐 正在连接 OpenAI 全双工实时会话 · {} ({})",
        settings.openai_model, settings.openai_base_url
    ));

    let cfg = OpenAiRealtimeConfig {
        base_url: settings.openai_base_url.clone(),
        model: settings.openai_model.clone(),
        instructions: build_openai_realtime_prompt(
            settings.operating_mode,
            &settings.custom_instructions,
        ),
        tools: skydive_tools_schema(settings.operating_mode),
        enable_audio_input: true,
        auto_create_response: false,
        require_tool_call: settings.operating_mode == OperatingMode::Live,
        transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
    };

    let mut session = match openai_realtime::connect(&api_key, cfg).await {
        Ok(s) => s,
        Err(err) => {
            if alive.load(Ordering::Acquire) {
                let msg = format!("OpenAI 实时连接失败: {err}");
                bridge::append_log(&format!("❌ {msg}"));
                rt.on_openai_live_closed(Some(&msg));
            }
            return;
        }
    };

    if !alive.load(Ordering::Acquire) {
        session.transport.close();
        return;
    }

    let transport = session.transport.clone();
    bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
    bridge::append_log(&format!(
        "🎙️ OpenAI 全双工语音+实时桌面流已就绪 · {} (wire RTT ~{}ms, 15-30fps, tool_choice=required)",
        settings.openai_model,
        transport.rtt_ms()
    ));

    while let Ok(cmd) = cmd_rx.try_recv() {
        if matches!(cmd, LiveUserCmd::Shutdown) {
            transport.close();
            return;
        }
    }

    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolCompletion>();
    let latest_snap: Arc<parking_lot::Mutex<Option<LiveSnapshot>>> =
        Arc::new(parking_lot::Mutex::new(None));
    let mut pre_upload_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut pending_calls: VecDeque<LiveToolCall> = VecDeque::new();
    let mut running_tool: Option<RunningTool> = None;
    let mut action_gen: u64 = 1;
    let mut pending_text = String::new();
    let mut disconnect_reason: Option<String> = None;

    while alive.load(Ordering::Acquire) {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(LiveUserCmd::Audio(samples)) => {
                        let _ = transport.send_audio_f32_16k(&samples);
                    }
                    Some(LiveUserCmd::Text(text)) => {
                        action_gen = action_gen.wrapping_add(1);
                        if let Some(t) = pre_upload_task.take() {
                            t.abort();
                        }
                        cancel_all_tools(
                            &mut running_tool,
                            &mut pending_calls,
                            &transport,
                            "Interrupted by user message. Obey the latest user intent.",
                        );
                        transport.cancel_response();
                        bridge::show_answer("");
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Thinking, "理解并观察桌面");
                        bridge::append_log(&format!("💬 [OpenAI 实时] {text}"));

                        // Capture off the select! loop so audio and inbound events never stall.
                        let frames = rt.frames.clone();
                        let live_ax = rt.live_ax.clone();
                        let tx = transport.clone();
                        let snap_slot = latest_snap.clone();
                        let enable_ax = settings.enable_ax_tree;
                        pre_upload_task = Some(tokio::spawn(async move {
                            if let Some(snap) = capture_live_desktop_snapshot(
                                &frames,
                                &live_ax,
                                tx.rtt_ms(),
                                enable_ax,
                            )
                            .await
                            {
                                let jpeg = snap.jpeg.clone();
                                let ctx = snap.ax_text.clone();
                                *snap_slot.lock() = Some(snap);
                                let _ = tx.send_desktop_snapshot(jpeg, ctx, false);
                            }
                            let _ = tx.send_user_text(&text, true);
                        }));
                    }
                    Some(LiveUserCmd::Shutdown) | None => break,
                }
            }
            done = tool_done_rx.recv() => {
                let Some(done) = done else {
                    break;
                };
                if done.generation != action_gen {
                    continue;
                }
                running_tool = None;
                if done.is_done {
                    let reply = if done.done_summary.is_empty() {
                        pending_text.trim().to_owned()
                    } else {
                        done.done_summary
                    };
                    if !reply.is_empty() {
                        bridge::show_answer(&reply);
                    }
                    pending_text.clear();
                    let _ = transport.send_tool_output(done.call_id, done.output, false);
                    while let Some(extra) = pending_calls.pop_front() {
                        let _ = transport.send_tool_output(extra.id, "Skipped after completion.", false);
                    }
                    bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
                } else {
                    if let Some(snap) = done.post_snapshot {
                        let jpeg = snap.jpeg.clone();
                        let ctx = snap.ax_text.clone();
                        *latest_snap.lock() = Some(snap);
                        let _ = transport.send_desktop_snapshot(jpeg, ctx, false);
                    }
                    if let Some(next_call) = pending_calls.pop_front() {
                        let _ = transport.send_tool_output(done.call_id, done.output, false);
                        let abort = Arc::new(AtomicBool::new(false));
                        *shared_abort.lock() = abort.clone();
                        let ax_snap = latest_snap.lock().as_ref().and_then(|s| s.ax_snap.clone());
                        running_tool = Some(spawn_tool_execution(
                            action_gen,
                            next_call,
                            ToolExecEnv {
                                frames: rt.frames.clone(),
                                live_ax: rt.live_ax.clone(),
                                speed: settings.action_speed,
                                enable_ax: settings.enable_ax_tree,
                                rtt_ms: transport.rtt_ms(),
                                ax_snap,
                            },
                            tool_done_tx.clone(),
                            abort,
                        ));
                    } else {
                        let _ = transport.send_tool_output(done.call_id, done.output, true);
                        bridge::set_status(PillStatusCode::Thinking, "核对桌面并继续");
                    }
                }
            }
            ev = session.events.recv() => {
                let Some(ev) = ev else {
                    disconnect_reason = Some("OpenAI 实时连接已断开".into());
                    break;
                };
                match ev {
                    OpenAiRealtimeEvent::SessionReady => {}
                    OpenAiRealtimeEvent::SpeechStarted => {
                        action_gen = action_gen.wrapping_add(1);
                        if let Some(t) = pre_upload_task.take() {
                            t.abort();
                        }
                        cancel_all_tools(
                            &mut running_tool,
                            &mut pending_calls,
                            &transport,
                            "Interrupted by user speech. Obey the user's new spoken instruction.",
                        );
                        transport.cancel_response();
                        bridge::show_answer("");
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Listening, "正在聆听");

                        // Pre-capture & pre-upload current screen + AX while user is still speaking
                        // so `SpeechStopped` can fire `response.create` with ~0ms critical-path delay!
                        let frames = rt.frames.clone();
                        let live_ax = rt.live_ax.clone();
                        let tx = transport.clone();
                        let snap_slot = latest_snap.clone();
                        let enable_ax = settings.enable_ax_tree;
                        pre_upload_task = Some(tokio::spawn(async move {
                            if let Some(snap) = capture_live_desktop_snapshot(
                                &frames,
                                &live_ax,
                                tx.rtt_ms(),
                                enable_ax,
                            )
                            .await
                            {
                                let jpeg = snap.jpeg.clone();
                                let ctx = snap.ax_text.clone();
                                *snap_slot.lock() = Some(snap);
                                let _ = tx.send_desktop_snapshot(jpeg, ctx, false);
                            }
                        }));
                    }
                    OpenAiRealtimeEvent::SpeechStopped => {
                        bridge::set_status(PillStatusCode::Thinking, "理解并执行中");
                        // Fast path: if pre-upload finished AND screen has not significantly
                        // changed since `SpeechStarted`, trigger `response.create` immediately (0ms)!
                        let pre_fresh = {
                            let guard = latest_snap.lock();
                            match (guard.as_ref(), rt.frames.latest()) {
                                (Some(pre), Some(now)) => {
                                    if pre.seq == now.seq {
                                        true
                                    } else {
                                        let (g, t) = luma_change_metrics(&pre.luma_sig, &now.luma_sig);
                                        !is_significant_change(g, t)
                                    }
                                }
                                _ => false,
                            }
                        };
                        if pre_fresh && pre_upload_task.as_ref().is_none_or(|t| t.is_finished()) {
                            let _ = transport.trigger_response();
                        } else {
                            let prior = pre_upload_task.take();
                            let frames = rt.frames.clone();
                            let live_ax = rt.live_ax.clone();
                            let tx = transport.clone();
                            let snap_slot = latest_snap.clone();
                            let enable_ax = settings.enable_ax_tree;
                            pre_upload_task = Some(tokio::spawn(async move {
                                if let Some(h) = prior {
                                    let _ = h.await;
                                }
                                let changed = {
                                    let guard = snap_slot.lock();
                                    match (guard.as_ref(), frames.latest()) {
                                        (Some(pre), Some(now)) => {
                                            if pre.seq == now.seq {
                                                false
                                            } else {
                                                let (g, t) =
                                                    luma_change_metrics(&pre.luma_sig, &now.luma_sig);
                                                is_significant_change(g, t)
                                            }
                                        }
                                        _ => true,
                                    }
                                };
                                if changed {
                                    if let Some(snap) = capture_live_desktop_snapshot(
                                        &frames,
                                        &live_ax,
                                        tx.rtt_ms(),
                                        enable_ax,
                                    )
                                    .await
                                    {
                                        let jpeg = snap.jpeg.clone();
                                        let ctx = snap.ax_text.clone();
                                        *snap_slot.lock() = Some(snap);
                                        let _ = tx.send_desktop_snapshot(jpeg, ctx, true);
                                        return;
                                    }
                                }
                                let _ = tx.trigger_response();
                            }));
                        }
                    }
                    OpenAiRealtimeEvent::InputTranscript { text, is_final } => {
                        if is_final {
                            bridge::append_log(&format!("🗣️ [语音] {text}"));
                        }
                    }
                    OpenAiRealtimeEvent::TextDelta(delta) => {
                        pending_text.push_str(&delta);
                    }
                    OpenAiRealtimeEvent::ToolCallReady(call) => {
                        if running_tool.is_none() {
                            let abort = Arc::new(AtomicBool::new(false));
                            *shared_abort.lock() = abort.clone();
                            let ax_snap =
                                latest_snap.lock().as_ref().and_then(|s| s.ax_snap.clone());
                            running_tool = Some(spawn_tool_execution(
                                action_gen,
                                call,
                                ToolExecEnv {
                                    frames: rt.frames.clone(),
                                    live_ax: rt.live_ax.clone(),
                                    speed: settings.action_speed,
                                    enable_ax: settings.enable_ax_tree,
                                    rtt_ms: transport.rtt_ms(),
                                    ax_snap,
                                },
                                tool_done_tx.clone(),
                                abort,
                            ));
                        } else {
                            pending_calls.push_back(call);
                        }
                    }
                    OpenAiRealtimeEvent::ResponseDone { status } => {
                        if running_tool.is_none() && pending_calls.is_empty() {
                            let trimmed = pending_text.trim();
                            if !trimmed.is_empty() && status == "completed" {
                                bridge::show_answer(trimmed);
                            }
                            pending_text.clear();
                            bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
                        }
                    }
                    OpenAiRealtimeEvent::Error(err) => {
                        bridge::append_log(&format!("⚠️ [OpenAI 实时] {err}"));
                    }
                    OpenAiRealtimeEvent::Closed(reason) => {
                        disconnect_reason = Some(format!("OpenAI 实时连接已关闭: {reason}"));
                        break;
                    }
                }
            }
        }
    }

    if let Some(t) = pre_upload_task.take() {
        t.abort();
    }
    if let Some(active) = running_tool.take() {
        active.abort.store(true, Ordering::Release);
        active.handle.abort();
    }
    transport.close();

    if alive.load(Ordering::Acquire) {
        if let Some(reason) = disconnect_reason {
            bridge::append_log(&format!("⚠️ {reason}"));
            rt.on_openai_live_closed(Some(&reason));
        } else {
            rt.on_openai_live_closed(None);
        }
    }
}

async fn run_streaming_ears_session(
    rt: Arc<DoudiveRuntime>,
    api_key: SecretKey,
    settings: Settings,
    mut cmd_rx: mpsc::UnboundedReceiver<LiveUserCmd>,
    alive: Arc<AtomicBool>,
) {
    let _interaction = bridge::InteractionRate::request();
    bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 实时语音");
    bridge::append_log(&format!(
        "🎧 启动双脑流式架构：实时语音 ({STREAMING_EARS_MODEL}) -> 极薄旗舰流式引擎 ({})",
        settings.openai_model
    ));

    let cfg = OpenAiRealtimeConfig {
        base_url: settings.openai_base_url.clone(),
        model: STREAMING_EARS_MODEL.to_owned(),
        instructions: "Transcription only. Do not generate responses.".into(),
        tools: vec![],
        enable_audio_input: true,
        auto_create_response: false,
        require_tool_call: false,
        transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
    };

    let mut session = match openai_realtime::connect(&api_key, cfg).await {
        Ok(s) => s,
        Err(err) => {
            if alive.load(Ordering::Acquire) {
                bridge::append_log(&format!(
                    "⚠️ OpenAI 流式语音连接不可用（{err}），自动切回本地分段 + gpt-4o-mini-transcribe"
                ));
                rt.fallback_from_openai_ears();
            }
            return;
        }
    };

    if !alive.load(Ordering::Acquire) {
        session.transport.close();
        return;
    }

    let transport = session.transport.clone();
    bridge::set_status(PillStatusCode::Listening, "OpenAI 双脑实时 · 聆听中");
    bridge::append_log(&format!(
        "🎙️ OpenAI 双脑实时语音已就绪 · {} (wire RTT ~{}ms)",
        settings.openai_model,
        transport.rtt_ms()
    ));

    while let Ok(cmd) = cmd_rx.try_recv() {
        if matches!(cmd, LiveUserCmd::Shutdown) {
            transport.close();
            return;
        }
    }

    let mut interrupted_goal: Option<String> = None;

    while alive.load(Ordering::Acquire) {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(LiveUserCmd::Audio(samples)) => {
                        let _ = transport.send_audio_f32_16k(&samples);
                    }
                    Some(LiveUserCmd::Text(_)) => {}
                    Some(LiveUserCmd::Shutdown) | None => break,
                }
            }
            ev = session.events.recv() => {
                let Some(ev) = ev else {
                    break;
                };
                match ev {
                    OpenAiRealtimeEvent::SpeechStarted => {
                        bridge::show_answer("");
                        if let Some(prev) = rt.interrupt_active_for_speech() {
                            interrupted_goal = Some(prev);
                        }
                        bridge::set_status(PillStatusCode::Listening, "正在聆听");
                    }
                    OpenAiRealtimeEvent::SpeechStopped => {
                        bridge::set_status(PillStatusCode::Thinking, "旗舰引擎理解执行中");
                    }
                    OpenAiRealtimeEvent::InputTranscript { text, is_final: true } => {
                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        bridge::append_log(&format!("🗣️ [OpenAI 双脑语音] {trimmed}"));
                        let goal = match interrupted_goal.take() {
                            Some(prev) => format!("[当前正执行：{prev}] 用户中途打断说：{trimmed}"),
                            None => trimmed.to_owned(),
                        };
                        rt.submit_direct_voice_goal(goal);
                    }
                    OpenAiRealtimeEvent::Error(err) => {
                        bridge::append_log(&format!("⚠️ [OpenAI 语音] {err}"));
                    }
                    OpenAiRealtimeEvent::Closed(reason) => {
                        if alive.load(Ordering::Acquire) {
                            bridge::append_log(&format!(
                                "⚠️ OpenAI 流式语音断开（{reason}），自动切回本地分段转写"
                            ));
                            rt.fallback_from_openai_ears();
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    transport.close();
}

/// Thin Skydive Direct Streaming Executor for flagship OpenAI Responses models
/// (`gpt-6.1-terra`, `gpt-6.2-sol`, `gpt-6.3-astra`, `gpt-5.4`).
///
/// Completely bypasses the 4,300-line legacy turn-based `run_caption_task` gates:
/// - True SSE streaming tool execution (dispatches each tool call the millisecond it completes in SSE)
/// - `tool_choice: "required"` + `strip_final_flag: true` (never narrates passively or stops after step 1)
/// - 15–30fps `InteractionRate` + motion-based pixel settle + bounded AX with center snapping & `PillPassThrough`
/// - Continuous execution until explicit `done(summary)` or user voice/text/Esc interruption.
pub(crate) async fn run_openai_flagship_loop(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
) -> Result<()> {
    let _interaction = bridge::InteractionRate::request();
    let client = exec.ark.read().clone();
    let max_steps = settings.max_steps_per_turn.max(FLAGSHIP_MIN_STEP_BUDGET);
    let custom_instructions = build_flagship_custom_instructions(&settings.custom_instructions);
    let opts = InferenceOptions {
        fast_tier: false,
        disable_thinking: false,
        require_tool_call: settings.operating_mode == OperatingMode::Live,
        strip_final_flag: true,
    };

    bridge::set_status(PillStatusCode::Thinking, "旗舰流式分析中");
    bridge::append_log(&format!(
        "⚡ 启动极薄 Skydive 旗舰流式执行 · {}",
        settings.openai_model
    ));

    let mut prev_response_id: Option<String> = None;
    let mut pending_outputs: Vec<(String, String)> = Vec::new();
    let mut chain_steps: usize = 0;
    let mut action_history: Vec<String> = Vec::new();
    let mut pending_zoom_crop: Option<(Vec<u8>, String)> = None;
    let mut empty_text_nudges: usize = 0;

    for step in 1..=max_steps {
        if exec.token.load(Ordering::Acquire) {
            anyhow::bail!("INTERRUPTED_BY_USER");
        }

        // Sliding KV window: rebase cleanly every 10 steps so image context never bloats.
        if chain_steps >= FLAGSHIP_KV_REBASE_STEPS {
            prev_response_id = None;
            pending_outputs.clear();
            chain_steps = 0;
        }

        // Capture fresh crisp frame + bounded AX tree (or attach requested `gui_zoom` crop).
        let snap = capture_live_desktop_snapshot(
            &exec.frames,
            &exec.live_ax,
            250,
            settings.enable_ax_tree,
        )
        .await;

        let mut parts: Vec<MultimodalPart> = Vec::with_capacity(4);
        let detail = if settings.model_speed == ModelSpeed::Fastest {
            "auto"
        } else {
            "high"
        };

        if let Some((crop_bytes, crop_note)) = pending_zoom_crop.take() {
            parts.push(MultimodalPart::ImageJpeg {
                bytes: crop_bytes,
                detail: "high".into(),
            });
            parts.push(MultimodalPart::Text(crop_note));
        }
        if let Some(s) = &snap {
            parts.push(MultimodalPart::ImageJpeg {
                bytes: (*s.jpeg).clone(),
                detail: detail.into(),
            });
        }

        let mut prompt = String::new();
        if prev_response_id.is_none() {
            prompt.push_str(&format!("用户指令：{goal}\n"));
            if !action_history.is_empty() {
                let recent: Vec<&str> = action_history
                    .iter()
                    .rev()
                    .take(6)
                    .rev()
                    .map(String::as_str)
                    .collect();
                prompt.push_str(&format!("[最近已执行步骤] {}\n", recent.join(" → ")));
            }
        } else {
            prompt.push_str(&format!("[第 {step} 步最新画面] 请依据最新画面和控件继续完成用户目标；未完全达成前勿调用 done。\n"));
        }
        if let Some(ax_text) = snap.as_ref().and_then(|s| s.ax_text.as_deref()) {
            prompt.push_str(ax_text);
        }
        parts.push(MultimodalPart::Text(prompt));

        let req = ResponsesTurnRequest {
            model: settings.openai_model.clone(),
            mode: settings.operating_mode,
            speed: settings.model_speed,
            custom_instructions: custom_instructions.clone(),
            context_tools: vec![],
            read_only: false,
            revision_only: false,
            review_viewport: false,
            allow_zoom: true,
            previous_response_id: prev_response_id.clone(),
            enable_session_cache: settings.enable_session_cache,
            tool_outputs: std::mem::take(&mut pending_outputs),
            parts,
            max_output_tokens: Some(1536),
        };

        // Stream SSE response while dispatching each `ToolCallReady` IMMEDIATELY as it arrives!
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<StreamEvent>();
        let stream_client = client.clone();
        let stream_task = tokio::spawn(async move {
            stream_client
                .stream_with_options(req, Some(ev_tx), opts)
                .await
        });

        let mut step_outputs: Vec<(String, String)> = Vec::new();
        let mut finished_summary: Option<String> = None;
        let mut before_sig = snap
            .as_ref()
            .map(|s| s.luma_sig.clone())
            .unwrap_or_default();
        let mut executed_mutating = false;
        let ax_snap_for_step = snap.as_ref().and_then(|s| s.ax_snap.clone());

        while let Some(ev) = ev_rx.recv().await {
            if exec.token.load(Ordering::Acquire) {
                stream_task.abort();
                anyhow::bail!("INTERRUPTED_BY_USER");
            }
            if let StreamEvent::ToolCallReady(inv) = ev {
                if let AgentAction::Done { summary } = &inv.action {
                    finished_summary = Some(summary.trim().to_owned());
                    step_outputs.push((inv.call_id, "Task completed.".into()));
                    continue;
                }
                if let AgentAction::ZoomRegion {
                    x1,
                    y1,
                    x2,
                    y2,
                    reason,
                } = &inv.action
                {
                    bridge::set_status(PillStatusCode::Thinking, "局部放大查看");
                    let (x1, y1, x2, y2) = (*x1, *y1, *x2, *y2);
                    let reason = reason.clone();
                    if let Some(frame) = exec.frames.latest() {
                        if let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || {
                            encode_frame_crop_jpeg(&frame, x1, y1, x2, y2, 82)
                        })
                        .await
                        {
                            pending_zoom_crop = Some((
                                bytes,
                                format!(
                                    "[局部放大 ROI=({x1:.0},{y1:.0})-({x2:.0},{y2:.0}) {reason}]"
                                ),
                            ));
                            step_outputs
                                .push((inv.call_id, "Zoomed crop attached on next step.".into()));
                            continue;
                        }
                    }
                    step_outputs.push((inv.call_id, "ERROR: Unable to capture zoom crop.".into()));
                    continue;
                }

                // Dismiss any old answer card before interacting with the desktop.
                bridge::show_answer("");
                let desc = inv.action.short_description();
                bridge::set_status(PillStatusCode::Executing, &desc);
                bridge::append_log(&format!("⚡ [{}] {desc}", settings.openai_model));
                if let Some(f) = exec.frames.latest() {
                    before_sig = f.luma_sig.clone();
                }

                let res = dispatch_live_action_raw(
                    &exec.frames,
                    exec.token.clone(),
                    &inv.action,
                    settings.action_speed,
                    ax_snap_for_step.clone(),
                )
                .await;

                match res {
                    Ok(msg) => {
                        executed_mutating = true;
                        action_history.push(desc);
                        step_outputs.push((inv.call_id, msg));
                    }
                    Err(err) => {
                        bridge::append_log(&format!("⚠️ 动作失败: {err}"));
                        step_outputs.push((
                            inv.call_id,
                            format!(
                                "ERROR: {err}. Inspect the updated screen and AX_TREE to self-correct."
                            ),
                        ));
                    }
                }
            }
        }

        let comp = stream_task
            .await
            .map_err(|e| anyhow::anyhow!("stream join failed: {e}"))??;
        bridge::set_telemetry(&format!(
            "{} · 第 {step} 步 · 首包 {:.0}ms · 输入 {} 词元",
            settings.openai_model, comp.ttft_ms, comp.usage.input_tokens
        ));

        if let Some(summary) = finished_summary {
            let reply = if summary.is_empty() {
                comp.full_text.trim().to_owned()
            } else {
                summary
            };
            if !reply.is_empty() {
                bridge::show_answer(&reply);
            }
            return Ok(());
        }

        if step_outputs.is_empty() {
            let txt = comp.full_text.trim();
            // Even with `tool_choice: "required"`, handle graceful fallback if an OpenAI-compatible
            // proxy returns plain text without tool calls.
            if !txt.is_empty() && empty_text_nudges >= 1 {
                bridge::show_answer(txt);
                return Ok(());
            }
            empty_text_nudges += 1;
            prev_response_id = None;
            chain_steps = 0;
            continue;
        }

        empty_text_nudges = 0;
        if settings.enable_session_cache {
            prev_response_id = comp.response_id;
            pending_outputs = step_outputs;
            chain_steps += 1;
        } else {
            prev_response_id = None;
            pending_outputs.clear();
        }

        // Wait for actual UI pixel settle before capturing the next step's observation.
        if executed_mutating && !before_sig.is_empty() {
            let _ = exec.frames.wait_for_settle(&before_sig, 20, 40, 180).await;
        }
        bridge::set_status(PillStatusCode::Thinking, "观察桌面并继续");
    }

    bridge::append_log(&format!("已达单轮 {max_steps} 步上限，自动结束"));
    Ok(())
}

/// Runs a text-initiated desktop goal over a warm, reusable OpenAI Realtime session
/// (`gpt-realtime-2.1`) when the microphone is off, avoiding the 2–3s handshake on every prompt.
pub(crate) async fn run_openai_realtime_goal(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
) -> Result<()> {
    let _interaction = bridge::InteractionRate::request();
    let (api_key, source) = resolve_openai_api_key(None);
    anyhow::ensure!(
        !api_key.is_empty(),
        "已选择 OpenAI Realtime 后端，但未找到 OPENAI_API_KEY。请在设置「模型与连接」或运行 `doudive set-openai-key <KEY>` 配置"
    );

    // Reuse an existing warm Realtime WebSocket if compatible and fresh (< 90s idle).
    let reused = {
        let mut guard = exec.warm_openai_rt.lock().await;
        match guard.take() {
            Some(warm)
                if warm.model == settings.openai_model
                    && warm.base_url == settings.openai_base_url
                    && warm.mode == settings.operating_mode
                    && warm.last_used.elapsed() < WARM_SESSION_TTL =>
            {
                Some(warm.session)
            }
            Some(warm) => {
                warm.session.transport.close();
                None
            }
            None => None,
        }
    };

    let mut session = if let Some(existing) = reused {
        bridge::set_status(PillStatusCode::Thinking, "复用预热实时会话");
        existing
    } else {
        bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 全双工");
        bridge::append_log(&format!(
            "🌐 启动 OpenAI 全双工桌面流 · {} ({})",
            settings.openai_model,
            source.label()
        ));
        let cfg = OpenAiRealtimeConfig {
            base_url: settings.openai_base_url.clone(),
            model: settings.openai_model.clone(),
            instructions: build_openai_realtime_prompt(
                settings.operating_mode,
                &settings.custom_instructions,
            ),
            tools: skydive_tools_schema(settings.operating_mode),
            enable_audio_input: false,
            auto_create_response: false,
            require_tool_call: settings.operating_mode == OperatingMode::Live,
            transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
        };
        openai_realtime::connect(&api_key, cfg).await?
    };

    let transport = session.transport.clone();
    let mut current_ax: Option<Arc<AxSnapshot>> = None;
    if let Some(snap) = capture_live_desktop_snapshot(
        &exec.frames,
        &exec.live_ax,
        transport.rtt_ms(),
        settings.enable_ax_tree,
    )
    .await
    {
        current_ax = snap.ax_snap.clone();
        let _ = transport.send_desktop_snapshot(snap.jpeg, snap.ax_text, false);
    }

    transport.send_user_text(goal, true)?;
    bridge::set_status(PillStatusCode::Thinking, "实时观看并执行");

    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolCompletion>();
    let mut pending_calls: VecDeque<LiveToolCall> = VecDeque::new();
    let mut running_tool: Option<RunningTool> = None;
    let mut steps = 0usize;
    let max_actions = settings.max_steps_per_turn.max(FLAGSHIP_MIN_STEP_BUDGET);
    let mut text_buf = String::new();
    let mut idle_ticks = 0u32;
    let mut session_healthy = true;

    let run_result: Result<()> = loop {
        if exec.token.load(Ordering::Acquire) {
            cancel_all_tools(
                &mut running_tool,
                &mut pending_calls,
                &transport,
                "Interrupted by user.",
            );
            transport.cancel_response();
            break Err(anyhow::anyhow!("INTERRUPTED_BY_USER"));
        }
        tokio::select! {
            biased;
            done = tool_done_rx.recv() => {
                let Some(done) = done else {
                    session_healthy = false;
                    break Ok(());
                };
                running_tool = None;
                idle_ticks = 0;
                if done.is_done {
                    let reply = if done.done_summary.is_empty() {
                        text_buf.trim().to_owned()
                    } else {
                        done.done_summary
                    };
                    if !reply.is_empty() {
                        bridge::show_answer(&reply);
                    }
                    let _ = transport.send_tool_output(done.call_id, done.output, false);
                    break Ok(());
                }
                steps += 1;
                if steps >= max_actions {
                    bridge::append_log("已达单次任务最大动作上限，自动结束");
                    let _ = transport.send_tool_output(done.call_id, "Max action limit reached.", false);
                    break Ok(());
                }
                if let Some(snap) = done.post_snapshot {
                    current_ax = snap.ax_snap.clone();
                    let _ = transport.send_desktop_snapshot(snap.jpeg, snap.ax_text, false);
                }
                if let Some(next_call) = pending_calls.pop_front() {
                    let _ = transport.send_tool_output(done.call_id, done.output, false);
                    running_tool = Some(spawn_tool_execution(
                        1,
                        next_call,
                        ToolExecEnv {
                            frames: exec.frames.clone(),
                            live_ax: exec.live_ax.clone(),
                            speed: settings.action_speed,
                            enable_ax: settings.enable_ax_tree,
                            rtt_ms: transport.rtt_ms(),
                            ax_snap: current_ax.clone(),
                        },
                        tool_done_tx.clone(),
                        exec.token.clone(),
                    ));
                } else {
                    let _ = transport.send_tool_output(done.call_id, done.output, true);
                    bridge::set_status(PillStatusCode::Thinking, "核对桌面并继续");
                }
            }
            ev = tokio::time::timeout(Duration::from_millis(500), session.events.recv()) => {
                match ev {
                    Err(_) => {
                        if running_tool.is_none() {
                            idle_ticks += 1;
                            if idle_ticks >= 90 {
                                bridge::append_log("OpenAI 实时桌面流空闲超时，结束本次任务");
                                break Ok(());
                            }
                        }
                    }
                    Ok(None) => {
                        session_healthy = false;
                        break Ok(());
                    }
                    Ok(Some(OpenAiRealtimeEvent::SessionReady))
                    | Ok(Some(OpenAiRealtimeEvent::SpeechStarted))
                    | Ok(Some(OpenAiRealtimeEvent::SpeechStopped))
                    | Ok(Some(OpenAiRealtimeEvent::InputTranscript { .. })) => {}
                    Ok(Some(OpenAiRealtimeEvent::TextDelta(delta))) => {
                        idle_ticks = 0;
                        text_buf.push_str(&delta);
                    }
                    Ok(Some(OpenAiRealtimeEvent::ToolCallReady(call))) => {
                        idle_ticks = 0;
                        if running_tool.is_none() {
                            running_tool = Some(spawn_tool_execution(
                                1,
                                call,
                                ToolExecEnv {
                                    frames: exec.frames.clone(),
                                    live_ax: exec.live_ax.clone(),
                                    speed: settings.action_speed,
                                    enable_ax: settings.enable_ax_tree,
                                    rtt_ms: transport.rtt_ms(),
                                    ax_snap: current_ax.clone(),
                                },
                                tool_done_tx.clone(),
                                exec.token.clone(),
                            ));
                        } else {
                            pending_calls.push_back(call);
                        }
                    }
                    Ok(Some(OpenAiRealtimeEvent::ResponseDone { status })) => {
                        if running_tool.is_none() && pending_calls.is_empty() {
                            let trimmed = text_buf.trim();
                            if !trimmed.is_empty() && status == "completed" {
                                bridge::show_answer(trimmed);
                            }
                            break Ok(());
                        }
                    }
                    Ok(Some(OpenAiRealtimeEvent::Error(err))) => {
                        session_healthy = false;
                        break Err(anyhow::anyhow!("OpenAI Realtime 错误: {err}"));
                    }
                    Ok(Some(OpenAiRealtimeEvent::Closed(reason))) => {
                        session_healthy = false;
                        break Err(anyhow::anyhow!("OpenAI Realtime 会话断开: {reason}"));
                    }
                }
            }
        }
    };

    if let Some(active) = running_tool.take() {
        active.abort.store(true, Ordering::Release);
        active.handle.abort();
    }

    // Keep healthy session warm for consecutive typed commands; drop immediately on errors.
    if session_healthy && run_result.is_ok() {
        let mut guard = exec.warm_openai_rt.lock().await;
        if let Some(old) = guard.replace(WarmOpenAiRealtime {
            model: settings.openai_model.clone(),
            base_url: settings.openai_base_url.clone(),
            mode: settings.operating_mode,
            session,
            last_used: Instant::now(),
        }) {
            old.session.transport.close();
        }
    } else {
        transport.close();
    }

    run_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_from_samples_bounds_and_scales_cleanly() {
        assert_eq!(waveform_from_samples(&[]), [0.0; 16]);
        let loud = vec![1.0f32; 320];
        let bars = waveform_from_samples(&loud);
        assert!(bars.iter().all(|&b| (b - 1.0).abs() < 1e-6));
    }

    #[test]
    fn prompts_enforce_tool_execution_and_continuous_completion() {
        let rt_prompt = build_openai_realtime_prompt(OperatingMode::Live, "");
        assert!(rt_prompt.contains("严禁空口描述"));
        assert!(rt_prompt.contains("AX_TREE"));
        assert!(rt_prompt.contains("gui_zoom"));

        let flag_prompt = build_flagship_custom_instructions("保持简洁");
        assert!(flag_prompt.contains("持续自主执行原则"));
        assert!(flag_prompt.contains("保持简洁"));
    }
}
