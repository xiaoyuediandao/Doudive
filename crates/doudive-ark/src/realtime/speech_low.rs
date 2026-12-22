//! SeedASR 2.0 transcription with a caller-owned endpoint. A partial
//! transcript is never promoted on silence, a socket close or a timeout.
//! https://docs.volcengine.com/docs/doubao-voice/real-time-speech-recognition?lang=zh
use super::*;

const ENDPOINT: &str = "wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime";
const PARTIAL: &str = "conversation.item.input_audio_transcription.partial";
const COMPLETE: &str = "conversation.item.input_audio_transcription.completed";
const COMMITTED: &str = "input_audio_buffer.committed";

fn session(terms: Option<&[String]>) -> Value {
    let mut v = json!({
        "type": "session.create",
        "session": {"type": "transcription", "audio": {"input": {
            "format": {"type": "pcm", "rate": 16000},
            "transcription": {"model": "seed-asr-realtime-2.0", "delay": "low"},
            "turn_detection": null
        }}}
    });
    if let Some(names) = terms {
        let asr = &mut v["session"]["audio"]["input"]["transcription"];
        asr["delay"] = json!("high");
        asr["keywords"] = json!(names);
    }
    v
}

#[derive(Default)]
struct Turn {
    id: Option<String>,
    sent: usize,
    ended: bool,
    committed: bool,
}

impl Turn {
    fn receive(&mut self, event: &Value) -> Result<Option<SpeechEvent>> {
        let kind = event["type"].as_str().context("缺少识别事件")?;
        match kind {
            "error"
            | "conversation.item.input_audio_transcription.failed"
            | "input_audio_buffer.speech_started"
            | "input_audio_buffer.speech_stopped"
            | "session.closed" => bail!("独立识别被中断"),
            COMMITTED | PARTIAL | COMPLETE => {}
            // In particular, conversation.item.done is not a transcript.
            _ => return Ok(None),
        }
        let id = event["item_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .context("缺少语音段标识")?;
        if let Some(old) = &self.id {
            ensure!(old == id, "语音段不一致");
        } else {
            self.id = Some(id.to_owned());
        }
        if kind == COMMITTED {
            ensure!(
                self.ended && !self.committed && event["previous_item_id"].is_null(),
                "识别片段未与本地句末对齐"
            );
            self.committed = true;
            return Ok(None);
        }
        ensure!(
            event["content_index"].as_u64() == Some(0),
            "识别内容序号异常"
        );
        let name = if kind == COMPLETE {
            "transcript"
        } else {
            "partial_transcript"
        };
        let words = event[name].as_str().context("语音文本不可用")?.trim();
        ensure!(words.chars().count() <= 4096, "语音过长");
        if kind == PARTIAL {
            return Ok((!words.is_empty()).then(|| SpeechEvent::Partial(words.to_owned())));
        }
        let ms = event["usage"]["audio_duration_ms"]
            .as_u64()
            .context("未确认识别时长")?;
        // Allow rounding to a whole millisecond, never a missing 20ms packet.
        ensure!(
            self.committed
                && self.sent > 0
                && !words.is_empty()
                && ms.abs_diff((self.sent / BYTES_PER_MS) as u64) <= 1,
            "未收到完整语音"
        );
        Ok(Some(SpeechEvent::Final(words.to_owned())))
    }
}

fn wire(v: Value) -> Message {
    Message::Text(v.to_string().into())
}

pub(super) async fn run(
    key: SecretKey,
    mut input: mpsc::Receiver<Vec<u8>>,
    output: &watch::Sender<Option<SpeechEvent>>,
    terms: Option<&[String]>,
) -> Result<()> {
    let mut req = ENDPOINT.into_client_request()?;
    let mut auth = HeaderValue::from_str(key.expose())?;
    auth.set_sensitive(true);
    req.headers_mut().insert("X-Api-Key", auth);
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(MAX_REPLY))
        .max_frame_size(Some(MAX_REPLY));
    let mut socket = timeout(Duration::from_millis(1800), async {
        let (mut socket, _) = connect_async_with_config(req, Some(cfg), true).await?;
        socket.send(wire(session(terms))).await?;
        loop {
            match socket.next().await.context("识别服务不可用")?? {
                Message::Ping(payload) => socket.send(Message::Pong(payload)).await?,
                Message::Text(body) => {
                    let reply: Value = serde_json::from_str(&body)?;
                    ensure!(reply["type"] == "session.created", "独立识别未就绪");
                    return Ok::<_, anyhow::Error>(socket);
                }
                _ => bail!("识别握手失败"),
            }
        }
    })
    .await??;
    let mut turn = Turn::default();
    let deadline = tokio::time::sleep(Duration::from_secs(100));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            bytes = input.recv(), if !turn.ended => {
                let event = match bytes {
                    Some(bytes) => {
                        turn.sent += bytes.len();
                        json!({"type": "input_audio_buffer.append", "audio": STANDARD.encode(&bytes)})
                    }
                    None => {
                        turn.ended = true;
                        let finish_ms = if terms.is_some() { 2500 } else { 1250 };
                        deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(finish_ms));
                        json!({"type": "input_audio_buffer.commit"})
                    }
                };
                timeout(Duration::from_millis(800), socket.send(wire(event))).await??;
            }
            item = socket.next() => match item.context("独立识别连接已断开")?? {
                Message::Text(body) => {
                    if let Some(reply) = turn.receive(&serde_json::from_str(&body)?)? {
                        let terminal = matches!(reply, SpeechEvent::Final(_));
                        output.send_replace(Some(reply));
                        if terminal {
                            let _ = timeout(
                                Duration::from_millis(80),
                                socket.send(wire(json!({"type": "session.close"}))),
                            )
                            .await;
                            return Ok(());
                        }
                    }
                }
                Message::Ping(payload) => socket.send(Message::Pong(payload)).await?,
                Message::Pong(_) => {}
                _ => bail!("独立识别连接异常"),
            },
            _ = &mut deadline => bail!("独立识别未收到句末"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn final_event() -> Value {
        json!({
            "type": COMPLETE,
            "item_id": "abc",
            "content_index": 0,
            "transcript": "保留标题，不要发布。",
            "usage": {"audio_duration_ms": 1000}
        })
    }

    fn committed() -> Turn {
        let mut t = Turn {
            sent: 32000,
            ended: true,
            ..Default::default()
        };
        assert!(t
            .receive(&json!({"type": COMMITTED, "item_id": "abc", "previous_item_id": null}))
            .unwrap()
            .is_none());
        t
    }

    #[test]
    fn low_delay_is_transcription_only_and_locally_ended() {
        let v = session(None);
        assert_eq!(v["session"]["type"], "transcription");
        let input = &v["session"]["audio"]["input"];
        assert_eq!(input["transcription"]["delay"], "low");
        assert!(input["transcription"].get("keywords").is_none());
        assert_eq!(input.get("turn_detection"), Some(&Value::Null));
        assert!(v["session"].get("tools").is_none());
        assert!(!v.to_string().contains("image"));
    }

    #[test]
    fn dedicated_second_pass_supports_keywords_separately() {
        let v = session(Some(&["东山".into(), "西海".into()]));
        let config = &v["session"]["audio"]["input"];
        assert_eq!(config["transcription"]["delay"], "high");
        assert_eq!(config["transcription"]["keywords"], json!(["东山", "西海"]));
        assert_eq!(config["turn_detection"], Value::Null);
    }

    #[test]
    fn partial_or_done_cannot_substitute_for_committed_transcript() {
        let mut t = Turn::default();
        let part = json!({
            "type": PARTIAL,
            "content_index": 0,
            "item_id": "abc",
            "partial_transcript": "保留标题"
        });
        assert!(matches!(
            t.receive(&part).unwrap(),
            Some(SpeechEvent::Partial(_))
        ));
        assert!(t
            .receive(&json!({"type": "conversation.item.done"}))
            .unwrap()
            .is_none());
        assert!(t.receive(&final_event()).is_err());
        assert!(t
            .receive(&json!({"type": COMMITTED, "item_id": "abc"}))
            .is_err());
        t.ended = true;
        assert!(t
            .receive(&json!({"type": COMMITTED, "item_id": "def"}))
            .is_err());
        let mut good = committed();
        assert!(matches!(
            good.receive(&final_event()).unwrap(),
            Some(SpeechEvent::Final(s)) if s == "保留标题，不要发布。"
        ));
    }

    #[test]
    fn wrong_item_or_missing_packet_invalidates_entire_turn() {
        for (key, value) in [
            ("item_id", json!("other")),
            ("content_index", json!(1)),
            ("transcript", json!(" ")),
            ("usage", json!({"audio_duration_ms": 980})),
            ("usage", Value::Null),
        ] {
            let mut v = final_event();
            v[key] = value;
            assert!(committed().receive(&v).is_err());
        }
        assert!(committed()
            .receive(&json!({"type": COMMITTED, "item_id": "abc"}))
            .is_err());
        assert!(committed().receive(&json!({"type": "error"})).is_err());
    }
}
