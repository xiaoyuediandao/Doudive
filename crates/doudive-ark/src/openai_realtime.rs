//! Native full-duplex OpenAI Realtime API (`wss://api.openai.com/v1/realtime`, GA protocol).
//!
//! Designed for low-latency & weak-network operation over cross-border links:
//! - `TCP_NODELAY` (`disable_nagle = true`) eliminates 40–200ms small-packet stalls.
//! - Periodic 12s WebSocket `Ping` keepalive keeps proxy/NAT tunnels warm and tracks live RTT.
//! - Outbound 24 kHz PCM16 audio batches to ~60ms frames (3x less WS/TLS overhead on weak links).
//! - Single-frame atomic desktop snapshot replacement (`MAX_RETAINED_DESKTOP_FRAMES = 1`):
//!   each snapshot pairs the exact current screen JPEG with compact macOS foreground/AX metadata
//!   in ONE item and deletes the prior snapshot first, eliminating stale-frame hallucinations and
//!   cutting vision prefill latency & token cost by ~3x.

use crate::live_backend::{LatestVideoSlot, LiveToolCall};
use crate::types::parse_tool_call;
use anyhow::{Context, Result};
use base64::Engine as _;
use doudive_config::SecretKey;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use tracing::warn;

/// Single live desktop snapshot retained in server conversation history.
/// Replacing the prior snapshot on each turn guarantees 100% fresh visual grounding
/// and prevents multi-frame prefill bloat and stale-dialog hallucinations.
const MAX_RETAINED_DESKTOP_FRAMES: usize = 1;

/// ~60ms at 24 kHz mono PCM16 LE (24000 * 2 * 0.06 = 2880 bytes).
/// Reduces JSON/TLS framing overhead 3x on lossy/high-RTT links while keeping audio latency crisp.
const AUDIO_BATCH_BYTES: usize = 2_880;

/// Adaptive JPEG compression profile driven by measured connection RTT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveJpegProfile {
    pub max_width: u32,
    pub quality: u8,
}

impl AdaptiveJpegProfile {
    /// Scales image payload cleanly for weak/high-RTT links while preserving Retina readability
    /// on fast links (exact UI labels and coordinates are additionally supplied via `[AX_TREE]`).
    pub fn for_rtt_ms(rtt_ms: u64) -> Self {
        if rtt_ms == 0 || rtt_ms < 350 {
            Self {
                max_width: 1280,
                quality: 76,
            }
        } else if rtt_ms <= 900 {
            Self {
                max_width: 1088,
                quality: 68,
            }
        } else {
            Self {
                max_width: 960,
                quality: 58,
            }
        }
    }
}

/// Configuration for opening an OpenAI Realtime GA WebSocket session.
#[derive(Debug, Clone)]
pub struct OpenAiRealtimeConfig {
    pub base_url: String,
    pub model: String,
    pub instructions: String,
    pub tools: Vec<Value>,
    pub enable_audio_input: bool,
    /// When `false`, Server VAD commits user audio automatically on `SpeechStopped` while
    /// allowing the client to attach the exact current screen + AX snapshot immediately before
    /// issuing `response.create` (eliminates stale-frame races; also enables transcription-only ears).
    pub auto_create_response: bool,
    pub transcribe_model: String,
}

/// Inbound events decoded from an active OpenAI Realtime GA session.
#[derive(Debug, Clone)]
pub enum OpenAiRealtimeEvent {
    SessionReady,
    SpeechStarted,
    SpeechStopped,
    InputTranscript { text: String, is_final: bool },
    TextDelta(String),
    ToolCallReady(LiveToolCall),
    ResponseDone { status: String },
    Error(String),
    Closed(String),
}

enum OutboundMsg {
    AudioPcm24k(Vec<u8>),
    DesktopSnapshot {
        jpeg: Arc<Vec<u8>>,
        context: Option<String>,
        trigger_response: bool,
    },
    UserText {
        text: String,
        trigger_response: bool,
    },
    ToolOutput {
        call_id: String,
        output: String,
        trigger_response: bool,
    },
    TriggerResponse,
    CancelResponse,
    Close,
}

/// Cloneable full-duplex transport handle for OpenAI Realtime WebSocket sessions.
#[derive(Clone)]
pub struct OpenAiRealtimeTransport {
    cmd_tx: mpsc::UnboundedSender<OutboundMsg>,
    video: Arc<LatestVideoSlot>,
    rtt_ms: Arc<AtomicU64>,
}

impl OpenAiRealtimeTransport {
    /// Latest measured RTT (handshake or WS Ping/Pong) in milliseconds for adaptive compression.
    pub fn rtt_ms(&self) -> u64 {
        self.rtt_ms.load(Ordering::Relaxed)
    }

    /// Enqueues a raw desktop JPEG frame via latest-only backpressure slot.
    pub fn send_video_frame(&self, jpeg: Arc<Vec<u8>>) -> Result<()> {
        self.video.push(jpeg)
    }

    /// Atomically replaces the retained desktop frame with a fresh JPEG + optional live macOS
    /// foreground/AX context text, optionally pipelining `response.create` in the same burst.
    pub fn send_desktop_snapshot(
        &self,
        jpeg: Arc<Vec<u8>>,
        context: Option<String>,
        trigger_response: bool,
    ) -> Result<()> {
        self.cmd_tx
            .send(OutboundMsg::DesktopSnapshot {
                jpeg,
                context,
                trigger_response,
            })
            .map_err(|_| anyhow::anyhow!("OpenAI Realtime 通道已关闭"))
    }

    /// Streams raw 16 kHz mono f32 microphone audio (resampled to 24 kHz PCM16 LE).
    pub fn send_audio_f32_16k(&self, samples: &[f32]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let pcm24k = resample_16k_f32_to_24k_pcm16_le(samples);
        self.cmd_tx
            .send(OutboundMsg::AudioPcm24k(pcm24k))
            .map_err(|_| anyhow::anyhow!("OpenAI Realtime 通道已关闭"))
    }

    /// Injects a typed/steered user instruction into the live session and triggers a response.
    pub fn send_user_text(&self, text: impl Into<String>, trigger_response: bool) -> Result<()> {
        self.cmd_tx
            .send(OutboundMsg::UserText {
                text: text.into(),
                trigger_response,
            })
            .map_err(|_| anyhow::anyhow!("OpenAI Realtime 通道已关闭"))
    }

    /// Returns a desktop tool execution result back to the live session.
    pub fn send_tool_output(
        &self,
        call_id: impl Into<String>,
        output: impl Into<String>,
        trigger_response: bool,
    ) -> Result<()> {
        self.cmd_tx
            .send(OutboundMsg::ToolOutput {
                call_id: call_id.into(),
                output: output.into(),
                trigger_response,
            })
            .map_err(|_| anyhow::anyhow!("OpenAI Realtime 通道已关闭"))
    }

    /// Requests the model to generate its next reactive step based on the latest screen/state.
    pub fn trigger_response(&self) -> Result<()> {
        self.cmd_tx
            .send(OutboundMsg::TriggerResponse)
            .map_err(|_| anyhow::anyhow!("OpenAI Realtime 通道已关闭"))
    }

    /// Immediately cancels any in-flight generation (used on human barge-in / preemption).
    pub fn cancel_response(&self) {
        let _ = self.cmd_tx.send(OutboundMsg::CancelResponse);
    }

    /// Cleanly closes the WebSocket connection.
    pub fn close(&self) {
        self.video.close();
        let _ = self.cmd_tx.send(OutboundMsg::Close);
    }
}

pub struct OpenAiRealtimeSession {
    pub transport: OpenAiRealtimeTransport,
    pub events: mpsc::UnboundedReceiver<OpenAiRealtimeEvent>,
}

impl Drop for OpenAiRealtimeSession {
    fn drop(&mut self) {
        self.transport.close();
    }
}

/// Converts an HTTP(S) OpenAI base URL (e.g. `https://api.openai.com/v1`) into the
/// corresponding Realtime WebSocket URL (`wss://api.openai.com/v1/realtime?model=...`).
pub fn realtime_ws_url(base_url: &str, model: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        trimmed.to_owned()
    } else {
        format!("wss://{trimmed}")
    };
    format!("{ws_base}/realtime?model={}", model.trim())
}

/// Exact 2:3 linear resampler converting 16 kHz mono f32 samples into 24 kHz mono PCM16 LE bytes.
pub fn resample_16k_f32_to_24k_pcm16_le(input: &[f32]) -> Vec<u8> {
    if input.is_empty() {
        return Vec::new();
    }
    let out_samples = (input.len() * 3).div_ceil(2);
    let mut bytes = Vec::with_capacity(out_samples * 2);
    let push = |buf: &mut Vec<u8>, v: f32| {
        let clamped = v.clamp(-1.0, 1.0);
        let s = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&s.to_le_bytes());
    };
    let mut i = 0usize;
    while i < input.len() {
        let s0 = input[i];
        let s1 = *input.get(i + 1).unwrap_or(&s0);
        let s2 = *input.get(i + 2).unwrap_or(&s1);
        push(&mut bytes, s0);
        if i + 1 < input.len() {
            push(&mut bytes, s0 * (1.0 / 3.0) + s1 * (2.0 / 3.0));
            push(&mut bytes, s1 * (2.0 / 3.0) + s2 * (1.0 / 3.0));
        } else {
            push(&mut bytes, s0);
        }
        i += 2;
    }
    bytes
}

/// Builds the GA `session.update` client payload for OpenAI Realtime API.
pub fn build_session_update(config: &OpenAiRealtimeConfig) -> Value {
    let mut session = json!({
        "type": "realtime",
        "output_modalities": ["text"],
        "instructions": config.instructions,
        "tools": config.tools,
        "tool_choice": "auto",
    });
    if config.enable_audio_input {
        session["audio"] = json!({
            "input": {
                "format": {
                    "type": "audio/pcm",
                    "rate": 24000
                },
                "turn_detection": {
                    "type": "server_vad",
                    "threshold": 0.58,
                    "prefix_padding_ms": 200,
                    "silence_duration_ms": 280,
                    "create_response": config.auto_create_response,
                    "interrupt_response": true
                },
                "transcription": {
                    "model": config.transcribe_model
                }
            }
        });
    }
    json!({
        "type": "session.update",
        "session": session
    })
}

fn push_snapshot_messages(
    out: &mut Vec<Value>,
    frame_seq: &AtomicU64,
    live_frame_ids: &mut VecDeque<String>,
    jpeg: &[u8],
    context: Option<&str>,
    trigger_response: bool,
) {
    let b64 = base64::engine::general_purpose::STANDARD;
    let seq = frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
    let id = format!("df_{seq:06}");
    while live_frame_ids.len() >= MAX_RETAINED_DESKTOP_FRAMES {
        if let Some(old_id) = live_frame_ids.pop_front() {
            out.push(json!({
                "type": "conversation.item.delete",
                "item_id": old_id
            }));
        }
    }
    live_frame_ids.push_back(id.clone());
    let mut content = Vec::with_capacity(2);
    content.push(json!({
        "type": "input_image",
        "image_url": format!("data:image/jpeg;base64,{}", b64.encode(jpeg))
    }));
    if let Some(ctx) = context.map(str::trim).filter(|s| !s.is_empty()) {
        content.push(json!({
            "type": "input_text",
            "text": ctx
        }));
    }
    out.push(json!({
        "type": "conversation.item.create",
        "item": {
            "id": id,
            "type": "message",
            "role": "user",
            "content": content
        }
    }));
    if trigger_response {
        out.push(json!({ "type": "response.create" }));
    }
}

/// Opens an authenticated OpenAI Realtime GA WebSocket session with `TCP_NODELAY`,
/// sends `session.update`, and awaits confirmation (`session.updated`) before returning.
pub async fn connect(
    api_key: &SecretKey,
    config: OpenAiRealtimeConfig,
) -> Result<OpenAiRealtimeSession> {
    anyhow::ensure!(!api_key.is_empty(), "缺少 OPENAI_API_KEY");
    let url = realtime_ws_url(&config.base_url, &config.model);
    let mut request = url
        .into_client_request()
        .context("build OpenAI Realtime WebSocket request")?;
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", api_key.expose()))
            .context("invalid OpenAI Authorization header")?,
    );

    let (ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        connect_async_with_config(request, None, true),
    )
    .await
    .context("OpenAI Realtime WebSocket 连接超时")?
    .context("OpenAI Realtime WebSocket 连接失败")?;

    let (mut sink, mut stream) = ws.split();

    let update_sent_at = Instant::now();
    let update_payload = build_session_update(&config);
    sink.send(Message::Text(update_payload.to_string().into()))
        .await
        .context("发送 OpenAI Realtime session.update 失败")?;

    // Wait for `session.updated` (or fail fast on `error`) before starting media/tools.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let mut ready = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Some(frame) = tokio::time::timeout(remaining, stream.next())
            .await
            .context("等待 OpenAI Realtime 握手超时")?
        else {
            anyhow::bail!("OpenAI Realtime 在握手前关闭了连接");
        };
        let msg = frame.context("读取 OpenAI Realtime 握手消息失败")?;
        if let Some(text) = ws_text(msg)? {
            for ev in parse_server_event(&text) {
                match ev {
                    OpenAiRealtimeEvent::SessionReady => {
                        ready = true;
                        break;
                    }
                    OpenAiRealtimeEvent::Error(err) => {
                        anyhow::bail!("OpenAI Realtime 握手被拒: {err}");
                    }
                    _ => {}
                }
            }
            if ready {
                break;
            }
        }
    }
    anyhow::ensure!(ready, "OpenAI Realtime 握手未返回 session.updated");

    let initial_rtt_ms = (update_sent_at.elapsed().as_millis() as u64).max(1);
    let rtt_ms = Arc::new(AtomicU64::new(initial_rtt_ms));
    let ping_sent_ms = Arc::new(AtomicU64::new(0));
    let session_epoch = Instant::now();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<OutboundMsg>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<OpenAiRealtimeEvent>();
    let video = LatestVideoSlot::new();
    let video_writer = video.clone();
    let _ = ev_tx.send(OpenAiRealtimeEvent::SessionReady);

    // Outbound full-duplex writer with:
    // - 60ms audio batching (low weak-network packet overhead)
    // - 12s WebSocket Ping keepalive (warm TCP cwnd + live RTT tracking)
    // - Atomic single-frame desktop snapshot replacement
    let writer_ping_sent = ping_sent_ms.clone();
    tokio::spawn(async move {
        let b64 = base64::engine::general_purpose::STANDARD;
        let frame_seq = AtomicU64::new(0);
        let mut live_frame_ids: VecDeque<String> = VecDeque::new();
        let mut audio_buf: Vec<u8> = Vec::with_capacity(AUDIO_BATCH_BYTES * 2);
        let mut audio_flush = tokio::time::interval(Duration::from_millis(60));
        audio_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut keepalive = tokio::time::interval(Duration::from_secs(12));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        keepalive.tick().await; // consume immediate tick

        loop {
            let mut ws_msgs: Vec<Message> = Vec::new();
            let mut should_break = false;

            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(OutboundMsg::AudioPcm24k(pcm)) => {
                            audio_buf.extend_from_slice(&pcm);
                            if audio_buf.len() >= AUDIO_BATCH_BYTES {
                                let payload = json!({
                                    "type": "input_audio_buffer.append",
                                    "audio": b64.encode(&audio_buf),
                                });
                                audio_buf.clear();
                                ws_msgs.push(Message::Text(payload.to_string().into()));
                            }
                        }
                        Some(other) => {
                            // Flush any pending audio before control/snapshot/tool frames.
                            if !audio_buf.is_empty() {
                                let payload = json!({
                                    "type": "input_audio_buffer.append",
                                    "audio": b64.encode(&audio_buf),
                                });
                                audio_buf.clear();
                                ws_msgs.push(Message::Text(payload.to_string().into()));
                            }
                            let mut json_msgs: Vec<Value> = Vec::new();
                            match other {
                                OutboundMsg::DesktopSnapshot { jpeg, context, trigger_response } => {
                                    push_snapshot_messages(
                                        &mut json_msgs,
                                        &frame_seq,
                                        &mut live_frame_ids,
                                        jpeg.as_ref(),
                                        context.as_deref(),
                                        trigger_response,
                                    );
                                }
                                OutboundMsg::CancelResponse => {
                                    json_msgs.push(json!({ "type": "response.cancel" }));
                                }
                                OutboundMsg::TriggerResponse => {
                                    json_msgs.push(json!({ "type": "response.create" }));
                                }
                                OutboundMsg::UserText { text, trigger_response } => {
                                    json_msgs.push(json!({
                                        "type": "conversation.item.create",
                                        "item": {
                                            "type": "message",
                                            "role": "user",
                                            "content": [{ "type": "input_text", "text": text }]
                                        }
                                    }));
                                    if trigger_response {
                                        json_msgs.push(json!({ "type": "response.create" }));
                                    }
                                }
                                OutboundMsg::ToolOutput { call_id, output, trigger_response } => {
                                    json_msgs.push(json!({
                                        "type": "conversation.item.create",
                                        "item": {
                                            "type": "function_call_output",
                                            "call_id": call_id,
                                            "output": output
                                        }
                                    }));
                                    if trigger_response {
                                        json_msgs.push(json!({ "type": "response.create" }));
                                    }
                                }
                                OutboundMsg::Close => {
                                    ws_msgs.push(Message::Close(None));
                                    should_break = true;
                                }
                                OutboundMsg::AudioPcm24k(_) => unreachable!(),
                            }
                            for val in json_msgs {
                                ws_msgs.push(Message::Text(val.to_string().into()));
                            }
                        }
                        None => {
                            ws_msgs.push(Message::Close(None));
                            should_break = true;
                        }
                    }
                }
                _ = audio_flush.tick(), if !audio_buf.is_empty() => {
                    let payload = json!({
                        "type": "input_audio_buffer.append",
                        "audio": b64.encode(&audio_buf),
                    });
                    audio_buf.clear();
                    ws_msgs.push(Message::Text(payload.to_string().into()));
                }
                _ = keepalive.tick() => {
                    let now_ms = session_epoch.elapsed().as_millis() as u64;
                    writer_ping_sent.store(now_ms, Ordering::Relaxed);
                    ws_msgs.push(Message::Ping(now_ms.to_be_bytes().to_vec().into()));
                }
                frame = video_writer.next() => {
                    match frame {
                        Some(jpeg) => {
                            let mut json_msgs = Vec::with_capacity(2);
                            push_snapshot_messages(
                                &mut json_msgs,
                                &frame_seq,
                                &mut live_frame_ids,
                                jpeg.as_ref(),
                                None,
                                false,
                            );
                            for val in json_msgs {
                                ws_msgs.push(Message::Text(val.to_string().into()));
                            }
                        }
                        None => break,
                    }
                }
            }

            for msg in ws_msgs {
                if let Err(err) = sink.send(msg).await {
                    warn!(error = %err, "OpenAI Realtime send failed");
                    video_writer.close();
                    return;
                }
            }
            if should_break {
                break;
            }
        }
        video_writer.close();
    });

    // Inbound event reader with live Pong RTT measurement.
    let video_reader_close = video.clone();
    let reader_rtt = rtt_ms.clone();
    let reader_ping_sent = ping_sent_ms;
    tokio::spawn(async move {
        let mut close_reason = "连接已关闭".to_string();
        while let Some(item) = stream.next().await {
            match item {
                Ok(Message::Close(frame)) => {
                    if let Some(f) = frame {
                        close_reason = format!("WS {} {}", f.code, f.reason);
                    }
                    break;
                }
                Ok(Message::Pong(_)) => {
                    let sent = reader_ping_sent.load(Ordering::Relaxed);
                    if sent > 0 {
                        let now_ms = session_epoch.elapsed().as_millis() as u64;
                        let measured = now_ms.saturating_sub(sent).max(1);
                        reader_rtt.store(measured, Ordering::Relaxed);
                    }
                }
                Ok(msg) => match ws_text(msg) {
                    Ok(Some(text)) => {
                        for ev in parse_server_event(&text) {
                            if ev_tx.send(ev).is_err() {
                                video_reader_close.close();
                                return;
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        close_reason = e.to_string();
                        break;
                    }
                },
                Err(err) => {
                    close_reason = err.to_string();
                    break;
                }
            }
        }
        video_reader_close.close();
        let _ = ev_tx.send(OpenAiRealtimeEvent::Closed(close_reason));
    });

    Ok(OpenAiRealtimeSession {
        transport: OpenAiRealtimeTransport {
            cmd_tx,
            video,
            rtt_ms,
        },
        events: ev_rx,
    })
}

fn ws_text(msg: Message) -> Result<Option<String>> {
    match msg {
        Message::Text(t) => Ok(Some(t.to_string())),
        Message::Binary(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => Ok(None),
        Message::Close(frame) => {
            if let Some(f) = frame {
                anyhow::bail!("OpenAI Realtime 关闭: {} {}", f.code, f.reason);
            }
            anyhow::bail!("OpenAI Realtime 已关闭");
        }
    }
}

/// Decodes a server JSON frame from the OpenAI Realtime GA API.
pub fn parse_server_event(raw: &str) -> Vec<OpenAiRealtimeEvent> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let etype = val.get("type").and_then(Value::as_str).unwrap_or_default();
    let mut out = Vec::new();
    match etype {
        "session.updated" => out.push(OpenAiRealtimeEvent::SessionReady),
        "input_audio_buffer.speech_started" => out.push(OpenAiRealtimeEvent::SpeechStarted),
        "input_audio_buffer.speech_stopped" => out.push(OpenAiRealtimeEvent::SpeechStopped),
        "conversation.item.input_audio_transcription.delta" => {
            if let Some(delta) = val
                .get("delta")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                out.push(OpenAiRealtimeEvent::InputTranscript {
                    text: delta.to_owned(),
                    is_final: false,
                });
            }
        }
        "conversation.item.input_audio_transcription.completed" => {
            if let Some(transcript) = val
                .get("transcript")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push(OpenAiRealtimeEvent::InputTranscript {
                    text: transcript.to_owned(),
                    is_final: true,
                });
            }
        }
        "response.output_text.delta" | "response.text.delta" => {
            if let Some(delta) = val
                .get("delta")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                out.push(OpenAiRealtimeEvent::TextDelta(delta.to_owned()));
            }
        }
        "response.function_call_arguments.done" => {
            let call_id = val
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let name = val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let args_raw = val
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or("{}")
                .to_owned();
            if !name.is_empty() {
                match parse_tool_call(&name, &args_raw) {
                    Ok(action) => out.push(OpenAiRealtimeEvent::ToolCallReady(LiveToolCall {
                        id: call_id,
                        name,
                        arguments_raw: args_raw,
                        action,
                    })),
                    Err(err) => warn!(
                        tool = %name,
                        error = %err,
                        "ignored unparseable OpenAI Realtime tool call"
                    ),
                }
            }
        }
        "response.done" => {
            let status = val
                .pointer("/response/status")
                .and_then(Value::as_str)
                .unwrap_or("completed")
                .to_owned();
            out.push(OpenAiRealtimeEvent::ResponseDone { status });
        }
        "error" => {
            let code = val
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let msg = val
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("realtime error");
            // Ignore benign cancel/delete races when no response or item was active.
            if code != "response_cancel_not_active" && code != "item_delete_not_found" {
                out.push(OpenAiRealtimeEvent::Error(format!("{code}: {msg}")));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AgentAction;

    #[test]
    fn realtime_ws_url_handles_https_and_trailing_slashes() {
        assert_eq!(
            realtime_ws_url("https://api.openai.com/v1/", "gpt-realtime-2.1"),
            "wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1"
        );
        assert_eq!(
            realtime_ws_url("http://127.0.0.1:8080/v1", "gpt-realtime-2.1-mini"),
            "ws://127.0.0.1:8080/v1/realtime?model=gpt-realtime-2.1-mini"
        );
    }

    #[test]
    fn resample_16k_to_24k_produces_exact_three_halves_sample_ratio() {
        let input = vec![0.0f32, 0.5, -0.5, 1.0];
        let pcm = resample_16k_f32_to_24k_pcm16_le(&input);
        assert_eq!(pcm.len(), 6 * 2);
        let first = i16::from_le_bytes([pcm[0], pcm[1]]);
        assert_eq!(first, 0);
    }

    #[test]
    fn session_update_encodes_ga_realtime_audio_vad_and_tools() {
        let cfg = OpenAiRealtimeConfig {
            base_url: doudive_config::DEFAULT_OPENAI_BASE_URL.into(),
            model: "gpt-realtime-2.1".into(),
            instructions: "Desktop assistant".into(),
            tools: vec![json!({"type": "function", "name": "gui_keys"})],
            enable_audio_input: true,
            auto_create_response: false,
            transcribe_model: doudive_config::DEFAULT_OPENAI_TRANSCRIBE_MODEL.into(),
        };
        let payload = build_session_update(&cfg);
        assert_eq!(payload["type"], "session.update");
        assert_eq!(payload["session"]["type"], "realtime");
        assert_eq!(payload["session"]["output_modalities"], json!(["text"]));
        assert_eq!(
            payload["session"]["audio"]["input"]["format"]["rate"],
            24000
        );
        assert_eq!(
            payload["session"]["audio"]["input"]["turn_detection"]["type"],
            "server_vad"
        );
        assert_eq!(
            payload["session"]["audio"]["input"]["turn_detection"]["create_response"],
            false
        );
        assert_eq!(
            payload["session"]["audio"]["input"]["turn_detection"]["interrupt_response"],
            true
        );
        assert_eq!(
            payload["session"]["audio"]["input"]["transcription"]["model"],
            "gpt-4o-mini-transcribe"
        );
    }

    #[test]
    fn adaptive_jpeg_scales_down_on_weak_networks() {
        let fast = AdaptiveJpegProfile::for_rtt_ms(120);
        let mid = AdaptiveJpegProfile::for_rtt_ms(600);
        let weak = AdaptiveJpegProfile::for_rtt_ms(1500);
        assert!(fast.max_width > mid.max_width && mid.max_width > weak.max_width);
        assert!(fast.quality > mid.quality && mid.quality > weak.quality);
    }

    #[test]
    fn single_frame_snapshot_atomically_replaces_previous_item_and_attaches_context() {
        let seq = AtomicU64::new(0);
        let mut ids = VecDeque::new();
        let mut first = Vec::new();
        push_snapshot_messages(
            &mut first,
            &seq,
            &mut ids,
            b"jpg1",
            Some("[AX_TREE]"),
            false,
        );
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["type"], "conversation.item.create");
        assert_eq!(first[0]["item"]["content"].as_array().unwrap().len(), 2);

        let mut second = Vec::new();
        push_snapshot_messages(
            &mut second,
            &seq,
            &mut ids,
            b"jpg2",
            Some("[AX_TREE 2]"),
            true,
        );
        assert_eq!(second.len(), 3);
        assert_eq!(second[0]["type"], "conversation.item.delete");
        assert_eq!(second[0]["item_id"], "df_000001");
        assert_eq!(second[1]["type"], "conversation.item.create");
        assert_eq!(second[1]["item"]["id"], "df_000002");
        assert_eq!(second[2]["type"], "response.create");
        assert_eq!(ids.len(), 1);
    }

    #[test]
    fn parse_server_event_handles_barge_in_transcript_and_tool_call() {
        let barge = parse_server_event(r#"{"type":"input_audio_buffer.speech_started"}"#);
        assert!(matches!(barge[0], OpenAiRealtimeEvent::SpeechStarted));

        let tx = parse_server_event(
            r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"关闭浏览器"}"#,
        );
        assert!(matches!(
            &tx[0],
            OpenAiRealtimeEvent::InputTranscript { text, is_final: true } if text == "关闭浏览器"
        ));

        let call = parse_server_event(
            r#"{"type":"response.function_call_arguments.done","call_id":"call_1","name":"gui_keys","arguments":"{\"keys\":[\"right\",\"down\"],\"interval_ms\":70}"}"#,
        );
        match &call[0] {
            OpenAiRealtimeEvent::ToolCallReady(tc) => {
                assert_eq!(tc.id, "call_1");
                assert!(matches!(
                    &tc.action,
                    AgentAction::KeySequence { keys, .. } if keys == &vec!["right".to_string(), "down".to_string()]
                ));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Benign cancel race is ignored cleanly.
        assert!(parse_server_event(
            r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"no active response"}}"#
        )
        .is_empty());
    }
}
