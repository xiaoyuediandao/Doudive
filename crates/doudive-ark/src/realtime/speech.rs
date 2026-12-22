//! Optional, speech-only second input alongside the continuous audio/video
//! session. One socket per local utterance. There is no transcription file,
//! tool authority, screen data, cross-turn history or unbounded input queue.
//! https://docs.volcengine.com/docs/doubao-voice/bidirectional-streaming-automatic-speech-recognition-websocket?lang=zh
use super::*;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

#[path = "speech_low.rs"]
mod low;

const URL: &str = "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async";
const BYTES_PER_MS: usize = 32;
const FRAME: usize = 100 * BYTES_PER_MS;
const MAX_REPLY: usize = 512 * 1024;

#[derive(Clone)]
pub enum SpeechEvent {
    Partial(String),
    Final(String),
    Unavailable,
}

pub struct SpeechStream {
    tx: Option<mpsc::Sender<Vec<u8>>>,
    rx: watch::Receiver<Option<SpeechEvent>>,
    chunk: Vec<u8>,
    frame_bytes: usize,
    worker: JoinHandle<()>,
}

impl Drop for SpeechStream {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl SpeechStream {
    /// Caller supplies the exact onset (including the pre-roll and this
    /// tick). A late handshake never blocks the original media clock.
    pub fn start(key: SecretKey, onset: &[i16]) -> Option<Self> {
        Self::open(key, onset, false)
    }

    /// One local utterance, one independent SeedASR 2.0 low-latency connection.
    pub fn start_low_latency(key: SecretKey, onset: &[i16]) -> Option<Self> {
        Self::open(key, onset, true)
    }

    fn open(key: SecretKey, onset: &[i16], low_latency: bool) -> Option<Self> {
        if key.is_empty() || onset.is_empty() || onset.len() > 16_000 * 2 {
            return None;
        }
        let frame_bytes = if low_latency {
            PACKET_SAMPLES * 2
        } else {
            FRAME
        };
        let (tx, input) = mpsc::channel(32 * FRAME / frame_bytes);
        let (output, rx) = watch::channel(None);
        let worker = tokio::spawn(async move {
            let receive = async {
                if low_latency {
                    low::run(key, input, &output, None).await
                } else {
                    run(key, input, &output).await
                }
            };
            if !matches!(timeout(Duration::from_secs(100), receive).await, Ok(Ok(()))) {
                output.send_replace(Some(SpeechEvent::Unavailable));
            }
        });
        let mut stream = Self {
            tx: Some(tx),
            rx,
            chunk: Vec::with_capacity(frame_bytes),
            frame_bytes,
            worker,
        };
        let bytes = onset
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        stream.feed(&bytes).then_some(stream)
    }

    /// False means the *entire* auxiliary reading must be discarded.
    /// Never let a dropped packet turn a suffix into a new instruction.
    pub fn push(&mut self, bytes: &[u8; PACKET_SAMPLES * 2]) -> bool {
        self.feed(bytes)
    }

    fn feed(&mut self, mut bytes: &[u8]) -> bool {
        while !bytes.is_empty() {
            let n = bytes.len().min(self.frame_bytes - self.chunk.len());
            self.chunk.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if self.chunk.len() == self.frame_bytes && !self.flush() {
                return false;
            }
        }
        true
    }

    fn flush(&mut self) -> bool {
        let data = std::mem::replace(&mut self.chunk, Vec::with_capacity(self.frame_bytes));
        self.tx.as_ref().is_some_and(|tx| tx.try_send(data).is_ok())
    }

    pub fn finish(&mut self) -> bool {
        let ok = self.chunk.is_empty() || self.flush();
        self.tx.take().is_some() && ok
    }

    pub fn poll(&mut self) -> Option<SpeechEvent> {
        // has_changed() also reports Closed after the final send. Inspect
        // the last value even in that case, without repeating partials.
        let value = self.rx.borrow_and_update();
        value.has_changed().then(|| value.clone()).flatten()
    }
}

fn packet(kind: u8, bytes: &[u8]) -> Message {
    let mut b = Vec::with_capacity(bytes.len() + 8);
    b.extend([0x11, kind, if kind == 0x10 { 0x10 } else { 0 }, 0]);
    b.extend((bytes.len() as u32).to_be_bytes());
    b.extend(bytes);
    Message::Binary(b.into())
}

fn decode(raw: &[u8], ended: bool, sent: usize) -> Result<Option<SpeechEvent>> {
    ensure!(
        (8..=MAX_REPLY).contains(&raw.len())
            && raw[0] == 0x11
            && raw[1] >> 4 == 9
            && raw[2] == 0x10,
        "流式识别服务不可用"
    );
    let flags = raw[1] & 15;
    ensure!(flags <= 3, "不支持的流式识别事件");
    let last = flags & 2 != 0;
    let offset = if flags & 1 == 1 { 8 } else { 4 };
    ensure!(raw.len() >= offset + 4, "流式识别回包缺失");
    let size = u32::from_be_bytes(raw[offset..offset + 4].try_into()?) as usize;
    ensure!(size == raw.len() - offset - 4, "流式识别回包长度不符");
    let v: Value = serde_json::from_slice(&raw[offset + 4..])?;
    ensure!(v["code"].as_i64().is_none_or(|n| n == 0), "识别失败");
    let text = v["result"]["text"].as_str().unwrap_or_default().trim();
    ensure!(text.chars().count() <= 4096, "语音过长");
    if !last {
        return Ok((!text.is_empty()).then(|| SpeechEvent::Partial(text.to_owned())));
    }
    let duration = v["audio_info"]["duration"]
        .as_u64()
        .context("未确认识别时长")?;
    ensure!(
        ended && !text.is_empty() && duration.abs_diff((sent / BYTES_PER_MS) as u64) <= 20,
        "未收到完整语音"
    );
    Ok(Some(SpeechEvent::Final(text.to_owned())))
}

async fn run(
    key: SecretKey,
    mut input: mpsc::Receiver<Vec<u8>>,
    output: &watch::Sender<Option<SpeechEvent>>,
) -> Result<()> {
    let mut req = URL.into_client_request()?;
    let mut header = HeaderValue::from_str(key.expose())?;
    header.set_sensitive(true);
    req.headers_mut().insert("X-Api-Key", header);
    req.headers_mut().insert(
        "X-Api-Resource-Id",
        HeaderValue::from_static("volc.seedasr.sauc.duration"),
    );
    req.headers_mut().insert(
        "X-Api-Request-Id",
        HeaderValue::from_str(&uuid::Uuid::new_v4().to_string())?,
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_REPLY))
        .max_frame_size(Some(MAX_REPLY));
    let (mut ws, _) = timeout(
        Duration::from_millis(1800),
        connect_async_with_config(req, Some(config), true),
    )
    .await??;
    let body = json!({
        "user":{"uid":"doudive"},
        "audio":{"format":"pcm","codec":"raw","rate":16000,"bits":16,"channel":1},
        "request":{"model_name":"bigmodel","enable_punc":true,"enable_itn":true,
            "show_utterances":true,"enable_nonstream":false,"end_window_size":850}
    });
    ws.send(packet(0x10, &serde_json::to_vec(&body)?)).await?;
    let (mut out, mut stream) = ws.split();
    let mut sent = 0;
    let mut ended = false;
    let deadline = tokio::time::sleep(Duration::from_secs(100));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            b = input.recv(), if !ended => {
                let msg = match b {
                    Some(data) => {
                        sent += data.len();
                        packet(0x20, &data)
                    }
                    None => {
                        ended = true;
                        deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(1400));
                        packet(0x22, &[])
                    }
                };
                timeout(Duration::from_millis(800), out.send(msg)).await??;
            }
            msg = stream.next() => {
                match msg.context("识别通道已关闭")?? {
                    Message::Binary(b) => {
                        if let Some(update) = decode(&b,ended,sent)? {
                            let done = matches!(update, SpeechEvent::Final(_));
                            output.send_replace(Some(update));
                            if done {
                                let _ = timeout(Duration::from_millis(80),out.close()).await;
                                return Ok(());
                            }
                        }
                    }
                    Message::Ping(payload) => out.send(Message::Pong(payload)).await?,
                    Message::Close(_) => bail!("识别未结束"),
                    _ => {}
                }
            }
            _ = &mut deadline => bail!("识别等待超时"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply(flags: u8, value: Value) -> Vec<u8> {
        let mut b = vec![0x11, 0x90 | flags, 0x10, 0];
        if flags & 1 != 0 {
            b.extend(1u32.to_be_bytes());
        }
        let payload = serde_json::to_vec(&value).unwrap();
        b.extend((payload.len() as u32).to_be_bytes());
        b.extend(payload);
        b
    }
    #[test]
    fn final_requires_the_last_packet_and_all_of_the_audio() {
        let words = json!({"result":{"text":" 请打开日历 "},"audio_info":{"duration":1200}});
        let n = 1200 * BYTES_PER_MS;
        assert!(decode(&reply(0, json!({})), false, 0).unwrap().is_none());
        assert!(matches!(
            decode(&reply(1, words.clone()), true, n).unwrap(),
            Some(SpeechEvent::Partial(_))
        ));
        let final_packet = reply(3, words);
        assert!(
            matches!(decode(&final_packet,true,n).unwrap(), Some(SpeechEvent::Final(s)) if s=="请打开日历")
        );
        assert!(decode(&final_packet, false, n).is_err());
        assert!(decode(&final_packet, true, n + FRAME).is_err());
        for i in 0..final_packet.len() {
            assert!(decode(&final_packet[..i], true, n).is_err());
        }
        for body in [
            json!({"result":{"text":"点击"}}),
            json!({"audio_info":{"duration":1200}}),
        ] {
            assert!(decode(&reply(2, body), true, n).is_err());
        }
    }
    #[test]
    fn media_frames_have_no_wav_header_or_extra_audio_at_eos() {
        assert_eq!(
            packet(0x20, &[1, 2]).into_data().as_ref(),
            &[17, 32, 0, 0, 0, 0, 0, 2, 1, 2]
        );
        assert_eq!(
            packet(0x22, &[]).into_data().as_ref(),
            &[17, 34, 0, 0, 0, 0, 0, 0]
        );
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    fn mock(
        cap: usize,
    ) -> (
        SpeechStream,
        mpsc::Receiver<Vec<u8>>,
        watch::Sender<Option<SpeechEvent>>,
    ) {
        let (tx, input) = mpsc::channel(cap);
        let (output, rx) = watch::channel(None);
        (
            SpeechStream {
                tx: Some(tx),
                rx,
                chunk: Vec::new(),
                frame_bytes: FRAME,
                worker: tokio::spawn(std::future::pending()),
            },
            input,
            output,
        )
    }
    #[tokio::test]
    async fn onset_frames_and_eos_do_not_duplicate_samples_or_lose_the_last_reply() {
        let (mut speech, mut input, output) = mock(8);
        assert!(speech.feed(&[1; FRAME + PACKET_SAMPLES * 2]));
        for i in 2..8 {
            assert!(speech.push(&[i; PACKET_SAMPLES * 2]));
        }
        assert!(speech.finish());
        assert!(!speech.finish());
        let mut bytes = Vec::new();
        while let Some(data) = input.recv().await {
            bytes.extend(data);
        }
        let expected = [1, 1, 1, 1, 1, 1, 2, 3, 4, 5, 6, 7]
            .map(|v| [v; PACKET_SAMPLES * 2])
            .concat();
        assert_eq!(bytes.len(), expected.len());
        assert_eq!(bytes, expected);
        output.send_replace(Some(SpeechEvent::Partial("打开".into())));
        assert!(matches!(speech.poll(), Some(SpeechEvent::Partial(_))));
        assert!(speech.poll().is_none());
        output.send_replace(Some(SpeechEvent::Final("打开浏览器".into())));
        drop(output);
        assert!(matches!(speech.poll(),Some(SpeechEvent::Final(s)) if s=="打开浏览器"));
        assert!(speech.poll().is_none());
    }
    #[tokio::test]
    async fn saturation_is_an_immediate_whole_turn_failure_even_during_flush() {
        let (mut speech, _input, _output) = mock(1);
        assert!(speech.feed(&[0; FRAME]));
        assert!(!speech.feed(&[0; FRAME]));
        let (mut speech, _input, _output) = mock(1);
        assert!(speech.feed(&[0; FRAME + 2]));
        assert!(!speech.finish());
    }
}
