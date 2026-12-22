//! Native OpenAI Realtime full-duplex desktop runner & Dual-Brain Streaming Ears.
//!
//! Two unified, zero-keyword-overfitting modes over `wss://api.openai.com/v1/realtime` (GA):
//! 1. **Full-Duplex Unified Mode (`OpenAiVoiceSession::FullDuplex`)** for `gpt-realtime-2.1*`:
//!    - Streams mic audio with `TCP_NODELAY` + 60ms batching + Server VAD (`create_response: false`).
//!    - On `SpeechStarted`: immediately aborts running actions, cancels in-flight response,
//!      and dismisses stale answer cards.
//!    - On `SpeechStopped`: captures ONE exact-now RTT-adaptive desktop JPEG + fast bounded
//!      macOS foreground/AX context (`<= 75ms`) and pipelines `[replace snapshot] + [response.create]`
//!      in one burst — eliminating stale-frame hallucinations and cutting vision prefill 3x.
//!    - Supports native `gui_zoom` Retina crop inspection and zero local keyword filtering:
//!      the model natively decides stop / pivot / correct / ignore for any human phrasing.
//! 2. **Dual-Brain Streaming Ears (`OpenAiVoiceSession::StreamingEars`)** for flagship Responses
//!    models (`gpt-6.1-terra`, `gpt-6.2-sol`, `gpt-6.3-astra`, `gpt-5.4`):
//!    - Streams mic audio continuously to a lightweight Realtime transcription session
//!      (`gpt-realtime-2.1-mini`, `create_response: false`, `gpt-4o-mini-transcribe`).
//!    - `SpeechStarted` immediately preempts any running flagship task; finalized transcript
//!      launches directly into the flagship vision brain with interrupted-task context
//!      (zero WAV re-upload delay, zero extra `understand_if_needed` round-trip).

use crate::live_runner::dispatch_live_action_raw;
use crate::orchestrator::{DoudiveRuntime, Execution};
use anyhow::Result;
use doudive_ark::{
    build_system_prompt, openai_realtime, skydive_tools_schema, AdaptiveJpegProfile, AgentAction,
    LiveToolCall, OpenAiRealtimeConfig, OpenAiRealtimeEvent, OpenAiRealtimeTransport,
};
use doudive_bridge::{self as bridge, PillStatusCode};
use doudive_config::{
    resolve_openai_api_key, ActionSpeed, OperatingMode, SecretKey, Settings,
    DEFAULT_OPENAI_TRANSCRIBE_MODEL,
};
use doudive_macos_sys::AxEngine;
use doudive_vision::{encode_frame_crop_jpeg, FrameHub};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::sync::mpsc;

/// Lightweight Realtime model used solely as low-latency streaming VAD + transcription ears
/// when the user selects a flagship OpenAI Responses model (e.g. `gpt-6.1-terra`, `gpt-6.2-sol`).
const STREAMING_EARS_MODEL: &str = "gpt-realtime-2.1-mini";

/// Hard upper bound on synchronous AX collection per snapshot so heavy Electron/web apps never stall.
const AX_CAPTURE_BUDGET: Duration = Duration::from_millis(75);
const MAX_AX_CONTEXT_CHARS: usize = 2200;

/// Builds the concise, high-accuracy full-duplex realtime desktop control system prompt.
pub(crate) fn build_openai_realtime_prompt(
    mode: OperatingMode,
    custom_instructions: &str,
) -> String {
    let base = build_system_prompt(mode, custom_instructions);
    format!(
        "{base}\n\n[OpenAI 全双工实时桌面规则]\n\
         - 每次推理前你都会收到当前这一刻的唯一最新桌面截图，以及同屏 `[AX_TREE]`（含前台应用、网页标题/URL 和 0–1000 归一化控件中心坐标）。\n\
         - 始终只以最新一帧截图和 `[AX_TREE]` 为事实依据，切勿凭早期画面臆测；点击和输入优先直接使用 `[AX_TREE]` 的精确坐标；若小字/细节看不清，立刻调 `gui_zoom(x1,y1,x2,y2)` 看原图局部放大，不要盲猜。\n\
         - 键盘友好场景（网页游戏、终端、编辑器、浏览器标签切换/关闭）直接用 `gui_keys`（如 `[\"right\",\"down\",\"left\"]`）或 `gui_hotkey`（如 `cmd+w`、`cmd+q`、`cmd+l`），连续高效执行直到达成目标。\n\
         - 对用户任何中途打断（停止、换任务、纠偏、无关闲聊）完全凭语义自主判断并立刻服从：想停就马上 `done(summary=\"\")` 停手；想换事就立刻执行新要求；无关环境音保持沉默不操作。\n\
         - 回复极致简洁：回答问题直给结论（1~2 句短中文，除非用户要求详述），绝不写长篇免责或废话；纯操作完成后 `done(summary=\"\")` 或一句话确认。"
    )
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

/// Captures ONE fresh RTT-adaptive desktop JPEG and compact macOS foreground/AX context in parallel.
/// Bounded tightly (`<= 75ms` for AX) so weak networks and heavy apps never introduce sluggishness.
async fn capture_live_desktop_snapshot(
    frames: &FrameHub,
    rtt_ms: u64,
    enable_ax: bool,
) -> Option<(Arc<Vec<u8>>, Option<String>)> {
    let frame = match frames.latest() {
        Some(f) => f,
        None => tokio::time::timeout(Duration::from_millis(800), frames.newer_than(0))
            .await
            .ok()
            .flatten()?,
    };
    let profile = AdaptiveJpegProfile::for_rtt_ms(rtt_ms);
    let geom = frame.geometry;
    let frame_for_jpeg = frame.clone();

    let jpeg_fut = tokio::task::spawn_blocking(move || {
        frame_for_jpeg.jpeg(profile.max_width, profile.quality)
    });

    let ax_fut = async move {
        let own_pid = std::process::id() as i32;
        let front = bridge::frontmost_app_info();
        let fallback_label = front
            .as_ref()
            .filter(|(pid, _)| *pid != own_pid)
            .map(|(_, app)| format!("[当前前台应用: {app}]"));

        if !enable_ax {
            return fallback_label;
        }
        let Some((pid, app)) = front.filter(|(pid, _)| *pid != own_pid) else {
            return fallback_label;
        };
        let app_for_scan = app.clone();
        let scanned = tokio::time::timeout(
            AX_CAPTURE_BUDGET,
            tokio::task::spawn_blocking(move || {
                let ax = AxEngine::new().with_native_container(bridge::native_container);
                let snap = ax.observe_frontmost_with_hint(Some(pid), Some(&app_for_scan), geom, 60);
                let mut text = snap.to_prompt_text(45);
                if text.chars().count() > MAX_AX_CONTEXT_CHARS {
                    text = text.chars().take(MAX_AX_CONTEXT_CHARS).collect();
                }
                text
            }),
        )
        .await;
        match scanned {
            Ok(Ok(text)) if !text.trim().is_empty() => Some(text),
            _ => fallback_label,
        }
    };

    let (jpeg_res, ax_ctx) = tokio::join!(jpeg_fut, ax_fut);
    let jpeg = jpeg_res.ok()?.ok()?;
    Some((jpeg, ax_ctx))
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
    post_snapshot: Option<(Arc<Vec<u8>>, Option<String>)>,
}

struct RunningTool {
    call_id: String,
    abort: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<()>,
}

/// Active OpenAI voice pipeline: either all-in-one full-duplex (`gpt-realtime-2.1*`)
/// or Dual-Brain Streaming Ears feeding a flagship OpenAI Responses model (`gpt-6.1-terra`, etc.).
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
/// and feeds finalized transcripts straight into `gpt-6.1-terra` / `gpt-6.2-sol` / `gpt-5.4`.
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

struct ToolExecEnv {
    frames: FrameHub,
    speed: ActionSpeed,
    enable_ax: bool,
    rtt_ms: u64,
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
        speed,
        enable_ax,
        rtt_ms,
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

        // On-demand native Retina zoom: crops the exact requested [0..1000] ROI at full resolution.
        if let AgentAction::ZoomRegion {
            x1,
            y1,
            x2,
            y2,
            reason,
        } = &call.action
        {
            bridge::set_status(PillStatusCode::Thinking, "高清局部放大核对");
            bridge::append_log(&format!(
                "🔍 [OpenAI 实时] 局部放大 ({x1:.0},{y1:.0})-({x2:.0},{y2:.0})"
            ));
            let (x1, y1, x2, y2) = (*x1, *y1, *x2, *y2);
            let reason = reason.clone();
            let crop = if let Some(frame) = frames.latest() {
                tokio::task::spawn_blocking(move || {
                    encode_frame_crop_jpeg(&frame, x1, y1, x2, y2, 82)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .map(Arc::new)
            } else {
                None
            };
            let post_snapshot = crop.map(|jpeg| {
                (
                    jpeg,
                    Some(format!(
                        "[高清原图局部放大 ROI=({x1:.0},{y1:.0})-({x2:.0},{y2:.0}) {reason}] 请据此看清文字或小按钮后直接执行。"
                    )),
                )
            });
            let output = if post_snapshot.is_some() {
                "High-resolution Retina crop attached."
            } else {
                "ERROR: No frame available to zoom."
            };
            let _ = done_tx.send(ToolCompletion {
                generation,
                call_id: call.id,
                is_done: false,
                done_summary: String::new(),
                output: output.into(),
                post_snapshot,
            });
            return;
        }

        let desc = call.action.short_description();
        bridge::set_status(PillStatusCode::Executing, &desc);
        bridge::append_log(&format!("⚡ [OpenAI 实时] {desc}"));

        let res = dispatch_live_action_raw(&frames, abort_exec.clone(), &call.action, speed).await;
        if abort_exec.load(Ordering::Acquire) {
            return;
        }

        // Wait briefly for one fresh post-action ScreenCaptureKit frame so the model sees
        // the exact updated UI state before deciding its next move.
        let prev_seq = frames.latest().map(|f| f.seq).unwrap_or(0);
        let _ = tokio::time::timeout(Duration::from_millis(95), frames.newer_than(prev_seq)).await;
        if abort_exec.load(Ordering::Acquire) {
            return;
        }
        let post_snapshot = capture_live_desktop_snapshot(&frames, rtt_ms, enable_ax).await;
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
        // Synchronized turn trigger: Server VAD commits speech automatically, then we attach
        // ONE guaranteed-fresh desktop frame + AX_TREE immediately before `response.create`.
        auto_create_response: false,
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
        "🎙️ OpenAI 全双工语音+实时桌面流已就绪 · {} (RTT {}ms, TCP_NODELAY)",
        settings.openai_model,
        transport.rtt_ms()
    ));

    // Drop stale pre-handshake audio chunks accumulated while connecting.
    while let Ok(cmd) = cmd_rx.try_recv() {
        if matches!(cmd, LiveUserCmd::Shutdown) {
            transport.close();
            return;
        }
    }

    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolCompletion>();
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
                        // Zero local keyword interception: abort in-flight work, push the exact
                        // current screen + AX context, and hand raw user intent directly to the model.
                        action_gen = action_gen.wrapping_add(1);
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
                        if let Some((jpeg, ctx)) = capture_live_desktop_snapshot(
                            &rt.frames,
                            transport.rtt_ms(),
                            settings.enable_ax_tree,
                        )
                        .await
                        {
                            let _ = transport.send_desktop_snapshot(jpeg, ctx, false);
                        }
                        let _ = transport.send_user_text(&text, true);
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
                    if let Some((jpeg, ctx)) = done.post_snapshot {
                        let _ = transport.send_desktop_snapshot(jpeg, ctx, false);
                    }
                    if let Some(next_call) = pending_calls.pop_front() {
                        let _ = transport.send_tool_output(done.call_id, done.output, false);
                        let abort = Arc::new(AtomicBool::new(false));
                        *shared_abort.lock() = abort.clone();
                        running_tool = Some(spawn_tool_execution(
                            action_gen,
                            next_call,
                            ToolExecEnv {
                                frames: rt.frames.clone(),
                                speed: settings.action_speed,
                                enable_ax: settings.enable_ax_tree,
                                rtt_ms: transport.rtt_ms(),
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
                        // Instant barge-in: abort any in-flight tool and cancel model generation
                        // immediately; raw speech + exact-now screen will go straight to the model.
                        action_gen = action_gen.wrapping_add(1);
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
                    }
                    OpenAiRealtimeEvent::SpeechStopped => {
                        bridge::set_status(PillStatusCode::Thinking, "理解并执行中");
                        // Synchronously attach ONE fresh exact-now frame + live AX_TREE right
                        // before triggering `response.create` — zero stale-frame hallucinations!
                        if let Some((jpeg, ctx)) = capture_live_desktop_snapshot(
                            &rt.frames,
                            transport.rtt_ms(),
                            settings.enable_ax_tree,
                        )
                        .await
                        {
                            let _ = transport.send_desktop_snapshot(jpeg, ctx, true);
                        } else {
                            let _ = transport.trigger_response();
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
                            running_tool = Some(spawn_tool_execution(
                                action_gen,
                                call,
                                ToolExecEnv {
                                    frames: rt.frames.clone(),
                                    speed: settings.action_speed,
                                    enable_ax: settings.enable_ax_tree,
                                    rtt_ms: transport.rtt_ms(),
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
    bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 实时语音");
    bridge::append_log(&format!(
        "🎧 启动双脑架构：实时流式语音 ({STREAMING_EARS_MODEL}) -> 旗舰执行大脑 ({})",
        settings.openai_model
    ));

    let cfg = OpenAiRealtimeConfig {
        base_url: settings.openai_base_url.clone(),
        model: STREAMING_EARS_MODEL.to_owned(),
        instructions: "Transcription only. Do not generate responses.".into(),
        tools: vec![],
        enable_audio_input: true,
        auto_create_response: false,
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
        "🎙️ OpenAI 双脑实时语音已就绪 · {} (RTT {}ms, TCP_NODELAY)",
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
                        // Instant barge-in: capture running task context before aborting it
                        // so the flagship model knows what the user just interrupted.
                        if let Some(prev) = rt.interrupt_active_for_speech() {
                            interrupted_goal = Some(prev);
                        }
                        bridge::set_status(PillStatusCode::Listening, "正在聆听");
                    }
                    OpenAiRealtimeEvent::SpeechStopped => {
                        bridge::set_status(PillStatusCode::Thinking, "旗舰大脑理解执行中");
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

/// Runs a single text-initiated desktop goal over OpenAI Realtime (`gpt-realtime-2.1`)
/// when the microphone is off, closing the WebSocket immediately on completion.
pub(crate) async fn run_openai_realtime_goal(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
) -> Result<()> {
    let (api_key, source) = resolve_openai_api_key(None);
    anyhow::ensure!(
        !api_key.is_empty(),
        "已选择 OpenAI Realtime 后端，但未找到 OPENAI_API_KEY。请在设置「模型与连接」或运行 `doudive set-openai-key <KEY>` 配置"
    );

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
        transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
    };

    let mut session = openai_realtime::connect(&api_key, cfg).await?;
    let transport = session.transport.clone();

    if let Some((jpeg, ctx)) =
        capture_live_desktop_snapshot(&exec.frames, transport.rtt_ms(), settings.enable_ax_tree)
            .await
    {
        let _ = transport.send_desktop_snapshot(jpeg, ctx, false);
    }

    transport.send_user_text(goal, true)?;
    bridge::set_status(PillStatusCode::Thinking, "实时观看并执行");

    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolCompletion>();
    let mut pending_calls: VecDeque<LiveToolCall> = VecDeque::new();
    let mut running_tool: Option<RunningTool> = None;
    let mut steps = 0usize;
    let max_actions = settings.max_steps_per_turn.max(40);
    let mut text_buf = String::new();
    let mut idle_ticks = 0u32;

    let run_result: Result<()> = loop {
        if exec.token.load(Ordering::Acquire) {
            break Err(anyhow::anyhow!("INTERRUPTED_BY_USER"));
        }
        tokio::select! {
            biased;
            done = tool_done_rx.recv() => {
                let Some(done) = done else {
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
                if let Some((jpeg, ctx)) = done.post_snapshot {
                    let _ = transport.send_desktop_snapshot(jpeg, ctx, false);
                }
                if let Some(next_call) = pending_calls.pop_front() {
                    let _ = transport.send_tool_output(done.call_id, done.output, false);
                    running_tool = Some(spawn_tool_execution(
                        1,
                        next_call,
                        ToolExecEnv {
                            frames: exec.frames.clone(),
                            speed: settings.action_speed,
                            enable_ax: settings.enable_ax_tree,
                            rtt_ms: transport.rtt_ms(),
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
                    Ok(None) => break Ok(()),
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
                                    speed: settings.action_speed,
                                    enable_ax: settings.enable_ax_tree,
                                    rtt_ms: transport.rtt_ms(),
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
                        break Err(anyhow::anyhow!("OpenAI Realtime 错误: {err}"));
                    }
                    Ok(Some(OpenAiRealtimeEvent::Closed(reason))) => {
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
    transport.close();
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
    fn prompt_emphasizes_live_ax_zoom_and_semantic_interruption() {
        let p = build_openai_realtime_prompt(OperatingMode::Live, "");
        assert!(p.contains("AX_TREE"));
        assert!(p.contains("gui_zoom"));
        assert!(p.contains("凭语义自主判断"));
    }
}
