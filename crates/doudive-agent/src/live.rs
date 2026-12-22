use super::*;
#[path = "voice_channel.rs"]
mod channel;
#[path = "voice_control.rs"]
mod control;
#[path = "voice_coverage.rs"]
mod coverage;
#[path = "voice_final.rs"]
mod final_input;
#[path = "voice_join.rs"]
mod joined;
#[path = "voice_prompt.rs"]
mod prompt;
#[path = "voice_recovery.rs"]
mod recovery;
#[path = "voice_short.rs"]
mod short;
#[path = "voice_stream.rs"]
mod streaming;
pub(super) use streaming::directed as directed_speech;
pub(super) use streaming::outcome as spoken_outcome;
#[path = "voice_tail.rs"]
mod tail;
#[path = "voice_watch.rs"]
mod watch;
use doudive_ark::realtime::{
    Event, Instruction, RealtimeCall, FRAME_INTERVAL, PACKET_DURATION, PACKET_SAMPLES,
};
pub(super) use recovery::Backup;
use recovery::Cause;
use std::collections::{HashSet, VecDeque};
pub(super) fn same_copy_request(a: &str, b: &str) -> bool {
    coverage::same_ending(&tail::comparison(a), &tail::comparison(b))
}
use tokio::time::MissedTickBehavior;

// Counts are for feedback only. They never decide whether to run a tool.
pub(super) fn recognized_chars(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

fn voice_segment(duration_ms: u64, peak_rms: f32, caption: &str) -> String {
    let count = recognized_chars(caption);
    let stage = if count == 0 {
        "等待识别".to_owned()
    } else {
        format!("当前识别 {count} 字")
    };
    format!(
        "语音片段 {:.1} 秒 · 峰值 {:.0} dBFS · {stage}",
        duration_ms as f32 / 1000.,
        20. * peak_rms.max(1e-6).log10()
    )
}

/// Only affects the local end-of-speech deadline. A remote clause can
/// take a breath without splitting the recording into two action grants.
fn unfinished_clause(text: &str) -> bool {
    let lower = text
        .trim()
        .trim_end_matches(['。', '.', '!', '！', '，', ',', '、'])
        .trim_end()
        .to_ascii_lowercase();
    let s = lower
        .trim_start_matches("请你")
        .trim_start_matches("请")
        .trim_start_matches("帮我")
        .trim_start_matches("please ")
        .trim_start();
    if s.is_empty() {
        return false;
    }
    [
        "然后",
        "接下来",
        "不要",
        "先别",
        "不超过",
        "不能超过",
        "限制在",
        "包括",
        "分别是",
        "要求是",
        "除非",
        "但是",
        "还有",
        "而且",
        "再",
        "先",
        "也要",
        "接着",
        "之后",
        "最后",
        "点击",
        "输入",
        "依次",
        "把",
        "替换为",
        " and",
        " then",
        " click",
        " into",
    ]
    .iter()
    .any(|end| s.ends_with(end))
        || ([
            "先点",
            "先打开",
            "先帮我打开",
            "依次",
            "按顺序",
            "逐个",
            "first ",
        ]
        .iter()
        .any(|lead| s.starts_with(lead))
            && !["再点", "然后", "接着", "最后", "、", " then ", " and "]
                .iter()
                .any(|link| s.contains(link)))
}

/// This is only a VAD timing hint on an existing server transcript. A
/// pointer command must still arrive from the model and pass all checks.
fn brief_pointer_caption(text: &str) -> bool {
    let raw = text
        .trim()
        .trim_end_matches(['。', '.', '！', '!'])
        .trim_end();
    if raw.is_empty()
        || raw.chars().count() > 22
        || raw.contains(['，', ',', '。', '；', ';', '?', '？'])
    {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    let request = lower
        .trim_start_matches("请")
        .trim_start_matches("帮我")
        .trim_start_matches("please ")
        .trim_start();
    [
        "点击",
        "点一下",
        "单击",
        "双击",
        "右键点",
        "点开",
        "click ",
        "tap ",
        "double click ",
    ]
    .iter()
    .any(|start| {
        request
            .strip_prefix(start)
            .is_some_and(|rest| rest.trim().chars().count() >= 1)
    }) && ![
        "然后", "接着", "再", "输入", "填写", "替换", "提交", "删除", "发送", "付款", " and ",
        " then ", " if ", "send ", "submit", "delete", "pay ",
    ]
    .iter()
    .any(|part| request.contains(part))
}

pub(super) struct LiveInput {
    pcm: mpsc::Sender<Vec<f32>>,
    active: Arc<AtomicBool>,
    overrun: Arc<AtomicBool>,
    _stop: oneshot::Sender<()>,
}

impl Drop for LiveInput {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

impl LiveInput {
    pub(super) fn push(&self, samples: Vec<f32>) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.pcm.try_send(samples) {
            // Never execute the truncated beginning/end of a voice command.
            self.overrun.store(true, Ordering::Release);
        }
    }
}

#[derive(Clone)]
struct Observation {
    received: Instant,
    surface: Option<focus::Surface>,
    seq: u64,
    #[cfg(feature = "desktop-check")]
    captured_at_ms: u64,
    geom: DisplayGeometry,
    jpeg: Arc<Vec<u8>>,
    luma: Vec<u8>,
}

impl Observation {
    async fn encode(frame: Arc<RawFrame>, ax: bool) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            Ok(Self {
                received: frame.received,
                surface: focus::Surface::capture(ax),
                seq: frame.seq,
                #[cfg(feature = "desktop-check")]
                captured_at_ms: frame.captured_at_ms,
                geom: frame.geometry,
                jpeg: frame.jpeg(1280, 76)?,
                luma: frame.luma_sig.clone(),
            })
        })
        .await?
    }
}

/// Video continues during actions and slow inference. Time the next
/// eligible slot from a successful wire flush. No growing frame backlog.
async fn camera(
    runtime: std::sync::Weak<DoudiveRuntime>,
    frames: FrameHub,
    sender: doudive_ark::realtime::VideoSender,
    output: tokio::sync::watch::Sender<Option<Observation>>,
    active: Arc<AtomicBool>,
    ax: bool,
) -> Result<()> {
    const LEAD: Duration = Duration::from_millis(24);
    const STATIC_REFRESH: Duration = Duration::from_millis(1400);
    let mut previous: Option<Observation> = None;
    let mut last_sent = Instant::now();
    loop {
        if previous.is_some() {
            let until = (FRAME_INTERVAL - LEAD).saturating_sub(last_sent.elapsed());
            if !until.is_zero() {
                tokio::time::sleep(until).await;
            }
        }
        let Some(rt) = runtime.upgrade() else {
            return Ok(());
        };
        if !active.load(Ordering::Acquire) || output.is_closed() {
            return Ok(());
        }
        let (stamp, guard) = {
            let work = rt.active_task.lock();
            let stamp = work.stamp();
            (stamp, stamp.occupied.then(|| work.watch.clone()))
        };
        if let Some(watch) = &guard {
            if !watch.foreground(rt.interrupt.clone()).await || watch.private_screen() {
                previous = None;
                output.send_replace(None);
                tokio::time::sleep(Duration::from_millis(220)).await;
                continue;
            }
        }
        if frames.latest().is_none() || !doudive_macos_sys::check_screen_recording() {
            previous = None;
            output.send_replace(None);
            rt.ensure_capture();
            tokio::time::sleep(Duration::from_millis(220)).await;
            continue;
        }
        let newest = if let Some(last) = previous.as_ref() {
            match tokio::time::timeout(
                STATIC_REFRESH.saturating_sub(last_sent.elapsed()),
                frames.newer_than(last.seq),
            )
            .await
            {
                Ok(Some(frame)) => Some(frame),
                Ok(None) => {
                    previous = None;
                    continue;
                }
                Err(_) => None,
            }
        } else {
            Some(
                tokio::time::timeout(Duration::from_secs(3), frames.newer_than(0))
                    .await?
                    .context("暂时收不到屏幕画面")?,
            )
        };
        let next = if let Some(frame) = newest {
            Observation::encode(frame, ax).await?
        } else {
            previous.clone().context("暂时收不到屏幕画面")?
        };
        if previous.is_some() {
            let until = FRAME_INTERVAL.saturating_sub(last_sent.elapsed());
            if !until.is_zero() {
                tokio::time::sleep(until).await;
            }
        }
        if !active.load(Ordering::Acquire) || output.is_closed() {
            return Ok(());
        }
        if stamp != rt.stamp() {
            previous = None;
            output.send_replace(None);
            continue;
        }
        if let Some(watch) = &guard {
            if watch.private_screen()
                || !watch.fresh(next.received)
                || !watch.foreground(rt.interrupt.clone()).await
            {
                previous = None;
                output.send_replace(None);
                tokio::time::sleep(Duration::from_millis(110)).await;
                continue;
            }
        }
        if !doudive_macos_sys::check_screen_recording() || frames.latest().is_none() {
            previous = None;
            continue;
        }
        if !sender.publish(next.jpeg.clone()).await? {
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        }
        last_sent = Instant::now();
        #[cfg(feature = "desktop-check")]
        {
            let millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis() as u64;
            eprintln!(
                "frame_age_ms={} seq={} sent_ms={millis}",
                millis.saturating_sub(next.captured_at_ms),
                next.seq
            );
        }
        output.send_replace(Some(next.clone()));
        previous = Some(next);
    }
}

/// If transport is lost during speech, the suffix on the new socket
/// cannot stand in for a new request. Preserve the audio clock with
/// silence. Only clear the barrier after a contiguous quiet interval.
#[derive(Default)]
pub(super) struct Boundary {
    remaining: usize,
    low: f32,
    high: f32,
}
impl Boundary {
    const GAP: usize = 16 * 680;
    pub fn arm(&mut self) {
        *self = Self {
            remaining: Self::GAP,
            ..Self::default()
        }
    }
    pub fn silence_partial(&mut self, samples: &mut [f32]) {
        if self.remaining == 0 {
            return;
        }
        for block in samples.chunks_mut(PACKET_SAMPLES) {
            if self.remaining == 0 {
                break;
            }
            let rms = (block.iter().map(|x| x * x).sum::<f32>() / block.len() as f32).sqrt();
            // Accommodate a steady fan, never use a single lull between words.
            if rms < doudive_audio::QUIET_ONSET {
                self.low = 0.;
                self.high = 0.;
                self.remaining = self.remaining.saturating_sub(block.len());
            } else if rms <= 0.04 {
                if self.low == 0. || rms.max(self.high) > rms.min(self.low) * 1.35 {
                    self.low = rms;
                    self.high = rms;
                    self.remaining = Self::GAP;
                }
                self.high = self.high.max(rms);
                self.low = self.low.min(rms);
                self.remaining = self.remaining.saturating_sub(block.len());
            } else {
                self.arm()
            }
            block.fill(0.);
        }
    }
}

// Long requests with a trailing field or action can still be arriving
// at the service when local VAD falls silent. A forced commit then cancels
// the first response and duplicates the end as a new question. Keep media
// moving, let a server endpoint win, and commit only once if still needed.
fn needs_tail_grace(text: &str, elapsed: u64, stamp: focus::Stamp, settings: &Settings) -> bool {
    !stamp.occupied
        && !stamp.paused
        && elapsed >= 3500
        && text.chars().count() >= 14
        && !brief_pointer_caption(text)
        && (forms::verbatim::wanted(text)
            || document::requested(text)
            || grounding::needs_observation(text)
            || (elapsed >= 8_000 && text.chars().count() >= 24))
        && sequence::Sequence::read(text, settings).is_none()
}

/// The first tool can constrain the whole batch, including a later
/// visual replan. Its name can never set a count or modify the user goal.
fn tool_origin<'a>(session: &'a AtomicBool, stamp: focus::Stamp, name: &str) -> Origin<'a> {
    use doudive_kernel::Action;
    let family = match name {
        "gui_click" | "gui_double_click" | "gui_right_click" => Action::Press,
        "gui_scroll" => Action::Scroll,
        "gui_drag" => Action::Drag,
        _ => return Origin::Voice(session, stamp),
    };
    Origin::Pointer(session, stamp, family)
}

type BatchResult = (u64, Vec<(String, String)>, Option<FieldAnchor>);

// The turn arbiter performs no socket writes and awaits no desktop operations.
enum StreamInput {
    AudioTick,
    FirstFrame,
    ActionsDone(BatchResult),
    Remote(Event),
}

impl DoudiveRuntime {
    #[cfg(feature = "desktop-check")]
    fn test_caption_cut(&self, text: String) -> Result<String> {
        if let Some(dir) = self
            .fixture_navigation
            .lock()
            .clone()
            .filter(|_| self.has_fixture())
        {
            if let Ok(pair) = std::fs::read_to_string(dir.join("misheard")) {
                // Corrupt a single synthetic verb. Never inject a tool,
                // training example, form label, missing word or action.
                let (from, to) = pair
                    .trim()
                    .split_once(' ')
                    .context("invalid fixture mutation")?;
                if from != to
                    && bridge::same_mandarin_reading(from, to)
                    && !text.contains(from)
                    && text.matches(to).count() == 1
                {
                    // If the service itself produced this exact error,
                    // keep it verbatim. Never count it as an injection.
                    eprintln!("COPY observed homophone");
                    return Ok(text);
                }
                ensure!(
                    from != to
                        && bridge::same_mandarin_reading(from, to)
                        && text.matches(from).count() == 1,
                    "合成字幕未包含指定的唯一同音词"
                );
                eprintln!("COPY simulated homophone");
                return Ok(text.replacen(from, &format!("，{to}，"), 1));
            }
            if dir.join("half-caption").is_file() && dir.join("synthetic-supervision").is_file() {
                let n = text.chars().count();
                ensure!(n >= 44, "字幕本身过短，无法模拟截断");
                eprintln!("COVERAGE simulated half");
                return Ok(text.chars().take(n / 2).collect());
            }
            if dir.join("drop-last").is_file() {
                let (first, _) = text.rsplit_once("最后").context("字幕已经缺失最后的要求")?;
                ensure!(first.chars().count() >= 20, "没有可截短的末句");
                eprintln!("TAIL simulated");
                return Ok(first.trim_end_matches(['，', '。', '；']).to_owned());
            }
        }
        let text = if self.has_fixture()
            && self
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|d| d.join("cut-tail").is_file())
        {
            // Remove only a suffix from real cloud output. Do not change
            // the PCM, provide an expected continuation, or inject a tool.
            let end = ["给", "最后", "停在", "不要"]
                .into_iter()
                .filter_map(|w| {
                    let (start, suffix) = text.rsplit_once(w)?;
                    (start.chars().count() >= 20 && !suffix.is_empty())
                        .then_some(start.len() + w.len())
                })
                .max()
                .context("未找到可截短的语音结尾")?;
            eprintln!("TAIL simulated");
            text[..end].to_owned()
        } else {
            text
        };
        Ok(text)
    }

    pub(super) fn start_live(self: &Arc<Self>) {
        let probe = self.diagnostic();
        let (pcm, mut rx) = mpsc::channel(240);
        let overrun = Arc::new(AtomicBool::new(false));
        let (stop, mut stopped) = oneshot::channel();
        let active = Arc::new(AtomicBool::new(true));
        *self.live.lock() = Some(LiveInput {
            pcm,
            active: active.clone(),
            overrun: overrun.clone(),
            _stop: stop,
        });
        let me = self.clone();
        let key = self.realtime_key.read().0.clone();
        let s = self.settings.read().clone();
        bridge::set_status(PillStatusCode::Listening, "正在连接实时语音…");
        self.rt_handle.spawn(async move {
            let mut failures = 0;
            loop {
                let start = Instant::now();
                let connect = async {
                    #[cfg(feature = "desktop-check")]
                    if me.has_fixture()
                        && me
                            .fixture_navigation
                            .lock()
                            .as_ref()
                            .is_some_and(|d| d.join("offline-live").is_file())
                    {
                        anyhow::bail!("测试实时连接不可用");
                    }
                    RealtimeSocket::connect(&key, s.operating_mode, &s.custom_instructions).await
                };
                let connected = tokio::select! {
                    biased;
                    _=&mut stopped=>return,
                    result=connect=>result,
                };
                let result = match connected {
                    Ok(socket) => {
                        if !active.load(Ordering::Acquire) {
                            return;
                        }
                        let ms = start.elapsed().as_millis();
                        measure!(probe, "connected", handshake_ms = ms, retries = failures);
                        info!(handshake_ms = ms, "Seed-Realtime connected");
                        bridge::append_log(&format!("Seed-Realtime 已连接 · 握手 {ms}ms"));
                        let wire = socket.duplex();
                        let stats = wire.stats();
                        let outcome = tokio::select! {
                            biased;
                            _=&mut stopped=>Ok(()),
                            result=me.stream(wire,&mut rx,&active,&overrun,&probe)=>result,
                        };
                        let (pcm, frames) = stats.sent();
                        info!(
                            pcm,
                            frames,
                            expired = stats.dropped(),
                            audio_peak_us = stats.max_queue_us(),
                            gap_peak_us = stats.max_gap_us(),
                            "live transport"
                        );
                        #[cfg(feature = "desktop-check")]
                        eprintln!(
                            "STREAM pcm={pcm} video={frames} expired={} queue_us={} gap_us={}",
                            stats.dropped(),
                            stats.max_queue_us(),
                            stats.max_gap_us()
                        );
                        outcome
                    }
                    Err(e) => Err(e),
                };
                let Err(e) = result else {
                    return;
                };
                if !active.load(Ordering::Acquire) {
                    return;
                }
                if start.elapsed() > Duration::from_secs(20) {
                    failures = 0;
                }
                failures += 1;
                warn!("Seed-Realtime: {e}");
                if e.to_string().starts_with("麦克风") {
                    bridge::append_log("麦克风没有持续送入音频，请检查系统的声音输入设备");
                }
                #[cfg(feature = "desktop-check")]
                eprintln!("Realtime error: {e}");
                // A lost socket invalidates pending audio but cannot revoke
                // work already admitted by the independent desktop executor.
                me.voice_boundary.lock().arm();
                while rx.try_recv().is_ok() {}
                let had_overrun = overrun.swap(false, Ordering::AcqRel);
                let auth_error = ["401", "403", "45000001"]
                    .iter()
                    .any(|code| e.to_string().contains(code));
                measure!(
                    probe,
                    "disconnect",
                    failures = failures,
                    auth = auth_error,
                    mic = e.to_string().starts_with("麦克风"),
                    overrun = had_overrun
                );
                if failures >= 3 || auth_error || !check_permissions().screen_recording {
                    let mut guard = me.live.lock();
                    if !active.load(Ordering::Acquire) {
                        return;
                    }
                    if !check_permissions().screen_recording {
                        me.tip("录屏权限已失效");
                        bridge::request_stop();
                        return;
                    }
                    if me.api_key.read().0.is_empty() || s.require_wake_word {
                        drop(guard);
                        if me.mute_source(Some(&active)) {
                            me.tip("实时连接已断开 · 麦克风已关");
                        }
                        return;
                    }
                    if s.capture_strategy == CaptureStrategy::ImageAndAudio {
                        *me.backup.lock() = Some(Backup::default());
                    }
                    measure!(probe, "fallback");
                    me.fallback_active.store(true, Ordering::Release);
                    me.audio.set_listening(true);
                    guard.take();
                    drop(guard);
                    me.tip(&format!("实时连接失败，已切换方舟分段语音，请重说 · {e}"));
                    me.idle_if_free();
                    return;
                }
                bridge::set_status(PillStatusCode::Listening, "实时语音重连中…");
                tokio::select! {
                    _=&mut stopped=>return,
                    _=tokio::time::sleep(Duration::from_millis(180*failures))=>{}
                }
            }
        });
    }

    async fn stream(
        self: &Arc<Self>,
        mut socket: doudive_ark::realtime::Duplex,
        rx: &mut mpsc::Receiver<Vec<f32>>,
        active: &Arc<AtomicBool>,
        overrun: &AtomicBool,
        probe: &voice_report::Probe,
    ) -> Result<()> {
        let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .context("麦克风没有数据")?
            .context("收音已停止")?;
        measure!(probe, "first_pcm", samples = first.len());
        bridge::append_log("已收到麦克风音频数据");
        let mut initial_peak = 0f32;
        let mut heard_voice = false;
        let mut last_weak = None;
        let mut tasks = tokio::task::JoinSet::new();
        let track_window = self.settings.read().enable_ax_tree;
        let (publish, mut latest) = tokio::sync::watch::channel(None);
        tasks.spawn(camera(
            Arc::downgrade(self),
            self.frames.clone(),
            socket.video(),
            publish.clone(),
            active.clone(),
            track_window,
        ));
        let mut video_ready = false;
        let (output_tx, mut output_rx) = mpsc::channel::<BatchResult>(2);
        let mut interval = tokio::time::interval(PACKET_DURATION);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut input_packet = first.len().clamp(PACKET_SAMPLES, PACKET_SAMPLES * 8);
        let mut buffer = VecDeque::from(first);
        let mut arrived = Instant::now();
        let mut count = 0u64;
        let stats = socket.stats();
        *self.live_stats.lock() = stats.clone();
        let mut seen = HashSet::new();
        let mut receipts = watch::Receipts::default();
        let mut channel = channel::Channel::default();
        let mut turn = 0u64;
        let mut response = false;
        let mut gate = TurnGate::default();
        let mut transcript = final_input::FinalInput::default();
        let mut parallel = streaming::Parallel::default();
        let mut input_pending = false;
        let mut suspect_tail = false;
        let mut clauses = joined::Clauses::default();
        let mut draft = None::<prompt::Prompt>;
        let mut audible = false;
        let mut repairs = focus::prefix::Listener::default();
        let mut recovery = recovery::Recovery::default();
        let mut short_review = short::ShortReview::default();
        let mut clear_short_signal = false;
        let mut recording = None;
        let mut prime = None;
        let mut ahead = decision::rank::Ahead::default();
        let mut acted = false;
        let mut field = None;
        let mut busy = false;
        let mut follow = None::<watch::Follow>;
        let mut speech = None;
        let mut at_onset = self.stamp();
        let mut opening = focus::OnsetWindow::default();
        let mut committed = false;
        let mut waiting_since = None::<Instant>;
        #[cfg(feature = "desktop-check")]
        let start = Instant::now();
        let mut caption = String::new();
        let mut brief = false;
        let mut unfinished = false;
        let mut browser_lead = false;
        let mut last_voiced = None;
        let mut speech_rate = None;
        let vad = AudioPipeline::realtime();
        let require_address = self.settings.read().require_wake_word;
        #[cfg(feature = "desktop-check")]
        let (drop_response, partial_only) = self
            .fixture_navigation
            .lock()
            .as_ref()
            .filter(|dir| self.has_fixture() && dir.join("synthetic-supervision").is_file())
            .map(|dir| {
                (
                    dir.join("no-response").is_file(),
                    dir.join("partial-only").is_file(),
                )
            })
            .unwrap_or_default();
        while active.load(Ordering::Acquire) {
            if !vad.is_in_speech()
                && waiting_since.is_none()
                && !response
                && !short_review.running()
            {
                speech.take();
                parallel.clear();
            }
            let incoming =
                if let Some(event) = (!input_pending).then(|| transcript.ready()).flatten() {
                    StreamInput::Remote(event)
                } else {
                    tokio::select! {
                        biased;
                        _ = interval.tick() => StreamInput::AudioTick,
                        Some(task) = tasks.join_next() => return task?,
                        _=latest.changed(), if !video_ready=>StreamInput::FirstFrame,
                        Some(result) = output_rx.recv() => StreamInput::ActionsDone(result),
                        event = socket.recv() => {
                            let event=event?;
                            receipts.observe(&event,&seen);
                            StreamInput::Remote(event)
                        },
                    }
                };
            if !active.load(Ordering::Acquire) {
                break;
            }
            match incoming {
                StreamInput::AudioTick => {
                    input_pending = false;
                    ensure!(
                        !overrun.load(Ordering::Acquire),
                        "网络拥堵，语音不完整，请重说"
                    );
                    while let Ok(samples) = rx.try_recv() {
                        #[cfg(feature = "desktop-check")]
                        if samples.is_empty() && self.has_fixture() {
                            anyhow::bail!("测试中断连接");
                        }
                        arrived = Instant::now();
                        input_packet = samples.len().clamp(PACKET_SAMPLES, PACKET_SAMPLES * 8);
                        buffer.extend(samples);
                    }
                    ensure!(arrived.elapsed() < Duration::from_secs(3), "麦克风输入中断");
                    // A tap can deliver 100 ms at once. Keep its native burst
                    // intact, but drop *only* accumulated quiet blocks between
                    // utterances so clock drift cannot delay the next command.
                    trim_quiet_backlog(&mut buffer, input_packet, vad.backlog_silence_limit());
                    ensure!(buffer.len() < PACKET_SAMPLES * 125, "语音队列拥塞");
                    let mut block = [0f32; PACKET_SAMPLES];
                    if buffer.len() >= PACKET_SAMPLES {
                        for sample in &mut block {
                            *sample = buffer.pop_front().unwrap_or_default();
                        }
                    }
                    let mut pcm = [0; PACKET_SAMPLES * 2];
                    for (v, bytes) in block.iter().zip(pcm.as_chunks_mut::<2>().0.iter_mut()) {
                        bytes.copy_from_slice(&((v.clamp(-1., 1.) * 32767.) as i16).to_le_bytes());
                    }
                    socket.audio(pcm)?;
                    probe.audio(&block, true);
                    if parallel.active() {
                        if !self.settings.read().parallel_speech {
                            parallel.clear();
                        } else {
                            parallel.feed(&pcm, probe);
                            if let Some((chars, mute)) = parallel.poll(probe) {
                                if mute {
                                    if self.mute_source(Some(active)) {
                                        self.tip("麦克风已关 · 点麦克风恢复");
                                    }
                                    break;
                                }
                                if !at_onset.occupied && !at_onset.paused && chars > 0 {
                                    bridge::set_voice_progress(chars, !vad.is_in_speech());
                                }
                            }
                        }
                    }
                    if busy && response && !vad.is_in_speech() {
                        if let Some(session) = follow.as_mut() {
                            session.flush(&socket, probe, &mut receipts)?;
                        }
                    }
                    let event = vad.push_streaming(
                        &block,
                        brief || streaming::brief(parallel.partial()),
                        require_address || at_onset.occupied || at_onset.paused,
                        unfinished || browser_lead || unfinished_clause(parallel.partial()),
                        if at_onset.paused || at_onset.occupied {
                            0
                        } else {
                            parallel.pause(&caption)
                        },
                    );
                    if let Some(v) = event.as_ref() {
                        probe.vad(v, gate.armed, response);
                    }
                    if vad.is_in_speech() {
                        speech_rate.get_or_insert_with(bridge::InteractionRate::request);
                    } else if last_voiced
                        .is_some_and(|t: Instant| t.elapsed() >= Duration::from_millis(900))
                    {
                        speech_rate.take();
                    }
                    if vad.last_block_voiced() {
                        // A single 20 ms transient is not a new instruction.
                        // Wait for the confirmed onset before invalidating an
                        // already ended turn or cancelling a pending review.
                        if vad.is_in_speech() {
                            parallel.revoke();
                            prime = None;
                            gate.complete = None;
                        }
                        last_voiced = Some(Instant::now());
                    } else if parallel.active()
                        && !require_address
                        && vad.pending_pause().is_some_and(|(ms, quiet)| {
                            ms >= 2100 && matches!(quiet, 180 | 300 | 380 | 460)
                        })
                    {
                        parallel.prepare(self, at_onset, &caption);
                    }
                    if channel.requested() {
                        let quiet = !gate.armed
                            && !response
                            && !busy
                            && !vad.is_in_speech()
                            && waiting_since.is_none()
                            && !recovery.running()
                            && last_voiced
                                .is_none_or(|t| t.elapsed() >= Duration::from_millis(380));
                        if let Some(new) = channel.poll(self, quiet, probe) {
                            if !active.load(Ordering::Acquire) {
                                break;
                            }
                            tasks = tokio::task::JoinSet::new();
                            socket.replace_session(new);
                            publish.send_replace(None);
                            video_ready = false;
                            tasks.spawn(camera(
                                Arc::downgrade(self),
                                self.frames.clone(),
                                socket.video(),
                                publish.clone(),
                                active.clone(),
                                track_window,
                            ));
                            receipts = watch::Receipts::default();
                            transcript.clear();
                            parallel.clear();
                            clauses.clear();
                            repairs.reset();
                            recovery.reset();
                            prime = None;
                            ahead.revoke();
                            follow = None;
                            field = None;
                            caption.clear();
                            recording = None;
                            seen.clear();
                            gate = TurnGate::default();
                            committed = false;
                            acted = false;
                            bridge::append_log("实时识别异常，已在停顿时重新连接语音服务");
                        }
                    }
                    count += 1;
                    if probe.enabled() && count.is_multiple_of(50) {
                        let (sent, frames) = stats.sent();
                        let stamp = self.stamp();
                        let (floor, threshold) = vad.detection_levels();
                        let (speech_pct, confirmed) = vad.speech_level();
                        measure!(
                            probe,
                            "wire",
                            packets = sent,
                            frames = frames,
                            expired = stats.dropped(),
                            peak_queue_us = stats.max_queue_us(),
                            peak_gap_us = stats.max_gap_us(),
                            reconnect_silence_ms = self.voice_boundary.lock().remaining / 16,
                            noise_db = voice_report::db(floor),
                            onset_db = voice_report::db(threshold),
                            speech_pct = speech_pct,
                            confirmed = confirmed,
                            quiet_ms = vad.pending_pause().map_or(0, |(_, ms)| ms),
                            buffered_ms = buffer.len() / 16,
                            age_ms = arrived.elapsed().as_millis(),
                            speaking = vad.is_in_speech(),
                            armed = gate.armed,
                            held = stamp.paused,
                            occupied = stamp.occupied,
                            waiting = waiting_since.is_some(),
                            response = response,
                            busy = busy,
                            turn = turn,
                            committed = committed
                        );
                    }
                    if !heard_voice && count <= 200 {
                        heard_voice = vad.is_in_speech();
                        initial_peak = initial_peak.max(vad.current_rms());
                        if !heard_voice && count == 200 {
                            if initial_peak <= 1. / 32768. {
                                bridge::append_log(
                                    "麦克风连续 4 秒几乎无声，请检查系统的声音输入设备和输入音量",
                                );
                            } else if initial_peak < doudive_audio::QUIET_ONSET {
                                bridge::append_log(&format!(
                                    "开麦后 4 秒内输入较弱（{:.0} dBFS），未检测到连续人声",
                                    20. * initial_peak.log10()
                                ));
                            }
                        }
                    }
                    #[cfg(feature = "desktop-check")]
                    if count.is_multiple_of(25) {
                        let (pcm, frames) = stats.sent();
                        eprintln!(
                            "MEDIA t={} active={} pcm={pcm} video={frames}",
                            start.elapsed().as_millis(),
                            self.stamp().occupied
                        );
                    }
                    if count.is_multiple_of(3) {
                        bridge::set_waveform(&vad.waveform_bars());
                    }
                    match event {
                        Some(VadEvent::SpeechStarted) => {
                            channel.local_onset();
                            if !busy {
                                receipts.decline(&mut seen, &socket, probe)?;
                            }
                            if recovery.running() {
                                self.idle_if_free();
                            }
                            recovery.reset();
                            receipts.new_utterance();
                            follow = None;
                            acted = false;
                            transcript.clear();
                            short_review.cancel();
                            let previous_signal = std::mem::take(&mut audible);
                            if draft.take().is_some() {
                                measure!(
                                    probe,
                                    "speech_decision",
                                    approved = false,
                                    superseded = true
                                );
                                bridge::append_log("听到新的语音，上一句待确认内容已取消");
                            }
                            clear_short_signal = false;
                            #[cfg(feature = "desktop-check")]
                            eprintln!("at={} speech-onset", start.elapsed().as_millis());
                            prime = None;
                            ahead = decision::rank::Ahead::default();
                            repairs.reset();
                            let now = self.stamp();
                            speech = self.interrupting_speech(now);
                            let adjacent = (!require_address
                                && !now.paused
                                && !now.occupied
                                && now == at_onset
                                && !busy)
                                .then(|| waiting_since.map(|t| t.elapsed()))
                                .flatten();
                            let (part, finalized) = gate.part();
                            let continued = clauses.resume(
                                adjacent,
                                &caption,
                                part,
                                finalized,
                                previous_signal,
                                &mut recording,
                            );
                            if !continued
                                && (previous_signal || !caption.is_empty())
                                && waiting_since.is_some()
                            {
                                measure!(
                                    probe,
                                    "speech_superseded",
                                    chars = recognized_chars(&caption)
                                );
                                bridge::append_log("上一句尚未执行，正在听新指令");
                            }
                            parallel.start(self, &vad, continued);
                            suspect_tail = false;
                            at_onset = now;
                            measure!(
                                probe,
                                "onset",
                                occupied = at_onset.occupied,
                                held = at_onset.paused
                            );
                            if !continued {
                                opening = if !at_onset.occupied && !at_onset.paused {
                                    focus::OnsetWindow::begin(track_window)
                                } else {
                                    focus::OnsetWindow::default()
                                };
                            }
                            let after_endpoint = waiting_since.take().is_some();
                            field = None;
                            if !gate.armed
                                || committed
                                || after_endpoint
                                || gate.supervised != (now.occupied || now.paused)
                            {
                                gate.new_speech(now);
                            }
                            committed = false;
                            recording = None;
                            caption.clear();
                            brief = false;
                            unfinished = false;
                            browser_lead = false;
                            // Barge-in supersedes an unaccepted response, not a
                            // running task. Results belong to their original turn.
                            busy = false;
                            response = false;
                            if !at_onset.occupied && !at_onset.paused {
                                bridge::set_voice_progress(0, false);
                                if continued {
                                    bridge::voice_stage(bridge::VoiceStage::Joined);
                                } else if previous_signal && after_endpoint && !require_address {
                                    bridge::voice_stage(bridge::VoiceStage::Superseded);
                                }
                            }
                        }
                        Some(VadEvent::SpeechEnded {
                            pcm16,
                            duration_ms,
                            peak_rms,
                        }) if gate.armed && !response => {
                            gate.final_wait = None;
                            parallel.end(duration_ms, probe);
                            if !require_address {
                                parallel.prepare(self, at_onset, &caption);
                            }
                            // Don't send faint or isolated room noise for review.
                            audible = peak_rms >= 0.016 && (420..=90000).contains(&duration_ms);
                            clear_short_signal = audible && duration_ms <= 4300;
                            recovery.arm(opening.get());
                            recording = Some((pcm16, duration_ms));
                            prime = desktop::Prime::confirm(
                                prime.take(),
                                self,
                                latest
                                    .borrow()
                                    .as_ref()
                                    .and_then(|frame| frame.surface.clone()),
                                at_onset,
                                duration_ms,
                            );
                            if let (Some(p), Some(prediction)) =
                                (prime.as_mut(), ahead.finish(&caption))
                            {
                                p.attach(prediction);
                            }
                            #[cfg(feature = "desktop-check")]
                            eprintln!(
                                "endpoint tail_ms={:?} queue_ms={} fast={brief} open={unfinished} caption_chars={}",
                                last_voiced.map(|t| t.elapsed().as_millis()),
                                buffer.len() / 16, caption.chars().count()
                            );
                            let grace = !committed
                                && (unfinished
                                    || browser_lead
                                    || needs_tail_grace(
                                        &caption,
                                        duration_ms,
                                        at_onset,
                                        &self.settings.read(),
                                    ));
                            if !committed && !grace {
                                socket.commit()?;
                                committed = true;
                            }
                            #[cfg(feature = "desktop-check")]
                            if grace {
                                eprintln!("ENDPOINT preserving voice tail");
                            }
                            waiting_since = Some(Instant::now());
                            if !at_onset.occupied && !at_onset.paused {
                                bridge::append_log(&voice_segment(duration_ms, peak_rms, &caption));
                                bridge::set_voice_progress(recognized_chars(&caption), true);
                            }
                        }
                        Some(VadEvent::Discarded) => {
                            let heard_words =
                                !caption.trim().is_empty() || !parallel.partial().is_empty();
                            parallel.clear();
                            speech.take();
                            clauses.clear();
                            if !at_onset.occupied && !at_onset.paused && heard_words {
                                bridge::append_log("只收到零散声音，未形成完整语音指令");
                                if !require_address {
                                    bridge::voice_stage(bridge::VoiceStage::Incomplete);
                                }
                            }
                            gate.discard();
                            caption.clear();
                            brief = false;
                            unfinished = false;
                            browser_lead = false;
                            recording = None;
                            self.idle_if_free();
                        }
                        _ => {}
                    }
                    // A long sentence may outlive its first remote endpoint.
                    // Retire that prediction, never the rest of the recording.
                    if vad.is_in_speech() && !busy && !response && gate.overdue() {
                        measure!(probe, "no_endpoint", chars = recognized_chars(&caption));
                        gate.complete = None;
                        gate.early = None;
                        if !gate.supervised && !require_address {
                            clauses.no_transcript();
                        } else {
                            gate.split = true;
                        }
                        prime = None;
                    }
                    // The local endpoint owns the request. The response and
                    // either transcript can arrive in any order. Retire every
                    // prediction before handing the whole goal to one job.
                    if let Some(since) = waiting_since.filter(|_| {
                        !vad.is_in_speech()
                            && !busy
                            && !acted
                            && recording.is_some()
                            && !self.editing_command.load(Ordering::Acquire)
                            && at_onset == self.stamp()
                    }) {
                        let quiet = last_voiced.map_or(since.elapsed(), |t| t.elapsed());
                        // Do not let a short transient destroy a valid final,
                        // or run a pending action in the first frames of speech.
                        if quiet < Duration::from_millis(120)
                            && since.elapsed() < Duration::from_secs(2)
                        {
                            input_pending = true;
                            continue;
                        }
                        if parallel.active() {
                            if let Some(words) = parallel.full() {
                                let command = focus::session_control(&words, require_address);
                                if (command == Some(focus::SessionControl::Mute)
                                    || (gate.supervised
                                        && matches!(
                                            command,
                                            Some(
                                                focus::SessionControl::Stop
                                                    | focus::SessionControl::Pause
                                            )
                                        )))
                                    && (caption.trim().is_empty()
                                        || streaming::consistent(&words, &caption)
                                        || !gate.final_matched())
                                {
                                    control::Input {
                                        text: &words,
                                        stamp: at_onset,
                                        split: false,
                                        audio: &recording,
                                        opening: &opening,
                                        active,
                                    }
                                    .apply(
                                        self,
                                        &mut repairs,
                                        probe,
                                    );
                                    gate.discard();
                                    transcript.clear();
                                    clauses.clear();
                                    response = false;
                                    waiting_since = None;
                                    recording = None;
                                    parallel.clear();
                                    turn += 1;
                                    speech.take();
                                    self.idle_if_free();
                                    continue;
                                }
                            }
                        }
                        let eligible = !gate.supervised
                            && !require_address
                            && !at_onset.occupied
                            && !at_onset.paused
                            && !self.api_key.read().0.is_empty()
                            && self.settings.read().operating_mode == OperatingMode::Live
                            && !self.settings.read().require_wake_word
                            && !self.has_fixture();
                        let primary_final = gate.final_matched()
                            || (response
                                && gate
                                    .caption
                                    .as_ref()
                                    .is_some_and(|(id, done)| *done && gate.is_current(id)));
                        if eligible && (parallel.active() || primary_final || suspect_tail) {
                            let multiple = gate.split || clauses.needed();
                            let decision = parallel.decide(streaming::Reading {
                                primary: &caption,
                                primary_final,
                                multiple,
                                suspect: suspect_tail,
                                quiet,
                                elapsed: since.elapsed(),
                                ms: recording.as_ref().map_or(0, |(_, ms)| *ms),
                            });
                            use streaming::Choice;
                            match decision {
                                Choice::Wait if since.elapsed() < Duration::from_millis(1900) => {
                                    input_pending = true;
                                    continue;
                                }
                                Choice::Withdrawn | Choice::Ignored | Choice::Unclear => {
                                    gate.discard();
                                    clauses.clear();
                                    transcript.clear();
                                    parallel.clear();
                                    response = false;
                                    waiting_since = None;
                                    recording = None;
                                    prime = None;
                                    recovery.reset();
                                    self.idle_if_free();
                                    match decision {
                                        Choice::Ignored => {
                                            measure!(probe, "speech_reported");
                                            bridge::voice_stage(bridge::VoiceStage::Unhandled);
                                        }
                                        Choice::Unclear => {
                                            measure!(probe, "speech_disputed");
                                            self.tip("识别结果有冲突，未操作，请重说");
                                        }
                                        _ => {
                                            measure!(probe, "speech_withdrawn");
                                            self.tip("已取消这条语音指令");
                                        }
                                    }
                                    continue;
                                }
                                Choice::Run(_) | Choice::Check(_) => {
                                    let Some(frame) = latest.borrow().clone() else {
                                        ensure!(
                                            since.elapsed() < Duration::from_secs(3),
                                            "未能读取当前画面，未执行语音操作"
                                        );
                                        input_pending = true;
                                        continue;
                                    };
                                    let confirm = matches!(decision, Choice::Check(_));
                                    let (Choice::Run(words) | Choice::Check(words)) = decision
                                    else {
                                        unreachable!()
                                    };
                                    let quick = streaming::quick(&words).is_some();
                                    measure!(
                                        probe,
                                        "voice_ready",
                                        parallel = parallel.active(),
                                        check = confirm,
                                        quick = quick,
                                        joined = multiple,
                                        chars = recognized_chars(&words),
                                        quiet_ms = quiet.as_millis(),
                                        endpoint_ms = since.elapsed().as_millis()
                                    );
                                    if !primary_final && parallel.active() {
                                        if gate.failed {
                                            channel.missed(true);
                                        } else if caption.is_empty() {
                                            channel.expect(since);
                                        }
                                    }
                                    let audio = clauses.take_audio(&mut recording);
                                    let plan = parallel.claim(&words);
                                    gate.discard();
                                    transcript.clear();
                                    parallel.clear();
                                    recovery.reset();
                                    ahead.revoke();
                                    response = false;
                                    field = None;
                                    waiting_since = None;
                                    let original = opening.get();
                                    let prefetch = prime.take();
                                    turn += 1;
                                    if confirm {
                                        bridge::append_log("两路语音结果不一致，正在等待整句确认");
                                        draft = prompt::Prompt::begin(
                                            self,
                                            active,
                                            prompt::Reviewed {
                                                words,
                                                stamp: at_onset,
                                                audio,
                                                original,
                                                sent: frame.surface,
                                            },
                                        );
                                        measure!(probe, "speech_prompt", shown = draft.is_some());
                                        if draft.is_none() {
                                            self.idle_if_free();
                                            self.tip("语音结果不一致，未执行，请重说");
                                        }
                                    } else {
                                        let handoff = streaming::Handoff {
                                            words,
                                            stamp: at_onset,
                                            audio,
                                            original,
                                            frame,
                                            prime: prefetch,
                                            plan,
                                        };
                                        if !handoff.start(self, active) {
                                            self.idle_if_free();
                                        }
                                    }
                                    continue;
                                }
                                _ => {}
                            }
                        }
                    }
                    // Recognition can stop even while the peer sends
                    // answers or requests tools. A pending prediction is
                    // not a final transcript. Drop it before reviewing
                    // the original audio, without re-arming its ID.
                    if !vad.is_in_speech()
                        && !busy
                        && !gate.supervised
                        && !gate.split
                        && !clauses.needed()
                        && audible
                        && !require_address
                        && (transcript.unconfirmed() || (gate.armed && !response))
                        && gate.missing_final(waiting_since, &caption)
                        && !recovery.running()
                        && !self.editing_command.load(Ordering::Acquire)
                        && !self.api_key.read().0.is_empty()
                    {
                        measure!(
                            probe,
                            "asr_incomplete",
                            buffered = transcript.unconfirmed(),
                            chars = recognized_chars(&caption)
                        );
                        transcript.clear();
                        response = false;
                        clauses.no_transcript();
                        measure!(probe, "missing_asr", held = false);
                    }
                    if !vad.is_in_speech() && !response && !busy {
                        if !gate.armed && waiting_since.is_none() {
                            receipts.decline(&mut seen, &socket, probe)?;
                        }
                        if let Some(approved) = draft.as_mut().and_then(|p| p.poll(active)) {
                            let request = draft.take().unwrap().take();
                            measure!(
                                probe,
                                "speech_decision",
                                approved = approved,
                                superseded = false
                            );
                            if approved && request.deliver(self, active, true, None) {
                                turn += 1;
                            } else {
                                self.idle_if_free();
                            }
                        }
                        if let Some(matched) = short_review.poll(self, active) {
                            channel.missed(matched);
                        }
                        if gate.take_control(waiting_since.is_some()) {
                            // Exactly one consumer, regardless of whether the
                            // caption, local endpoint or reply arrived first.
                            control::Input {
                                text: &caption,
                                stamp: at_onset,
                                split: gate.split,
                                audio: &recording,
                                opening: &opening,
                                active,
                            }
                            .apply(self, &mut repairs, probe);
                            turn += 1;
                            waiting_since = None;
                            recording = None;
                            prime = None;
                            recovery.reset();
                            speech.take();
                            self.idle_if_free();
                            continue;
                        }
                        if clauses.needed() && (gate.armed || clauses.missing_final()) {
                            if let Some(since) = waiting_since {
                                if since.elapsed() < Duration::from_millis(430) {
                                    continue;
                                }
                                if !committed {
                                    socket.commit()?;
                                    committed = true;
                                }
                                clauses.start(self, &recording, at_onset, active);
                                // Both readers can finish before the last
                                // ASR item. Keep pumping the socket while
                                // the evidence settles. A timed-out delta
                                // may veto a draft, never authorize it.
                                if !gate.final_matched() {
                                    if !gate.missing_final(Some(since), &caption) {
                                        continue;
                                    }
                                    clauses.no_transcript();
                                }
                                let incomplete = clauses.missing_final() && !gate.final_matched();
                                let Some(verified) = clauses.poll(&caption, &mut recording, probe)
                                else {
                                    continue;
                                };
                                if (caption.trim().is_empty() || incomplete) && audible {
                                    channel.missed(!matches!(verified, joined::Decision::Unclear));
                                }
                                let item = gate.complete.clone();
                                gate.discard();
                                transcript.clear();
                                recovery.reset();
                                waiting_since = None;
                                prime = None;
                                ahead.revoke();
                                let check = matches!(verified, joined::Decision::Check(_));
                                let words = match verified {
                                    joined::Decision::Check(text)
                                    | joined::Decision::Verified(text) => text,
                                    joined::Decision::Withdrawn => {
                                        measure!(probe, "speech_withdrawn");
                                        recording = None;
                                        self.idle_if_free();
                                        if self.stamp() == at_onset {
                                            self.tip("已取消这条语音指令");
                                        }
                                        continue;
                                    }
                                    joined::Decision::Unclear => {
                                        measure!(probe, "split_result", ok = false, chars = 0);
                                        recording = None;
                                        self.idle_if_free();
                                        if self.stamp() == at_onset {
                                            self.tip("语音未能核实整句，未执行片段，请重新说一次");
                                        }
                                        continue;
                                    }
                                };
                                measure!(
                                    probe,
                                    "split_result",
                                    ok = !check,
                                    chars = recognized_chars(&words)
                                );
                                let request = prompt::Reviewed {
                                    words,
                                    stamp: at_onset,
                                    audio: recording.take(),
                                    original: opening.get(),
                                    sent: latest.borrow().as_ref().and_then(|f| f.surface.clone()),
                                };
                                if check {
                                    draft = prompt::Prompt::begin(self, active, request);
                                    measure!(probe, "speech_prompt", shown = draft.is_some());
                                } else {
                                    let (peer, progress) = (brain::compound(&request.words)
                                        && !brain::sensitive(&request.words))
                                    .then(|| receipts.review(item.as_deref(), turn + 1, &output_tx))
                                    .flatten()
                                    .unzip();
                                    if request.deliver(self, active, false, progress) {
                                        turn += 1;
                                        if let Some(peer) = peer {
                                            peer.mark_claimed(&mut seen);
                                            follow = Some(peer);
                                            response = true;
                                            acted = true;
                                            busy = true;
                                            measure!(probe, "speech_follow", linked = true);
                                        }
                                    } else {
                                        self.idle_if_free();
                                    }
                                }
                                continue;
                            }
                        }
                        // A self-contained public question has no desktop
                        // target. Require the same final input item and a
                        // local endpoint. Never reuse a speculative action.
                        if gate.complete.is_some()
                            && !gate.split
                            && !at_onset.occupied
                            && !at_onset.paused
                            && !require_address
                            && waiting_since
                                .is_some_and(|t| t.elapsed() >= Duration::from_millis(260))
                            && self.stamp() == at_onset
                            && !self.api_key.read().0.is_empty()
                        {
                            let plan =
                                brain::Plan::independent_request(&caption, &self.settings.read());
                            if let Some(plan) = plan.filter(|_| gate.claim_completed()) {
                                waiting_since = None;
                                recording = None;
                                prime = None;
                                recovery.reset();
                                ahead.revoke();
                                turn += 1;
                                if let Some(goal) = self.admit(&caption, at_onset, Some(active)) {
                                    measure!(
                                        probe,
                                        "public_question",
                                        chars = recognized_chars(goal)
                                    );
                                    self.start_work(
                                        Origin::Voice(active, at_onset),
                                        Some(goal.to_owned()),
                                        move |job| async move { job.run_independent(plan).await },
                                        false,
                                    );
                                } else {
                                    self.idle_if_free();
                                }
                                continue;
                            }
                        }
                        // A final "continue" is a local session command. A
                        // premature tool, missing reply or delayed transcript
                        // must not leave it waiting for a second cloud turn.
                        if waiting_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(180))
                            && !gate.split
                            && !gate.supervised
                            && focus::resume_request(&caption, require_address)
                            && gate.claim_completed()
                        {
                            measure!(probe, "voice_resume", held = at_onset.paused);
                            waiting_since = None;
                            recording = None;
                            prime = None;
                            recovery.reset();
                            self.idle_if_free();
                            let _ = self.admit(&caption, at_onset, Some(active));
                            continue;
                        }
                        if clear_short_signal
                            && gate.supervised
                            && !require_address
                            && gate.armed
                            && !gate.split
                            && gate.missing_final(waiting_since, &caption)
                            && !recovery.running()
                            && short_review.begin(self, at_onset, &caption, &mut recording, active)
                        {
                            measure!(probe, "missing_asr", held = at_onset.paused);
                            gate.discard();
                            waiting_since = None;
                            prime = None;
                            recovery.reset();
                            continue;
                        }
                    }
                    // A model can finish a turn before the local speaker.
                    // Give a valid response precedence. An orphaned *id*
                    // may start one blind, cancellable review of the whole
                    // recording. No argument from the old stream survives.
                    if gate.early.is_some()
                        && !gate.orphaned_site(&caption)
                        && !response
                        && !busy
                        && !vad.is_in_speech()
                        && !unfinished
                        && !caption.is_empty()
                        && !at_onset.occupied
                        && !at_onset.paused
                        && !recovery.running()
                        && waiting_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(260))
                    {
                        if let Some(id) = gate.lost() {
                            if recovery.start(
                                self,
                                at_onset,
                                &caption,
                                &mut recording,
                                gate.review_cause(Cause::Early),
                            ) {
                                ensure!(gate.claim(&id), "语音已变化，复核已取消");
                                bridge::append_log("实时回复早于说完，正在核对完整语音");
                                prime = None;
                                waiting_since = None;
                                #[cfg(feature = "desktop-check")]
                                eprintln!("GATE original audio review");
                            }
                        }
                    }
                    if !vad.is_in_speech() && recovery.running() {
                        recovery.poll(self, active);
                    }
                    if !committed
                        && gate.armed
                        && !vad.is_in_speech()
                        // Long dictation needs server-side end-of-turn. A local
                        // 260 ms grace still collided with the last syllables
                        // and invalidated a complete response. Keep the fast
                        // endpoint for pointers and an upper bound for loss.
                        && waiting_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(950))
                    {
                        #[cfg(feature = "desktop-check")]
                        eprintln!("ENDPOINT client backstop");
                        socket.commit()?;
                        committed = true;
                    }
                    // Give a local read-only scan a head start within
                    // the existing pause budget. This is independent of
                    // a possible read-only schema request during speech.
                    let provisional = waiting_since.is_none()
                        && gate.armed
                        && !busy
                        && !response
                        && !at_onset.occupied
                        && !at_onset.paused
                        && !brief
                        && !unfinished
                        && !caption.is_empty()
                        && vad.is_in_speech();
                    if provisional && prime.is_none() {
                        if let Some((len, 100..120)) = vad.pending_pause() {
                            if len >= 1400 && focus::plain_request(&caption) {
                                prime = desktop::Prime::arm(
                                    self,
                                    latest.borrow().as_ref().and_then(|f| f.surface.clone()),
                                    at_onset,
                                    len,
                                );
                            }
                        }
                    }
                    if waiting_since.is_some() || provisional {
                        desktop::Prime::maintain(&mut prime, self, at_onset);
                        if waiting_since.is_some()
                            && !busy
                            && !response
                            && gate.armed
                            && !vad.is_in_speech()
                            && !unfinished
                            && !brief
                            && !caption.is_empty()
                        {
                            if let Some(p) = prime.as_mut() {
                                p.prepare(self, &caption, gate.complete.is_some())
                            }
                        }
                    } else {
                        prime = None;
                    }
                    if waiting_since.is_some_and(|t| t.elapsed() > Duration::from_secs(4)) {
                        measure!(
                            probe,
                            "timeout",
                            chars = recognized_chars(&caption),
                            busy = busy,
                            response = response,
                            has_final = gate.complete.is_some()
                        );
                        waiting_since = None;
                        // A late response must not race a fallback. Only an
                        // untouched public lookup with a matching final ASR
                        // can consume this turn for a fresh audio check.
                        if !busy
                            && !response
                            && !vad.is_in_speech()
                            && !recovery.running()
                            && !gate.supervised
                            && !gate.orphaned_site(&caption)
                            && gate.claim_completed()
                            && recovery.start(
                                self,
                                at_onset,
                                &caption,
                                &mut recording,
                                gate.review_cause(Cause::Unanswered),
                            )
                        {
                            prime = None;
                            bridge::append_log("已收到最终识别结果，实时回复超时，正在核对原声");
                            #[cfg(feature = "desktop-check")]
                            eprintln!("GATE unanswered final review");
                            continue;
                        }
                        gate.discard();
                        transcript.clear();
                        response = false;
                        recording = None;
                        if !at_onset.occupied && !at_onset.paused && !require_address {
                            if caption.trim().is_empty() {
                                bridge::append_log("已收音，未收到语音识别文字，未执行");
                                if audible {
                                    bridge::voice_stage(bridge::VoiceStage::Missed);
                                }
                            } else {
                                bridge::voice_stage(bridge::VoiceStage::Unhandled);
                                self.tip(&format!(
                                    "已识别 {} 字，未收到有效指令，请重说",
                                    recognized_chars(&caption)
                                ));
                            }
                        }
                        self.idle_if_free();
                    }
                }
                StreamInput::FirstFrame => {
                    video_ready = true;
                    if !vad.is_in_speech() && waiting_since.is_none() && !recovery.running() {
                        self.idle_if_free();
                    }
                }
                StreamInput::ActionsDone((generation, items, focus)) => {
                    measure!(
                        probe,
                        "actions_returned",
                        current = generation == turn,
                        busy = busy,
                        response = response
                    );
                    if generation == turn && busy {
                        busy = false;
                        let items = if let Some(session) = follow.take() {
                            session.finish(items)
                        } else {
                            items
                        };
                        if !response {
                            continue;
                        }
                        field = focus;
                        if field.is_some() {
                            at_onset = at_onset.after_first_action();
                        }
                        if !items.is_empty() {
                            socket.results(&items)?;
                            receipts.answered();
                        }
                        // Acknowledge the tool without starting another
                        // recognition turn. Discard all further output except
                        // a single allowed click -> type continuation.
                        if field.is_none() {
                            response = false;
                        }
                    }
                }
                StreamInput::Remote(event) => {
                    #[cfg(feature = "desktop-check")]
                    if partial_only
                        && matches!(
                            event,
                            Event::Caption {
                                finalized: true,
                                ..
                            }
                        )
                    {
                        eprintln!("GATE simulated missing final");
                        continue;
                    }
                    #[cfg(feature = "desktop-check")]
                    if drop_response && matches!(event, Event::Response(_)) {
                        // Leave the genuine ASR and unassociated tools on
                        // the wire. Neither should directly authorize input.
                        eprintln!("GATE simulated missing response");
                        continue;
                    }
                    #[cfg(feature = "desktop-check")]
                    let event = if response
                        && !acted
                        && matches!(event, Event::Calls(_) | Event::Reply { .. })
                        && self.has_fixture()
                        && self
                            .fixture_navigation
                            .lock()
                            .as_ref()
                            .is_some_and(|p| p.join("cancel-before-tool").is_file())
                    {
                        // Lose the first actual output, not the cloud input
                        // or its turn ID. Never change the audio or goal.
                        eprintln!("RECOVERY simulated interruption");
                        Event::Cancelled
                    } else {
                        event
                    };
                    if gate.ignores_prediction(&event) {
                        if matches!(event, Event::Calls(_)) && !busy {
                            receipts.decline(&mut seen, &socket, probe)?;
                        }
                        if matches!(event, Event::Response(_)) {
                            measure!(
                                probe,
                                "control_wait",
                                held = at_onset.paused,
                                armed = gate.armed,
                                final_seen = gate.complete.is_some()
                            );
                        }
                        continue;
                    }
                    let buffered = if input_pending && response && !busy && !acted {
                        transcript.defer(event, latest.borrow().as_ref(), true)
                    } else {
                        transcript.intercept(event, latest.borrow().as_ref())
                    };
                    let Some(event) = buffered else {
                        continue;
                    };
                    match event {
                        Event::Ready => {}
                        Event::SpeechStarted(id) => {
                            if !gate.armed
                                && !response
                                && !busy
                                && !vad.is_in_speech()
                                && waiting_since.is_none()
                                && draft.is_none()
                                && last_voiced
                                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(700))
                                && channel.remote_only(Instant::now())
                            {
                                measure!(probe, "asr_unmatched");
                            }
                            measure!(
                                probe,
                                "asr_start",
                                armed = gate.armed,
                                response = response,
                                previous = gate.pending.is_some()
                            );
                            // A tool response may be followed by a fresh server
                            // transcription ID even during complete silence.
                            // Only the incoming PCM can start a new turn.
                            let (item, finalized) = gate.part();
                            let previous = item.map(str::to_owned);
                            if !response && gate.observe(&id) {
                                ahead.revoke();
                                if let Some(previous) = previous {
                                    repairs.boundary(&caption);
                                    if gate.supervised {
                                        gate.split = true;
                                    } else if !require_address {
                                        gate.boundary(&caption);
                                        if gate.launch.is_none()
                                            && (clauses.needed() || recognized_chars(&caption) >= 6)
                                        {
                                            clauses.boundary(&caption, Some(&previous), finalized);
                                        }
                                    }
                                    #[cfg(feature = "desktop-check")]
                                    eprintln!(
                                        "GATE remote boundary chars={} browser={}",
                                        caption.chars().count(),
                                        gate.launch.is_some()
                                    );
                                }
                                caption.clear();
                                brief = false;
                                unfinished = false;
                                browser_lead = false;
                                if !vad.is_in_speech() && waiting_since.is_none() {
                                    committed = false;
                                }
                            }
                        }
                        Event::Caption {
                            item_id,
                            text,
                            finalized,
                        } => {
                            // Privacy protection is independent of tool admission.
                            // Late ASR for a canceled response may still indicate an
                            // incoming call. Such a fragment can only mute this mic.
                            if !text.is_empty() && focus::private_call(&text) {
                                measure!(probe, "private_stop");
                                if self.mute_source(Some(active)) {
                                    self.tip("麦克风已关 · 点麦克风恢复");
                                }
                                break;
                            }
                            #[cfg(feature = "desktop-check")]
                            let text = if partial_only {
                                text.chars().take(9).collect::<String>()
                            } else {
                                text
                            };
                            measure!(
                                probe,
                                "asr",
                                chars = recognized_chars(&text),
                                finalized = finalized,
                                accepts = gate.accepts(&item_id),
                                current = gate.is_current(&item_id),
                                armed = gate.armed,
                                response = response,
                                busy = busy
                            );
                            probe.text(
                                if finalized {
                                    "asr_final"
                                } else {
                                    "asr_partial"
                                },
                                &text,
                            );
                            if finalized && clauses.late_final(&item_id, &text) {
                                measure!(
                                    probe,
                                    "speech_late_final",
                                    chars = recognized_chars(&text)
                                );
                                continue;
                            }
                            if finalized
                                && !item_id.is_empty()
                                && gate.is_current(&item_id)
                                && !vad.is_in_speech()
                                && recovery.running()
                            {
                                recovery.final_caption(&text);
                            }
                            if finalized
                                && !gate.armed
                                && !vad.is_in_speech()
                                && recognized_chars(&text) > 0
                            {
                                channel.late_caption();
                            }
                            if gate.accepts(&item_id) {
                                if recognized_chars(&text) > 0 {
                                    channel.heard();
                                }
                                gate.update_final(&item_id, finalized && !text.trim().is_empty());
                                #[cfg(feature = "desktop-check")]
                                if gate.complete.is_some() {
                                    eprintln!(
                                        "at={} final caption chars={}",
                                        start.elapsed().as_millis(),
                                        text.chars().count()
                                    );
                                }
                            }
                            #[cfg(feature = "desktop-check")]
                            if finalized
                                && response
                                && !acted
                                && !item_id.is_empty()
                                && gate.is_current(&item_id)
                            {
                                eprintln!(
                                    "at={} final after_response=true chars={}",
                                    start.elapsed().as_millis(),
                                    text.chars().count()
                                );
                            }
                            // A final transcript can arrive just after
                            // response.created and before the first tool.
                            let before_call = response
                                && !acted
                                && !item_id.is_empty()
                                && gate.is_current(&item_id);
                            if before_call && finalized {
                                transcript.confirm(&item_id, &text, probe);
                            }
                            if !text.is_empty()
                                && ((!response && gate.accepts(&item_id)) || before_call)
                            {
                                if waiting_since
                                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(300))
                                    && streaming::appended(&caption, &text)
                                {
                                    suspect_tail = true;
                                    input_pending = true;
                                    measure!(
                                        probe,
                                        "unexpected_tail",
                                        prior = recognized_chars(&caption),
                                        current = recognized_chars(&text)
                                    );
                                }
                                gate.caption =
                                    (!item_id.is_empty()).then(|| (item_id.clone(), finalized));
                                caption = text.chars().take(4096).collect();
                                brief =
                                    brief_pointer_caption(&caption) || streaming::brief(&caption);
                                unfinished = unfinished_clause(&caption);
                                browser_lead = research::browser_lead(&caption);
                                if !busy
                                    && !at_onset.occupied
                                    && !at_onset.paused
                                    && (vad.is_in_speech() || waiting_since.is_some())
                                {
                                    let count = recognized_chars(&caption);
                                    bridge::set_voice_progress(count, !vad.is_in_speech());
                                    if finalized {
                                        bridge::append_log(&format!("最终识别 {count} 字"));
                                    }
                                }
                                if !busy
                                    && !response
                                    && gate.armed
                                    && !gate.supervised
                                    && gate.pending.as_deref() == Some(item_id.as_str())
                                    && !item_id.is_empty()
                                    && vad.is_in_speech()
                                {
                                    let frame = latest
                                        .borrow()
                                        .as_ref()
                                        .and_then(|f| Some((f.surface.clone()?, f.geom)));
                                    ahead.update(self, active, at_onset, frame, &caption);
                                }
                                if finalized
                                    && !busy
                                    && !acted
                                    && !vad.is_in_speech()
                                    && !unfinished
                                    && !brief
                                    && waiting_since.is_some()
                                    && self.stamp() == at_onset
                                    && !at_onset.paused
                                    && !at_onset.occupied
                                {
                                    if let Some(p) = prime.as_mut() {
                                        p.prepare(self, &caption, true);
                                    }
                                }
                                // Do not display fragments of private conversations.
                            }
                        }
                        Event::TranscriptionFailed(id) => {
                            let matched = gate.fail_input(&id, transcript.waiting_for(&id));
                            measure!(probe, "asr_failed", matched = matched);
                            if matched {
                                bridge::append_log("实时转写失败，正在检查同一句的其他识别结果");
                                if !require_address && !gate.supervised {
                                    bridge::voice_stage(bridge::VoiceStage::Checking);
                                }
                            }
                        }
                        Event::Committed => {
                            measure!(probe, "server_commit", local_commit = committed);
                            #[cfg(feature = "desktop-check")]
                            if !committed && !vad.is_in_speech() && gate.armed {
                                eprintln!(
                                    "ENDPOINT server_ms={}",
                                    waiting_since.map_or(0, |t| t.elapsed().as_millis())
                                );
                            }
                            if !vad.is_in_speech() {
                                committed = true;
                            }
                        }
                        Event::Response(id) => {
                            if busy && follow.is_some() && !id.is_empty() && gate.is_current(&id) {
                                continue;
                            }
                            measure!(
                                probe,
                                "response",
                                armed = gate.armed,
                                speaking = vad.is_in_speech(),
                                busy = busy
                            );
                            #[cfg(feature = "desktop-check")]
                            eprintln!(
                                "at={} response speech={} committed={} armed={}",
                                start.elapsed().as_millis(),
                                vad.is_in_speech(),
                                committed,
                                gate.armed
                            );
                            if clauses.needed() && (gate.armed || clauses.missing_final()) {
                                response = false;
                                continue;
                            }
                            let new_onset = last_voiced
                                .is_some_and(|t| t.elapsed() < Duration::from_millis(120));
                            #[cfg(feature = "desktop-check")]
                            let new_onset =
                                new_onset
                                    || (self.has_fixture()
                                        && self.fixture_navigation.lock().as_ref().is_some_and(
                                            |dir| dir.join("early-response").is_file(),
                                        ));
                            if vad.is_in_speech() || new_onset {
                                gate.premature(&id);
                                measure!(
                                    probe,
                                    "early_response",
                                    matching = gate.pending.as_ref() == Some(&id),
                                    speaking = vad.is_in_speech(),
                                    recent = new_onset
                                );
                                #[cfg(feature = "desktop-check")]
                                eprintln!(
                                    "GATE early={} matching={}",
                                    gate.early.is_some(),
                                    gate.pending.as_ref() == Some(&id)
                                );
                                if gate.armed {
                                    repairs.boundary(&caption);
                                }
                                // The server can carry on a previous reply while the
                                // next instruction is still arriving. Do not consume
                                // the new turn or act on that prediction.
                                response = false;
                                // Repeated cancellation can interrupt recognition
                                // in the middle of an incoming utterance.
                                continue;
                            }
                            // Tool results or a late server endpoint may create another
                            // response for the same voice turn. Do not arm input twice.
                            if !gate.split
                                && gate.armed
                                && gate.pending.as_ref() == Some(&id)
                                && waiting_since.is_some()
                                && (focus::resume_request(&caption, require_address)
                                    || (!at_onset.occupied
                                        && !at_onset.paused
                                        && !self.api_key.read().0.is_empty()
                                        && brain::Plan::independent_request(
                                            &caption,
                                            &self.settings.read(),
                                        )
                                        .is_some()))
                            {
                                // Keep the original input open until we see
                                // its final transcript. "继续" may still
                                // become "继续输入…" in the final.
                                response = false;
                                continue;
                            }
                            let wait_for_final = gate.complete.as_ref() != Some(&id)
                                && !at_onset.occupied
                                && !at_onset.paused
                                && !gate.split
                                && waiting_since.is_some();
                            if !gate.claim(&id) {
                                measure!(
                                    probe,
                                    "response_blocked",
                                    armed = gate.armed,
                                    retired = gate.retired.contains(&id)
                                );
                                if !gate.armed
                                    && !response
                                    && !busy
                                    && !recovery.running()
                                    && !id.is_empty()
                                    && !gate.retired.contains(&id)
                                    && last_weak.is_none_or(|t: Instant| {
                                        t.elapsed() > Duration::from_secs(5)
                                    })
                                {
                                    last_weak = Some(Instant::now());
                                    bridge::append_log("实时服务有回复，本机未检测到完整人声，未执行。请检查输入音量");
                                }
                                // The following tool batches lack question_id,
                                // so never assign them to an earlier response.
                                response = false;
                                continue;
                            }
                            #[cfg(feature = "desktop-check")]
                            eprintln!(
                                "ACCEPT caption_chars={} available={} full_clause={}",
                                caption.chars().count(),
                                recording.is_some(),
                                !caption.is_empty() && !unfinished
                            );
                            turn += 1;
                            #[cfg(feature = "desktop-check")]
                            if !at_onset.occupied && self.has_fixture() {
                                let cases = self.fixture_navigation.lock();
                                if let Some(dir) = cases.as_ref() {
                                    if !gate.split && dir.join("split-lookup").is_file() {
                                        if let Some((first, tail)) = caption.split_once("然后") {
                                            // Retain the first syllable of the connector,
                                            // exactly as observed on the live service.
                                            gate.boundary(
                                                &caption[..first.len() + '然'.len_utf8()],
                                            );
                                            caption = tail.trim().to_owned();
                                            eprintln!("GATE simulated split lookup");
                                        }
                                    }
                                    let split = dir.join("split-command").is_file();
                                    if split || dir.join("orphan-command").is_file() {
                                        // Split only a real cloud transcript, without consulting
                                        // the fixture's targets or changing the recording.
                                        if let Some((at, _)) =
                                            caption.match_indices("再点击").nth(1)
                                        {
                                            let (first, rest) = caption.split_at(at);
                                            repairs.reset();
                                            if split {
                                                repairs.boundary(first);
                                            }
                                            caption = rest.to_owned();
                                            eprintln!("SPLIT simulated prefix={split}");
                                        }
                                    }
                                }
                            }
                            // Never hand only the tail of a split navigation
                            // request to tools. Discard the speculative actions
                            // and check the same recording from the beginning.
                            if (gate.launch.is_some() || gate.orphaned_site(&caption))
                                && (caption.is_empty() || focus::plain_request(&caption))
                            {
                                response = false;
                                if parallel.active() && !require_address && !gate.supervised {
                                    // Keep the whole local endpoint alive while the
                                    // continuous reader finishes this split item.
                                    clauses.no_transcript();
                                    continue;
                                }
                                waiting_since = None;
                                prime = None;
                                if gate.launch.take().is_some_and(|head| {
                                    recovery.start(
                                        self,
                                        at_onset,
                                        &caption,
                                        &mut recording,
                                        Cause::SplitLaunch(head),
                                    )
                                }) {
                                    bridge::append_log("识别结果被分成两段，正在核对完整原声");
                                    #[cfg(feature = "desktop-check")]
                                    eprintln!("GATE split launch review");
                                } else {
                                    self.idle_if_free();
                                    if self.stamp() == at_onset {
                                        self.tip("没听清完整指令，请从开头再说一次");
                                    }
                                }
                                continue;
                            }
                            if wait_for_final {
                                transcript.begin(&id, &caption);
                                response = true;
                                acted = false;
                                field = None;
                                committed = true;
                                continue;
                            }
                            if !caption.is_empty()
                                && repairs.consider(
                                    self, &caption, at_onset, active, &recording, &opening,
                                )
                            {
                                response = false;
                                waiting_since = None;
                                recording = None;
                                continue;
                            }
                            if !caption.is_empty()
                                && self.admit(&caption, at_onset, Some(active)).is_none()
                            {
                                response = false;
                                waiting_since = None;
                                self.idle_if_free();
                                continue;
                            }
                            response = true;
                            acted = false;
                            field = None;
                            committed = true;
                        }
                        ending @ (Event::Cancelled | Event::Done) => {
                            follow = None;
                            let cancelled = matches!(ending, Event::Cancelled);
                            measure!(
                                probe,
                                "response_end",
                                cancelled = cancelled,
                                acted = acted,
                                busy = busy
                            );
                            if cancelled {
                                ahead = decision::rank::Ahead::default();
                                prime = None;
                                if gate.armed && vad.is_in_speech() {
                                    repairs.overlapped()
                                }
                                #[cfg(feature = "desktop-check")]
                                eprintln!("at={} cancelled", start.elapsed().as_millis());
                            }
                            // No server cancellation can issue an input. Only an
                            // admitted turn with a real local endpoint and no
                            // tool, reply or subsequent voice can be rechecked.
                            let untouched = response
                                && !acted
                                && !busy
                                && !gate.armed
                                && committed
                                && !vad.is_in_speech()
                                && !unfinished
                                && waiting_since.is_some()
                                && !caption.is_empty();
                            let completing = response
                                && !acted
                                && !busy
                                && !gate.armed
                                && !gate.supervised
                                && !require_address
                                && !vad.is_in_speech()
                                && waiting_since.is_some()
                                && recording.is_some()
                                && parallel.active()
                                && !self.api_key.read().0.is_empty();
                            response = false;
                            if completing {
                                // A server-side response cancellation cannot discard the
                                // other, independently clocked input. No old tool survives.
                                transcript.clear();
                                clauses.no_transcript();
                                measure!(probe, "parallel_after_cancel");
                                continue;
                            }
                            if untouched
                                && recovery.start(
                                    self,
                                    at_onset,
                                    &caption,
                                    &mut recording,
                                    Cause::Interrupted,
                                )
                            {
                                waiting_since = None;
                                prime = None;
                                continue;
                            }
                            if !busy
                                && draft.is_none()
                                && !recovery.running()
                                && !vad.is_in_speech()
                            {
                                self.idle_if_free()
                            }
                        }
                        Event::Calls(calls) => {
                            if !response && !busy && !clauses.needed() {
                                receipts.decline(&mut seen, &socket, probe)?;
                                continue;
                            }
                            measure!(
                                probe,
                                "tools",
                                count = calls.len(),
                                busy = busy,
                                response = response,
                                duplicate = calls.iter().any(|call| seen.contains(&call.call_id))
                            );
                            #[cfg(feature = "desktop-check")]
                            eprintln!(
                                "at={} call {} permitted={}",
                                start.elapsed().as_millis(),
                                calls[0].name,
                                response && !busy
                            );
                            if calls.iter().any(|c| c.name == "gui_watch") {
                                // Advice only. Never let these calls enter
                                // tool decoding, including after a new turn.
                                if busy
                                    && response
                                    && calls.len() == 1
                                    && seen.len() < 1024
                                    && seen.insert(calls[0].call_id.clone())
                                {
                                    if let Some(session) = follow.as_mut() {
                                        session.receive(&calls[0], probe);
                                    }
                                }
                                continue;
                            }
                            if !response
                                || busy
                                || calls.iter().any(|call| seen.contains(&call.call_id))
                            {
                                continue;
                            }
                            let (revised, held_frame) = transcript.take();
                            if !acted {
                                // The endpoint can precede its transcript. Wait
                                // through the first tool/reply, then only a
                                // separately verified resume may leave pause.
                                if repairs.consider(
                                    self, &caption, at_onset, active, &recording, &opening,
                                ) {
                                    response = false;
                                    waiting_since = None;
                                    recording = None;
                                    continue;
                                }
                                let Some(text) = self.admit(&caption, at_onset, Some(active))
                                else {
                                    measure!(
                                        probe,
                                        "not_admitted",
                                        occupied = at_onset.occupied,
                                        held = at_onset.paused,
                                        chars = recognized_chars(&caption)
                                    );
                                    response = false;
                                    waiting_since = None;
                                    self.idle_if_free();
                                    continue;
                                };
                                caption = text.to_string();
                            }
                            #[cfg(feature = "desktop-check")]
                            if !acted {
                                caption = self.test_caption_cut(caption)?;
                            }
                            let continuation = if acted {
                                // Some answers split a fill into click -> result -> type.
                                // No second click, resubmit, or write to another field.
                                if calls.len() != 1
                                    || calls[0].name != "gui_type"
                                    || field.is_none()
                                {
                                    response = false;
                                    socket.cancel()?;
                                    receipts.answered();
                                    continue;
                                }
                                field.take()
                            } else {
                                None
                            };
                            if seen.len() > 1024 {
                                seen.clear();
                            }
                            for call in &calls {
                                ensure!(seen.insert(call.call_id.clone()), "同一批次包含重复调用");
                            }
                            recovery.reset();
                            acted = true;
                            waiting_since = None;
                            let Some(frame) = held_frame.or_else(|| latest.borrow().clone()) else {
                                self.tip("屏幕还没准备好，请重说");
                                socket.results(
                                    &calls
                                        .iter()
                                        .map(|c| (c.call_id.clone(), "未执行".into()))
                                        .collect::<Vec<_>>(),
                                )?;
                                receipts.answered();
                                continue;
                            };
                            busy = true;
                            let context = caption.clone();
                            let tx = output_tx.clone();
                            let audio = recording.take();
                            let prefetch = prime.take();
                            let at = Instant::now();
                            let delay = last_voiced.map(|t: Instant| t.elapsed().as_millis());
                            info!(turn,after_voice_ms=?delay,calls=calls.len(),"Realtime tool ready");
                            #[cfg(feature = "desktop-check")]
                            {
                                doudive_macos_sys::control_stamp("admitted");
                                eprintln!("turn={turn} tool_ready_ms={delay:?}");
                            }
                            let original = opening.get();
                            let origin = if revised || brain::compound(&context) {
                                Origin::Voice(active, at_onset)
                            } else {
                                tool_origin(active, at_onset, &calls[0].name)
                            };
                            let connect = if (1..=16).contains(&calls.len())
                                && calls.iter().all(|call| !call.call_id.is_empty())
                                && brain::compound(&context)
                                && !brain::sensitive(&context)
                                && self.settings.read().operating_mode == OperatingMode::Live
                            {
                                let (session, connect) = watch::Follow::begin(&calls);
                                follow = Some(session);
                                Some(connect)
                            } else {
                                None
                            };
                            let started=self.start_work(origin,Some(context.clone()),move |mut job|async move{
                                if let Some(connect)=connect{
                                    let _=connect.send((job.feed.clone(),job.token.clone()));
                                }
                                *job.field.lock()=continuation;
                                // Always acknowledge a rejected batch too. Otherwise
                                // the stream would leave the tool turn open.
                                let result=async {
                                    if revised {
                                        // None of the old model's proposed actions,
                                        // field anchors or speculative plans survive.
                                        return job.fresh_voice(context, audio, original, frame.surface.as_ref()).await;
                                    }
                                    job.accept_voice_window(original, frame.surface.as_ref()).await?;
                                    job.run_batch(&calls,&frame,&context,audio,prefetch).await
                                }.await;
                                // A confirmed click in a field might otherwise allow a
                                // fresh gui_type response after the count was consumed.
                                let anchor = if !revised && result.is_ok() && calls.len() == 1
                                    && calls[0].name == "gui_click"
                                    && !job.controller.lock().limited()
                                {
                                    job.field.lock().take()
                                }else{None};
                                let status=if result.is_err(){"已停止，禁止重试。"}
                                    else if anchor.is_some(){"输入框已获得焦点。如果用户要求填写内容，只调用 gui_type 输入原文，否则结束。"}
                                    else{"已执行，结束本轮。"};
                                let outputs=calls.iter().map(|c|(c.call_id.clone(),status.to_string())).collect();
                                let elapsed=at.elapsed().as_millis();
                                #[cfg(feature="desktop-check")]
                                eprintln!("turn={turn} execution_ms={elapsed}");
                                info!(turn,execution_ms=elapsed,success=result.is_ok(),"Realtime actions finished");
                                let lag=delay.map(|d|format!("语音末尾至指令 {d}ms · ")).unwrap_or_default();
                                bridge::set_telemetry(&format!("Seed-Realtime · {lag}操作 {elapsed}ms"));
                                let _=tx.send((turn,outputs,anchor)).await;
                                result
                            },false);
                            if !started {
                                follow = None;
                                busy = false;
                                response = false;
                            }
                        }
                        Event::Reply { question_id, text } => {
                            measure!(
                                probe,
                                "reply",
                                chars = recognized_chars(&text),
                                response = response
                            );
                            if !response || !gate.is_current(&question_id) {
                                continue;
                            }
                            let (revised, held_frame) = transcript.take();
                            waiting_since = None;
                            recovery.reset();
                            if !acted {
                                // The endpoint can precede its transcript. Wait
                                // through the first tool/reply, then only a
                                // separately verified resume may leave pause.
                                if repairs.consider(
                                    self, &caption, at_onset, active, &recording, &opening,
                                ) {
                                    response = false;
                                    waiting_since = None;
                                    recording = None;
                                    continue;
                                }
                                let Some(text) = self.admit(&caption, at_onset, Some(active))
                                else {
                                    measure!(
                                        probe,
                                        "not_admitted",
                                        occupied = at_onset.occupied,
                                        held = at_onset.paused,
                                        chars = recognized_chars(&caption)
                                    );
                                    response = false;
                                    self.idle_if_free();
                                    continue;
                                };
                                caption = text.to_string();
                            }
                            #[cfg(feature = "desktop-check")]
                            if !acted {
                                caption = self.test_caption_cut(caption)?;
                            }
                            if !acted
                                && !caption.trim().is_empty()
                                && (revised
                                    || brain::compound(&caption)
                                    || brain::Plan::catalog(&caption).is_some()
                                    || !grounding::wants_reply(&caption)
                                    || grounding::needs_observation(&caption))
                                && !self.api_key.read().0.is_empty()
                            {
                                // A conversational answer is not evidence that a desktop
                                // task has run. Only hand off an untouched voice turn.
                                acted = true;
                                response = false;
                                let context = caption.clone();
                                let audio = recording.take();
                                let prefetch = prime.take();
                                let tx = output_tx.clone();
                                let original = opening.get();
                                let sent = held_frame
                                    .or_else(|| latest.borrow().clone())
                                    .and_then(|f| f.surface);
                                busy = self.start_work(
                                    Origin::Voice(active, at_onset),
                                    Some(context.clone()),
                                    move |mut job| async move {
                                        let result = async {
                                            if revised {
                                                return job
                                                    .fresh_voice(
                                                        context,
                                                        audio,
                                                        original,
                                                        sent.as_ref(),
                                                    )
                                                    .await;
                                            }
                                            job.accept_voice_window(original, sent.as_ref())
                                                .await?;
                                            job.start_caption(context, audio, prefetch).await
                                        }
                                        .await;
                                        let _ = tx.send((turn, Vec::new(), None)).await;
                                        result
                                    },
                                    false,
                                );
                            } else if revised && !acted {
                                self.idle_if_free();
                                self.tip("最终识别有变化，未采用先前的回答，请重说");
                            } else if !acted && !text.trim().is_empty() {
                                if grounding::wants_reply(&caption) {
                                    self.reply(&text);
                                }
                                self.idle_if_free();
                            }
                            // A final text means that tool calls have ended. Stop
                            // the redundant synthesized audio at the source too.
                            if !busy {
                                response = false;
                                field = None;
                                socket.cancel()?;
                            }
                        }
                        Event::Closed => anyhow::bail!("服务端结束了会话"),
                    }
                }
            }
        }
        Ok(())
    }
}

/// A server may start several responses with different call IDs for one
/// question. A new response cannot replay a completed batch.
#[derive(Default)]
struct TurnGate {
    armed: bool,
    // Chosen at local onset and retained even after the final is consumed.
    // A delayed tool batch can never become a second source of control.
    supervised: bool,
    pending: Option<String>,
    complete: Option<String>,
    failed: bool,
    // Historical evidence, not an execution grant. Speech continuing on
    // another input item revokes 'complete' but this item is still final.
    caption: Option<(String, bool)>,
    // Independent of the grant. A high-energy block may revoke a final
    // caption for execution, but must not leave the user staring at it.
    final_wait: Option<Instant>,
    split: bool,
    // Only a named browser from the same uninterrupted local recording.
    launch: Option<String>,
    // Keep an identifier only, never an early tool, argument or point.
    early: Option<String>,
    // Recent completed and superseded turns, newest first.
    retired: VecDeque<String>,
}

impl TurnGate {
    fn part(&self) -> (Option<&str>, bool) {
        if let Some((id, finalized)) = &self.caption {
            (Some(id), *finalized)
        } else {
            (self.pending.as_deref(), false)
        }
    }
    fn boundary(&mut self, caption: &str) {
        // Multiple boundaries cannot prove a single two-clause request.
        self.launch = if self.split {
            None
        } else {
            research::browser_launch(caption).map(str::to_owned)
        };
        self.split = true;
    }
    fn orphaned_site(&self, caption: &str) -> bool {
        self.split && self.launch.is_none() && research::site_clause(caption.trim())
    }
    fn review_cause(&self, other: Cause) -> Cause {
        self.launch.clone().map_or(other, Cause::SplitLaunch)
    }
    fn retire(&mut self, id: String) {
        if !id.is_empty() {
            self.retired.push_front(id);
            self.retired.truncate(32);
        }
    }
    fn premature(&mut self, id: &str) {
        if !id.is_empty() && self.accepts(id) {
            self.early = Some(id.to_owned());
        }
    }
    fn lost(&mut self) -> Option<String> {
        let id = self.early.take()?;
        (self.accepts(&id) && self.pending.as_ref() == Some(&id)).then_some(id)
    }
    fn discard(&mut self) {
        self.failed = false;
        if let Some((id, _)) = self.caption.take() {
            if self.armed && self.pending.is_none() && !self.retired.contains(&id) {
                self.retire(id);
            }
        }
        self.split = false;
        self.launch = None;
        self.early = None;
        if let Some(id) = self.pending.take() {
            self.retire(id);
        }
        self.armed = false;
        self.complete = None;
        self.final_wait = None;
    }
    fn new_speech(&mut self, stamp: focus::Stamp) {
        self.discard();
        self.supervised = stamp.occupied || stamp.paused;
        self.armed = true;
    }
    fn observe(&mut self, id: &str) -> bool {
        if !self.armed
            || id.is_empty()
            || self.pending.as_deref() == Some(id)
            || self.retired.iter().any(|old| old == id)
        {
            return false;
        }
        if self.early.as_deref() != Some(id) {
            self.early = None;
        }
        self.failed = false;
        // The service may deliver the first delta before the start
        // notification. That is a single item, not a clause boundary.
        if self.pending.is_none() && self.caption.as_ref().is_some_and(|(n, _)| n == id) {
            self.pending = Some(id.to_owned());
            return false;
        }
        self.caption = None;
        self.complete = None;
        self.final_wait = None;
        if let Some(old) = self.pending.replace(id.to_owned()) {
            self.retire(old);
        }
        true
    }
    fn accepts(&self, id: &str) -> bool {
        self.armed
            && self.pending.as_ref().is_none_or(|pending| pending == id)
            && !self.retired.iter().any(|old| old == id)
    }
    fn update_final(&mut self, id: &str, complete: bool) {
        self.complete = (complete && !id.is_empty() && self.accepts(id)).then(|| id.to_owned());
        if self.complete.is_some() {
            self.failed = false;
            self.final_wait.get_or_insert_with(Instant::now);
        } else {
            self.final_wait = None;
        }
    }
    fn final_matched(&self) -> bool {
        self.complete.is_some() && self.complete == self.pending
    }
    fn fail_input(&mut self, id: &str, buffered: bool) -> bool {
        // Input failure never grants an action. An anonymous failure can
        // only expedite recovery of an input which has no item ID yet.
        if self.final_matched()
            || !(buffered
                || (self.armed
                    && self.pending.as_deref().unwrap_or("") == id
                    && !self.retired.iter().any(|old| old == id)))
        {
            return false;
        }
        self.failed = true;
        true
    }

    // Same deadline for task controls and fresh goals. A partial
    // transcript gets more time to settle. An unmatched final never
    // confers execution authority, even after waiting.
    fn missing_final(&self, since: Option<Instant>, caption: &str) -> bool {
        !self.final_matched()
            && since.is_some_and(|t| {
                self.failed
                    || t.elapsed()
                        >= Duration::from_millis(if caption.trim().is_empty() { 900 } else { 1850 })
            })
    }
    fn overdue(&mut self) -> bool {
        if self.armed
            && self
                .final_wait
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(4))
        {
            self.final_wait = None;
            return true;
        }
        false
    }
    fn claim(&mut self, id: &str) -> bool {
        if !self.accepts(id) || id.is_empty() {
            return false;
        }
        self.armed = false;
        self.early = None;
        self.pending = None;
        self.complete = None;
        self.final_wait = None;
        self.retire(id.to_owned());
        true
    }
    fn claim_completed(&mut self) -> bool {
        self.complete
            .take()
            .is_some_and(|id| self.pending.as_ref() == Some(&id) && self.claim(&id))
    }
    fn is_current(&self, id: &str) -> bool {
        !self.armed && (id.is_empty() || self.retired.front().is_some_and(|value| value == id))
    }
}

impl Execution {
    async fn fresh_voice(
        &mut self,
        goal: String,
        audio: Option<(Vec<i16>, u64)>,
        original: Option<focus::Surface>,
        sent: Option<&focus::Surface>,
    ) -> Result<()> {
        self.check()?;
        ensure!(
            !self.api_key.read().0.is_empty(),
            "最终识别有变化，需要方舟核对完整目标"
        );
        bridge::append_log("已收到补全的语音，丢弃早先的操作建议，按完整指令重新规划");
        let plan = brain::Plan::independent_request(&goal, &self.settings.read());
        if let Some(plan) = plan {
            return self.run_independent(plan).await;
        }
        self.accept_voice_window(original, sent).await?;
        self.start_caption(goal, audio, None).await
    }

    async fn align_control(&self, action: &mut AgentAction, geom: DisplayGeometry) -> Result<()> {
        if self
            .observation
            .lock()
            .as_ref()
            .is_some_and(|s| grounding::search_anchor(action, s).is_some())
        {
            return Ok(());
        }
        let field = matches!(action, AgentAction::Fill { .. });
        let (x, y, name) = match action {
            AgentAction::Click { x, y, target }
            | AgentAction::DoubleClick { x, y, target }
            | AgentAction::RightClick { x, y, target }
            | AgentAction::Hover { x, y, target }
            | AgentAction::Select { x, y, target, .. }
            | AgentAction::Fill { x, y, target, .. } => (x, y, target.to_owned()),
            _ => return Ok(()),
        };
        let (lx, ly) = geom.norm_to_logical(*x, *y);
        #[cfg(feature = "desktop-check")]
        let fixture = *self.fixture_pid.lock();
        // A corrective read must not invalidate the field handles
        // already adopted by this voice batch.
        let ax = self.ax.isolated_read();
        let corrected = tokio::task::spawn_blocking(move || -> Result<Option<(f64, f64)>> {
            let _pass = bridge::PillPassThrough::acquire();
            let Some(hit) = doudive_macos_sys::hit_test(lx, ly) else {
                return Ok(None);
            };
            if hit.matches_name(&name) {
                return Ok(None);
            }
            let Some((pid, app)) = bridge::frontmost_app_info() else {
                return Ok(None);
            };
            if hit.pid != pid || pid == std::process::id() as i32 {
                return Ok(None);
            }
            #[cfg(feature = "desktop-check")]
            ensure!(
                fixture.is_none_or(|expected| pid == expected),
                "测试窗口失去焦点"
            );
            let snapshot = ax.capture_frontmost_with_hint(Some(pid), Some(&app), geom, 80);
            let Some(target) = snapshot.unique_control(&name, field) else {
                // Different named buttons are positive evidence of a stale
                // target. Unknown canvas and custom controls still use vision.
                let explicit_button =
                    name.ends_with("按钮") || name.to_lowercase().ends_with(" button");
                ensure!(
                    !(explicit_button && hit.role == "AXButton" && !hit.label.is_empty()),
                    "按钮名称已变化，未能唯一定位，请重新指定"
                );
                return Ok(None);
            };
            let center = (target.cx as f64, target.cy as f64);
            let (new_x, new_y) = geom.norm_to_logical(center.0, center.1);
            let actual = doudive_macos_sys::hit_test(new_x, new_y);
            ensure!(
                actual.is_some_and(|h| h.pid == pid && h.matches_name(&name)),
                "目标控件刚刚移动或被遮挡，请重说"
            );
            Ok(Some(center))
        })
        .await??;
        if let Some((new_x, new_y)) = corrected {
            #[cfg(feature = "desktop-check")]
            eprintln!("AX realigned ({x:.0},{y:.0}) to ({new_x:.0},{new_y:.0})");
            *x = new_x;
            *y = new_y;
        }
        Ok(())
    }

    async fn start_caption(
        &mut self,
        text: String,
        audio: Option<(Vec<i16>, u64)>,
        prefetch: Option<desktop::Prime>,
    ) -> Result<()> {
        // Adopt the observer first, keeping it live through an audio
        // review. A corrected caption must still match any prediction.
        let (prefetch, navigation) = if grounding::public_request(&text) {
            (None, prefetch.and_then(desktop::Prime::navigation))
        } else {
            (prefetch, None)
        };
        let opening = match prefetch {
            Some(prime)
                if !document::requested(&text)
                    || bridge::frontmost_bundle_id().as_deref() != Some("com.microsoft.Word") =>
            {
                prime.claim(self).await?
            }
            _ => None,
        };
        let text = self.verify_coverage(text, audio.as_ref()).await?;
        let text = self.complete_tail(text, audio.as_ref()).await?;
        self.run_caption_task(UserInputTurn::Text(text), audio, opening, true, navigation)
            .await
    }

    async fn run_batch(
        &mut self,
        calls: &[RealtimeCall],
        frame: &Observation,
        context: &str,
        audio: Option<(Vec<i16>, u64)>,
        prefetch: Option<desktop::Prime>,
    ) -> Result<()> {
        self.check()?;
        let geom = frame.geom;
        let (x, y) = doudive_macos_sys::current_mouse_location();
        let pointer = geom.logical_to_norm(x, y);
        let settings = self.settings.read().clone();
        // A realtime model may abbreviate a five-part request to the
        // first click. Keep the admitted full goal as the authoritative
        // plan so the remaining controls can be resolved as they appear.
        if audio
            .as_ref()
            .is_some_and(|(_, ms)| coverage::sparse(context, *ms))
        {
            ensure!(
                !self.api_key.read().0.is_empty(),
                "可能没有听全，请再说一次"
            );
            return self
                .start_caption(context.to_owned(), audio, prefetch)
                .await;
        }
        if (brain::compound(context)
            || brain::Plan::catalog(context).is_some()
            || sequence::Sequence::read(context, &settings).is_some()
            || grounding::needs_observation(context)
            || (document::requested(context)
                && bridge::frontmost_bundle_id().as_deref() == Some("com.microsoft.Word")))
            && !self.api_key.read().0.is_empty()
        {
            bridge::append_log("按完整语音目标规划，持续观察执行进度");
            return self
                .start_caption(context.to_owned(), audio, prefetch)
                .await;
        }
        // Validate every item before the first mutation. Only a fully
        // unexecuted, malformed batch can be sent to the visual planner.
        let plans = calls
            .iter()
            .map(|c| c.decode(pointer))
            .collect::<Result<Vec<_>>>();
        let plans = match plans {
            Ok(plans) => plans,
            Err(err) => {
                #[cfg(feature = "desktop-check")]
                eprintln!("realtime invalid schema count={}", calls.len());
                if let Some((pcm16, duration_ms)) =
                    audio.filter(|_| !self.api_key.read().0.is_empty())
                {
                    bridge::append_log("实时指令参数不完整，改用方舟核对原声和画面");
                    return self
                        .run_task(UserInputTurn::Voice {
                            wav_bytes: encode_wav_16k_mono(&pcm16),
                            mp4_clip: None,
                            start_frame: None,
                            duration_ms,
                        })
                        .await;
                }
                return Err(err);
            }
        };
        if plans.len() > 1 {
            ensure!(
                !plans
                    .iter()
                    .any(|plan| matches!(plan, Instruction::Task(_))),
                "收到冲突的多步指令"
            );
        }
        if let [Instruction::Task(instruction)] = plans.as_slice() {
            let goal = if context.trim().is_empty() {
                instruction.clone()
            } else {
                context.to_owned()
            };
            return self.start_caption(goal, audio, prefetch).await;
        }
        let mut untouched = self.field.lock().is_none();
        if untouched && grounding::entry_requested(context) &&
            plans.iter().all(|p|matches!(p,Instruction::Actions(actions)
                if !actions.is_empty() && actions.iter().all(|a|matches!(a,AgentAction::Click{..}|AgentAction::DoubleClick{..}))))
            && !self.api_key.read().0.is_empty() {
            // An incomplete press-only proposal has not touched the OS.
            // Hand the original turn to the planner exactly once.
            return self.start_caption(context.to_owned(),audio,prefetch).await;
        }
        let fills = plans
            .iter()
            .flat_map(|p| match p {
                Instruction::Actions(actions) => actions.as_slice(),
                Instruction::Task(_) => &[],
            })
            .filter_map(|action| match action {
                AgentAction::Fill {
                    target, content, ..
                } => Some((target.as_str(), content.as_str())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let audit = untouched && !fills.is_empty() && !context.trim().is_empty();
        if settings.enable_ax_tree && (audit || grounding::page_request(context)
            || plans.iter().any(|p|matches!(p,Instruction::Actions(a) if a.iter().filter_map(grounding::target_label).any(grounding::page_request)))) {
            let cached=match prefetch{
                Some(warm) if untouched=>warm.direct(self,geom,frame.surface.as_ref()).await?,
                _=>None,
            };
            let ax=self.ax.clone();
            let front=bridge::frontmost_app_info();
            #[cfg(feature="desktop-check")]
            if let Some(pid)=*self.fixture_pid.lock(){ensure!(front.as_ref().is_some_and(|f|f.0==pid),"测试窗口失去焦点");}
            let snapshot=if let Some(tree)=cached.filter(|tree|front.as_ref().is_some_and(|p|p.0==tree.app_pid)){tree}else{tokio::task::spawn_blocking(move||{
                let pid = front.as_ref().map(|v|v.0);
                let app = front.as_ref().map(|v|v.1.as_str());
                let snap = ax.capture_frontmost_with_hint(pid,app,geom,80);
                // WebKit can still be publishing its first accessible tree.
                // Only the read is retried, always before the first write.
                if grounding::address_only(&snap) || (audit && snap.elements.is_empty()) {
                    std::thread::sleep(Duration::from_millis(36));
                    ax.retry_frontmost_with_hint(pid,app,geom,96)
                } else {snap}
            }).await?};
            if audit && settings.operating_mode==OperatingMode::Live {
                let batch=forms::dictation::Batch::new(&snapshot,context,&fills);
                #[cfg(feature="desktop-check")]
                eprintln!("voice audit fields={} calls={} fills={} batch={} review={}",snapshot.elements.iter().filter(|f|matches!(f.role.as_str(),"AXTextArea"|"AXTextField")).count(),plans.len(),fills.len(),batch.is_some(),batch.as_ref().is_some_and(|b|b.review));
                if let Some(batch)=batch.filter(|p| fills.len()==plans.len() && (p.review || fills.len()>1)) {
                    let pid=snapshot.app_pid;
                    self.adopt_observation(Some(snapshot));
                    let mut wav=None;
                    let reviewed=if batch.review {
                        self.check()?;
                        let (pcm,_)=audio.as_ref().context("语音内容不完整，未填写")?;
                        ensure!(!self.api_key.read().0.is_empty(),"语音和填写内容不一致，请再说一次");
                        bridge::append_log("复核原声和画面中的字段");
                        #[cfg(feature="desktop-check")]
                        eprintln!("voice batch reviewing original audio before input");
                        let bytes=encode_wav_16k_mono(pcm);
                        let client=self.ark.read().clone();
                        let result=client.review_dictation(settings.model_for_audio_turn(),&batch.input(context),&bytes,&frame.jpeg).await?;
                        wav=Some(bytes);
                        Some(result)
                    }else{None};
                    self.check()?;
                    let inv=batch.resolve(reviewed)?;
                    let now=self.frames.latest().context("屏幕不可用")?;
                    ensure!(now.geometry.display_id==geom.display_id && doudive_vision::luma_diff_ratio(&frame.luma,&now.luma_sig)<0.24
                        && bridge::frontmost_app_info().is_some_and(|f|f.0==pid),"画面已变化，未填写");
                    let mut feedback=feedback::Review::default();
                    self.execute_proposal(&inv,&mut feedback,None,forms::Observation{
                        desktop:None,geom,jpeg:&frame.jpeg,audio:wav.as_deref(),context,settings:&settings,research:None,copies:&[],
                    }).await?;
                    return Ok(());
                }
                if forms::dictation::unverified_dictation(&snapshot,context,&fills) {
                    // No unique, stable field list. Never use an interim
                    // caption alone to reconstruct an incomplete turn.
                    let (pcm,duration_ms)=audio.as_ref().context("语音内容不完整，未填写")?;
                    return self.run_task(UserInputTurn::Voice{
                        wav_bytes:encode_wav_16k_mono(pcm),
                        duration_ms:*duration_ms,
                        mp4_clip:None, start_frame:None,
                    }).await;
                }
            }
            self.adopt_observation(Some(snapshot));
        }else{drop(prefetch);}
        // A realtime response represents a single desktop view. Only
        // an anchored click -> type, or a verified form handled above,
        // can be continued locally without a new observation.
        if plans.len() > 1
            && !matches!(plans.as_slice(),
            [Instruction::Actions(first),Instruction::Actions(second)]
            if matches!(first.as_slice(),[AgentAction::Click{..}])
                && matches!(second.as_slice(),[AgentAction::TypeText{submit:false,..}]))
        {
            ensure!(
                untouched && !context.trim().is_empty() && !self.api_key.read().0.is_empty(),
                "多步操作需要重新核对画面，未执行"
            );
            return self.start_caption(context.to_owned(), audio, None).await;
        }
        let origin = self.controller.lock().source();
        for (call, plan) in calls.iter().zip(plans) {
            self.check()?;
            match plan {
                Instruction::Task(_) => anyhow::bail!("收到冲突的多步指令"),
                Instruction::Actions(actions) => {
                    ensure!(
                        settings.operating_mode == OperatingMode::Live,
                        "当前模式不允许直接执行"
                    );
                    for mut action in actions {
                        ensure!(
                            self.current_proposal(origin, &action),
                            "目标控件已变化，未执行后续语音动作"
                        );
                        if matches!(
                            action,
                            AgentAction::Click { .. }
                                | AgentAction::RightClick { .. }
                                | AgentAction::DoubleClick { .. }
                                | AgentAction::Select { .. }
                                | AgentAction::Drag { .. }
                                | AgentAction::Hover { .. }
                                | AgentAction::Fill { .. }
                        ) {
                            let now = self.frames.latest().context("屏幕不可用")?;
                            if geom.display_id != now.geometry.display_id
                                || doudive_vision::luma_diff_ratio(&frame.luma, &now.luma_sig)
                                    >= 0.24
                            {
                                if untouched
                                    && !context.is_empty()
                                    && !self.api_key.read().0.is_empty()
                                {
                                    return self
                                        .run_task(UserInputTurn::Text(context.to_owned()))
                                        .await;
                                }
                                anyhow::bail!("画面已变化，请重新指定目标");
                            }
                            if settings.enable_ax_tree {
                                if let Err(e) = self.align_control(&mut action, geom).await {
                                    if untouched
                                        && can_reobserve(&e.to_string())
                                        && !context.is_empty()
                                        && !self.api_key.read().0.is_empty()
                                    {
                                        return self
                                            .run_task(UserInputTurn::Text(context.to_owned()))
                                            .await;
                                    }
                                    return Err(e);
                                }
                            }
                        }
                        let outcome = self
                            .execute_invocation(
                                &call.invocation(action),
                                geom,
                                &frame.jpeg,
                                None,
                                context,
                                &settings,
                            )
                            .await;
                        let (result, _, _, _) = match outcome {
                            Ok(v) => v,
                            Err(e)
                                if untouched
                                    && !context.is_empty()
                                    && !self.api_key.read().0.is_empty()
                                    && (e.is::<doudive_macos_sys::input::StaleClick>()
                                        || e.to_string().starts_with("网页操作误指向")
                                        || e.to_string().starts_with("网页已变化")) =>
                            {
                                bridge::append_log("网站控件位置不确定，正在用当前画面重新定位");
                                return self
                                    .run_task(UserInputTurn::Text(context.to_owned()))
                                    .await;
                            }
                            Err(e) => return Err(e),
                        };
                        untouched = false;
                        if self.controller.lock().exhausted() {
                            return Ok(());
                        }
                        ensure!(
                            !result.starts_with("Opened dropdown"),
                            "下拉项未唯一匹配，请指明选项"
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

fn trim_quiet_backlog(buffer: &mut VecDeque<f32>, packet_size: usize, limit: f32) {
    if limit <= 0. {
        return;
    }
    // Leave the next hardware packet in place. When the room is noisy,
    // retain an extra 40 ms of audio before a rising edge.
    let reserve = packet_size + if limit > 0.005 { PACKET_SAMPLES * 2 } else { 0 };
    while buffer.len() >= reserve + PACKET_SAMPLES {
        let energy = buffer
            .iter()
            .take(PACKET_SAMPLES)
            .map(|v| v * v)
            .sum::<f32>();
        if energy >= limit * limit * PACKET_SAMPLES as f32 {
            break;
        }
        buffer.drain(..PACKET_SAMPLES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn microphone_feedback_counts_words_without_displaying_private_speech() {
        let text = "  打开 Safari，然后输入 12。 ";
        let line = voice_segment(5100, 0.01, text);
        assert_eq!(line, "语音片段 5.1 秒 · 峰值 -40 dBFS · 当前识别 14 字");
        assert!(voice_segment(990, 0.004, "…").ends_with("等待识别"));
    }
    #[test]
    fn a_split_site_request_keeps_only_one_confirmable_launch_from_this_recording() {
        let tail = "打开火山引擎官方看看发布了什么新模型";
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        gate.boundary("打开 Safari 然");
        assert_eq!(gate.launch.as_deref(), Some("打开 Safari"));
        assert!(!gate.orphaned_site(tail));
        gate.boundary("另一个说话者");
        assert!(gate.orphaned_site(tail));
        gate.new_speech(focus::Stamp::default());
        assert!(!gate.orphaned_site(tail));
        assert!(gate.launch.is_none());
        gate.boundary("打开 Safari 不要");
        assert!(gate.orphaned_site(tail));
        assert!(gate.launch.is_none());
        assert!(!gate.orphaned_site("停止任务"));
    }

    #[test]
    fn recording_evidence_and_execution_permission_are_distinct() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("first"));
        gate.caption = Some(("first".into(), true));
        gate.update_final("first", true);
        gate.complete = None;
        assert_eq!(gate.part(), (Some("first"), true));
        assert!(!gate.claim_completed());
        gate.new_speech(focus::Stamp::default());
        assert_eq!(gate.part(), (None, false));
        assert!(!gate.accepts("first"));
        gate.caption = Some(("early".into(), false));
        assert!(!gate.observe("early"));
        assert_eq!(gate.part(), (Some("early"), false));
        assert!(!gate.claim_completed());
        assert!(gate.observe("next"));
        assert_eq!(gate.part(), (Some("next"), false));
        assert!(!gate.accepts("early"));
    }

    #[test]
    fn an_unanswered_partial_or_a_superseded_final_cannot_be_claimed() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("original"));
        gate.update_final("original", false);
        assert!(!gate.claim_completed());
        gate.update_final("original", true);
        gate.update_final("original", false);
        assert!(!gate.claim_completed());
        gate.update_final("original", true);
        assert!(gate.observe("replacement"));
        assert!(!gate.claim_completed());
        gate.update_final("original", true);
        assert!(!gate.claim_completed());
        gate.update_final("replacement", true);
        assert!(gate.claim_completed());
        assert!(!gate.claim("replacement"));
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("new"));
        gate.update_final("new", true);
        gate.discard();
        assert!(!gate.claim_completed());
    }
    #[test]
    fn pause_in_opening_clause_is_not_the_end_of_a_command() {
        for s in [
            "请先点击文件，",
            "依次点击日历",
            "点击图表，然后",
            "Please first click Reports",
            "请把",
            "选择账号，再点击",
        ] {
            assert!(unfinished_clause(s), "{s}");
        }
        for s in [
            "请点击文件",
            "点击图表，再点击趋势。",
            "怎么用这个功能",
            "Please first click Files then click Data",
            "",
        ] {
            assert!(!unfinished_clause(s), "{s}");
        }
    }
    #[test]
    fn disconnection_must_not_admit_a_sentence_suffix() {
        let mut gap = Boundary::default();
        let mut spoken = [0.2; 320];
        gap.silence_partial(&mut spoken);
        assert_eq!(spoken[0], 0.2);
        gap.arm();
        for level in [0.005, 0.008].into_iter().cycle().take(100) {
            let mut quiet_speech = [level; 320];
            gap.silence_partial(&mut quiet_speech);
            assert!(quiet_speech.iter().all(|v| *v == 0.));
        }
        for _ in 0..5 {
            gap.silence_partial(&mut [0.; 320 * 14]);
            let mut tail = [0.16; 320 * 6];
            gap.silence_partial(&mut tail);
            assert!(tail.iter().all(|v| *v == 0.));
        }
        gap.silence_partial(&mut [0.; Boundary::GAP]);
        gap.silence_partial(&mut spoken);
        assert_eq!(spoken[0], 0.2);
        gap.arm();
        gap.silence_partial(&mut [0.024; Boundary::GAP * 2]);
        gap.silence_partial(&mut spoken);
        assert_eq!(spoken[0], 0.2);
    }
    #[test]
    fn leave_short_utterances_and_steering_on_the_immediate_path() {
        let stamp = focus::Stamp::default();
        let settings = Settings::default();
        let long = "把屏幕左侧的文字逐字复制到右侧输入框，然后点预览";
        assert!(needs_tail_grace(long, 6700, stamp, &settings));
        assert!(!needs_tail_grace(long, 1800, stamp, &settings));
        assert!(!needs_tail_grace("点击搜索按钮", 3700, stamp, &settings));
        assert!(!needs_tail_grace(
            long,
            6700,
            focus::Stamp {
                occupied: true,
                ..stamp
            },
            &settings
        ));
    }
    #[test]
    fn only_cloud_captions_for_short_pointing_reduce_pause_time() {
        for text in [
            "请点击菜单",
            "帮我单击右边的链接。",
            "Please click the logo",
            "双击桌面图标",
        ] {
            assert!(brief_pointer_caption(text), "{text}");
        }
        for text in [
            "点击",
            "把联系人填为王安",
            "点一下收件人然后填写",
            "点击下一步，再关闭",
            "点击发送",
            "不要点击菜单",
            "click if ready",
            "click today and select next",
            "",
        ] {
            assert!(!brief_pointer_caption(text), "{text}");
        }
    }
    #[test]
    fn a_missing_local_endpoint_is_bounded_and_never_grants_a_tool() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("user"));
        gate.premature("user");
        gate.update_final("user", true);
        assert!(!gate.overdue());
        gate.complete = None; // the next 20 ms block is still loud
        gate.final_wait = Some(Instant::now() - Duration::from_secs(5));
        assert!(gate.overdue());
        gate.discard();
        assert!(!gate.claim("user"));
        assert!(!gate.claim_completed());
        assert!(gate.lost().is_none());
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("new"));
        assert!(!gate.overdue());
        gate.update_final("new", true);
        assert!(gate.claim_completed());
        assert!(!gate.claim("new"));
    }

    #[test]
    fn replacing_a_transcript_revokes_its_endpoint_deadline() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("a"));
        gate.update_final("a", true);
        assert!(gate.final_wait.is_some());
        gate.update_final("a", false);
        assert!(gate.final_wait.is_none());
        gate.update_final("a", true);
        assert!(gate.observe("b"));
        assert!(gate.final_wait.is_none());
        assert!(!gate.claim_completed());
    }

    #[test]
    fn premature_turn_has_no_replay_authority_and_expires_on_new_speech() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("a"));
        gate.premature("a");
        gate.premature("old");
        assert_eq!(gate.lost().as_deref(), Some("a"));
        assert!(gate.lost().is_none());
        assert!(gate.claim("a"));
        gate.premature("a");
        assert!(gate.lost().is_none());
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("b"));
        gate.premature("b");
        gate.observe("c");
        assert!(gate.lost().is_none());
        gate.premature("c");
        gate.new_speech(focus::Stamp::default());
        assert!(gate.lost().is_none());
        assert!(!gate.claim("c"));
    }
    #[test]
    fn tool_replies_cannot_rearm_input() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("a"));
        assert!(!gate.claim_completed());
        gate.complete = Some("b".into());
        assert!(!gate.claim_completed());
        gate.complete = Some("a".into());
        assert!(gate.claim_completed());
        assert!(!gate.claim("a"));
        assert!(!gate.claim("unsolicited"));
        gate.new_speech(focus::Stamp::default());
        assert!(gate.claim("q1"));
        assert!(!gate.claim("q1"));
        assert!(!gate.claim("retry"));
        gate.new_speech(focus::Stamp::default());
        assert!(!gate.claim("q1"));
        assert!(gate.claim("q2"));
        assert!(!gate.claim(""));
    }
    #[test]
    fn never_trim_a_voiced_lead_in() {
        let mut samples = VecDeque::from(vec![0.02; PACKET_SAMPLES]);
        samples.extend([0.; PACKET_SAMPLES]);
        trim_quiet_backlog(&mut samples, PACKET_SAMPLES, 0.005);
        assert_eq!(samples.len(), 2 * PACKET_SAMPLES);
        let mut backlog = VecDeque::from(vec![0.016; PACKET_SAMPLES * 24]);
        backlog.extend([0.05; PACKET_SAMPLES]);
        trim_quiet_backlog(&mut backlog, PACKET_SAMPLES, 0.017);
        assert_eq!(backlog.len(), 3 * PACKET_SAMPLES);
        assert_eq!(backlog.back(), Some(&0.05));
        backlog.extend([0.016; PACKET_SAMPLES * 20]);
        trim_quiet_backlog(&mut backlog, PACKET_SAMPLES, 0.017);
        assert_eq!(backlog.front(), Some(&0.05));
    }

    #[test]
    fn late_results_do_not_consume_a_new_instruction() {
        let mut gate = TurnGate::default();
        assert!(!gate.observe("server-only"));
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("voice-1"));
        gate.new_speech(focus::Stamp::default());
        assert!(!gate.claim("voice-1"));
        assert!(gate.observe("voice-2"));
        assert!(!gate.accepts("voice-1"));
        assert!(!gate.claim("unrelated"));
        assert!(gate.claim("voice-2"));
        assert!(gate.is_current("voice-2"));
        assert!(!gate.observe("voice-1"));
        assert!(!gate.is_current("voice-1"));
        assert!(!gate.observe("server-replay"));
        assert!(!gate.claim("server-replay"));
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("voice-3"));
        gate.discard();
        assert!(!gate.claim("voice-3"));
        assert!(!gate.observe("voice-3"));
    }
}
