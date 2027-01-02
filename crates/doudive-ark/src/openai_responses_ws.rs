//! Persistent WebSocket Mode client for OpenAI's Responses API (`wss://api.openai.com/v1/responses`).
//!
//! Empirically verified on `gpt-6.1-terra`:
//! - Maintains a single `TCP_NODELAY` persistent WebSocket connection across multi-step tool loops,
//!   eliminating per-turn HTTP POST overhead and cold TLS stalls.
//! - Supports zero-token pre-warming (`"generate": false`, `"store": false`, `"input": []`) so
//!   instructions and tools are cached on the connection before the user even finishes speaking.
//! - Chains incremental tool outputs and fresh desktop frames via `previous_response_id` inside
//!   connection memory (`store: false`, Zero Data Retention compatible) while streaming the exact
//!   same `StreamEvent::ToolCallReady` / `TextDelta` / `TurnCompletion` types as HTTP SSE.

use crate::openai_realtime::connect_ws_fast;
use crate::responses::{
    build_turn_body, error_code, extract_output_text, openai_prompt_cache_key, parse_service_tier,
    parse_usage, prune_skydive_compact_tools, set_speed_for_openai, InferenceOptions,
    ResponsesTurnRequest, ToolStream,
};
use crate::tools::{build_system_prompt, skydive_tools_schema};
use crate::types::{StreamEvent, TokenUsage, TurnCompletion};
use anyhow::{Context, Result};
use base64::Engine;
use doudive_config::{ModelSpeed, OperatingMode, SecretKey};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Message};

static WS_CONN_EPOCH: AtomicU64 = AtomicU64::new(1);
const MAX_CARRYOVER_FRAMES: usize = 64;

/// Converts an OpenAI HTTP(S) base URL (e.g. `https://api.openai.com/v1`) into the
/// corresponding Responses WebSocket Mode URL (`wss://api.openai.com/v1/responses`).
pub fn responses_ws_url(base_url: &str) -> String {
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
    format!("{ws_base}/responses")
}

/// Builds a zero-token pre-warm `response.create` (`generate: false`) frame for Responses WS mode.
pub fn build_prewarm_payload(
    base_url: &str,
    model: &str,
    mode: OperatingMode,
    custom_instructions: &str,
    speed: ModelSpeed,
    options: InferenceOptions,
) -> Value {
    build_prewarm_payload_with_tools(
        base_url,
        model,
        mode,
        custom_instructions,
        Vec::new(),
        speed,
        options,
    )
}

/// Builds a zero-token pre-warm `response.create` (`generate: false`) frame with explicit
/// `extra_tools` (e.g. `record_intent` in Eco mode) using the exact same compact tool pruning,
/// `configure_tools` order, and `prompt_cache_key` as `build_turn_body` so Turn 1 achieves
/// 100% prefix KV cache hits.
pub fn build_prewarm_payload_with_tools(
    base_url: &str,
    model: &str,
    mode: OperatingMode,
    custom_instructions: &str,
    extra_tools: Vec<Value>,
    speed: ModelSpeed,
    options: InferenceOptions,
) -> Value {
    let mut tools = skydive_tools_schema(mode);
    tools.extend(extra_tools);
    if options.skydive_compact_tools && !options.read_article && !options.single_marker {
        prune_skydive_compact_tools(&mut tools);
    }
    options.configure_tools(&mut tools);
    let cache_key = openai_prompt_cache_key(model, custom_instructions, &tools);
    let mut body = if options.skydive_compact_tools && !custom_instructions.trim().is_empty() {
        json!({
            "type": "response.create",
            "model": model,
            "store": false,
            "generate": false,
            "prompt_cache_key": cache_key,
            "tools": tools,
            "input": [{
                "type": "message",
                "role": "system",
                "content": [{ "type": "input_text", "text": custom_instructions.trim() }]
            }],
        })
    } else {
        json!({
            "type": "response.create",
            "model": model,
            "store": false,
            "generate": false,
            "prompt_cache_key": cache_key,
            "instructions": build_system_prompt(mode, custom_instructions),
            "tools": tools,
            "input": [],
        })
    };
    if options.require_tool_call && !tools.is_empty() {
        body["tool_choice"] = json!("required");
    }
    set_speed_for_openai(
        &mut body,
        base_url,
        model,
        speed,
        options.openai_reasoning_effort,
        options.openai_backend,
    );
    if options.openai_priority_tier {
        body["service_tier"] = json!("priority");
    }
    body
}

/// Builds a mid-turn `response.steer` payload targeting `previous_response_id` on an active
/// Responses WebSocket connection. Per OpenAI specification, `response.steer` carries ONLY
/// `type`, `previous_response_id`, and `input` (never `stream_id`, `conversation`, or tools).
pub fn build_steer_payload(previous_response_id: &str, input: Value) -> Value {
    json!({
        "type": "response.steer",
        "previous_response_id": previous_response_id,
        "input": input,
    })
}

/// User correction payload submitted mid-turn into `OpenAiResponsesWs::stream_turn_steerable`.
#[derive(Debug, Clone)]
pub struct SteerRequest {
    /// Monotonic local correction ID correlating this steer with its successor response.
    pub corr_id: u64,
    /// Text string or Responses user message content array (text + optional keyframe image).
    pub input: Value,
}

impl SteerRequest {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            corr_id: 0,
            input: Value::String(text.into()),
        }
    }

    pub fn with_corr_id(corr_id: u64, text: impl Into<String>) -> Self {
        Self {
            corr_id,
            input: Value::String(text.into()),
        }
    }

    pub fn parts(parts: &[crate::responses::MultimodalPart]) -> Self {
        Self::parts_with_corr_id(0, parts)
    }

    pub fn parts_with_corr_id(corr_id: u64, parts: &[crate::responses::MultimodalPart]) -> Self {
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut content = Vec::new();
        for part in parts {
            match part {
                crate::responses::MultimodalPart::Text(t) => {
                    content.push(json!({ "type": "input_text", "text": t }));
                }
                crate::responses::MultimodalPart::ImageJpeg { bytes, detail } => {
                    content.push(json!({
                        "type": "input_image",
                        "image_url": format!("data:image/jpeg;base64,{}", b64.encode(bytes)),
                        "detail": detail,
                    }));
                }
                _ => {}
            }
        }
        Self {
            corr_id,
            input: json!([{
                "type": "message",
                "role": "user",
                "content": content,
            }]),
        }
    }
}

fn coalesce_steer_requests(mut queue: VecDeque<SteerRequest>) -> Option<SteerRequest> {
    if queue.len() <= 1 {
        return queue.pop_front();
    }
    let mut latest_corr_id = 0u64;
    let mut combined_texts = Vec::with_capacity(queue.len());
    let mut all_strings = true;
    for item in &queue {
        latest_corr_id = latest_corr_id.max(item.corr_id);
        if let Some(s) = item.input.as_str() {
            combined_texts.push(s.to_owned());
        } else {
            all_strings = false;
        }
    }
    if all_strings {
        Some(SteerRequest {
            corr_id: latest_corr_id,
            input: Value::String(combined_texts.join("\n")),
        })
    } else {
        let mut last = queue.pop_back()?;
        last.corr_id = latest_corr_id;
        Some(last)
    }
}

fn structural_frame_dedup_key(ev: &Value, etype: &str) -> Option<String> {
    if let Some(eid) = ev
        .get("event_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(format!("eid:{eid}"));
    }
    match etype {
        "response.created" | "response.completed" => ev
            .pointer("/response/id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|id| format!("{etype}:{id}")),
        "response.incomplete" => ev
            .pointer("/response/id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|id| {
                let reason = ev
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                format!("incomplete:{id}:{reason}")
            }),
        "response.steer.accepted" => ev
            .pointer("/steer/id")
            .or_else(|| ev.get("steer_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|sid| format!("steer_acc:{sid}")),
        "response.output_item.done" => ev
            .pointer("/item/call_id")
            .or_else(|| ev.pointer("/item/id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|cid| format!("item_done:{cid}")),
        _ => None,
    }
}

/// Persistent `TCP_NODELAY` WebSocket client for OpenAI Responses API (`gpt-6.1-terra` etc.).
///
/// Owns a dedicated continuous background reader/writer task so incoming server events
/// (`response.steer.pending`, `response.incomplete`, Ping keepalives, late errors) are read
/// without interruption even while local tools or confirmation dialogs are running.
pub struct OpenAiResponsesWs {
    conn_epoch: u64,
    base_url: String,
    outbound_tx: mpsc::UnboundedSender<Message>,
    inbound_rx: mpsc::UnboundedReceiver<Result<Value, String>>,
    carryover_frames: VecDeque<Value>,
    deferred_close_err: Option<String>,
    io_task: JoinHandle<()>,
    connect_rtt_ms: u64,
}

impl Drop for OpenAiResponsesWs {
    fn drop(&mut self) {
        self.io_task.abort();
    }
}

impl OpenAiResponsesWs {
    /// A warm socket whose reader has already exited must not be used
    /// for another response.create (which would require a full retry).
    pub fn closed(&self) -> bool {
        self.outbound_tx.is_closed()
            || self.io_task.is_finished()
            || self.deferred_close_err.is_some()
    }

    /// Opens an authenticated `TCP_NODELAY` WebSocket to `wss://.../responses` and starts its
    /// single dedicated continuous reader/writer loop (sending 0 bytes until first request).
    pub async fn connect(api_key: &SecretKey, base_url: &str) -> Result<Self> {
        anyhow::ensure!(!api_key.is_empty(), "缺少 OPENAI_API_KEY");
        let url = responses_ws_url(base_url);
        let mut request = url
            .into_client_request()
            .context("build OpenAI Responses WebSocket request")?;
        request.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(&format!("Bearer {}", api_key.expose()))
                .context("invalid OpenAI Authorization header")?,
        );
        let t0 = Instant::now();
        let ws = tokio::time::timeout(Duration::from_secs(6), connect_ws_fast(request))
            .await
            .context("OpenAI Responses WebSocket 连接超时")?
            .context("OpenAI Responses WebSocket 连接失败")?;
        let connect_rtt_ms = (t0.elapsed().as_millis() as u64 / 2).max(1);
        let conn_epoch = WS_CONN_EPOCH.fetch_add(1, Ordering::Relaxed);

        let (mut ws_write, mut ws_read) = ws.split();
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<Message>();
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel::<Result<Value, String>>();

        let io_task = tokio::spawn(async move {
            let mut keepalive = tokio::time::interval(Duration::from_secs(18));
            keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate tick at t=0.
            keepalive.tick().await;
            let mut awaiting_pong = false;
            loop {
                tokio::select! {
                    biased;
                    out = outbound_rx.recv() => {
                        match out {
                            Some(msg) => {
                                let is_close = matches!(msg, Message::Close(_));
                                if let Err(err) = ws_write.send(msg).await {
                                    let _ = inbound_tx.send(Err(format!("OpenAI Responses WS 发送失败: {err}")));
                                    break;
                                }
                                if is_close {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    _ = keepalive.tick() => {
                        if awaiting_pong {
                            let _ = inbound_tx.send(Err("OpenAI Responses WS 心跳超时，已关闭僵死连接".to_owned()));
                            break;
                        }
                        if let Err(err) = ws_write.send(Message::Ping(vec![b'd', b'd'].into())).await {
                            let _ = inbound_tx.send(Err(format!("OpenAI Responses WS 心跳发送失败: {err}")));
                            break;
                        }
                        awaiting_pong = true;
                    }
                    frame_opt = ws_read.next() => {
                        match frame_opt {
                            Some(Ok(Message::Text(t))) => {
                                awaiting_pong = false;
                                match serde_json::from_str::<Value>(&t) {
                                    Ok(v) => {
                                        if inbound_tx.send(Ok(v)).is_err() {
                                            break;
                                        }
                                    }
                                    Err(err) => {
                                        let _ = inbound_tx.send(Err(format!("无效的 OpenAI Responses WS 事件: {err}")));
                                        break;
                                    }
                                }
                            }
                            Some(Ok(Message::Binary(b))) => {
                                awaiting_pong = false;
                                match serde_json::from_slice::<Value>(&b) {
                                    Ok(v) => {
                                        if inbound_tx.send(Ok(v)).is_err() {
                                            break;
                                        }
                                    }
                                    Err(err) => {
                                        let _ = inbound_tx.send(Err(format!("无效的 OpenAI Responses WS 二进制事件: {err}")));
                                        break;
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(p))) => {
                                awaiting_pong = false;
                                let _ = ws_write.send(Message::Pong(p)).await;
                            }
                            Some(Ok(Message::Pong(_))) => {
                                awaiting_pong = false;
                            }
                            Some(Ok(Message::Frame(_))) => {}
                            Some(Ok(Message::Close(c))) => {
                                let _ = inbound_tx.send(Err(format!("OpenAI Responses WS 中途关闭: {c:?}")));
                                break;
                            }
                            Some(Err(err)) => {
                                let _ = inbound_tx.send(Err(format!("读取 OpenAI Responses WS 帧失败: {err}")));
                                break;
                            }
                            None => {
                                let _ = inbound_tx.send(Err("OpenAI Responses WS 连接已结束".to_owned()));
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            conn_epoch,
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
            outbound_tx,
            inbound_rx,
            carryover_frames: VecDeque::new(),
            deferred_close_err: None,
            io_task,
            connect_rtt_ms,
        })
    }

    pub fn conn_epoch(&self) -> u64 {
        self.conn_epoch
    }

    pub fn connect_rtt_ms(&self) -> u64 {
        self.connect_rtt_ms
    }

    /// Sends a lightweight WebSocket Ping keepalive to keep proxy/NAT tunnels warm.
    pub async fn ping(&mut self) -> Result<()> {
        self.send_ws_msg(Message::Ping(b"keepalive".to_vec().into()))
            .context("send OpenAI Responses WS ping")
    }

    fn send_ws_msg(&self, msg: Message) -> Result<()> {
        self.outbound_tx
            .send(msg)
            .map_err(|_| anyhow::anyhow!("OpenAI Responses WS 连接已关闭"))
    }

    async fn recv_next_event(&mut self) -> Option<Result<Value>> {
        if let Some(buffered) = self.carryover_frames.pop_front() {
            return Some(Ok(buffered));
        }
        if let Some(err) = self.deferred_close_err.take() {
            return Some(Err(anyhow::Error::msg(err)));
        }
        self.inbound_rx
            .recv()
            .await
            .map(|r| r.map_err(anyhow::Error::msg))
    }

    /// Drains any late steering control events (`response.steer.pending`, `response.steer.failed`,
    /// steering-rejection `error`) that arrived asynchronously on the persistent connection while
    /// tools or confirmation dialogs were running, without arbitrary time-bounded peeks and without
    /// failing an already-completed turn if the peer closes idle TCP afterward.
    pub fn drain_inter_turn_events(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        while let Ok(item) = self.inbound_rx.try_recv() {
            let ev = match item {
                Ok(v) => v,
                Err(close_err) => {
                    self.deferred_close_err = Some(close_err);
                    break;
                }
            };
            match ev.get("type").and_then(Value::as_str).unwrap_or_default() {
                "response.steer.pending" => {
                    let prev = ev
                        .pointer("/steer/previous_response_id")
                        .or_else(|| ev.get("previous_response_id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let required_input = ev.get("required_input").cloned().unwrap_or(Value::Null);
                    out.push(StreamEvent::SteerPending {
                        previous_response_id: prev,
                        required_input,
                    });
                }
                "response.steer.failed" => {
                    out.push(StreamEvent::SteerFailed {
                        code: error_code(&ev),
                        uncommitted_input: ev
                            .get("input")
                            .or_else(|| ev.pointer("/steer/input"))
                            .cloned(),
                    });
                }
                "response.steer.accepted" => {
                    out.push(StreamEvent::SteerAccepted {
                        steer_id: ev
                            .pointer("/steer/id")
                            .or_else(|| ev.get("steer_id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        previous_response_id: ev
                            .pointer("/steer/previous_response_id")
                            .or_else(|| ev.get("previous_response_id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    });
                }
                "error" => {
                    let code = error_code(&ev);
                    if matches!(
                        code.as_str(),
                        "steering_not_supported"
                            | "response_already_completed"
                            | "response_not_found"
                            | "invalid_steer"
                    ) {
                        out.push(StreamEvent::SteerFailed {
                            code,
                            uncommitted_input: None,
                        });
                    } else {
                        if self.carryover_frames.len() >= MAX_CARRYOVER_FRAMES {
                            self.carryover_frames.pop_front();
                        }
                        self.carryover_frames.push_back(ev);
                    }
                }
                _ => {
                    if self.carryover_frames.len() >= MAX_CARRYOVER_FRAMES {
                        self.carryover_frames.pop_front();
                    }
                    self.carryover_frames.push_back(ev);
                }
            }
        }
        out
    }

    /// Pre-warms instructions and tools on the open connection with `generate: false` (0 tokens)
    /// and returns the pre-warmed `response_id` for immediate `previous_response_id` continuation.
    pub async fn prewarm(
        &mut self,
        model: &str,
        mode: OperatingMode,
        custom_instructions: &str,
        speed: ModelSpeed,
        options: InferenceOptions,
    ) -> Result<String> {
        self.prewarm_with_tools(model, mode, custom_instructions, Vec::new(), speed, options)
            .await
    }

    /// Pre-warms instructions and an exact tool list (including Eco `record_intent`) with
    /// `generate: false` (0 tokens) so Turn 1 achieves 100% prefix KV cache hits.
    pub async fn prewarm_with_tools(
        &mut self,
        model: &str,
        mode: OperatingMode,
        custom_instructions: &str,
        extra_tools: Vec<Value>,
        speed: ModelSpeed,
        options: InferenceOptions,
    ) -> Result<String> {
        let payload = build_prewarm_payload_with_tools(
            &self.base_url,
            model,
            mode,
            custom_instructions,
            extra_tools,
            speed,
            options,
        );
        self.send_ws_msg(Message::Text(payload.to_string().into()))
            .context("发送 OpenAI Responses WS 预热请求失败")?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(frame_res) = tokio::time::timeout(rem, self.recv_next_event())
                .await
                .context("等待 OpenAI Responses WS 预热超时")?
            else {
                anyhow::bail!("OpenAI Responses WS 预热期间连接关闭");
            };
            let ev = frame_res?;
            match ev.get("type").and_then(Value::as_str).unwrap_or_default() {
                "response.completed" => {
                    let id = ev
                        .pointer("/response/id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.trim().is_empty())
                        .context("预热响应缺少 response.id")?;
                    return Ok(id.to_owned());
                }
                "error" | "response.failed" | "response.incomplete" => {
                    anyhow::bail!("OpenAI Responses WS 预热失败 ({})", error_code(&ev));
                }
                _ => {}
            }
        }
        anyhow::bail!("OpenAI Responses WS 预热未返回 response.completed")
    }

    /// Streams one Responses turn over the persistent WebSocket, emitting `StreamEvent::ToolCallReady`
    /// immediately as each function call completes so the executor acts with zero HTTP turn overhead.
    pub async fn stream_turn(
        &mut self,
        req: ResponsesTurnRequest,
        tx: Option<mpsc::UnboundedSender<StreamEvent>>,
        options: InferenceOptions,
    ) -> Result<TurnCompletion> {
        self.stream_turn_steerable(req, tx, options, None).await
    }

    /// Streams a Responses turn with mid-turn steering (`response.steer`) support over the same
    /// WebSocket connection, decoupling outgoing steer writes from incoming server events.
    pub async fn stream_turn_steerable(
        &mut self,
        req: ResponsesTurnRequest,
        tx: Option<mpsc::UnboundedSender<StreamEvent>>,
        options: InferenceOptions,
        mut steer_rx: Option<mpsc::UnboundedReceiver<SteerRequest>>,
    ) -> Result<TurnCompletion> {
        let idle_timeout = match req.speed {
            ModelSpeed::Fastest => Duration::from_secs(12),
            ModelSpeed::Default => Duration::from_secs(18),
            ModelSpeed::Deep => Duration::from_secs(75),
        };
        let body = build_turn_body(&self.base_url, req, options, true)?;
        let requested_max_tokens = body
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let t0 = Instant::now();
        self.send_ws_msg(Message::Text(body.to_string().into()))
            .context("发送 OpenAI Responses WS response.create 失败")?;

        let mut ttft_ms: Option<f64> = None;
        let mut full_text = String::new();
        let mut active_response_id: Option<String> = None;
        let mut completed_response_id: Option<String> = None;
        let mut service_tier = None;
        let mut usage = TokenUsage::default();
        let mut tools = ToolStream::default();
        let mut queued_steers: VecDeque<SteerRequest> = VecDeque::new();
        let mut inflight_steers: VecDeque<(u64, String)> = VecDeque::new();
        let mut awaiting_steered_parent: Option<(String, Option<u64>)> = None;
        let mut seen_structural_frames: HashSet<String> = HashSet::new();
        let mut steer_open = steer_rx.is_some();

        loop {
            let next_ev = tokio::select! {
                biased;
                maybe_steer = async {
                    match steer_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => None,
                    }
                }, if steer_open => {
                    match maybe_steer {
                        Some(steer_req) => {
                            if let Some(resp_id) = active_response_id.as_deref() {
                                if awaiting_steered_parent.is_none() && inflight_steers.is_empty() {
                                    let payload = build_steer_payload(resp_id, steer_req.input);
                                    self.send_ws_msg(Message::Text(payload.to_string().into()))
                                        .context("发送 OpenAI Responses WS response.steer 失败")?;
                                    inflight_steers.push_back((steer_req.corr_id, resp_id.to_owned()));
                                } else {
                                    queued_steers.push_back(steer_req);
                                }
                            } else {
                                queued_steers.push_back(steer_req);
                            }
                        }
                        None => {
                            steer_open = false;
                        }
                    }
                    continue;
                }
                timed = tokio::time::timeout(idle_timeout, self.recv_next_event()) => {
                    timed.context("OpenAI Responses WS 流式响应空闲超时")?
                }
            };
            let Some(ev_res) = next_ev else {
                break;
            };
            let ev = ev_res?;
            let etype = ev.get("type").and_then(Value::as_str).unwrap_or("");
            if let Some(dedup_k) = structural_frame_dedup_key(&ev, etype) {
                if !seen_structural_frames.insert(dedup_k) {
                    continue;
                }
            }

            if ttft_ms.is_none()
                && (etype.contains("delta") || etype == "response.output_item.added")
            {
                ttft_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
            }

            match etype {
                "response.created" => {
                    if let Some(id) = ev
                        .pointer("/response/id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        if let Some((parent_id, corr_id)) = awaiting_steered_parent.take() {
                            // Causal successor response spawned after `reason=steered`:
                            // discard pre-steer partial draft text/tools and emit attributed successor event!
                            full_text.clear();
                            tools = ToolStream::default();
                            active_response_id = Some(id.to_owned());
                            if let Some(tx) = &tx {
                                let _ = tx.send(StreamEvent::SteeredSuccessorCreated {
                                    response_id: id.to_owned(),
                                    parent_response_id: parent_id,
                                    corr_id,
                                });
                                let _ = tx.send(StreamEvent::ResponseCreated {
                                    response_id: id.to_owned(),
                                });
                            }
                        } else {
                            // Ordinary or unattributed `response.created`: NEVER emit `SteeredSuccessorCreated`!
                            active_response_id = Some(id.to_owned());
                            if let Some(tx) = &tx {
                                let _ = tx.send(StreamEvent::ResponseCreated {
                                    response_id: id.to_owned(),
                                });
                            }
                        }
                        if !queued_steers.is_empty() {
                            if let Some(pending) =
                                coalesce_steer_requests(std::mem::take(&mut queued_steers))
                            {
                                let payload = build_steer_payload(id, pending.input);
                                self.send_ws_msg(Message::Text(payload.to_string().into()))
                                    .context("发送延迟排队的 response.steer 失败")?;
                                inflight_steers.push_back((pending.corr_id, id.to_owned()));
                            }
                        }
                    }
                }
                "response.steer.accepted" => {
                    let steer_id = ev
                        .pointer("/steer/id")
                        .or_else(|| ev.get("steer_id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let prev = ev
                        .pointer("/steer/previous_response_id")
                        .or_else(|| ev.get("previous_response_id"))
                        .and_then(Value::as_str)
                        .or(active_response_id.as_deref())
                        .unwrap_or_default()
                        .to_owned();
                    if let Some(tx) = &tx {
                        let _ = tx.send(StreamEvent::SteerAccepted {
                            steer_id,
                            previous_response_id: prev,
                        });
                    }
                }
                "response.steer.pending" => {
                    let prev = ev
                        .pointer("/steer/previous_response_id")
                        .or_else(|| ev.get("previous_response_id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| completed_response_id.clone())
                        .or_else(|| active_response_id.clone());
                    let required_input = ev.get("required_input").cloned().unwrap_or(Value::Null);
                    if let Some(tx) = &tx {
                        let _ = tx.send(StreamEvent::SteerPending {
                            previous_response_id: prev,
                            required_input,
                        });
                    }
                    if completed_response_id.is_some() {
                        break;
                    }
                }
                "response.steer.failed" => {
                    inflight_steers.pop_front();
                    let code = error_code(&ev);
                    let uncommitted_input = ev
                        .get("input")
                        .or_else(|| ev.pointer("/steer/input"))
                        .cloned();
                    if let Some(tx) = &tx {
                        let _ = tx.send(StreamEvent::SteerFailed {
                            code,
                            uncommitted_input,
                        });
                    }
                }
                "response.output_text.delta" => {
                    if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                        full_text.push_str(delta);
                        if let Some(tx) = &tx {
                            let _ = tx.send(StreamEvent::TextDelta(delta.to_owned()));
                        }
                    }
                }
                "response.reasoning_summary_text.delta" | "response.reasoning.delta" => {
                    if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                        if let Some(tx) = &tx {
                            let _ = tx.send(StreamEvent::ReasoningDelta(delta.to_owned()));
                        }
                    }
                }
                "response.output_item.added"
                | "response.function_call_arguments.delta"
                | "response.function_call_arguments.done"
                | "response.output_item.done" => {
                    tools.event(&ev, tx.as_ref())?;
                }
                "response.completed" => {
                    let r = ev
                        .get("response")
                        .context("OpenAI Responses WS 缺少 response 字段")?;
                    completed_response_id = r.get("id").and_then(Value::as_str).map(str::to_owned);
                    service_tier = parse_service_tier(r.get("service_tier"));
                    usage = parse_usage(r.get("usage"));
                    if let Some(items) = r.get("output").and_then(Value::as_array) {
                        for item in items {
                            tools.emit(item, tx.as_ref())?;
                        }
                    }
                    if full_text.is_empty() {
                        full_text = extract_output_text(r);
                    }
                    // No fixed 12ms timeout peek! The dedicated background reader continuously
                    // collects frames; drain any already-arrived inter-turn steering events now,
                    // and any later (30ms / 200ms) events will be drained via `drain_inter_turn_events`.
                    for extra in self.drain_inter_turn_events() {
                        if let Some(tx) = &tx {
                            let _ = tx.send(extra);
                        }
                    }
                    break;
                }
                "response.incomplete" => {
                    let reason = ev
                        .pointer("/response/incomplete_details/reason")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if reason == "steered" {
                        // Official steering lifecycle: attribute this steered cutoff to the exact
                        // matching parent response & local `corr_id`!
                        let prev = ev
                            .pointer("/response/id")
                            .and_then(Value::as_str)
                            .or(active_response_id.as_deref())
                            .unwrap_or_default()
                            .to_owned();
                        let matched_corr = inflight_steers
                            .iter()
                            .position(|(_, pid)| *pid == prev)
                            .and_then(|idx| inflight_steers.remove(idx))
                            .map(|(cid, _)| cid)
                            .filter(|cid| *cid > 0);
                        awaiting_steered_parent = Some((prev.clone(), matched_corr));
                        if let Some(tx) = &tx {
                            let _ = tx.send(StreamEvent::ResponseSteered {
                                previous_response_id: prev,
                            });
                        }
                        continue;
                    }
                    if reason == "max_output_tokens" {
                        return Err(crate::responses::TruncatedOutput {
                            transport: "OpenAI Responses WS",
                            requested_max_tokens,
                        }
                        .into());
                    }
                    let code: String = if !reason.is_empty() {
                        reason
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .take(40)
                            .collect()
                    } else {
                        error_code(ev.get("response").unwrap_or(&ev))
                    };
                    anyhow::bail!("OpenAI Responses WS 未完成请求 {etype} ({code})");
                }
                "error" => {
                    let code = error_code(&ev);
                    if matches!(
                        code.as_str(),
                        "steering_not_supported"
                            | "response_already_completed"
                            | "response_not_found"
                            | "invalid_steer"
                    ) && active_response_id.is_some()
                    {
                        // Non-fatal steering rejection while main response is still streaming.
                        inflight_steers.clear();
                        if let Some(tx) = &tx {
                            let _ = tx.send(StreamEvent::SteerFailed {
                                code,
                                uncommitted_input: None,
                            });
                        }
                        continue;
                    }
                    anyhow::bail!("OpenAI Responses WS 未完成请求 {etype} ({code})");
                }
                "response.failed" => {
                    let code = error_code(ev.get("response").unwrap_or(&ev));
                    anyhow::bail!("OpenAI Responses WS 未完成请求 {etype} ({code})");
                }
                _ => {}
            }
        }

        anyhow::ensure!(
            completed_response_id.is_some(),
            "OpenAI Responses WS 流中途断开"
        );
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let completion = TurnCompletion {
            service_tier,
            response_id: completed_response_id,
            full_text,
            tool_calls: tools.calls,
            usage,
            ttft_ms: ttft_ms.unwrap_or(total_ms),
            total_ms,
        };
        if let Some(tx) = &tx {
            let _ = tx.send(StreamEvent::Completed(completion.clone()));
        }
        Ok(completion)
    }

    pub async fn close(self) {
        let _ = self.send_ws_msg(Message::Close(None));
        self.io_task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::responses::MultimodalPart;

    #[tokio::test]
    async fn prewarm_accepts_only_a_completed_response_on_text_and_binary_sockets() {
        for (payload, valid) in [
            (
                json!({"type":"response.completed","response":{"id":"ready"}}),
                true,
            ),
            (
                json!({"type":"response.completed","response":{"id":""}}),
                false,
            ),
            (json!({"type":"response.failed"}), false),
            (json!({"type":"response.incomplete"}), false),
            (json!({"type":"error"}), false),
        ] {
            for binary in [false, true] {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .unwrap();
                let url = format!("http://{}/v1", listener.local_addr().unwrap());
                let text = payload.to_string();
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let req = socket.next().await.unwrap().unwrap();
                    let req: Value = serde_json::from_slice(&req.into_data()).unwrap();
                    assert_eq!(req["generate"], false);
                    socket
                        .send(if binary {
                            Message::Binary(text.into_bytes().into())
                        } else {
                            Message::Text(text.into())
                        })
                        .await
                        .unwrap();
                    // A terminal error must not wait for another event or consume
                    // a later response on the same connection.
                    if !valid {
                        let _ = socket
                            .send(Message::Text(
                                r#"{"type":"response.completed","response":{"id":"late"}}"#.into(),
                            ))
                            .await;
                    }
                });
                let mut ws = OpenAiResponsesWs::connect(&SecretKey::new("fixture"), &url)
                    .await
                    .unwrap();
                let id = ws
                    .prewarm(
                        "test",
                        OperatingMode::Live,
                        "",
                        ModelSpeed::Fastest,
                        Default::default(),
                    )
                    .await;
                if valid {
                    assert_eq!(id.unwrap(), "ready");
                } else {
                    assert!(id.is_err());
                }
                server.await.unwrap();
            }
        }
    }

    #[test]
    fn responses_ws_url_maps_http_and_https_cleanly() {
        assert_eq!(
            responses_ws_url("https://api.openai.com/v1/"),
            "wss://api.openai.com/v1/responses"
        );
        assert_eq!(
            responses_ws_url("http://127.0.0.1:9000/v1"),
            "ws://127.0.0.1:9000/v1/responses"
        );
    }

    #[test]
    fn prewarm_payload_sets_generate_false_and_strips_final() {
        let opts = InferenceOptions {
            require_tool_call: true,
            strip_final_flag: true,
            ..Default::default()
        };
        let payload = build_prewarm_payload(
            doudive_config::DEFAULT_OPENAI_BASE_URL,
            "gpt-6.1-terra",
            OperatingMode::Live,
            "简短回答",
            ModelSpeed::Fastest,
            opts,
        );
        assert_eq!(payload["type"], "response.create");
        assert_eq!(payload["model"], "gpt-6.1-terra");
        assert_eq!(payload["generate"], false);
        assert_eq!(payload["store"], false);
        assert_eq!(payload["input"], json!([]));
        assert_eq!(payload["tool_choice"], "required");
        let wait = payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "gui_wait")
            .unwrap();
        assert!(wait
            .pointer("/parameters/properties/until_stable")
            .is_none());
        assert!(payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["parameters"]["properties"]["final"].is_null()));
    }

    #[test]
    fn ws_turn_payload_omits_stream_and_allows_previous_response_id_with_store_false() {
        let req = ResponsesTurnRequest {
            model: "gpt-6.1-terra".into(),
            mode: OperatingMode::Live,
            speed: ModelSpeed::Fastest,
            custom_instructions: String::new(),
            context_tools: vec![],
            read_only: false,
            revision_only: false,
            review_viewport: false,
            allow_zoom: true,
            previous_response_id: Some("resp_prewarm_1".into()),
            enable_session_cache: false,
            tool_outputs: vec![("call_1".into(), "Clicked".into())],
            parts: vec![MultimodalPart::Text("继续".into())],
            max_output_tokens: Some(1536),
        };
        let body = build_turn_body(
            doudive_config::DEFAULT_OPENAI_BASE_URL,
            req,
            InferenceOptions {
                require_tool_call: true,
                strip_final_flag: true,
                adaptive_loading_wait: true,
                ..Default::default()
            },
            true,
        )
        .unwrap();
        assert_eq!(body["type"], "response.create");
        assert!(body.get("stream").is_none());
        assert_eq!(body["store"], false);
        assert_eq!(body["previous_response_id"], "resp_prewarm_1");
        assert_eq!(body["tool_choice"], "required");
        let wait = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "gui_wait")
            .unwrap();
        assert_eq!(
            wait["parameters"]["properties"]["until_stable"]["type"],
            "boolean"
        );
        assert_eq!(wait["parameters"]["required"], json!(["ms"]));
    }

    #[test]
    fn prewarm_and_step1_turn_body_match_byte_for_byte_in_full_and_eco_modes() {
        let opts = InferenceOptions {
            openai_backend: true,
            require_tool_call: true,
            strip_final_flag: true,
            adaptive_loading_wait: true,
            skydive_compact_tools: true,
            ..Default::default()
        };
        let sys = "Doudive 测试系统指令\n用户偏好：记住我常用 Safari";

        for (eco_mode, extra_tools) in [
            (false, Vec::new()),
            (true, vec![crate::tools::record_intent_tool_schema()]),
        ] {
            let prewarm = build_prewarm_payload_with_tools(
                doudive_config::DEFAULT_OPENAI_BASE_URL,
                "gpt-6.3-astra",
                OperatingMode::Live,
                sys,
                extra_tools.clone(),
                ModelSpeed::Fastest,
                opts,
            );
            let turn1 = build_turn_body(
                doudive_config::DEFAULT_OPENAI_BASE_URL,
                ResponsesTurnRequest {
                    model: "gpt-6.3-astra".into(),
                    mode: OperatingMode::Live,
                    speed: ModelSpeed::Fastest,
                    custom_instructions: sys.into(),
                    context_tools: extra_tools.clone(),
                    read_only: false,
                    revision_only: false,
                    review_viewport: false,
                    allow_zoom: true,
                    previous_response_id: Some("resp_prewarm_0".into()),
                    enable_session_cache: true,
                    tool_outputs: vec![],
                    parts: vec![MultimodalPart::Text("打开设置".into())],
                    max_output_tokens: Some(1536),
                },
                opts,
                true,
            )
            .unwrap();

            assert_eq!(
                prewarm["tools"], turn1["tools"],
                "prewarm tools MUST equal Step 1 tools byte-for-byte (eco={eco_mode})"
            );
            assert_eq!(
                prewarm["tool_choice"], turn1["tool_choice"],
                "tool_choice must match (eco={eco_mode})"
            );
            assert_eq!(
                prewarm["prompt_cache_key"], turn1["prompt_cache_key"],
                "prompt_cache_key must match (eco={eco_mode})"
            );
            assert!(
                prewarm["prompt_cache_key"]
                    .as_str()
                    .is_some_and(|k| k.starts_with("ddv_oai_") && k.len() == 24),
                "unexpected prompt_cache_key: {:?}",
                prewarm["prompt_cache_key"]
            );
            // Unchained cold fallback (`previous_response_id: None`) must also emit identical system text & key.
            let turn1_cold = build_turn_body(
                doudive_config::DEFAULT_OPENAI_BASE_URL,
                ResponsesTurnRequest {
                    model: "gpt-6.3-astra".into(),
                    mode: OperatingMode::Live,
                    speed: ModelSpeed::Fastest,
                    custom_instructions: sys.into(),
                    context_tools: extra_tools,
                    read_only: false,
                    revision_only: false,
                    review_viewport: false,
                    allow_zoom: true,
                    previous_response_id: None,
                    enable_session_cache: true,
                    tool_outputs: vec![],
                    parts: vec![MultimodalPart::Text("打开设置".into())],
                    max_output_tokens: Some(1536),
                },
                opts,
                true,
            )
            .unwrap();
            assert_eq!(prewarm["input"][0], turn1_cold["input"][0]);
            assert_eq!(prewarm["prompt_cache_key"], turn1_cold["prompt_cache_key"]);
        }
    }

    #[test]
    fn steer_payload_contains_only_type_previous_response_id_and_input() {
        let p = build_steer_payload("resp_abc", json!("改用第二个文档，先别发送"));
        let obj = p.as_object().unwrap();
        assert_eq!(obj.len(), 3);
        assert_eq!(p["type"], "response.steer");
        assert_eq!(p["previous_response_id"], "resp_abc");
        assert_eq!(p["input"], "改用第二个文档，先别发送");
        assert!(p.get("stream_id").is_none());
    }

    #[tokio::test]
    async fn steerable_turn_handles_accepted_steered_incomplete_and_successor_response() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let create: Value =
                serde_json::from_slice(&socket.next().await.unwrap().unwrap().into_data()).unwrap();
            assert_eq!(create["type"], "response.create");

            socket
                .send(Message::Text(
                    json!({"type":"response.created","response":{"id":"resp_1"}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            socket
                .send(Message::Text(
                    json!({"type":"response.output_text.delta","delta":"OLD_DRAFT"})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();

            let steer: Value =
                serde_json::from_slice(&socket.next().await.unwrap().unwrap().into_data()).unwrap();
            assert_eq!(steer["type"], "response.steer");
            assert_eq!(steer["previous_response_id"], "resp_1");
            assert_eq!(steer["input"], "FINAL_CODE=NONCE_99");
            assert!(steer.get("stream_id").is_none());

            for ev in [
                json!({
                    "type": "response.steer.accepted",
                    "steer": {"id": "steer_1", "previous_response_id": "resp_1"}
                }),
                json!({
                    "type": "response.incomplete",
                    "response": {"id": "resp_1", "incomplete_details": {"reason": "steered"}}
                }),
                json!({
                    "type": "response.created",
                    "response": {"id": "resp_2"}
                }),
                json!({
                    "type": "response.output_text.delta",
                    "delta": "FINAL_CODE=NONCE_99"
                }),
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_2",
                        "service_tier": "default",
                        "output": [{"type":"message","content":[{"type":"output_text","text":"FINAL_CODE=NONCE_99"}]}],
                        "usage": {"input_tokens": 12, "output_tokens": 5, "total_tokens": 17}
                    }
                }),
            ] {
                socket
                    .send(Message::Text(ev.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let mut ws = OpenAiResponsesWs::connect(&SecretKey::new("fixture"), &url)
            .await
            .unwrap();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let (steer_tx, steer_rx) = mpsc::unbounded_channel();
        let req = ResponsesTurnRequest {
            model: "gpt-6.1-terra".into(),
            mode: OperatingMode::Live,
            speed: ModelSpeed::Fastest,
            custom_instructions: String::new(),
            context_tools: vec![],
            read_only: true,
            revision_only: false,
            review_viewport: false,
            allow_zoom: false,
            previous_response_id: None,
            enable_session_cache: true,
            tool_outputs: vec![],
            parts: vec![MultimodalPart::Text("count".into())],
            max_output_tokens: Some(256),
        };
        // Queue steer before `response.created` arrives to also verify pre-created queuing!
        steer_tx
            .send(SteerRequest::text("FINAL_CODE=NONCE_99"))
            .unwrap();
        drop(steer_tx);

        let comp = ws
            .stream_turn_steerable(
                req,
                Some(ev_tx),
                InferenceOptions::default(),
                Some(steer_rx),
            )
            .await
            .unwrap();
        assert_eq!(comp.response_id.as_deref(), Some("resp_2"));
        assert_eq!(comp.full_text, "FINAL_CODE=NONCE_99");

        let mut saw_accepted = false;
        let mut saw_steered = false;
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                StreamEvent::SteerAccepted { steer_id, .. } if steer_id == "steer_1" => {
                    saw_accepted = true;
                }
                StreamEvent::ResponseSteered {
                    previous_response_id,
                } if previous_response_id == "resp_1" => {
                    saw_steered = true;
                }
                _ => {}
            }
        }
        assert!(saw_accepted && saw_steered);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn steerable_turn_surfaces_pending_and_nonfatal_unsupported_errors() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let _ = socket.next().await.unwrap().unwrap();
            for ev in [
                json!({"type":"response.created","response":{"id":"resp_p1"}}),
                json!({"type":"error","error":{"code":"steering_not_supported"}}),
                json!({
                    "type":"response.completed",
                    "response":{
                        "id":"resp_p1",
                        "output":[{"type":"message","content":[{"type":"output_text","text":"OK"}]}]
                    }
                }),
                json!({
                    "type":"response.steer.pending",
                    "previous_response_id":"resp_p1",
                    "required_input":[{"type":"function_call_output","call_id":"call_1"}]
                }),
            ] {
                socket
                    .send(Message::Text(ev.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let mut ws = OpenAiResponsesWs::connect(&SecretKey::new("fixture"), &url)
            .await
            .unwrap();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let ev_tx_copy = ev_tx.clone();
        let req = ResponsesTurnRequest {
            model: "gpt-6.1-terra".into(),
            mode: OperatingMode::Live,
            speed: ModelSpeed::Fastest,
            custom_instructions: String::new(),
            context_tools: vec![],
            read_only: true,
            revision_only: false,
            review_viewport: false,
            allow_zoom: false,
            previous_response_id: None,
            enable_session_cache: true,
            tool_outputs: vec![],
            parts: vec![MultimodalPart::Text("probe".into())],
            max_output_tokens: Some(128),
        };
        let comp = ws
            .stream_turn_steerable(req, Some(ev_tx), InferenceOptions::default(), None)
            .await
            .unwrap();
        assert_eq!(comp.response_id.as_deref(), Some("resp_p1"));
        // Even if `response.steer.pending` arrives AFTER `response.completed` (e.g. 50ms later),
        // the dedicated background reader captures it and `drain_inter_turn_events` surfaces it!
        tokio::time::sleep(Duration::from_millis(25)).await;
        for extra in ws.drain_inter_turn_events() {
            let _ = ev_tx_copy.send(extra);
        }
        let mut saw_failed = false;
        let mut saw_pending = false;
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                StreamEvent::SteerFailed { code, .. } if code == "steering_not_supported" => {
                    saw_failed = true;
                }
                StreamEvent::SteerPending { required_input, .. } => {
                    assert_eq!(required_input[0]["call_id"], "call_1");
                    saw_pending = true;
                }
                _ => {}
            }
        }
        assert!(saw_failed && saw_pending);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn r5_double_consecutive_steers_chain_across_successors_and_dedup_duplicate_frames() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (resp1_ready_tx, resp1_ready_rx) = tokio::sync::oneshot::channel();
        let (b_queued_tx, b_queued_rx) = tokio::sync::oneshot::channel();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let _create = socket.next().await.unwrap().unwrap();

            // Emit `resp_1` (plus a duplicate `response.created` frame to verify frame dedup!).
            let created_1 = json!({"type":"response.created","response":{"id":"resp_1"}});
            socket
                .send(Message::Text(created_1.to_string().into()))
                .await
                .unwrap();
            socket
                .send(Message::Text(created_1.to_string().into()))
                .await
                .unwrap();
            let _ = resp1_ready_tx.send(());

            // Receive Steer A targeting `resp_1`.
            let Message::Text(s1_txt) = socket.next().await.unwrap().unwrap() else {
                panic!("expected text steer 1");
            };
            let s1: Value = serde_json::from_str(&s1_txt).unwrap();
            assert_eq!(s1["type"], "response.steer");
            assert_eq!(s1["previous_response_id"], "resp_1");
            assert_eq!(s1["input"], "改第一段");

            // Cut `resp_1` (`reason="steered"`), wait for client to also queue Steer B ("只改第二段")
            // BEFORE `resp_2` arrives, then emit `resp_2`!
            socket
                .send(Message::Text(
                    json!({
                        "type":"response.incomplete",
                        "response":{"id":"resp_1","incomplete_details":{"reason":"steered"}}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            let _ = b_queued_rx.await;
            socket
                .send(Message::Text(
                    json!({"type":"response.created","response":{"id":"resp_2"}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();

            // Client MUST immediately send Steer B targeting `resp_2`!
            let Message::Text(s2_txt) = socket.next().await.unwrap().unwrap() else {
                panic!("expected text steer 2");
            };
            let s2: Value = serde_json::from_str(&s2_txt).unwrap();
            assert_eq!(s2["type"], "response.steer");
            assert_eq!(s2["previous_response_id"], "resp_2");
            assert_eq!(s2["input"], "只改第二段");

            for ev in [
                json!({
                    "type":"response.incomplete",
                    "response":{"id":"resp_2","incomplete_details":{"reason":"steered"}}
                }),
                json!({"type":"response.created","response":{"id":"resp_3"}}),
                json!({"type":"response.output_text.delta","delta":"ONLY_P2"}),
                json!({
                    "type":"response.completed",
                    "response":{
                        "id":"resp_3",
                        "service_tier":"priority",
                        "output":[{"type":"message","content":[{"type":"output_text","text":"ONLY_P2"}]}]
                    }
                }),
            ] {
                socket
                    .send(Message::Text(ev.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let mut ws = OpenAiResponsesWs::connect(&SecretKey::new("fixture"), &url)
            .await
            .unwrap();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let (steer_tx, steer_rx) = mpsc::unbounded_channel();
        let req = ResponsesTurnRequest {
            model: "gpt-6.1-terra".into(),
            mode: OperatingMode::Live,
            speed: ModelSpeed::Fastest,
            custom_instructions: String::new(),
            context_tools: vec![],
            read_only: true,
            revision_only: false,
            review_viewport: false,
            allow_zoom: false,
            previous_response_id: None,
            enable_session_cache: true,
            tool_outputs: vec![],
            parts: vec![MultimodalPart::Text("edit".into())],
            max_output_tokens: Some(128),
        };

        tokio::spawn(async move {
            let _ = resp1_ready_rx.await;
            steer_tx
                .send(SteerRequest::with_corr_id(1, "改第一段"))
                .unwrap();
            tokio::time::sleep(Duration::from_millis(15)).await;
            steer_tx
                .send(SteerRequest::with_corr_id(2, "只改第二段"))
                .unwrap();
            let _ = b_queued_tx.send(());
        });

        let comp = ws
            .stream_turn_steerable(
                req,
                Some(ev_tx),
                InferenceOptions::default(),
                Some(steer_rx),
            )
            .await
            .unwrap();
        assert_eq!(comp.response_id.as_deref(), Some("resp_3"));
        assert_eq!(comp.service_tier.as_deref(), Some("priority"));
        assert_eq!(comp.full_text, "ONLY_P2");

        let mut attributed_corr_ids = Vec::new();
        while let Ok(ev) = ev_rx.try_recv() {
            if let StreamEvent::SteeredSuccessorCreated {
                response_id,
                parent_response_id,
                corr_id,
            } = ev
            {
                attributed_corr_ids.push((parent_response_id, response_id, corr_id));
            }
        }
        assert_eq!(
            attributed_corr_ids,
            vec![
                ("resp_1".to_owned(), "resp_2".to_owned(), Some(1)),
                ("resp_2".to_owned(), "resp_3".to_owned(), Some(2)),
            ]
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn ws_incomplete_max_output_tokens_returns_typed_truncated_output() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let _req: Value =
                serde_json::from_slice(&socket.next().await.unwrap().unwrap().into_data()).unwrap();
            for ev in [
                json!({"type": "response.created", "response": {"id": "resp_trunc"}}),
                json!({
                    "type": "response.incomplete",
                    "response": {"id": "resp_trunc", "incomplete_details": {"reason": "max_output_tokens"}}
                }),
            ] {
                socket
                    .send(Message::Text(ev.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let mut ws = OpenAiResponsesWs::connect(&SecretKey::new("fixture"), &url)
            .await
            .unwrap();
        let req = ResponsesTurnRequest {
            model: "gpt-6.2-sol".into(),
            mode: OperatingMode::Live,
            speed: ModelSpeed::Default,
            custom_instructions: String::new(),
            context_tools: vec![],
            read_only: false,
            revision_only: false,
            review_viewport: false,
            allow_zoom: false,
            previous_response_id: None,
            enable_session_cache: true,
            tool_outputs: vec![],
            parts: vec![MultimodalPart::Text("act".into())],
            max_output_tokens: Some(1536),
        };
        let err = ws
            .stream_turn(req, None, InferenceOptions::default())
            .await
            .unwrap_err();
        let trunc = err
            .downcast_ref::<crate::responses::TruncatedOutput>()
            .expect("expected typed TruncatedOutput error");
        assert_eq!(trunc.requested_max_tokens, Some(1536));
        server.await.unwrap();
    }
}
