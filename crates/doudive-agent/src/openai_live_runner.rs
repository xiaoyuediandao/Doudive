//! Native full-duplex OpenAI Realtime (`gpt-realtime-2.1` / `gpt-realtime-2.1-mini`) runner.
//!
//! Supports two unified modes over a single persistent WebSocket (`wss://api.openai.com/v1/realtime`):
//! 1. **Persistent Voice + Desktop Video Mode (`OpenAiLiveHandle`)**:
//!    Streams microphone audio (16 kHz -> 24 kHz PCM16) + state-aware desktop JPEG frames
//!    directly to OpenAI Realtime with Server VAD, sub-second voice/text barge-in
//!    (`SpeechStarted` immediately aborts running actions & calls `response.cancel`),
//!    non-blocking desktop tool execution, and immediate post-action visual feedback.
//! 2. **Text-Initiated Desktop Video Mode (`run_openai_realtime_goal`)**:
//!    Opens an ephemeral text + desktop-video Realtime WebSocket for typed commands when
//!    microphone capture is off, closing immediately on completion to avoid idle token spend.

use crate::live_runner::dispatch_live_action_raw;
use crate::orchestrator::{DoudiveRuntime, Execution};
use anyhow::Result;
use doudive_ark::{
    build_system_prompt, openai_realtime, skydive_tools_schema, AgentAction, LiveToolCall,
    OpenAiRealtimeConfig, OpenAiRealtimeEvent, OpenAiRealtimeTransport,
};
use doudive_bridge::{self as bridge, PillStatusCode};
use doudive_config::{
    resolve_openai_api_key, ActionSpeed, OperatingMode, SecretKey, Settings,
    DEFAULT_OPENAI_TRANSCRIBE_MODEL,
};
use doudive_vision::{is_significant_change, luma_change_metrics, FrameHub};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const REALTIME_MAX_IMAGE_WIDTH: u32 = 960;
const REALTIME_JPEG_QUALITY: u8 = 72;

/// Builds the full-duplex realtime desktop control system prompt.
pub(crate) fn build_openai_realtime_prompt(
    mode: OperatingMode,
    custom_instructions: &str,
) -> String {
    let base = build_system_prompt(mode, custom_instructions);
    format!(
        "{base}\n\n[实时全双工桌面流规则]\n\
         - 你正处于 OpenAI Realtime 全双工会话中，持续接收用户的语音/文字和最新桌面帧（input_image）。\n\
         - 像真人一样连续、自适应地操作 macOS：\n\
           1. 对 2048、编辑器、终端、列表、浏览器等键盘友好场景，优先使用 `gui_keys`（一次连续发 1~6 个按键，如 `[\"right\",\"down\",\"left\"]`，`interval_ms: 85`）或 `gui_hotkey`（如 `cmd+w`、`cmd+q`、`cmd+l`、`cmd+t`）。\n\
           2. 每次工具返回前你都会收到动作后的最新桌面画面；若画面未变化、点偏或报错，立即自主纠错并换方案，绝不死循环重复无效点击。\n\
           3. 【最高优先级：瞬时听从打断】只要用户发出新指令或要求停止/切换（如“别玩了”“停”“关闭浏览器”“换一个”），立刻停止之前正在进行的任务并直接执行用户的新要求；若只是让停下，立即调用 `done` 回复“已停止”。\n\
           4. 任务完成后调用 `done(summary)` 用简洁中文汇报结果（1~2 句）；纯问答直接简短中文回答，不要调用多余工具。"
    )
}

/// Detects pure stop/cancel utterances (with no follow-up action) so we can halt
/// immediately without waiting for another model round-trip.
pub(crate) fn is_pure_stop_phrase(text: &str) -> bool {
    let cleaned: String = text
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| {
            !matches!(
                c,
                ' ' | '\t' | '\n' | '\r' | '，' | '。' | '！' | '？' | '、' | ',' | '.' | '!' | '?'
            )
        })
        .collect();
    matches!(
        cleaned.as_str(),
        "停" | "停止"
            | "停下"
            | "停下来"
            | "别玩了"
            | "不玩了"
            | "不要玩了"
            | "别动了"
            | "别做了"
            | "别操作了"
            | "结束"
            | "结束游戏"
            | "结束任务"
            | "取消"
            | "算了"
            | "暂停"
            | "stop"
            | "stopit"
            | "cancel"
            | "quit"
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
    post_frame: Option<Arc<Vec<u8>>>,
}

struct RunningTool {
    call_id: String,
    abort: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<()>,
}

/// Handle to a persistent OpenAI Realtime voice + desktop-video full-duplex session.
pub(crate) struct OpenAiLiveHandle {
    cmd_tx: mpsc::UnboundedSender<LiveUserCmd>,
    alive: Arc<AtomicBool>,
    /// Shared per-action abort flag so typed preemption or stop immediately halts `InputController`.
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

    /// Injects a typed user instruction directly into the live full-duplex WebSocket,
    /// immediately aborting any in-flight mouse/keyboard action.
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

async fn encode_latest_frame(frames: &FrameHub) -> Option<(u64, Vec<u8>, Arc<Vec<u8>>)> {
    let frame = frames.latest()?;
    let seq = frame.seq;
    let sig = frame.luma_sig.clone();
    let jpeg = tokio::task::spawn_blocking(move || {
        frame.jpeg(REALTIME_MAX_IMAGE_WIDTH, REALTIME_JPEG_QUALITY)
    })
    .await
    .ok()?
    .ok()?;
    Some((seq, sig, jpeg))
}

fn spawn_latest_frame_push(frames: FrameHub, transport: OpenAiRealtimeTransport) {
    tokio::spawn(async move {
        if let Some((_, _, jpeg)) = encode_latest_frame(&frames).await {
            let _ = transport.send_video_frame(jpeg);
        }
    });
}

fn spawn_tool_execution(
    generation: u64,
    call: LiveToolCall,
    frames: FrameHub,
    speed: ActionSpeed,
    done_tx: mpsc::UnboundedSender<ToolCompletion>,
    abort: Arc<AtomicBool>,
) -> RunningTool {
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
                post_frame: None,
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

        // Wait briefly for the UI / game canvas to paint one fresh ScreenCaptureKit frame
        // after key/mouse input so the model sees the exact post-action screen state.
        let prev_seq = frames.latest().map(|f| f.seq).unwrap_or(0);
        let _ = tokio::time::timeout(Duration::from_millis(120), frames.newer_than(prev_seq)).await;
        if abort_exec.load(Ordering::Acquire) {
            return;
        }
        let post_frame = encode_latest_frame(&frames).await.map(|(_, _, j)| j);
        let output = match res {
            Ok(msg) => msg,
            Err(err) => {
                bridge::append_log(&format!("⚠️ [OpenAI 实时] 动作失败: {err}"));
                format!("ERROR: {err}. Inspect the updated desktop frame and self-correct.")
            }
        };

        let _ = done_tx.send(ToolCompletion {
            generation,
            call_id: call.id,
            is_done: false,
            done_summary: String::new(),
            output,
            post_frame,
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
    bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 实时流");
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
    bridge::set_status(PillStatusCode::Listening, "OpenAI 实时 · 聆听中");
    bridge::append_log(&format!(
        "🎙️ OpenAI 全双工语音+桌面流已就绪 · {}",
        settings.openai_model
    ));

    // Drop any stale pre-handshake audio chunks accumulated while connecting.
    while let Ok(cmd) = cmd_rx.try_recv() {
        if matches!(cmd, LiveUserCmd::Shutdown) {
            transport.close();
            return;
        }
    }

    // Wait briefly for an initial ScreenCaptureKit frame so the model sees the desktop immediately.
    let initial_seq = if let Some((seq, _, jpeg)) = encode_latest_frame(&rt.frames).await {
        let _ = transport.send_video_frame(jpeg);
        seq
    } else if let Ok(Some(_)) =
        tokio::time::timeout(Duration::from_millis(900), rt.frames.newer_than(0)).await
    {
        if let Some((seq, _, jpeg)) = encode_latest_frame(&rt.frames).await {
            let _ = transport.send_video_frame(jpeg);
            seq
        } else {
            0
        }
    } else {
        0
    };

    let active_work = Arc::new(AtomicBool::new(false));
    let pump_frames = rt.frames.clone();
    let pump_transport = transport.clone();
    let pump_alive = alive.clone();
    let pump_active = active_work.clone();
    let video_pump = tokio::spawn(async move {
        let mut last_seq = initial_seq;
        let mut last_sig: Vec<u8> = pump_frames
            .latest()
            .map(|f| f.luma_sig.clone())
            .unwrap_or_default();
        let mut last_sent = Instant::now();
        let active_interval = Duration::from_millis(650);
        let idle_interval = Duration::from_secs(8);

        while pump_alive.load(Ordering::Acquire) {
            let wake =
                tokio::time::timeout(Duration::from_secs(2), pump_frames.newer_than(last_seq))
                    .await;
            if !pump_alive.load(Ordering::Acquire) {
                break;
            }
            let Ok(Some(frame)) = wake else {
                continue;
            };
            last_seq = frame.seq;
            let moved = last_sig.is_empty() || {
                let (g, t) = luma_change_metrics(&last_sig, &frame.luma_sig);
                is_significant_change(g, t)
            };
            if !moved {
                continue;
            }
            let min_gap = if pump_active.load(Ordering::Acquire) {
                active_interval
            } else {
                idle_interval
            };
            if last_sent.elapsed() < min_gap {
                continue;
            }
            let latest = pump_frames.latest().unwrap_or(frame);
            last_seq = latest.seq;
            last_sig = latest.luma_sig.clone();
            let to_encode = latest.clone();
            if let Ok(Ok(jpeg)) = tokio::task::spawn_blocking(move || {
                to_encode.jpeg(REALTIME_MAX_IMAGE_WIDTH, REALTIME_JPEG_QUALITY)
            })
            .await
            {
                if pump_transport.send_video_frame(jpeg).is_err() {
                    break;
                }
                last_sent = Instant::now();
            }
        }
    });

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
                        action_gen = action_gen.wrapping_add(1);
                        cancel_all_tools(
                            &mut running_tool,
                            &mut pending_calls,
                            &transport,
                            "Interrupted by user text command. Stop previous task immediately.",
                        );
                        transport.cancel_response();
                        pending_text.clear();
                        if is_pure_stop_phrase(&text) {
                            active_work.store(false, Ordering::Release);
                            bridge::set_status(PillStatusCode::Listening, "已停止 · 继续聆听");
                            bridge::append_log("⏹️ 用户文字指令已停止当前操作");
                        } else {
                            active_work.store(true, Ordering::Release);
                            if let Some((_, _, jpeg)) = encode_latest_frame(&rt.frames).await {
                                let _ = transport.send_video_frame(jpeg);
                            }
                            let _ = transport.send_user_text(&text, true);
                            bridge::set_status(PillStatusCode::Thinking, "OpenAI 实时思考中");
                            bridge::append_log(&format!("💬 [OpenAI 实时] {text}"));
                        }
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
                    active_work.store(false, Ordering::Release);
                    bridge::set_status(PillStatusCode::Listening, "OpenAI 实时 · 聆听中");
                } else {
                    if let Some(jpeg) = done.post_frame {
                        let _ = transport.send_video_frame(jpeg);
                    }
                    if let Some(next_call) = pending_calls.pop_front() {
                        let _ = transport.send_tool_output(done.call_id, done.output, false);
                        let abort = Arc::new(AtomicBool::new(false));
                        *shared_abort.lock() = abort.clone();
                        running_tool = Some(spawn_tool_execution(
                            action_gen,
                            next_call,
                            rt.frames.clone(),
                            settings.action_speed,
                            tool_done_tx.clone(),
                            abort,
                        ));
                    } else {
                        let _ = transport.send_tool_output(done.call_id, done.output, true);
                        bridge::set_status(PillStatusCode::Thinking, "观察桌面并继续");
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
                        // Sub-second voice barge-in: immediately abort any running action & response!
                        action_gen = action_gen.wrapping_add(1);
                        cancel_all_tools(
                            &mut running_tool,
                            &mut pending_calls,
                            &transport,
                            "Interrupted by user speech. Stop previous task immediately and obey the new spoken instruction.",
                        );
                        transport.cancel_response();
                        pending_text.clear();
                        active_work.store(true, Ordering::Release);
                        bridge::set_status(PillStatusCode::Listening, "正在聆听");
                        // Immediately push fresh screen so the model sees current state as the user speaks.
                        spawn_latest_frame_push(rt.frames.clone(), transport.clone());
                    }
                    OpenAiRealtimeEvent::SpeechStopped => {
                        bridge::set_status(PillStatusCode::Thinking, "理解语音中");
                    }
                    OpenAiRealtimeEvent::InputTranscript { text, is_final } => {
                        if is_final {
                            bridge::append_log(&format!("🗣️ [语音] {text}"));
                            if is_pure_stop_phrase(&text) {
                                action_gen = action_gen.wrapping_add(1);
                                cancel_all_tools(
                                    &mut running_tool,
                                    &mut pending_calls,
                                    &transport,
                                    "User requested stop.",
                                );
                                transport.cancel_response();
                                pending_text.clear();
                                active_work.store(false, Ordering::Release);
                                bridge::set_status(PillStatusCode::Listening, "已停止 · 继续聆听");
                            }
                        }
                    }
                    OpenAiRealtimeEvent::TextDelta(delta) => {
                        pending_text.push_str(&delta);
                    }
                    OpenAiRealtimeEvent::ToolCallReady(call) => {
                        active_work.store(true, Ordering::Release);
                        if running_tool.is_none() {
                            let abort = Arc::new(AtomicBool::new(false));
                            *shared_abort.lock() = abort.clone();
                            running_tool = Some(spawn_tool_execution(
                                action_gen,
                                call,
                                rt.frames.clone(),
                                settings.action_speed,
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
                            active_work.store(false, Ordering::Release);
                            bridge::set_status(PillStatusCode::Listening, "OpenAI 实时 · 聆听中");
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
    video_pump.abort();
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

    bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 实时流");
    bridge::append_log(&format!(
        "🌐 启动 OpenAI 全双工实时桌面流 · {} ({})",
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
        transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
    };

    let mut session = openai_realtime::connect(&api_key, cfg).await?;
    let transport = session.transport.clone();

    let initial_seq = if let Some((seq, _, jpeg)) = encode_latest_frame(&exec.frames).await {
        let _ = transport.send_video_frame(jpeg);
        seq
    } else if let Ok(Some(_)) =
        tokio::time::timeout(Duration::from_millis(1200), exec.frames.newer_than(0)).await
    {
        if let Some((seq, _, jpeg)) = encode_latest_frame(&exec.frames).await {
            let _ = transport.send_video_frame(jpeg);
            seq
        } else {
            0
        }
    } else {
        0
    };

    let frames = exec.frames.clone();
    let stop_token = exec.token.clone();
    let pump_tx = transport.clone();
    let video_pump = tokio::spawn(async move {
        let mut last_seq = initial_seq;
        let mut last_sig: Vec<u8> = frames
            .latest()
            .map(|f| f.luma_sig.clone())
            .unwrap_or_default();
        let mut last_sent = Instant::now();
        let min_interval = Duration::from_millis(650);

        while !stop_token.load(Ordering::Acquire) {
            let wake =
                tokio::time::timeout(Duration::from_secs(2), frames.newer_than(last_seq)).await;
            if stop_token.load(Ordering::Acquire) {
                break;
            }
            let Ok(Some(frame)) = wake else {
                continue;
            };
            last_seq = frame.seq;
            let moved = last_sig.is_empty() || {
                let (g, t) = luma_change_metrics(&last_sig, &frame.luma_sig);
                is_significant_change(g, t)
            };
            if !moved || last_sent.elapsed() < min_interval {
                continue;
            }
            let latest = frames.latest().unwrap_or(frame);
            last_seq = latest.seq;
            last_sig = latest.luma_sig.clone();
            let to_encode = latest.clone();
            if let Ok(Ok(jpeg)) = tokio::task::spawn_blocking(move || {
                to_encode.jpeg(REALTIME_MAX_IMAGE_WIDTH, REALTIME_JPEG_QUALITY)
            })
            .await
            {
                if pump_tx.send_video_frame(jpeg).is_err() {
                    break;
                }
                last_sent = Instant::now();
            }
        }
    });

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
                if let Some(jpeg) = done.post_frame {
                    let _ = transport.send_video_frame(jpeg);
                }
                if let Some(next_call) = pending_calls.pop_front() {
                    let _ = transport.send_tool_output(done.call_id, done.output, false);
                    running_tool = Some(spawn_tool_execution(
                        1,
                        next_call,
                        exec.frames.clone(),
                        settings.action_speed,
                        tool_done_tx.clone(),
                        exec.token.clone(),
                    ));
                } else {
                    let _ = transport.send_tool_output(done.call_id, done.output, true);
                    bridge::set_status(PillStatusCode::Thinking, "观察桌面并继续");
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
                                exec.frames.clone(),
                                settings.action_speed,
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
    video_pump.abort();
    transport.close();
    run_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_stop_phrase_distinguishes_bare_stop_from_follow_up_action() {
        for stop in [
            "停",
            "停止",
            "别玩了！",
            "不玩了。",
            "不要玩了",
            "stop",
            "结束游戏",
        ] {
            assert!(is_pure_stop_phrase(stop), "expected stop for {stop:?}");
        }
        for action in [
            "别玩了，关闭浏览器",
            "不要玩了帮我打开计算器",
            "停止游戏然后点右上角",
            "帮我玩2048",
        ] {
            assert!(
                !is_pure_stop_phrase(action),
                "expected follow-up action for {action:?}"
            );
        }
    }

    #[test]
    fn waveform_from_samples_bounds_and_scales_cleanly() {
        assert_eq!(waveform_from_samples(&[]), [0.0; 16]);
        let loud = vec![1.0f32; 320];
        let bars = waveform_from_samples(&loud);
        assert!(bars.iter().all(|&b| (b - 1.0).abs() < 1e-6));
    }
}
