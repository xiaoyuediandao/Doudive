//! Native full-duplex OpenAI Realtime API (`wss://api.openai.com/v1/realtime`, GA protocol).
//!
//! Streams raw microphone PCM (resampled 16 kHz -> 24 kHz) + adaptive desktop JPEG frames
//! (`input_image`) + streaming desktop function calls (`gui_click`, `gui_keys`, `gui_hotkey`, ...)
//! over a single persistent bidirectional WebSocket with server VAD, instant barge-in
//! (`interrupt_response: true`), and sliding-window image item pruning to keep latency and cost low.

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
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use tracing::warn;

/// Maximum live desktop image items retained in server conversation history.
/// Older image items are deleted via `conversation.item.delete` to keep context fast & economical.
const MAX_RETAINED_DESKTOP_FRAMES: usize = 3;

/// Configuration for opening an OpenAI Realtime GA WebSocket session.
#[derive(Debug, Clone)]
pub struct OpenAiRealtimeConfig {
    pub base_url: String,
    pub model: String,
    pub instructions: String,
    pub tools: Vec<Value>,
    pub enable_audio_input: bool,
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
}

impl OpenAiRealtimeTransport {
    /// Enqueues the latest desktop JPEG frame (replaces any unsent older frame).
    pub fn send_video_frame(&self, jpeg: Arc<Vec<u8>>) -> Result<()> {
        self.video.push(jpeg)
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
                    "threshold": 0.55,
                    "prefix_padding_ms": 250,
                    "silence_duration_ms": 420,
                    "create_response": true,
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

/// Opens an authenticated OpenAI Realtime GA WebSocket session, sends `session.update`,
/// and awaits confirmation (`session.updated`) before returning.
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

    let (ws, _) = tokio::time::timeout(Duration::from_secs(15), connect_async(request))
        .await
        .context("OpenAI Realtime WebSocket 连接超时")?
        .context("OpenAI Realtime WebSocket 连接失败")?;

    let (mut sink, mut stream) = ws.split();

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

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<OutboundMsg>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<OpenAiRealtimeEvent>();
    let video = LatestVideoSlot::new();
    let video_writer = video.clone();
    let _ = ev_tx.send(OpenAiRealtimeEvent::SessionReady);

    // Outbound full-duplex writer with priority for audio/cancel/tool results + sliding image window.
    tokio::spawn(async move {
        let b64 = base64::engine::general_purpose::STANDARD;
        let frame_seq = AtomicU64::new(0);
        let mut live_frame_ids: VecDeque<String> = VecDeque::new();

        loop {
            let messages: Vec<Value> = tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(OutboundMsg::AudioPcm24k(pcm)) => vec![json!({
                            "type": "input_audio_buffer.append",
                            "audio": b64.encode(&pcm),
                        })],
                        Some(OutboundMsg::CancelResponse) => vec![json!({
                            "type": "response.cancel"
                        })],
                        Some(OutboundMsg::TriggerResponse) => vec![json!({
                            "type": "response.create"
                        })],
                        Some(OutboundMsg::UserText { text, trigger_response }) => {
                            let mut v = vec![json!({
                                "type": "conversation.item.create",
                                "item": {
                                    "type": "message",
                                    "role": "user",
                                    "content": [{ "type": "input_text", "text": text }]
                                }
                            })];
                            if trigger_response {
                                v.push(json!({ "type": "response.create" }));
                            }
                            v
                        }
                        Some(OutboundMsg::ToolOutput { call_id, output, trigger_response }) => {
                            let mut v = vec![json!({
                                "type": "conversation.item.create",
                                "item": {
                                    "type": "function_call_output",
                                    "call_id": call_id,
                                    "output": output
                                }
                            })];
                            if trigger_response {
                                v.push(json!({ "type": "response.create" }));
                            }
                            v
                        }
                        Some(OutboundMsg::Close) | None => {
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                    }
                }
                frame = video_writer.next() => {
                    match frame {
                        Some(jpeg) => {
                            let seq = frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
                            let id = format!("df_{seq:06}");
                            let mut v = Vec::with_capacity(2);
                            // Trim oldest retained desktop frame to bound context & token spend.
                            while live_frame_ids.len() >= MAX_RETAINED_DESKTOP_FRAMES {
                                if let Some(old_id) = live_frame_ids.pop_front() {
                                    v.push(json!({
                                        "type": "conversation.item.delete",
                                        "item_id": old_id
                                    }));
                                }
                            }
                            live_frame_ids.push_back(id.clone());
                            v.push(json!({
                                "type": "conversation.item.create",
                                "item": {
                                    "id": id,
                                    "type": "message",
                                    "role": "user",
                                    "content": [{
                                        "type": "input_image",
                                        "image_url": format!("data:image/jpeg;base64,{}", b64.encode(jpeg.as_ref()))
                                    }]
                                }
                            }));
                            v
                        }
                        None => break,
                    }
                }
            };
            for msg in messages {
                if let Err(err) = sink.send(Message::Text(msg.to_string().into())).await {
                    warn!(error = %err, "OpenAI Realtime send failed");
                    video_writer.close();
                    return;
                }
            }
        }
        video_writer.close();
    });

    // Inbound event reader.
    let video_reader_close = video.clone();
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
        transport: OpenAiRealtimeTransport { cmd_tx, video },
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
            // Ignore benign cancel races when no response was active.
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
    use crate::tools::{build_system_prompt, skydive_tools_schema};
    use crate::types::AgentAction;
    use doudive_config::OperatingMode;

    #[test]
    fn builds_ga_session_update_and_ws_url() {
        assert_eq!(
            realtime_ws_url("https://api.openai.com/v1/", "gpt-realtime-2.1"),
            "wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1"
        );
        assert_eq!(
            realtime_ws_url("http://127.0.0.1:8080/v1", "gpt-realtime-2.1-mini"),
            "ws://127.0.0.1:8080/v1/realtime?model=gpt-realtime-2.1-mini"
        );

        let cfg = OpenAiRealtimeConfig {
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-realtime-2.1".into(),
            instructions: build_system_prompt(OperatingMode::Live, ""),
            tools: skydive_tools_schema(OperatingMode::Live),
            enable_audio_input: true,
            transcribe_model: "gpt-4o-mini-transcribe".into(),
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
            payload["session"]["audio"]["input"]["turn_detection"]["interrupt_response"],
            true
        );
        assert_eq!(
            payload["session"]["audio"]["input"]["transcription"]["model"],
            "gpt-4o-mini-transcribe"
        );
    }

    #[test]
    fn resamples_16k_to_24k_exact_ratio_and_decodes_events() {
        // 320 samples (20ms @ 16kHz) -> 480 samples (20ms @ 24kHz) -> 960 bytes PCM16 LE
        let pcm = resample_16k_f32_to_24k_pcm16_le(&vec![0.5f32; 320]);
        assert_eq!(pcm.len(), 480 * 2);

        let tool_ev = json!({
            "type": "response.function_call_arguments.done",
            "call_id": "call_99",
            "name": "gui_keys",
            "arguments": "{\"keys\":[\"left\",\"down\"],\"interval_ms\":40}"
        })
        .to_string();
        let events = parse_server_event(&tool_ev);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            OpenAiRealtimeEvent::ToolCallReady(LiveToolCall {
                id,
                action: AgentAction::KeySequence { keys, interval_ms: 40, .. },
                ..
            }) if id == "call_99" && keys == &["left", "down"]
        ));

        let barge = parse_server_event(r#"{"type":"input_audio_buffer.speech_started"}"#);
        assert!(matches!(
            barge.as_slice(),
            [OpenAiRealtimeEvent::SpeechStarted]
        ));

        let tx = parse_server_event(
            r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"关闭浏览器"}"#,
        );
        assert!(matches!(
            tx.as_slice(),
            [OpenAiRealtimeEvent::InputTranscript { text, is_final: true }] if text == "关闭浏览器"
        ));

        // Benign race errors are silenced cleanly.
        assert!(parse_server_event(
            r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"none"}}"#
        )
        .is_empty());
    }
}
