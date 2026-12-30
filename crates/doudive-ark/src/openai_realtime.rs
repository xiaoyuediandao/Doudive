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
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    client_async_tls_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::{HeaderValue, Request},
        Message,
    },
    MaybeTlsStream, WebSocketStream,
};
use tracing::warn;

/// Default OpenAI true-streaming live transcription model (emits continuous incremental deltas
/// mid-sentence with `turn_detection: null` over WebRTC or `wss://.../realtime?intent=transcription`).
pub const DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL: &str = "gpt-live-transcribe";

/// Low-latency high-accuracy streaming Whisper transcription model (`gpt-realtime-whisper`)
/// supporting mid-speech incremental deltas plus explicit `input_audio_buffer.commit` completion.
pub const DEFAULT_OPENAI_WHISPER_TRANSCRIBE_MODEL: &str = "gpt-realtime-whisper";

/// Keeps mixed Chinese/English voice instructions in Simplified Chinese (avoiding Traditional drift)
/// while preserving English app names and technical terms verbatim.
pub const TRANSCRIBE_SIMPLIFIED_PROMPT: &str = "使用简体中文转写，保留英文应用名与技术术语原样。";

/// Single live desktop snapshot retained in server conversation history.
/// Replacing the prior snapshot on each turn guarantees 100% fresh visual grounding
/// and prevents multi-frame prefill bloat and stale-dialog hallucinations.
const MAX_RETAINED_DESKTOP_FRAMES: usize = 1;

/// ~20ms at 24 kHz mono PCM16 LE (24000 * 2 * 0.02 = 960 bytes).
/// Low tail latency paired with bounded drop-oldest buffering prevents weak-network backlog buildup.
const AUDIO_BATCH_BYTES: usize = 960;

/// Maximum queued audio frames (~500ms at 20ms/frame); older frames are dropped if the socket stalls
/// so voice never drifts seconds behind live speech on weak links.
const MAX_QUEUED_AUDIO_FRAMES: usize = 25;

/// Room for the entire 12s opening replay, even at 10ms per microphone callback.
const MAX_QUEUED_TRANSCRIPTION_FRAMES: usize = 2048;

/// Adaptive JPEG compression profile driven by measured connection RTT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveJpegProfile {
    pub max_width: u32,
    pub quality: u8,
}

impl AdaptiveJpegProfile {
    /// Scales image payload cleanly for weak/high-RTT links while preserving crisp small-icon &
    /// phone-mirroring precision on fast links (with IPv4-first RTT typically ~250-350ms).
    pub fn for_rtt_ms(rtt_ms: u64) -> Self {
        if rtt_ms == 0 || rtt_ms < 450 {
            Self {
                max_width: 1440,
                quality: 78,
            }
        } else if rtt_ms <= 900 {
            Self {
                max_width: 1200,
                quality: 70,
            }
        } else {
            Self {
                max_width: 960,
                quality: 60,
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
    /// When `true` and `tools` is non-empty, sets `tool_choice: "required"` so the Realtime model
    /// MUST emit a tool call (`gui_*` or `done(summary)`) instead of narrating planned actions in text.
    pub require_tool_call: bool,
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

pub(crate) enum OutboundMsg {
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
    CommitAudio,
    Close,
}

/// Bounded drop-oldest 16 kHz mono f32 audio queue for native WebRTC Opus encoding.
pub(crate) struct BoundedF32AudioQueue {
    queue: std::sync::Mutex<VecDeque<Vec<f32>>>,
    notify: tokio::sync::Notify,
}

impl BoundedF32AudioQueue {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: std::sync::Mutex::new(VecDeque::with_capacity(MAX_QUEUED_AUDIO_FRAMES)),
            notify: tokio::sync::Notify::new(),
        })
    }

    pub(crate) fn push(&self, chunk: Vec<f32>) {
        if let Ok(mut q) = self.queue.lock() {
            while q.len() >= MAX_QUEUED_AUDIO_FRAMES {
                q.pop_front();
            }
            q.push_back(chunk);
        }
        self.notify.notify_one();
    }

    pub(crate) fn drain_into(&self, out: &mut VecDeque<f32>, max_samples: usize) -> bool {
        let Ok(mut q) = self.queue.lock() else {
            return false;
        };
        let mut pulled = false;
        while let Some(front) = q.pop_front() {
            out.extend(front);
            pulled = true;
            if out.len() >= max_samples {
                break;
            }
        }
        pulled
    }

    pub(crate) async fn wait_for_audio(&self) {
        loop {
            if self.queue.lock().map(|q| !q.is_empty()).unwrap_or(false) {
                return;
            }
            self.notify.notified().await;
        }
    }
}

enum WsAudio {
    Pcm(Vec<u8>),
    Commit,
}

/// Manual transcription needs exact FIFO boundaries. Only the full-duplex stream
/// can replace stale frames with fresher audio when the socket stalls.
struct BoundedAudioQueue {
    queue: std::sync::Mutex<VecDeque<WsAudio>>,
    manual: bool,
    notify: tokio::sync::Notify,
}

impl BoundedAudioQueue {
    fn new(manual: bool) -> Arc<Self> {
        Arc::new(Self {
            queue: std::sync::Mutex::new(VecDeque::with_capacity(MAX_QUEUED_AUDIO_FRAMES)),
            manual,
            notify: tokio::sync::Notify::new(),
        })
    }

    fn push(&self, packet: WsAudio) -> Result<()> {
        let mut q = self
            .queue
            .lock()
            .map_err(|_| anyhow::anyhow!("音频队列不可用"))?;
        if self.manual {
            anyhow::ensure!(
                q.len() < MAX_QUEUED_TRANSCRIPTION_FRAMES,
                "实时转写音频积压"
            );
        } else if q.len() >= MAX_QUEUED_AUDIO_FRAMES {
            q.pop_front();
        }
        q.push_back(packet);
        drop(q);
        self.notify.notify_one();
        Ok(())
    }

    fn next_message(&self, max_bytes: usize) -> Option<Message> {
        let mut q = self.queue.lock().ok()?;
        let mut packet = q.pop_front()?;
        if let WsAudio::Pcm(pcm) = &mut packet {
            while pcm.len() < max_bytes {
                let Some(WsAudio::Pcm(next)) = q.front() else {
                    break;
                };
                pcm.extend_from_slice(next);
                q.pop_front();
            }
        }
        drop(q);
        let payload = match packet {
            WsAudio::Pcm(pcm) => json!({
                "type": "input_audio_buffer.append",
                "audio": base64::engine::general_purpose::STANDARD.encode(pcm),
            }),
            WsAudio::Commit => json!({ "type": "input_audio_buffer.commit" }),
        };
        Some(Message::Text(payload.to_string().into()))
    }

    async fn wait_for_audio(&self) {
        loop {
            if self.queue.lock().map(|q| !q.is_empty()).unwrap_or(false) {
                return;
            }
            self.notify.notified().await;
        }
    }
}

/// Cloneable full-duplex transport handle for OpenAI Realtime WebRTC or WebSocket sessions.
#[derive(Clone)]
pub struct OpenAiRealtimeTransport {
    cmd_tx: mpsc::UnboundedSender<OutboundMsg>,
    audio: Arc<BoundedAudioQueue>,
    webrtc_audio: Option<Arc<BoundedF32AudioQueue>>,
    video: Arc<LatestVideoSlot>,
    rtt_ms: Arc<AtomicU64>,
    is_webrtc: bool,
}

impl OpenAiRealtimeTransport {
    /// True when this session streams voice over native WebRTC UDP Opus + SCTP DataChannel.
    pub fn is_webrtc(&self) -> bool {
        self.is_webrtc
    }

    /// Latest measured RTT (handshake, ICE/DTLS, or WS Ping/Pong) in milliseconds.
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

    /// Streams raw 16 kHz mono f32 microphone audio (Opus 48 kHz over WebRTC UDP when active, or
    /// resampled 24 kHz PCM16 LE over WebSocket). Manual transcription fails on overflow.
    pub fn send_audio_f32_16k(&self, samples: &[f32]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        if self.cmd_tx.is_closed() {
            anyhow::bail!("OpenAI Realtime 通道已关闭");
        }
        if let Some(rtc_q) = &self.webrtc_audio {
            rtc_q.push(samples.to_vec());
            return Ok(());
        }
        let pcm24k = resample_16k_f32_to_24k_pcm16_le(samples);
        self.audio.push(WsAudio::Pcm(pcm24k))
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

    /// Flushes buffered audio and explicitly commits the current utterance buffer so
    /// `gpt-realtime-whisper` / `gpt-4o-transcribe` emits `completed` without artificial idle wait.
    pub fn commit_audio_buffer(&self) -> Result<()> {
        if self.audio.manual {
            anyhow::ensure!(!self.cmd_tx.is_closed(), "OpenAI Realtime 通道已关闭");
            return self.audio.push(WsAudio::Commit);
        }
        self.cmd_tx
            .send(OutboundMsg::CommitAudio)
            .map_err(|_| anyhow::anyhow!("OpenAI Realtime 通道已关闭"))
    }

    /// Cleanly closes the WebSocket connection.
    pub fn close(&self) {
        if self.audio.manual {
            if let Ok(mut queue) = self.audio.queue.lock() {
                queue.clear();
            }
        }
        self.video.close();
        let _ = self.cmd_tx.send(OutboundMsg::Close);
    }
}

pub struct OpenAiRealtimeSession {
    pub transport: OpenAiRealtimeTransport,
    pub events: mpsc::UnboundedReceiver<OpenAiRealtimeEvent>,
    alive: Arc<AtomicBool>,
}

impl OpenAiRealtimeSession {
    /// True while the background WebRTC or WebSocket loop is still connected.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn from_webrtc(
        cmd_tx: mpsc::UnboundedSender<OutboundMsg>,
        webrtc_audio: Arc<BoundedF32AudioQueue>,
        rtt_ms: Arc<AtomicU64>,
        events: mpsc::UnboundedReceiver<OpenAiRealtimeEvent>,
        alive: Arc<AtomicBool>,
    ) -> Self {
        Self {
            transport: OpenAiRealtimeTransport {
                cmd_tx,
                audio: BoundedAudioQueue::new(false),
                webrtc_audio: Some(webrtc_audio),
                video: LatestVideoSlot::new(),
                rtt_ms,
                is_webrtc: true,
            },
            events,
            alive,
        }
    }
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

/// Converts an HTTP(S) OpenAI base URL into the dedicated Realtime transcription endpoint
/// (`wss://api.openai.com/v1/realtime?intent=transcription`).
pub fn transcription_ws_url(base_url: &str) -> String {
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
    format!("{ws_base}/realtime?intent=transcription")
}

/// Builds the GA `session.update` payload for a dedicated Realtime transcription session.
/// Empirically verified: `gpt-live-transcribe` requires `"turn_detection": null` and streams
/// continuous incremental `conversation.item.input_audio_transcription.delta` fragments mid-speech.
pub fn build_transcription_session_update(transcribe_model: &str) -> Value {
    let lower = transcribe_model.to_ascii_lowercase();
    let is_whisper = lower.contains("whisper");
    let is_manual_or_live = lower.contains("live-transcribe") || lower.contains("realtime-whisper");
    let turn_detection = if is_manual_or_live {
        Value::Null
    } else {
        json!({
            "type": "server_vad",
            "threshold": 0.58,
            "prefix_padding_ms": 200,
            "silence_duration_ms": 280
        })
    };
    let transcription = if is_whisper {
        json!({ "model": transcribe_model })
    } else {
        json!({
            "model": transcribe_model,
            "prompt": TRANSCRIBE_SIMPLIFIED_PROMPT
        })
    };
    json!({
        "type": "session.update",
        "session": {
            "type": "transcription",
            "audio": {
                "input": {
                    "format": {
                        "type": "audio/pcm",
                        "rate": 24000
                    },
                    "noise_reduction": {
                        "type": "near_field"
                    },
                    "transcription": transcription,
                    "turn_detection": turn_detection
                }
            }
        }
    })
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
    let mut clean_tools = config.tools.clone();
    // Strip the turn-based `final` shortcut flag so Realtime sessions terminate
    // exclusively on explicit `done(...)` or user interruption.
    for tool in &mut clean_tools {
        if let Some(props) = tool
            .pointer_mut("/parameters/properties")
            .and_then(Value::as_object_mut)
        {
            props.remove("final");
        }
    }
    let tool_choice = if config.require_tool_call && !clean_tools.is_empty() {
        "required"
    } else {
        "auto"
    };
    let mut session = json!({
        "type": "realtime",
        "output_modalities": ["text"],
        "instructions": config.instructions,
        "tools": clean_tools,
        "tool_choice": tool_choice,
    });
    if config.enable_audio_input {
        session["audio"] = json!({
            "input": {
                "format": {
                    "type": "audio/pcm",
                    "rate": 24000
                },
                "noise_reduction": {
                    "type": "near_field"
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
    let url = realtime_ws_url(&config.base_url, &config.model);
    let update_payload = build_session_update(&config);
    connect_with_payload(api_key, &url, update_payload).await
}

/// Opens a dedicated OpenAI Realtime transcription WebSocket (`?intent=transcription`)
/// powered by `gpt-live-transcribe` (true mid-sentence incremental delta streaming with
/// `turn_detection: null`) or a fallback OpenAI transcription model.
pub async fn connect_live_transcription(
    api_key: &SecretKey,
    base_url: &str,
    transcribe_model: &str,
) -> Result<OpenAiRealtimeSession> {
    let url = transcription_ws_url(base_url);
    let update_payload = build_transcription_session_update(transcribe_model);
    connect_with_payload(api_key, &url, update_payload).await
}

/// Connects a `TCP_NODELAY` WebSocket prioritizing IPv4 addresses ahead of IPv6 so dual-stack
/// proxy/Fake-IP setups (e.g. `198.18.x.x` + `::ffff:198.18.x.x`) avoid IPv6 connect stalls.
pub(crate) async fn connect_ws_fast(
    request: Request<()>,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let uri = request.uri();
    let host = uri
        .host()
        .context("WebSocket URL 缺少主机名")?
        .trim_matches(|c| c == '[' || c == ']');
    let port = uri.port_u16().unwrap_or_else(|| {
        if uri.scheme_str() == Some("ws") {
            80
        } else {
            443
        }
    });
    let mut addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .context("解析 WebSocket 主机名失败")?
        .collect();
    anyhow::ensure!(!addrs.is_empty(), "未解析到 WebSocket 目标地址");
    addrs.sort_by_key(|a| u8::from(a.is_ipv6()));

    // One dropped SYN must not consume the entire handshake budget.
    // Race only TCP dials to distinct DNS results. TLS, Authorization
    // and the API request go to exactly one winning connection.
    addrs.dedup();
    let mut addresses = addrs.into_iter();
    let mut pending = futures_util::stream::FuturesUnordered::new();
    let first_addr = addresses.next().context("未解析到 WebSocket 目标地址")?;
    pending.push(TcpStream::connect(first_addr));
    let mut delay = tokio::time::Instant::now() + Duration::from_millis(160);
    let tcp = loop {
        tokio::select! {
            biased;
            Some(result)=pending.next()=>match result {
                Ok(s)=>break s,
                Err(err) if pending.is_empty() && addresses.len()==0=>return Err(err).context("WebSocket TCP 连接失败"),
                Err(_)=>{delay=tokio::time::Instant::now();}
            },
            _=tokio::time::sleep_until(delay), if addresses.len()>0 && pending.len()<3=>{
                if let Some(addr) = addresses.next() {
                    pending.push(TcpStream::connect(addr));
                }
                delay=tokio::time::Instant::now()+Duration::from_millis(160);
            }
        }
    };
    drop(pending);
    let _ = tcp.set_nodelay(true);
    let (ws, _) = client_async_tls_with_config(request, tcp, None, None)
        .await
        .context("WebSocket TLS 握手失败")?;
    Ok(ws)
}

async fn connect_with_payload(
    api_key: &SecretKey,
    url: &str,
    update_payload: Value,
) -> Result<OpenAiRealtimeSession> {
    anyhow::ensure!(!api_key.is_empty(), "缺少 OPENAI_API_KEY");
    let mut request = url
        .into_client_request()
        .context("build OpenAI Realtime WebSocket request")?;
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", api_key.expose()))
            .context("invalid OpenAI Authorization header")?,
    );

    let connect_t0 = Instant::now();
    let ws = tokio::time::timeout(Duration::from_secs(15), connect_ws_fast(request))
        .await
        .context("OpenAI Realtime WebSocket 连接超时")?
        .context("OpenAI Realtime WebSocket 连接失败")?;
    // Measure actual TCP+TLS+WS upgrade latency (typically ~140-350ms), NOT server session init
    // time (~2.2-2.8s), so frame #1 uses accurate RTT-adaptive JPEG quality instead of degrading.
    let initial_rtt_ms = (connect_t0.elapsed().as_millis() as u64 / 2).max(1);

    let (mut sink, mut stream) = ws.split();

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

    let rtt_ms = Arc::new(AtomicU64::new(initial_rtt_ms));
    let ping_sent_ms = Arc::new(AtomicU64::new(0));
    let session_epoch = Instant::now();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<OutboundMsg>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<OpenAiRealtimeEvent>();
    let manual = update_payload["session"]["type"] == "transcription"
        && update_payload
            .pointer("/session/audio/input/turn_detection")
            .is_some_and(Value::is_null);
    let audio = BoundedAudioQueue::new(manual);
    let audio_writer = audio.clone();
    let video = LatestVideoSlot::new();
    let video_writer = video.clone();
    let _ = ev_tx.send(OpenAiRealtimeEvent::SessionReady);

    // Outbound full-duplex writer with:
    // - Strict priority: control commands & 20ms bounded audio ALWAYS preempt image uploads
    // - Immediate initial Ping + 12s WebSocket Ping keepalive for accurate RTT & warm TCP cwnd
    // - Atomic single-frame desktop snapshot replacement
    let writer_ping_sent = ping_sent_ms.clone();
    tokio::spawn(async move {
        let frame_seq = AtomicU64::new(0);
        let mut live_frame_ids: VecDeque<String> = VecDeque::new();
        let mut keepalive = tokio::time::interval(Duration::from_secs(12));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // Send an immediate post-handshake Ping to calibrate true wire RTT right away.
        let init_ping_ms = session_epoch.elapsed().as_millis() as u64;
        writer_ping_sent.store(init_ping_ms.max(1), Ordering::Relaxed);
        let _ = sink
            .send(Message::Ping(init_ping_ms.to_be_bytes().to_vec().into()))
            .await;
        keepalive.tick().await;

        loop {
            let mut ws_msgs: Vec<Message> = Vec::new();
            let mut should_break = false;

            tokio::select! {
                biased;
                _ = audio_writer.wait_for_audio() => {
                    if let Some(msg) = audio_writer.next_message(AUDIO_BATCH_BYTES) {
                        ws_msgs.push(msg);
                    }
                }
                cmd = cmd_rx.recv() => {
                    while let Some(msg) = audio_writer.next_message(AUDIO_BATCH_BYTES * 4) {
                        ws_msgs.push(msg);
                    }
                    match cmd {
                        Some(other) => {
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
                                OutboundMsg::CommitAudio => {
                                    json_msgs.push(json!({ "type": "input_audio_buffer.commit" }));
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
                _ = keepalive.tick() => {
                    let now_ms = (session_epoch.elapsed().as_millis() as u64).max(1);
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
    let alive = Arc::new(AtomicBool::new(true));
    let reader_alive = alive.clone();
    let video_reader_close = video.clone();
    let reader_rtt = rtt_ms.clone();
    let reader_ping_sent = ping_sent_ms;
    tokio::spawn(async move {
        let mut transcripts = manual.then(ManualTranscripts::default);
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
                        for ev in parse_ws_event(&text, transcripts.as_mut()) {
                            if ev_tx.send(ev).is_err() {
                                reader_alive.store(false, Ordering::Release);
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
        reader_alive.store(false, Ordering::Release);
        video_reader_close.close();
        let _ = ev_tx.send(OpenAiRealtimeEvent::Closed(close_reason));
    });

    Ok(OpenAiRealtimeSession {
        transport: OpenAiRealtimeTransport {
            cmd_tx,
            audio,
            webrtc_audio: None,
            video,
            rtt_ms,
            is_webrtc: false,
        },
        events: ev_rx,
        alive,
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

/// Commit acknowledgements define speaking order. Transcription jobs can finish
/// out of order, and every job, even an empty one, owns one pointing snapshot.
#[derive(Default)]
struct ManualTranscripts {
    identified: bool,
    pending: VecDeque<(String, Option<String>)>,
    retired: VecDeque<String>,
}

impl ManualTranscripts {
    fn committed(&mut self, id: &str) {
        if !id.is_empty() && !self.pending.iter().any(|(known, _)| known == id) {
            self.identified = true;
            self.pending.push_back((id.to_owned(), None));
        }
    }

    fn finish(&mut self, id: Option<&str>, transcript: &str) -> Vec<OpenAiRealtimeEvent> {
        let mut out = Vec::new();
        if let Some(id) = id.filter(|_| self.identified) {
            let Some((_, slot)) = self
                .pending
                .iter_mut()
                .find(|(known, slot)| slot.is_none() && (id.is_empty() || known == id))
            else {
                return out; // Late or duplicate final. Never consume the next utterance.
            };
            *slot = Some(transcript.to_owned());
        } else {
            // No acknowledgement on legacy proxies, or a rejected commit that
            // takes the place of an acknowledgement without creating an item.
            self.pending.push_back((
                id.unwrap_or_default().to_owned(),
                Some(transcript.to_owned()),
            ));
        }
        while let Some(text) = self.pending.front_mut().and_then(|(_, slot)| slot.take()) {
            if let Some((id, _)) = self.pending.pop_front().filter(|(id, _)| !id.is_empty()) {
                self.retired.push_front(id);
                self.retired.truncate(32);
            }
            out.push(OpenAiRealtimeEvent::InputTranscript {
                text,
                is_final: true,
            });
        }
        out
    }
}

/// Decodes a server JSON frame from the OpenAI Realtime GA API.
pub fn parse_server_event(raw: &str) -> Vec<OpenAiRealtimeEvent> {
    parse_ws_event(raw, None)
}

fn parse_ws_event(raw: &str, manual: Option<&mut ManualTranscripts>) -> Vec<OpenAiRealtimeEvent> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let etype = val.get("type").and_then(Value::as_str).unwrap_or_default();
    let mut out = Vec::new();
    let item_id = val["item_id"].as_str().unwrap_or_default();
    // A proxy can replay a completed item, including its acknowledgement and
    // partial deltas, after a new turn has already begun.
    if !item_id.is_empty()
        && manual
            .as_ref()
            .is_some_and(|turns| turns.retired.iter().any(|known| known == item_id))
    {
        return out;
    }
    match etype {
        "session.updated" => out.push(OpenAiRealtimeEvent::SessionReady),
        "input_audio_buffer.committed" => {
            if let Some(turns) = manual {
                turns.committed(item_id);
            }
        }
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
        "conversation.item.input_audio_transcription.completed"
        | "conversation.item.input_audio_transcription.failed" => {
            let transcript = if etype.ends_with(".failed") {
                ""
            } else {
                val["transcript"].as_str().unwrap_or_default().trim()
            };
            if let Some(turns) = manual {
                return turns.finish(Some(item_id), transcript);
            }
            if !transcript.is_empty() {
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
            if code == "input_audio_buffer_commit_empty" {
                if let Some(turns) = manual.filter(|turns| turns.identified) {
                    return turns.finish(None, "");
                }
            }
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
        assert_eq!(
            transcription_ws_url("https://api.openai.com/v1/"),
            "wss://api.openai.com/v1/realtime?intent=transcription"
        );
    }

    #[test]
    fn live_transcription_session_update_disables_vad_for_gpt_live_transcribe() {
        let live = build_transcription_session_update(DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL);
        assert_eq!(live["session"]["type"], "transcription");
        assert_eq!(
            live["session"]["audio"]["input"]["transcription"]["model"],
            "gpt-live-transcribe"
        );
        assert!(live["session"]["audio"]["input"]["turn_detection"].is_null());

        let whisper = build_transcription_session_update(DEFAULT_OPENAI_WHISPER_TRANSCRIBE_MODEL);
        assert_eq!(whisper["session"]["type"], "transcription");
        assert_eq!(
            whisper["session"]["audio"]["input"]["transcription"]["model"],
            "gpt-realtime-whisper"
        );
        assert!(whisper["session"]["audio"]["input"]["transcription"]
            .get("prompt")
            .is_none());
        assert!(whisper["session"]["audio"]["input"]["turn_detection"].is_null());

        let vad = build_transcription_session_update("gpt-4o-mini-transcribe");
        assert_eq!(
            vad["session"]["audio"]["input"]["turn_detection"]["type"],
            "server_vad"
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

    #[tokio::test]
    async fn manual_transcription_replays_the_opening_and_keeps_commit_boundaries() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/v1", listener.local_addr()?);
        let key = SecretKey::new("loopback");
        let accept = async {
            let mut peer = tokio_tungstenite::accept_async(listener.accept().await?.0).await?;
            let update = peer.next().await.context("missing session.update")??;
            assert!(update.to_text()?.contains("session.update"));
            peer.send(Message::Text(r#"{"type":"session.updated"}"#.into()))
                .await?;
            Ok::<_, anyhow::Error>(peer)
        };
        let (mut session, mut peer) = tokio::try_join!(
            connect_live_transcription(&key, &url, DEFAULT_OPENAI_WHISPER_TRANSCRIBE_MODEL),
            accept
        )?;

        // No yield between the two turns. The first ends on half a WS batch.
        let mut expected = Vec::new();
        for (amplitude, count) in [(0.25, 1199), (-0.5, 33)] {
            let frame = [amplitude; 160];
            for _ in 0..count {
                session.transport.send_audio_f32_16k(&frame)?;
            }
            session.transport.commit_audio_buffer()?;
            expected.push(resample_16k_f32_to_24k_pcm16_le(&frame).repeat(count));
        }

        tokio::time::timeout(Duration::from_secs(5), async {
            for pcm in expected {
                let mut received = Vec::new();
                loop {
                    let frame = peer.next().await.context("missing commit")??;
                    let Some(text) = ws_text(frame)? else { continue };
                    let message: Value = serde_json::from_str(&text)?;
                    if message["type"] == "input_audio_buffer.commit" {
                        break;
                    }
                    assert_eq!(message["type"], "input_audio_buffer.append");
                    received.extend(base64::engine::general_purpose::STANDARD.decode(
                        message["audio"].as_str().context("missing audio")?,
                    )?);
                }
                assert_eq!(received.len(), pcm.len());
                assert!(received == pcm, "audio crossed commit boundary");
            }

            for frame in [
                r#"{"type":"input_audio_buffer.committed","item_id":"a"}"#,
                r#"{"type":"input_audio_buffer.committed","item_id":"b"}"#,
                r#"{"type":"conversation.item.input_audio_transcription.delta","item_id":"b","delta":"停"}"#,
                r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"b","transcript":"第二句"}"#,
                r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"a","transcript":"  "}"#,
            ] {
                peer.send(Message::Text(frame.into())).await?;
            }
            assert!(matches!(session.events.recv().await, Some(OpenAiRealtimeEvent::SessionReady)));
            for expected in [("停", false), ("", true), ("第二句", true)] {
                let Some(OpenAiRealtimeEvent::InputTranscript { text, is_final }) =
                    session.events.recv().await
                else {
                    anyhow::bail!("missing transcript");
                };
                assert_eq!((text.as_str(), is_final), expected);
            }
            Ok::<_, anyhow::Error>(())
        }).await?
    }

    #[test]
    fn rejected_and_failed_commits_consume_exactly_one_slot() {
        let mut turns = ManualTranscripts::default();
        let mut parse = |s| parse_ws_event(s, Some(&mut turns));
        let ack = r#"{"type":"input_audio_buffer.committed","item_id":"a"}"#;
        let failed =
            r#"{"type":"conversation.item.input_audio_transcription.failed","item_id":"a"}"#;
        assert!(parse(ack).is_empty());
        assert!(parse(ack).is_empty());
        assert!(
            parse(r#"{"type":"error","error":{"code":"input_audio_buffer_commit_empty"}}"#)
                .is_empty()
        );
        assert!(parse(r#"{"type":"input_audio_buffer.committed","item_id":"b"}"#).is_empty());
        let empty = parse(failed);
        assert_eq!(empty.len(), 2);
        assert!(empty.iter().all(|event| matches!(event,
            OpenAiRealtimeEvent::InputTranscript { text, is_final: true } if text.is_empty())));
        assert!(parse(ack).is_empty());
        assert!(parse(failed).is_empty());
        let last = parse(
            r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"b","transcript":"下一句"}"#,
        );
        assert!(matches!(last.as_slice(),
            [OpenAiRealtimeEvent::InputTranscript { text, is_final: true }] if text == "下一句"));
    }

    #[test]
    fn manual_proxy_without_acknowledgements_preserves_empty_finals_and_filters_replays() {
        let mut turns = ManualTranscripts::default();
        let mut parse = |s| parse_ws_event(s, Some(&mut turns));
        let empty = parse(r#"{"type":"conversation.item.input_audio_transcription.completed"}"#);
        assert!(matches!(empty.as_slice(),
            [OpenAiRealtimeEvent::InputTranscript { text, is_final: true }] if text.is_empty()));
        let done = r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"a","transcript":"打开"}"#;
        assert_eq!(parse(done).len(), 1);
        assert!(parse(done).is_empty());
        let stale = r#"{"type":"conversation.item.input_audio_transcription.delta","item_id":"a","delta":"停"}"#;
        assert!(parse(stale).is_empty());
    }

    #[test]
    fn manual_audio_backpressure_refuses_truncation_without_changing_duplex_policy() {
        let manual = BoundedAudioQueue::new(true);
        let duplex = BoundedAudioQueue::new(false);
        for _ in 0..MAX_QUEUED_TRANSCRIPTION_FRAMES {
            manual.push(WsAudio::Pcm(vec![1])).unwrap();
            duplex.push(WsAudio::Pcm(vec![1])).unwrap();
        }
        assert!(manual.push(WsAudio::Commit).is_err());
        assert_eq!(
            manual.queue.lock().unwrap().len(),
            MAX_QUEUED_TRANSCRIPTION_FRAMES
        );
        assert_eq!(duplex.queue.lock().unwrap().len(), MAX_QUEUED_AUDIO_FRAMES);
    }

    #[test]
    fn session_update_encodes_ga_realtime_audio_vad_and_tools() {
        let cfg = OpenAiRealtimeConfig {
            base_url: doudive_config::DEFAULT_OPENAI_BASE_URL.into(),
            model: "gpt-realtime-2.1".into(),
            instructions: "Desktop assistant".into(),
            tools: vec![json!({
                "type": "function",
                "name": "gui_keys",
                "parameters": {"type": "object", "properties": {"keys": {"type": "array"}, "final": {"type": "boolean"}}}
            })],
            enable_audio_input: true,
            auto_create_response: false,
            require_tool_call: true,
            transcribe_model: doudive_config::DEFAULT_OPENAI_TRANSCRIBE_MODEL.into(),
        };
        let payload = build_session_update(&cfg);
        assert_eq!(payload["type"], "session.update");
        assert_eq!(payload["session"]["type"], "realtime");
        assert_eq!(payload["session"]["tool_choice"], "required");
        assert!(payload["session"]["tools"][0]["parameters"]["properties"]["final"].is_null());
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
            payload["session"]["audio"]["input"]["noise_reduction"]["type"],
            "near_field"
        );
        assert_eq!(
            payload["session"]["audio"]["input"]["transcription"]["model"],
            "gpt-4o-mini-transcribe"
        );
    }

    #[test]
    fn transcription_session_update_enables_near_field_and_null_vad_for_live_model() {
        let live = build_transcription_session_update(DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL);
        assert_eq!(live["session"]["type"], "transcription");
        assert_eq!(
            live["session"]["audio"]["input"]["noise_reduction"]["type"],
            "near_field"
        );
        assert!(live["session"]["audio"]["input"]["turn_detection"].is_null());

        let turn = build_transcription_session_update("gpt-4o-mini-transcribe");
        assert_eq!(
            turn["session"]["audio"]["input"]["noise_reduction"]["type"],
            "near_field"
        );
        assert_eq!(
            turn["session"]["audio"]["input"]["turn_detection"]["type"],
            "server_vad"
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
