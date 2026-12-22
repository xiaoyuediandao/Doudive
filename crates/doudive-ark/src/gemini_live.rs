//! Native full-duplex Gemini Live API (`v1beta` `BidiGenerateContent`) WebSocket backend.
//!
//! Streams continuous desktop JPEG video frames + optional 16 kHz PCM audio + real-time text
//! over a single persistent WebSocket with `proactiveVideo`, sliding-window context compression,
//! session resumption, and `NON_BLOCKING` function calling so perception and action run in parallel.

use crate::live_backend::{
    LatestVideoSlot, LiveConnection, LiveEvent, LiveSessionConfig, LiveToolCall, LiveToolResponse,
    LiveTransport, OutboundCommand,
};
use crate::types::parse_tool_call;
use anyhow::{Context, Result};
use base64::Engine as _;
use doudive_config::SecretKey;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use tracing::warn;

pub const GEMINI_LIVE_WS_URL: &str =
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// Opens an authenticated Gemini Live `v1beta` WebSocket session and awaits `setupComplete`.
pub async fn connect(api_key: &SecretKey, config: LiveSessionConfig) -> Result<LiveConnection> {
    anyhow::ensure!(!api_key.is_empty(), "缺少 GEMINI_API_KEY");
    let mut request = GEMINI_LIVE_WS_URL
        .into_client_request()
        .context("build Gemini Live WebSocket request")?;
    request.headers_mut().insert(
        "x-goog-api-key",
        HeaderValue::from_str(api_key.expose()).context("invalid Gemini API key header")?,
    );

    let (ws, _) = tokio::time::timeout(Duration::from_secs(12), connect_async(request))
        .await
        .context("Gemini Live WebSocket 连接超时")?
        .context("Gemini Live WebSocket 连接失败")?;

    let (mut sink, mut stream) = ws.split();

    let setup_payload = build_setup_payload(&config);
    sink.send(Message::Text(setup_payload.to_string().into()))
        .await
        .context("发送 Gemini Live setup 失败")?;

    // Wait for `setupComplete` before handing the session back to the desktop loop.
    let mut setup_ready = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let next = tokio::time::timeout(remaining, stream.next())
            .await
            .context("等待 Gemini Live setupComplete 超时")?;
        let Some(frame) = next else {
            anyhow::bail!("Gemini Live 在握手完成前关闭了连接");
        };
        let msg = frame.context("读取 Gemini Live 握手消息失败")?;
        if let Some(text) = ws_message_text(msg)? {
            let events = parse_server_message(&text);
            if events.iter().any(|e| matches!(e, LiveEvent::SetupComplete)) {
                setup_ready = true;
                break;
            }
        }
    }
    anyhow::ensure!(setup_ready, "Gemini Live 握手未返回 setupComplete");

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<OutboundCommand>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<LiveEvent>();
    let video = LatestVideoSlot::new();
    let video_writer = video.clone();
    let _ = ev_tx.send(LiveEvent::SetupComplete);

    // Dedicated outbound writer: commands (audio/text/toolResponse) take priority over drop-stale video.
    tokio::spawn(async move {
        let b64 = base64::engine::general_purpose::STANDARD;
        loop {
            let payload: Option<Value> = tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(OutboundCommand::AudioPcm(pcm)) => Some(json!({
                            "realtimeInput": {
                                "audio": {
                                    "mimeType": "audio/pcm;rate=16000",
                                    "data": b64.encode(&pcm),
                                }
                            }
                        })),
                        Some(OutboundCommand::AudioStreamEnd) => Some(json!({
                            "realtimeInput": { "audioStreamEnd": true }
                        })),
                        Some(OutboundCommand::Text(text)) => Some(json!({
                            "realtimeInput": { "text": text }
                        })),
                        Some(OutboundCommand::ToolResponses(resps)) => {
                            Some(build_tool_response_payload(&resps))
                        }
                        Some(OutboundCommand::Close) | None => {
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                    }
                }
                frame = video_writer.next() => {
                    frame.map(|jpeg| json!({
                        "realtimeInput": {
                            "video": {
                                "mimeType": "image/jpeg",
                                "data": b64.encode(jpeg.as_ref()),
                            }
                        }
                    }))
                }
            };
            let Some(json_msg) = payload else {
                break;
            };
            if let Err(err) = sink.send(Message::Text(json_msg.to_string().into())).await {
                warn!(error = %err, "Gemini Live outbound send failed");
                break;
            }
        }
        video_writer.close();
    });

    // Dedicated inbound reader: parses ALL parts per server message without blocking the writer.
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
                Ok(msg) => match ws_message_text(msg) {
                    Ok(Some(text)) => {
                        for ev in parse_server_message(&text) {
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
        let _ = ev_tx.send(LiveEvent::Closed(close_reason));
    });

    Ok(LiveConnection {
        transport: LiveTransport::new(cmd_tx, video),
        events: ev_rx,
    })
}

fn ws_message_text(msg: Message) -> Result<Option<String>> {
    match msg {
        Message::Text(t) => Ok(Some(t.to_string())),
        Message::Binary(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => Ok(None),
        Message::Close(frame) => {
            if let Some(f) = frame {
                anyhow::bail!("Gemini Live 关闭: {} {}", f.code, f.reason);
            }
            anyhow::bail!("Gemini Live 连接已关闭");
        }
    }
}

/// Converts Doudive's Responses-style tool schemas into Gemini Live `functionDeclarations`
/// with `behavior: "NON_BLOCKING"` so desktop video & audio keep streaming during tool execution.
pub fn convert_tools_to_gemini(tools: &[Value]) -> Value {
    let mut declarations = Vec::with_capacity(tools.len());
    for tool in tools {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            continue;
        };
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut decl = json!({
            "name": name,
            "description": description,
            "behavior": "NON_BLOCKING",
        });
        if let Some(params) = tool.get("parameters") {
            let cleaned = sanitize_gemini_schema(params);
            if cleaned
                .get("properties")
                .and_then(Value::as_object)
                .is_some_and(|m| !m.is_empty())
            {
                decl["parameters"] = cleaned;
            }
        }
        declarations.push(decl);
    }
    json!([{ "functionDeclarations": declarations }])
}

fn sanitize_gemini_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if k == "additionalProperties" {
                    continue;
                }
                out.insert(k.clone(), sanitize_gemini_schema(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

/// Builds the initial `BidiGenerateContentSetup` payload for `gemini-4-live` (`v1beta`).
pub fn build_setup_payload(config: &LiveSessionConfig) -> Value {
    let model = if config.model.starts_with("models/") {
        config.model.clone()
    } else {
        format!("models/{}", config.model)
    };
    let mut setup = json!({
        "model": model,
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "thinkingConfig": { "thinkingLevel": "minimal" }
        },
        "systemInstruction": {
            "parts": [{ "text": config.system_prompt }]
        },
        "realtimeInputConfig": {
            "turnCoverage": "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
        },
        "contextWindowCompression": {
            "slidingWindow": {}
        },
        "sessionResumption": config
            .resume_handle
            .as_ref()
            .map(|h| json!({ "handle": h }))
            .unwrap_or_else(|| json!({})),
        "inputAudioTranscription": {},
        "outputAudioTranscription": {}
    });
    if config.enable_proactive_video {
        setup["proactivity"] = json!({ "proactiveVideo": true });
    }
    if !config.tools.is_empty() {
        setup["tools"] = convert_tools_to_gemini(&config.tools);
    }
    json!({ "setup": setup })
}

pub fn build_tool_response_payload(responses: &[LiveToolResponse]) -> Value {
    let items: Vec<Value> = responses
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "response": { "result": r.output },
                "scheduling": r.scheduling.as_gemini_str(),
            })
        })
        .collect();
    json!({
        "toolResponse": {
            "functionResponses": items
        }
    })
}

/// Decodes a `BidiGenerateContentServerMessage` JSON payload into zero or more `LiveEvent`s.
pub fn parse_server_message(raw: &str) -> Vec<LiveEvent> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    if val.get("setupComplete").is_some() {
        events.push(LiveEvent::SetupComplete);
    }
    if let Some(calls) = val
        .get("toolCall")
        .and_then(|t| t.get("functionCalls"))
        .and_then(Value::as_array)
    {
        let mut parsed = Vec::with_capacity(calls.len());
        for fc in calls {
            let id = fc
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let Some(name) = fc.get("name").and_then(Value::as_str) else {
                continue;
            };
            let args_raw = fc
                .get("args")
                .map(|a| a.to_string())
                .unwrap_or_else(|| "{}".to_string());
            match parse_tool_call(name, &args_raw) {
                Ok(action) => parsed.push(LiveToolCall {
                    id,
                    name: name.to_owned(),
                    arguments_raw: args_raw,
                    action,
                }),
                Err(err) => {
                    warn!(tool = name, error = %err, "ignored unparseable Gemini Live tool call")
                }
            }
        }
        if !parsed.is_empty() {
            events.push(LiveEvent::ToolCalls(parsed));
        }
    }
    if let Some(ids) = val
        .get("toolCallCancellation")
        .and_then(|c| c.get("ids"))
        .and_then(Value::as_array)
    {
        let cancelled: Vec<String> = ids
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if !cancelled.is_empty() {
            events.push(LiveEvent::ToolCallCancelled(cancelled));
        }
    }
    if let Some(sc) = val.get("serverContent") {
        if let Some(text) = sc
            .get("interimInputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            events.push(LiveEvent::InputTranscript {
                text: text.to_owned(),
                is_final: false,
            });
        }
        if let Some(text) = sc
            .get("inputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            events.push(LiveEvent::InputTranscript {
                text: text.to_owned(),
                is_final: true,
            });
        }
        if let Some(text) = sc
            .get("outputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            events.push(LiveEvent::OutputTranscript {
                text: text.to_owned(),
                is_final: false,
            });
        }
        if let Some(parts) = sc
            .get("modelTurn")
            .and_then(|m| m.get("parts"))
            .and_then(Value::as_array)
        {
            for p in parts {
                if let Some(text) = p.get("text").and_then(Value::as_str) {
                    if !text.is_empty() {
                        events.push(LiveEvent::TextDelta(text.to_owned()));
                    }
                }
            }
        }
        let interrupted = sc
            .get("interrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let turn_complete = sc
            .get("turnComplete")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let idle = sc
            .get("interactionStatus")
            .and_then(Value::as_str)
            .is_none_or(|s| s == "IDLE");
        if interrupted || turn_complete {
            events.push(LiveEvent::TurnComplete { interrupted, idle });
        }
    }
    if let Some(handle) = val
        .get("sessionResumptionUpdate")
        .and_then(|s| s.get("newHandle"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        events.push(LiveEvent::SessionResumption(handle.to_owned()));
    }
    if let Some(go_away) = val.get("goAway") {
        let time_left = go_away
            .get("timeLeft")
            .and_then(Value::as_str)
            .map(str::to_owned);
        events.push(LiveEvent::GoAway { time_left });
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_backend::ToolScheduling;
    use crate::tools::{build_system_prompt, skydive_tools_schema};
    use crate::types::AgentAction;
    use doudive_config::OperatingMode;

    #[test]
    fn builds_valid_gemini_4_live_setup_with_non_blocking_tools_and_proactive_video() {
        let cfg = LiveSessionConfig {
            model: "gemini-4-live".into(),
            mode: OperatingMode::Live,
            system_prompt: build_system_prompt(OperatingMode::Live, ""),
            tools: skydive_tools_schema(OperatingMode::Live),
            enable_proactive_video: true,
            resume_handle: Some("handle_abc".into()),
        };
        let payload = build_setup_payload(&cfg);
        assert_eq!(payload["setup"]["model"], "models/gemini-4-live");
        assert_eq!(
            payload["setup"]["generationConfig"]["responseModalities"][0],
            "AUDIO"
        );
        assert_eq!(
            payload["setup"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "minimal"
        );
        assert_eq!(payload["setup"]["proactivity"]["proactiveVideo"], true);
        assert_eq!(
            payload["setup"]["realtimeInputConfig"]["turnCoverage"],
            "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
        );
        assert_eq!(
            payload["setup"]["sessionResumption"]["handle"],
            "handle_abc"
        );
        let decls = payload["setup"]["tools"][0]["functionDeclarations"]
            .as_array()
            .unwrap();
        assert!(decls.iter().any(|d| d["name"] == "gui_keys"));
        assert!(decls.iter().any(|d| d["name"] == "gui_click"));
        assert!(decls.iter().all(|d| d["behavior"] == "NON_BLOCKING"));
        assert!(!payload.to_string().contains("additionalProperties"));
    }

    #[test]
    fn parses_gemini_live_tool_calls_transcripts_and_lifecycle_events() {
        let msg = json!({
            "toolCall": {
                "functionCalls": [
                    {
                        "id": "call_1",
                        "name": "gui_keys",
                        "args": { "keys": ["left", "down", "left"], "interval_ms": 40 }
                    },
                    {
                        "id": "call_2",
                        "name": "gui_click",
                        "args": { "x": 512, "y": 400, "target": "Play" }
                    }
                ]
            }
        })
        .to_string();
        let events = parse_server_message(&msg);
        assert_eq!(events.len(), 1);
        match &events[0] {
            LiveEvent::ToolCalls(calls) => {
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[0].id, "call_1");
                assert!(matches!(
                    &calls[0].action,
                    AgentAction::KeySequence { keys, interval_ms: 40, .. } if keys.len() == 3
                ));
                assert!(matches!(&calls[1].action, AgentAction::Click { .. }));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let sc = json!({
            "serverContent": {
                "inputTranscription": { "text": "往左滑" },
                "outputTranscription": { "text": "好的" },
                "turnComplete": true,
                "interactionStatus": "IDLE"
            },
            "sessionResumptionUpdate": { "newHandle": "res_42" }
        })
        .to_string();
        let sc_events = parse_server_message(&sc);
        assert!(sc_events.iter().any(|e| matches!(
            e,
            LiveEvent::InputTranscript { text, is_final: true } if text == "往左滑"
        )));
        assert!(sc_events.iter().any(|e| matches!(
            e,
            LiveEvent::TurnComplete {
                interrupted: false,
                idle: true
            }
        )));
        assert!(sc_events
            .iter()
            .any(|e| matches!(e, LiveEvent::SessionResumption(h) if h == "res_42")));

        let tr = build_tool_response_payload(&[LiveToolResponse {
            id: "call_1".into(),
            name: "gui_keys".into(),
            output: "Pressed 3 keys".into(),
            scheduling: ToolScheduling::Silent,
        }]);
        assert_eq!(
            tr["toolResponse"]["functionResponses"][0]["scheduling"],
            "SILENT"
        );
    }
}
