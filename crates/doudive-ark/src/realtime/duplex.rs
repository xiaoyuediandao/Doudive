//! Full-duplex Seed transport. The WebSocket is a single ordered TCP stream,
//! so a write that has already started can't be preempted by another write.
//! A congested video upload must not also stall incoming events, the PCM
//! clock, or the task executor. The service has no acknowledgement of image
//! comprehension. A successful flush is only a local transport milestone.
use super::*;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::Instant;

/// Metadata only. No pixels, speech, model responses or document contents.
#[derive(Default, Clone)]
pub struct MediaStats(Arc<Count>);
#[derive(Default)]
struct Count {
    pcm: AtomicU64,
    images: AtomicU64,
    dropped: AtomicU64,
    max_queue_us: AtomicU64,
    max_gap_us: AtomicU64,
}
impl MediaStats {
    pub fn sent(&self) -> (u64, u64) {
        (
            self.0.pcm.load(Ordering::Relaxed),
            self.0.images.load(Ordering::Relaxed),
        )
    }
    pub fn dropped(&self) -> u64 {
        self.0.dropped.load(Ordering::Relaxed)
    }
    pub fn max_queue_us(&self) -> u64 {
        self.0.max_queue_us.load(Ordering::Relaxed)
    }
    pub fn max_gap_us(&self) -> u64 {
        self.0.max_gap_us.load(Ordering::Relaxed)
    }
}

const AUDIO_WINDOW: usize = 64;
const EVENT_WINDOW: usize = 48;
const MAX_AUDIO_LAG: Duration = Duration::from_millis(1500);
const MAX_VIDEO_AGE: Duration = Duration::from_millis(125);
const SLOW_WRITE_THRESHOLD: Duration = Duration::from_millis(120);
/// Minimum inter-packet spacing for PCM audio frames (official Seed-Realtime 1.0 requires
/// steady ~20ms/640B cadence; 16ms absorbs OS timer jitter on live ticks while smoothing bursts).
const MIN_AUDIO_PACING: Duration = Duration::from_millis(16);

enum Packet {
    Audio(Box<[u8; PACKET_SAMPLES * 2]>),
    Control(Value),
}
struct Ordered {
    at: Instant,
    data: Packet,
}
struct Picture {
    at: Instant,
    jpeg: std::sync::Arc<Vec<u8>>,
    ack: oneshot::Sender<bool>,
}

/// Latest-only, drop-stale video handoff decoupled from audio/control FIFO.
struct VideoSlot {
    pending: Mutex<Option<Picture>>,
    notify: Notify,
    closed: AtomicBool,
    writing_video: AtomicBool,
    counters: Arc<Count>,
}

impl VideoSlot {
    fn new(counters: Arc<Count>) -> Self {
        Self {
            pending: Mutex::new(None),
            notify: Notify::new(),
            closed: AtomicBool::new(false),
            writing_video: AtomicBool::new(false),
            counters,
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.writing_video.store(false, Ordering::Release);
        if let Some(old) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = old.ack.send(false);
        }
        self.notify.notify_waiters();
    }

    fn enqueue(&self, frame: Picture) -> Result<()> {
        let evicted = {
            let mut slot = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::Acquire) {
                bail!("画面上行已中断");
            }
            slot.replace(frame)
        };
        if let Some(old) = evicted {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            let _ = old.ack.send(false);
        }
        self.notify.notify_one();
        Ok(())
    }

    async fn take(&self) -> Option<Picture> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut slot = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(frame) = slot.take() {
                    return Some(frame);
                }
                if self.closed.load(Ordering::Acquire) {
                    return None;
                }
            }
            notified.await;
        }
    }
}

/// One producer at the edge of the rate limit. Never buffer a sequence
/// of images to catch up. Stale or busy frames are dropped without harming audio.
#[derive(Clone)]
pub struct VideoSender(Arc<VideoSlot>);

impl VideoSender {
    pub async fn publish(&self, jpeg: std::sync::Arc<Vec<u8>>) -> Result<bool> {
        if self.0.closed.load(Ordering::Acquire) {
            bail!("画面上行已中断");
        }
        if self.0.writing_video.load(Ordering::Acquire) {
            self.0.counters.dropped.fetch_add(1, Ordering::Relaxed);
            return Ok(false);
        }
        let (ack, sent) = oneshot::channel();
        let frame = Picture {
            at: Instant::now(),
            jpeg,
            ack,
        };
        self.0.enqueue(frame)?;
        match sent.await {
            Ok(delivered) => Ok(delivered),
            Err(_) => {
                if self.0.closed.load(Ordering::Acquire) {
                    bail!("画面上行已中断");
                }
                Ok(false)
            }
        }
    }
}

pub struct Duplex {
    stats: MediaStats,
    ordered: mpsc::Sender<Ordered>,
    video: VideoSender,
    events: mpsc::Receiver<Event>,
    ended: oneshot::Receiver<Result<()>>,
    // Dropping the receiver of events alone is not enough. Wake the
    // writer even if the peer is not responding or the socket is full.
    stop: Option<oneshot::Sender<()>>,
}

impl Drop for Duplex {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Duplex {
    fn spawn<S>(wire: WebSocketStream<S>) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::with_stats(wire, MediaStats::default())
    }

    fn with_stats<S>(wire: WebSocketStream<S>, stats: MediaStats) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (ordered, commands) = mpsc::channel(AUDIO_WINDOW);
        let video_slot = Arc::new(VideoSlot::new(stats.0.clone()));
        let (incoming, events) = mpsc::channel(EVENT_WINDOW);
        let (end, ended) = oneshot::channel();
        let (stop, stopped) = oneshot::channel();
        let counters = stats.clone();
        let slot_task = video_slot.clone();
        tokio::spawn(async move {
            let (mut tx, mut rx) = wire.split();
            let mut writing = false;
            let result = tokio::select! {
                biased;
                _ = stopped => Ok(()),
                write = write_media(&mut tx, commands, &slot_task, &mut writing, &counters.0) => write,
                read = read_events(&mut rx, &incoming) => read,
            };
            // Neither the media queues nor the planner can outlive this
            // connection. Don't wait for a close handshake on the UI path.
            slot_task.close();
            let _ = end.send(result);
            // Never flush a partly buffered message after user cancellation.
            if writing {
                return;
            }
            let _ = timeout(Duration::from_millis(800), async {
                tx.send(Message::Text(r#"{"type":"session.close"}"#.into()))
                    .await?;
                while let Some(Ok(Message::Text(t))) = rx.next().await {
                    if matches!(parse_event(&t), Ok(Some(Event::Closed))) {
                        break;
                    }
                }
                tx.close().await
            })
            .await;
        });
        Self {
            stats,
            ordered,
            video: VideoSender(video_slot),
            events,
            ended,
            stop: Some(stop),
        }
    }

    pub fn stats(&self) -> MediaStats {
        self.stats.clone()
    }

    /// Replace an unresponsive recognizer at an idle boundary. Transport
    /// metrics cover the whole listening session. No media, callbacks or
    /// control messages migrate between sockets.
    pub fn replace_session(&mut self, socket: RealtimeSocket) {
        *self = Self::with_stats(socket.ws, self.stats.clone());
    }

    pub fn video(&self) -> VideoSender {
        self.video.clone()
    }

    fn push(&self, data: Packet) -> Result<()> {
        self.ordered
            .try_send(Ordered {
                at: Instant::now(),
                data,
            })
            .map_err(|_| anyhow::anyhow!("语音上行阻塞，本次语音已作废"))
    }
    pub fn audio(&self, pcm_le: [u8; PACKET_SAMPLES * 2]) -> Result<()> {
        self.push(Packet::Audio(Box::new(pcm_le)))
    }
    pub fn commit(&self) -> Result<()> {
        self.push(Packet::Control(json!({"type":"input_audio_buffer.commit"})))
    }
    pub fn cancel(&self) -> Result<()> {
        self.push(Packet::Control(json!({"type":"response.cancel"})))
    }
    pub fn results(&self, items: &[(String, String)]) -> Result<()> {
        let out = items
            .iter()
            .map(|(id, text)| {
                json!({
                    "role":"tool","call_id":id,"content":[{"type":"input_text","text":text}]
                })
            })
            .collect::<Vec<_>>();
        self.push(Packet::Control(
            json!({"type":"conversation.item.create","items":out}),
        ))
    }
    pub async fn recv(&mut self) -> Result<Event> {
        // A disconnect invalidates queued tool calls, even if the channel
        // also contains an earlier completed response.
        tokio::select! {
            biased;
            result = &mut self.ended => {
                result.context("实时连接已结束")??;
                Ok(Event::Closed)
            }
            message = self.events.recv() => Ok(message.unwrap_or(Event::Closed)),
        }
    }
}

impl RealtimeSocket {
    pub fn duplex(self) -> Duplex {
        Duplex::spawn(self.ws)
    }
}

type Error = tokio_tungstenite::tungstenite::Error;

async fn read_events(
    rx: &mut (impl futures_util::Stream<Item = std::result::Result<Message, Error>> + Unpin),
    events: &mpsc::Sender<Event>,
) -> Result<()> {
    while let Some(message) = rx.next().await {
        match message? {
            Message::Text(data) => {
                if let Some(event) = parse_event(&data)? {
                    if matches!(event, Event::Closed) {
                        break;
                    }
                    events
                        .try_send(event)
                        .map_err(|_| anyhow::anyhow!("实时事件处理超时"))?;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

async fn write_media(
    tx: &mut (impl futures_util::Sink<Message, Error = Error> + Unpin),
    mut commands: mpsc::Receiver<Ordered>,
    frames: &VideoSlot,
    writing: &mut bool,
    counters: &Count,
) -> Result<()> {
    let mut last_audio = None::<Instant>;
    let mut seq = 0u64;
    let mut next_frame = Instant::now();
    loop {
        // Audio and control share a FIFO: commit must not overtake PCM and
        // cancellations must not overtake already accepted tool results.
        let (msg, start, receipt, is_audio) = tokio::select! {
            biased;
            item = commands.recv() => {
                let Some(Ordered{data,at})=item else {break};
                let audio=matches!(data,Packet::Audio(_));
                let wire=match data {
                    Packet::Audio(pcm) => format!(r#"{{"type":"input_audio_buffer.append","audio":"{}"}}"#,STANDARD.encode(pcm.as_slice())),
                    Packet::Control(obj) => obj.to_string(),
                };
                (wire,at,None,audio)
            }
            frame = frames.take() => {
                let Some(Picture {at,jpeg,ack})=frame else {break};
                if ack.is_closed()
                    || at.elapsed() > MAX_VIDEO_AGE
                    || Instant::now() < next_frame
                    || !commands.is_empty()
                {
                    counters.dropped.fetch_add(1, Ordering::Relaxed);
                    let _ = ack.send(false);
                    continue;
                }
                seq=seq.wrapping_add(1);
                let wire=format!(r#"{{"type":"input_image_buffer.append","image":"{}","frame_id":"frame_{}"}}"#,STANDARD.encode(jpeg.as_slice()),seq);
                (wire,at,Some(ack),false)
            }
        };
        let is_video = receipt.is_some();
        if is_audio {
            if let Some(prev) = last_audio {
                let wait = MIN_AUDIO_PACING.saturating_sub(prev.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
        }
        let write_start = Instant::now();
        let deadline = if is_video {
            write_start + MAX_AUDIO_LAG
        } else {
            ensure!(
                start.elapsed() <= MAX_AUDIO_LAG,
                "语音上行超时，本次语音已作废"
            );
            start + MAX_AUDIO_LAG
        };
        if is_video {
            frames.writing_video.store(true, Ordering::Release);
        }
        *writing = true;
        let send_res = tokio::time::timeout_at(deadline, tx.send(Message::Text(msg.into()))).await;
        *writing = false;
        if is_video {
            frames.writing_video.store(false, Ordering::Release);
        }
        send_res.context("媒体发送超时，重建连接")??;
        let write_dt = write_start.elapsed();
        if is_audio {
            let now = Instant::now();
            if let Some(prev) = last_audio.replace(now) {
                counters.max_gap_us.fetch_max(
                    now.duration_since(prev).as_micros() as u64,
                    Ordering::Relaxed,
                );
            }
            counters.max_queue_us.fetch_max(
                now.duration_since(start).as_micros() as u64,
                Ordering::Relaxed,
            );
            counters.pcm.fetch_add(1, Ordering::Relaxed);
        }
        if write_dt > SLOW_WRITE_THRESHOLD {
            // Back off non-essential image uploads during transient Wi-Fi jitter
            // so audio packets keep exclusive access to the TCP pipe.
            let backoff = FRAME_INTERVAL.max(write_dt.saturating_mul(3));
            next_frame = next_frame.max(Instant::now() + backoff);
        }
        if let Some(ack) = receipt {
            counters.images.fetch_add(1, Ordering::Relaxed);
            next_frame = next_frame.max(Instant::now() + FRAME_INTERVAL);
            let _ = ack.send(true);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;
    use tokio_tungstenite::tungstenite::protocol::Role;
    type Peer = WebSocketStream<DuplexStream>;

    async fn pair(capacity: usize) -> (Duplex, Peer) {
        let (out, input) = tokio::io::duplex(capacity);
        (
            Duplex::spawn(WebSocketStream::from_raw_socket(out, Role::Client, None).await),
            WebSocketStream::from_raw_socket(input, Role::Server, None).await,
        )
    }
    async fn read_json(peer: &mut Peer) -> Value {
        let msg = timeout(Duration::from_secs(1), peer.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(msg.to_text().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn audio_keeps_its_commit_and_video_never_bursts() {
        let (live, mut peer) = pair(16384).await;
        let jpeg = std::sync::Arc::new(vec![4, 7, 9, 0]);
        live.audio([1; PACKET_SAMPLES * 2]).unwrap();
        live.audio([2; PACKET_SAMPLES * 2]).unwrap();
        live.commit().unwrap();
        let video = live.video();
        assert!(video.publish(jpeg.clone()).await.unwrap());
        assert!(!video.publish(jpeg).await.unwrap());
        live.results(&[("id-7".into(), "ok".into())]).unwrap();
        live.cancel().unwrap();
        for sample in [1, 2] {
            let message = read_json(&mut peer).await;
            assert_eq!(message["type"], "input_audio_buffer.append");
            assert_eq!(
                STANDARD.decode(message["audio"].as_str().unwrap()).unwrap(),
                vec![sample; 640]
            );
        }
        assert_eq!(
            read_json(&mut peer).await["type"],
            "input_audio_buffer.commit"
        );
        assert_eq!(read_json(&mut peer).await["frame_id"], "frame_1");
        assert_eq!(read_json(&mut peer).await["items"][0]["call_id"], "id-7");
        assert_eq!(read_json(&mut peer).await["type"], "response.cancel");
        assert_eq!(live.stats().sent(), (2, 1));
        assert_eq!(live.stats().dropped(), 1);
        drop(live);
        assert_eq!(read_json(&mut peer).await["type"], "session.close");
    }

    #[tokio::test]
    async fn handoff_preserves_transport_counts_but_never_replays_media_or_tool_calls() {
        let (mut original, mut first) = pair(8192).await;
        let totals = original.stats();
        original.audio([1; PACKET_SAMPLES * 2]).unwrap();
        assert_eq!(
            read_json(&mut first).await["type"],
            "input_audio_buffer.append"
        );
        assert!(original
            .video()
            .publish(Arc::new(vec![2; 128]))
            .await
            .unwrap());
        assert_eq!(read_json(&mut first).await["frame_id"], "frame_1");
        first
            .send(Message::Text(
                r#"{"type":"response.created","question_id":"old"}"#.into(),
            ))
            .await
            .unwrap();
        let (out, input) = tokio::io::duplex(8192);
        let ws = WebSocketStream::from_raw_socket(out, Role::Client, None).await;
        let mut second = WebSocketStream::from_raw_socket(input, Role::Server, None).await;
        original = Duplex::with_stats(ws, totals.clone());
        assert_eq!(read_json(&mut first).await["type"], "session.close");
        original.audio([3; PACKET_SAMPLES * 2]).unwrap();
        let received = read_json(&mut second).await;
        assert_eq!(
            STANDARD
                .decode(received["audio"].as_str().unwrap())
                .unwrap(),
            vec![3; 640]
        );
        assert!(original
            .video()
            .publish(Arc::new(vec![4; 128]))
            .await
            .unwrap());
        assert_eq!(read_json(&mut second).await["frame_id"], "frame_1");
        second
            .send(Message::Text(
                r#"{"type":"response.created","question_id":"next"}"#.into(),
            ))
            .await
            .unwrap();
        assert!(matches!(original.recv().await.unwrap(),Event::Response(id) if id=="next"));
        assert_eq!(totals.sent(), (2, 2));
    }

    #[tokio::test]
    async fn cancel_can_arrive_while_video_is_blocked() {
        // Peer never reads the 64KB picture. Its 96-byte pipe fills.
        let (mut live, mut peer) = pair(96).await;
        let video = live.video();
        let pending =
            tokio::spawn(async move { video.publish(std::sync::Arc::new(vec![5; 65536])).await });
        tokio::time::sleep(Duration::from_millis(12)).await;
        assert!(!pending.is_finished());
        peer.send(Message::Text(r#"{"type":"response.canceled"}"#.into()))
            .await
            .unwrap();
        let start = Instant::now();
        assert!(matches!(
            timeout(Duration::from_millis(130), live.recv())
                .await
                .unwrap()
                .unwrap(),
            Event::Cancelled
        ));
        eprintln!("cancel during blocked upload in {:?}", start.elapsed());
        assert!(!pending.is_finished());
        for _ in 0..AUDIO_WINDOW {
            live.audio([3; 640]).unwrap();
        }
        assert!(live.commit().is_err());
        drop(live);
        assert!(timeout(Duration::from_millis(160), pending)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        // Stop tears down a partial upload without flushing more media.
        assert!(!matches!(peer.next().await, Some(Ok(Message::Text(_)))));
    }

    #[tokio::test]
    async fn delayed_upload_expires_and_cannot_publish_after_disconnect() {
        let (mut live, _peer) = pair(256).await;
        let video = live.video();
        let result = tokio::join!(
            video.publish(std::sync::Arc::new(vec![5; 4096])),
            live.recv()
        );
        assert!(result.0.is_err() && result.1.is_err());
        assert!(live.commit().is_err());
    }

    #[tokio::test]
    async fn discard_waiting_image_before_writing_any_of_it() {
        let (live, mut peer) = pair(256).await;
        let (tx, rx) = oneshot::channel();
        live.video
            .0
            .enqueue(Picture {
                at: Instant::now() - MAX_VIDEO_AGE,
                jpeg: std::sync::Arc::new(vec![4; 512]),
                ack: tx,
            })
            .unwrap();
        assert!(!rx.await.unwrap());
        live.cancel().unwrap();
        assert_eq!(read_json(&mut peer).await["type"], "response.cancel");
    }

    #[tokio::test]
    async fn busy_and_stale_video_frames_drop_without_killing_audio_ws() {
        // Fill a small pipe with a blocked video write; a second video publish must drop
        // immediately (non-blocking) while audio keeps queuing into AUDIO_WINDOW headroom.
        let (live, mut peer) = pair(96).await;
        let video = live.video();
        let first = tokio::spawn({
            let video = video.clone();
            async move { video.publish(Arc::new(vec![7; 4096])).await }
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(!first.is_finished());

        // Second publish while WS is busy writing video drops immediately instead of blocking.
        let second = timeout(
            Duration::from_millis(40),
            video.publish(Arc::new(vec![8; 256])),
        )
        .await
        .expect("second video publish must be non-blocking")
        .expect("busy drop must not error");
        assert!(!second);
        assert!(live.stats().dropped() >= 1);

        // Queue > 16 audio packets (previously blew AUDIO_WINDOW = 16) while pipe is delayed
        // for 420ms (previously blew MAX_LAG = 320ms!).
        for i in 0..24u8 {
            live.audio([i; PACKET_SAMPLES * 2]).unwrap();
        }
        live.commit().unwrap();
        tokio::time::sleep(Duration::from_millis(420)).await;

        // Peer resumes draining: first image + all 24 audio packets + commit arrive intact!
        let img = read_json(&mut peer).await;
        assert_eq!(img["frame_id"], "frame_1");
        assert!(first.await.unwrap().unwrap());
        for i in 0..24u8 {
            let pkt = read_json(&mut peer).await;
            assert_eq!(pkt["type"], "input_audio_buffer.append");
            assert_eq!(
                STANDARD.decode(pkt["audio"].as_str().unwrap()).unwrap(),
                vec![i; PACKET_SAMPLES * 2]
            );
        }
        assert_eq!(
            read_json(&mut peer).await["type"],
            "input_audio_buffer.commit"
        );
        assert_eq!(live.stats().sent(), (24, 1));
    }

    #[tokio::test]
    async fn latest_only_video_slot_evicts_older_unsent_frame() {
        let counters = Arc::new(Count::default());
        let slot = VideoSlot::new(counters.clone());
        let (tx1, rx1) = oneshot::channel();
        let (tx2, rx2) = oneshot::channel();
        slot.enqueue(Picture {
            at: Instant::now(),
            jpeg: Arc::new(vec![1; 16]),
            ack: tx1,
        })
        .unwrap();
        slot.enqueue(Picture {
            at: Instant::now(),
            jpeg: Arc::new(vec![2; 16]),
            ack: tx2,
        })
        .unwrap();
        assert!(!rx1.await.unwrap());
        assert_eq!(counters.dropped.load(Ordering::Relaxed), 1);
        let latest = slot.take().await.unwrap();
        assert_eq!(*latest.jpeg, vec![2; 16]);
        let _ = latest.ack.send(true);
        assert!(rx2.await.unwrap());
    }

    #[tokio::test]
    async fn backlogged_audio_packets_are_paced_without_bursting() {
        let (live, mut peer) = pair(32768).await;
        for i in 0..6u8 {
            live.audio([i; PACKET_SAMPLES * 2]).unwrap();
        }
        let t0 = Instant::now();
        for i in 0..6u8 {
            let pkt = read_json(&mut peer).await;
            assert_eq!(pkt["type"], "input_audio_buffer.append");
            assert_eq!(
                STANDARD.decode(pkt["audio"].as_str().unwrap()).unwrap(),
                vec![i; PACKET_SAMPLES * 2]
            );
        }
        assert!(
            t0.elapsed() >= Duration::from_millis(70),
            "6 backlogged audio packets must be paced (~16ms gap), elapsed={:?}",
            t0.elapsed()
        );
    }
}
