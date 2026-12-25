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
    build_turn_body, error_code, extract_output_text, parse_usage, set_speed_for_url,
    InferenceOptions, ResponsesTurnRequest, ToolStream,
};
use crate::tools::{build_system_prompt, skydive_tools_schema};
use crate::types::{StreamEvent, TokenUsage, TurnCompletion};
use anyhow::{Context, Result};
use doudive_config::{ModelSpeed, OperatingMode, SecretKey};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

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
    let mut tools = skydive_tools_schema(mode);
    options.configure_tools(&mut tools);
    let mut body = json!({
        "type": "response.create",
        "model": model,
        "store": false,
        "generate": false,
        "instructions": build_system_prompt(mode, custom_instructions),
        "tools": tools,
        "input": [],
    });
    if options.require_tool_call && !tools.is_empty() {
        body["tool_choice"] = json!("required");
    }
    set_speed_for_url(&mut body, base_url, model, speed);
    body
}

/// Persistent `TCP_NODELAY` WebSocket client for OpenAI Responses API (`gpt-6.1-terra` etc.).
pub struct OpenAiResponsesWs {
    base_url: String,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    connect_rtt_ms: u64,
}

impl OpenAiResponsesWs {
    /// Opens an authenticated `TCP_NODELAY` WebSocket to `wss://.../responses`.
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
        let ws = tokio::time::timeout(Duration::from_secs(15), connect_ws_fast(request))
            .await
            .context("OpenAI Responses WebSocket 连接超时")?
            .context("OpenAI Responses WebSocket 连接失败")?;
        let connect_rtt_ms = (t0.elapsed().as_millis() as u64 / 2).max(1);
        Ok(Self {
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
            ws,
            connect_rtt_ms,
        })
    }

    pub fn connect_rtt_ms(&self) -> u64 {
        self.connect_rtt_ms
    }

    /// Sends a lightweight WebSocket Ping keepalive to keep proxy/NAT tunnels warm.
    pub async fn ping(&mut self) -> Result<()> {
        self.ws
            .send(Message::Ping(b"keepalive".to_vec().into()))
            .await
            .context("send OpenAI Responses WS ping")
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
        let payload = build_prewarm_payload(
            &self.base_url,
            model,
            mode,
            custom_instructions,
            speed,
            options,
        );
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .context("发送 OpenAI Responses WS 预热请求失败")?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(frame) = tokio::time::timeout(rem, self.ws.next())
                .await
                .context("等待 OpenAI Responses WS 预热超时")?
            else {
                anyhow::bail!("OpenAI Responses WS 预热期间连接关闭");
            };
            let frame = frame.context("读取 OpenAI Responses WS 预热帧失败")?;
            match frame {
                Message::Ping(p) => {
                    let _ = self.ws.send(Message::Pong(p)).await;
                }
                Message::Pong(_) | Message::Frame(_) => {}
                Message::Close(c) => {
                    anyhow::bail!("OpenAI Responses WS 关闭: {c:?}");
                }
                Message::Text(_) | Message::Binary(_) => {
                    let ev: Value = serde_json::from_slice(&frame.into_data())
                        .context("解析 OpenAI Responses WS 预热 JSON 失败")?;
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
        let idle_timeout = match req.speed {
            ModelSpeed::Fastest => Duration::from_secs(25),
            ModelSpeed::Default => Duration::from_secs(35),
            ModelSpeed::Deep => Duration::from_secs(75),
        };
        let body = build_turn_body(&self.base_url, req, options, true)?;
        let t0 = Instant::now();
        self.ws
            .send(Message::Text(body.to_string().into()))
            .await
            .context("发送 OpenAI Responses WS response.create 失败")?;

        let mut ttft_ms: Option<f64> = None;
        let mut full_text = String::new();
        let mut response_id: Option<String> = None;
        let mut service_tier = None;
        let mut usage = TokenUsage::default();
        let mut tools = ToolStream::default();

        'receive: while let Some(frame_res) = tokio::time::timeout(idle_timeout, self.ws.next())
            .await
            .context("OpenAI Responses WS 流式响应空闲超时")?
        {
            let msg = frame_res.context("读取 OpenAI Responses WS 帧失败")?;
            let raw = match msg {
                Message::Text(t) => t.to_string(),
                Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                Message::Ping(p) => {
                    let _ = self.ws.send(Message::Pong(p)).await;
                    continue;
                }
                Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(c) => anyhow::bail!("OpenAI Responses WS 中途关闭: {c:?}"),
            };
            let ev: Value =
                serde_json::from_str(&raw).context("无效的 OpenAI Responses WS 事件")?;
            let etype = ev.get("type").and_then(Value::as_str).unwrap_or("");

            if ttft_ms.is_none()
                && (etype.contains("delta") || etype == "response.output_item.added")
            {
                ttft_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
            }

            match etype {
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
                    response_id = r.get("id").and_then(Value::as_str).map(str::to_owned);
                    service_tier = r
                        .get("service_tier")
                        .and_then(Value::as_str)
                        .filter(|v| matches!(*v, "fast" | "default" | "auto" | "standard" | "flex"))
                        .map(str::to_owned);
                    usage = parse_usage(r.get("usage"));
                    if let Some(items) = r.get("output").and_then(Value::as_array) {
                        for item in items {
                            tools.emit(item, tx.as_ref())?;
                        }
                    }
                    if full_text.is_empty() {
                        full_text = extract_output_text(r);
                    }
                    break 'receive;
                }
                "error" | "response.failed" | "response.incomplete" => {
                    let mut code = error_code(ev.get("response").unwrap_or(&ev));
                    if let Some(reason) = ev
                        .pointer("/response/incomplete_details/reason")
                        .and_then(Value::as_str)
                    {
                        code = reason
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .take(40)
                            .collect();
                    }
                    anyhow::bail!("OpenAI Responses WS 未完成请求 {etype} ({code})");
                }
                _ => {}
            }
        }

        anyhow::ensure!(response_id.is_some(), "OpenAI Responses WS 流中途断开");
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let completion = TurnCompletion {
            service_tier,
            response_id,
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

    pub async fn close(mut self) {
        let _ = self.ws.send(Message::Close(None)).await;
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
}
