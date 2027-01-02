use super::*;
#[path = "voice_channel.rs"]
mod channel;
#[path = "voice_control.rs"]
mod control;
#[path = "voice_coverage.rs"]
mod coverage;
#[path = "voice_final.rs"]
mod final_input;
#[path = "voice_feedback.rs"]
mod input_feedback;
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
pub(super) use streaming::quick as quick_call;
pub(super) use streaming::quick_for_desktop as quick_desktop_call;
pub(super) use streaming::quick_nav as quick_command;
pub(crate) use streaming::{hotkey as direct_key, scroll as direct_scroll, simple_click_label};
#[path = "voice_tail.rs"]
mod tail;
#[path = "voice_watch.rs"]
mod watch;
use doudive_ark::realtime::{
    Event, Instruction, RealtimeCall, FRAME_INTERVAL, PACKET_DURATION, PACKET_SAMPLES,
};
pub(super) use recovery::Backup;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::AtomicU64;
use tokio::time::MissedTickBehavior;

pub(super) fn same_copy_request(a: &str, b: &str) -> bool {
    coverage::same_ending(&tail::comparison(a), &tail::comparison(b))
}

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
        "那个",
        "就是",
        "帮我",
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
        .trim_start_matches("给我")
        .trim_start_matches("please ")
        .trim_start();
    let short_pointer = [
        "点击",
        "点一下",
        "单击",
        "双击",
        "右键点",
        "点开",
        "点这个",
        "点那个",
        "click ",
        "tap ",
        "double click ",
    ]
    .iter()
    .any(|start| {
        request
            .strip_prefix(start)
            .is_some_and(|rest| rest.trim().chars().count() >= 1)
    });
    let short_open = raw.chars().count() <= 14
        && ["打开", "启动", "切到", "切换到", "open "]
            .iter()
            .any(|start| {
                request
                    .strip_prefix(start)
                    .is_some_and(|rest| rest.trim().chars().count() >= 2)
            });
    (short_pointer || short_open)
        && ![
            "然后",
            "接着",
            "再",
            "并",
            "顺便",
            "输入",
            "填写",
            "替换",
            "提交",
            "删除",
            "发送",
            "付款",
            "搜索",
            "搜一下",
            "查一下",
            "查找",
            "筛选",
            "比较",
            "总结",
            " and ",
            " then ",
            " if ",
            "send ",
            "submit",
            "delete",
            "pay ",
            "search ",
        ]
        .iter()
        .any(|part| request.contains(part))
}

/// Bounded PCM queue that drops the oldest chunk on overflow instead of
/// tearing down the live WebSocket connection.
struct PcmQueue {
    chunks: Mutex<VecDeque<Vec<f32>>>,
    notify: tokio::sync::Notify,
    dropped: AtomicU64,
}

impl PcmQueue {
    const MAX_CHUNKS: usize = 240;

    fn new() -> Self {
        Self {
            chunks: Mutex::new(VecDeque::with_capacity(64)),
            notify: tokio::sync::Notify::new(),
            dropped: AtomicU64::new(0),
        }
    }

    fn push(&self, samples: Vec<f32>) {
        let mut q = self.chunks.lock();
        if q.len() >= Self::MAX_CHUNKS {
            q.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        q.push_back(samples);
        drop(q);
        self.notify.notify_one();
    }

    fn try_pop(&self) -> Option<Vec<f32>> {
        self.chunks.lock().pop_front()
    }

    fn clear(&self) {
        self.chunks.lock().clear();
    }

    fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::AcqRel)
    }

    async fn recv(&self) -> Vec<f32> {
        loop {
            if let Some(chunk) = self.try_pop() {
                return chunk;
            }
            self.notify.notified().await;
        }
    }
}

pub(super) struct LiveInput {
    queue: Arc<PcmQueue>,
    active: Arc<AtomicBool>,
    _stop: oneshot::Sender<()>,
}

impl Drop for LiveInput {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

impl LiveInput {
    pub(super) fn push(&self, samples: Vec<f32>) {
        self.queue.push(samples);
    }
}

/// Sync strict barge-in mode on `AudioPipeline::realtime()` only while not
/// currently inside speech, and only on actual state transitions so repeated
/// calls never wipe `onset_voiced_samples` mid-onset.
fn sync_barge_in_strict(vad: &AudioPipeline, task_running: bool, strict_state: &mut bool) {
    if !vad.is_in_speech() && task_running != *strict_state {
        vad.set_barge_in_strict(task_running);
        *strict_state = task_running;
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
                // VideoToolbox HW JPEG encodes 1600px/q84 in ~5ms, preserving crisp tiny
                // icons & CJK text for Seed-Realtime grounding without WebSocket bloat.
                jpeg: frame.jpeg(1600, 84)?,
                luma: frame.luma_sig.clone(),
            })
        })
        .await?
    }
}

/// Asynchronously obtain an observation without blocking the audio clock:
/// use the latest published frame if available, encode a raw hub frame if
/// present, or wait up to `max_wait` (450ms) for 1 fresh frame.
async fn wait_for_observation(
    latest: &mut tokio::sync::watch::Receiver<Option<Observation>>,
    frames: &FrameHub,
    ax: bool,
    max_wait: Duration,
) -> Option<Observation> {
    enum FrameReady {
        Obs(Observation),
        Raw(Arc<RawFrame>),
    }
    if let Some(obs) = latest.borrow().clone() {
        return Some(obs);
    }
    if let Some(raw) = frames.latest() {
        if let Ok(obs) = Observation::encode(raw, ax).await {
            return Some(obs);
        }
    }
    let ready = tokio::time::timeout(max_wait, async {
        tokio::select! {
            obs = async {
                latest
                    .wait_for(|v| v.is_some())
                    .await
                    .ok()
                    .and_then(|v| v.clone())
            } => obs.map(FrameReady::Obs),
            raw = frames.newer_than(0) => raw.map(FrameReady::Raw),
        }
    })
    .await
    .ok()
    .flatten()?;
    match ready {
        FrameReady::Obs(obs) => Some(obs),
        FrameReady::Raw(raw) => Observation::encode(raw, ax).await.ok(),
    }
}

fn is_window_independent(calls: &[RealtimeCall]) -> bool {
    !calls.is_empty()
        && calls
            .iter()
            .all(|c| matches!(c.name.as_str(), "gui_open_url" | "gui_open_app"))
}

/// Choose a reliable scroll point inside the foreground window's scrollable
/// content area. Keep the user's hovered cursor when it is already inside the
/// active window's content area (so inner sidebars/lists scroll naturally),
/// and fall back to the window content center when the cursor is parked on
/// browser chrome, menu bar, Dock, another app, or Doudive's floating pill.
async fn resolve_scroll_point(
    pointer: (f64, f64),
    geom: DisplayGeometry,
    surface: Option<&focus::Surface>,
) -> (f64, f64) {
    let bounds = surface.and_then(|s| s.bounds(geom));
    let (min_x, max_x, min_y, max_y, center) = if let Some([l, t, r, b]) = bounds {
        let w = (r - l).max(1) as f64;
        let h = (b - t).max(1) as f64;
        let pad_x = (w * 0.04).min(24.0);
        let top_chrome = (h * 0.16).clamp(80.0, 145.0).min(h * 0.35);
        let min_x = (l as f64 + pad_x).min(r as f64);
        let max_x = (r as f64 - pad_x).max(min_x);
        let min_y = (t as f64 + top_chrome).min(b as f64 - 20.0);
        let max_y = (b as f64 - (h * 0.04).min(24.0)).max(min_y);
        let center = ((min_x + max_x) * 0.5, min_y + (max_y - min_y) * 0.48);
        (min_x, max_x, min_y, max_y, center)
    } else {
        (80.0, 920.0, 145.0, 920.0, (500.0, 540.0))
    };
    let in_content = (min_x..=max_x).contains(&pointer.0) && (min_y..=max_y).contains(&pointer.1);
    let own = std::process::id() as i32;
    let target_pid = surface.and_then(|s| (!s.is_own()).then_some(s.pid_value()));
    let mut candidates = Vec::with_capacity(5);
    if in_content {
        candidates.push(pointer);
    }
    let w = (max_x - min_x).max(1.0);
    let h = (max_y - min_y).max(1.0);
    candidates.extend([
        center,
        (min_x + w * 0.22, min_y + h * 0.65),
        (min_x + w * 0.78, min_y + h * 0.65),
        (min_x + w * 0.50, min_y + h * 0.80),
    ]);
    let logical: Vec<(f64, f64)> = candidates
        .iter()
        .map(|&(nx, ny)| geom.norm_to_logical(nx, ny))
        .collect();
    let chosen = tokio::task::spawn_blocking(move || {
        let _pass = bridge::PillPassThrough::acquire();
        for (idx, &(lx, ly)) in logical.iter().enumerate() {
            let ok = match doudive_macos_sys::hit_test(lx, ly) {
                Some(hit) if hit.pid == own => false,
                Some(hit) if target_pid.is_some_and(|p| hit.pid != p) => false,
                _ => true,
            };
            if ok {
                return Some(idx);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    chosen.map_or(center, |idx| candidates[idx])
}

async fn resolve_voice_surfaces(
    opening: Option<focus::Surface>,
    sent: Option<focus::Surface>,
    ax: bool,
) -> (Option<focus::Surface>, Option<focus::Surface>) {
    let opening = opening.and_then(focus::Surface::external);
    let sent = sent.and_then(focus::Surface::external);
    match (opening, sent) {
        (Some(o), Some(s)) => (Some(o), Some(s)),
        (Some(o), None) => (Some(o.clone()), Some(o)),
        (None, Some(s)) => (Some(s.clone()), Some(s)),
        (None, None) => {
            let captured = tokio::task::spawn_blocking(move || focus::Surface::capture(ax))
                .await
                .ok()
                .flatten()
                .and_then(focus::Surface::external);
            (captured.clone(), captured)
        }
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
            let same_front = previous
                .as_ref()
                .and_then(|p| p.surface.as_ref())
                .is_some_and(|s| {
                    bridge::frontmost_app_info().is_some_and(|(pid, _)| pid == s.pid_value())
                });
            if !same_front {
                output.send_replace(None);
            }
            previous = None;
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

/// Short non-resetting 120ms silence grace after a transport reconnect so
/// transient socket handshakes settle without swallowing ongoing speech.
#[derive(Default)]
pub(super) struct Boundary {
    remaining: usize,
}

impl Boundary {
    const GAP: usize = 16 * 120;

    pub fn arm(&mut self) {
        self.remaining = Self::GAP;
    }

    pub fn silence_partial(&mut self, samples: &mut [f32]) {
        if self.remaining == 0 {
            return;
        }
        let n = samples.len().min(self.remaining);
        samples[..n].fill(0.);
        self.remaining -= n;
    }
}

// Long requests with a trailing field or action can still be arriving
// at the service when local VAD falls silent. Keep media moving, let a
// server endpoint win, and commit only once if still needed.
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
        "gui_click" | "gui_double_click" | "gui_right_click" | "gui_long_press" => Action::Press,
        "gui_scroll" => Action::Scroll,
        "gui_drag" => Action::Drag,
        _ => return Origin::Voice(session, stamp),
    };
    Origin::Pointer(session, stamp, family)
}

/// Compact, privacy-safe post-action screen state appended to Seed-Realtime
/// tool results so consecutive spoken turns never suffer the ~2.4s video lag.
fn realtime_tool_summary(job: &Execution, refreshed_obs: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let front = bridge::frontmost_app_info();
    if let Some((_, ref app)) = front {
        let app = app.trim();
        if !app.is_empty() && app != "Doudive" {
            parts.push(format!("当前应用：{app}"));
        }
    }
    if refreshed_obs {
        if let Some(snap) = job.observation.lock().as_ref() {
            let same_app = front.as_ref().is_none_or(|(pid, _)| *pid == snap.app_pid);
            let has_secure = snap.elements.iter().any(|e| e.value == "[secure]");
            if same_app && !has_secure {
                if let Some(title) = snap
                    .web
                    .as_ref()
                    .map(|w| w.title.trim())
                    .filter(|t| !t.is_empty())
                {
                    let short: String = title.chars().take(32).collect();
                    parts.push(format!("页面：{short}"));
                }
                let mut cues: Vec<String> = Vec::new();
                for el in &snap.elements {
                    if cues.len() >= 3 {
                        break;
                    }
                    if el.is_text_editor() || el.value == "[secure]" {
                        continue;
                    }
                    let label = el.title.trim();
                    if label.is_empty()
                        || label.chars().count() > 24
                        || cues.iter().any(|c| c == label)
                    {
                        continue;
                    }
                    if matches!(el.role.as_str(), "AXStaticText" | "AXButton" | "AXTab") {
                        cues.push(label.to_owned());
                    }
                }
                if !cues.is_empty() {
                    parts.push(format!("可见：{}", cues.join(" / ")));
                }
            }
        }
    }
    if parts.is_empty() {
        "已执行，结束本轮。".to_owned()
    } else {
        format!("已执行，结束本轮。{}", parts.join("｜"))
    }
}

type BatchResult = (u64, Vec<(String, String)>, Option<FieldAnchor>);

// The turn arbiter performs no socket writes and awaits no desktop operations.
enum StreamInput {
    AudioTick,
    FirstFrame,
    ActionsDone(BatchResult),
    Remote(Event),
}

enum AlignOutcome {
    Keep,
    Moved(f64, f64),
    Reobserve,
}

impl DoudiveRuntime {
    pub(super) fn start_live(self: &Arc<Self>) {
        let probe = self.diagnostic();
        let queue = Arc::new(PcmQueue::new());
        let (stop, mut stopped) = oneshot::channel();
        let active = Arc::new(AtomicBool::new(true));
        *self.live.lock() = Some(LiveInput {
            queue: queue.clone(),
            active: active.clone(),
            _stop: stop,
        });
        let me = self.clone();
        let key = self.realtime_key.read().0.clone();
        let s = self.settings.read().clone();
        bridge::set_status(PillStatusCode::Listening, "正在连接实时语音…");
        bridge::voice_input(bridge::VoiceInput::Connecting);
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
                    _ = &mut stopped => return,
                    result = connect => result,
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
                            _ = &mut stopped => Ok(()),
                            result = me.stream(wire, &queue, &active, &probe) => result,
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
                me.voice_boundary.lock().arm();
                queue.clear();
                let had_overrun = queue.take_dropped() > 0;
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
                    me.record_tip_quietly(&format!("实时连接不稳定，已自动切换方舟语音 · {e}"));
                    me.idle_if_free();
                    return;
                }
                bridge::set_status(PillStatusCode::Listening, "实时语音重连中…");
                bridge::voice_input(bridge::VoiceInput::Reconnecting);
                tokio::select! {
                    _ = &mut stopped => return,
                    _ = tokio::time::sleep(Duration::from_millis(180 * failures)) => {}
                }
            }
        });
    }

    async fn stream(
        self: &Arc<Self>,
        mut socket: doudive_ark::realtime::Duplex,
        queue: &Arc<PcmQueue>,
        active: &Arc<AtomicBool>,
        probe: &voice_report::Probe,
    ) -> Result<()> {
        let first = tokio::time::timeout(Duration::from_secs(2), queue.recv())
            .await
            .context("麦克风没有数据")?;
        measure!(probe, "first_pcm", samples = first.len());
        bridge::append_log("已收到麦克风音频数据");
        bridge::voice_input(bridge::VoiceInput::Ready);
        let mut feedback = input_feedback::Feedback::default();
        let mut no_audio = false;
        let mut initial_peak = 0f32;
        let mut heard_voice = false;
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
        let mut empty_response_in_speech = false;
        let mut gate = TurnGate::default();
        let mut transcript = final_input::FinalInput::default();
        let mut parallel = streaming::Parallel::default();
        let mut input_pending = false;
        let mut clauses = joined::Clauses::default();
        let mut audible = false;
        let mut repairs = focus::prefix::Listener::default();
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
        let mut barge_in_strict = false;
        sync_barge_in_strict(&vad, self.is_task_running(), &mut barge_in_strict);
        let require_address = self.settings.read().require_wake_word;
        while active.load(Ordering::Acquire) {
            if !vad.is_in_speech() && waiting_since.is_none() && !response {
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
                        _ = latest.changed(), if !video_ready => StreamInput::FirstFrame,
                        Some(result) = output_rx.recv() => StreamInput::ActionsDone(result),
                        event = socket.recv() => {
                            let event = event?;
                            receipts.observe(&event, &seen);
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
                    // Once local VAD already confirmed silence, cap lagging final-ASR
                    // buffering to 320ms instead of burning a full 600ms dead wait.
                    transcript.release_if_stale(if vad.is_in_speech() {
                        Duration::from_millis(600)
                    } else {
                        Duration::from_millis(320)
                    });
                    while let Some(samples) = queue.try_pop() {
                        #[cfg(feature = "desktop-check")]
                        if samples.is_empty() && self.has_fixture() {
                            anyhow::bail!("测试中断连接");
                        }
                        arrived = Instant::now();
                        input_packet = samples.len().clamp(PACKET_SAMPLES, PACKET_SAMPLES * 8);
                        buffer.extend(samples);
                    }
                    ensure!(arrived.elapsed() < Duration::from_secs(3), "麦克风输入中断");
                    // Keep the capture burst intact and trim accumulated quiet
                    // frames between utterances; if the backlog ever grows large,
                    // drop oldest packets rather than killing the WebSocket.
                    trim_quiet_backlog(&mut buffer, input_packet, vad.backlog_silence_limit());
                    while buffer.len() > PACKET_SAMPLES * 80 {
                        buffer.drain(..PACKET_SAMPLES);
                    }
                    // 40ms packet coalescing: avoid injecting zero-fill pops when
                    // 10ms/20ms capture jitter leaves fewer than 320 samples ready.
                    if buffer.len() < PACKET_SAMPLES && arrived.elapsed() < PACKET_DURATION * 2 {
                        continue;
                    }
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
                    sync_barge_in_strict(&vad, self.is_task_running(), &mut barge_in_strict);
                    let fast_command = brief
                        || streaming::brief(parallel.partial())
                        || focus::session_control(&caption, require_address).is_some();
                    let event = vad.push_streaming(
                        &block,
                        fast_command,
                        !fast_command && (require_address || at_onset.occupied || at_onset.paused),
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
                    if event.is_some() {
                        feedback = input_feedback::Feedback::default();
                    } else if count.is_multiple_of(5)
                        && gate.armed
                        && !require_address
                        && !busy
                        && !response
                        && !at_onset.occupied
                        && !at_onset.paused
                        && vad.is_in_speech()
                    {
                        let chars =
                            recognized_chars(&caption).max(recognized_chars(parallel.partial()));
                        if let Some(phase) = feedback.observe(chars) {
                            bridge::voice_input(phase);
                        }
                    }
                    if no_audio && vad.current_rms() > 1. / 32768. {
                        no_audio = false;
                        bridge::voice_input(bridge::VoiceInput::Ready);
                    }
                    if !heard_voice && count <= 200 {
                        heard_voice = vad.is_in_speech();
                        initial_peak = initial_peak.max(vad.current_rms());
                        if !heard_voice && count == 200 {
                            if initial_peak <= 1. / 32768. {
                                no_audio = true;
                                bridge::voice_input(bridge::VoiceInput::NoAudio);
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
                    if count.is_multiple_of(2) {
                        bridge::set_waveform(&vad.waveform_bars());
                    }
                    match event {
                        Some(VadEvent::SpeechStarted) => {
                            channel.local_onset();
                            if !busy {
                                receipts.decline(&mut seen, &socket, probe)?;
                            }
                            receipts.new_utterance();
                            follow = None;
                            acted = false;
                            transcript.clear();
                            let previous_signal = std::mem::take(&mut audible);
                            #[cfg(feature = "desktop-check")]
                            eprintln!("at={} speech-onset", start.elapsed().as_millis());
                            prime = None;
                            ahead = decision::rank::Ahead::default();
                            repairs.reset();
                            let now = self.stamp();
                            // Scheme A concurrent listen+act: do NOT freeze active safe execution
                            // on raw speech onset; defer `interrupting_speech` until incremental
                            // transcript reveals explicit brake/negation/stop words.
                            speech = None;
                            let adjacent = (!require_address && now == at_onset && !busy)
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
                            busy = false;
                            response = false;
                            empty_response_in_speech = false;
                            if !at_onset.occupied && !at_onset.paused {
                                let carried = clauses.total_chars("");
                                bridge::set_voice_progress(carried, false);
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
                        }) if (gate.armed && !response) || empty_response_in_speech => {
                            transcript.mark_speech_ended();
                            let early_empty = std::mem::take(&mut empty_response_in_speech);
                            gate.final_wait = None;
                            parallel.end(duration_ms, probe);
                            if !require_address {
                                parallel.prepare(self, at_onset, &caption);
                            }
                            audible = peak_rms >= 0.016 && (420..=90000).contains(&duration_ms);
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
                                "endpoint tail_ms={:?} queue_ms={} fast={brief} open={unfinished} caption_chars={} early_empty={early_empty}",
                                last_voiced.map(|t| t.elapsed().as_millis()),
                                buffer.len() / 16,
                                caption.chars().count()
                            );
                            if early_empty
                                && !busy
                                && !acted
                                && !at_onset.occupied
                                && !at_onset.paused
                                && !self.editing_command.load(Ordering::Acquire)
                                && !caption.trim().is_empty()
                                && (!self.api_key.read().0.is_empty()
                                    || streaming::quick(&caption).is_some())
                            {
                                let merged = clauses.join(&caption);
                                let audio = clauses.take_audio(&mut recording);
                                let prefetch = prime.take();
                                gate.discard();
                                transcript.clear();
                                parallel.clear();
                                caption.clear();
                                let handoff = streaming::Handoff {
                                    words: merged,
                                    stamp: at_onset,
                                    audio,
                                    original: opening.get(),
                                    frame: latest.borrow().clone(),
                                    latest: latest.clone(),
                                    prime: prefetch,
                                    plan: None,
                                };
                                if handoff.start(self, active) {
                                    turn += 1;
                                    continue;
                                }
                            }
                            let grace = !committed
                                && !early_empty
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
                                let total = clauses.join(&caption);
                                bridge::append_log(&voice_segment(duration_ms, peak_rms, &total));
                                bridge::set_voice_progress(recognized_chars(&total), true);
                            }
                        }
                        Some(VadEvent::Discarded) => {
                            // If cloud already returned a valid transcript for soft speech,
                            // keep it alive instead of discarding it!
                            let has_cloud_words = !caption.trim().is_empty()
                                || clauses.needed()
                                || !parallel.partial().is_empty();
                            if has_cloud_words {
                                if !response && !busy && waiting_since.is_none() {
                                    waiting_since = Some(Instant::now());
                                }
                            } else {
                                parallel.clear();
                                speech.take();
                                clauses.clear();
                                gate.discard();
                                caption.clear();
                                brief = false;
                                unfinished = false;
                                browser_lead = false;
                                recording = None;
                                self.idle_if_free();
                            }
                        }
                        Some(VadEvent::SpeechEnded { .. }) if response => {
                            transcript.mark_speech_ended();
                        }
                        _ => {}
                    }
                    if vad.is_in_speech() && !busy && !response && gate.overdue() {
                        measure!(probe, "no_endpoint", chars = recognized_chars(&caption));
                        gate.complete = None;
                        prime = None;
                    }
                    // Fast local/parallel dispatch when speech has ended.
                    if let Some(since) = waiting_since.filter(|_| {
                        !vad.is_in_speech()
                            && !busy
                            && !acted
                            && !self.editing_command.load(Ordering::Acquire)
                            && at_onset == self.stamp()
                    }) {
                        let quiet = last_voiced.map_or(since.elapsed(), |t| t.elapsed());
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
                        if eligible && !clauses.needed() && (parallel.active() || primary_final) {
                            let multiple = gate.split || clauses.needed();
                            let decision = parallel.decide(streaming::Reading {
                                primary: &caption,
                                primary_final,
                                multiple,
                                quiet,
                                elapsed: since.elapsed(),
                            });
                            use streaming::Choice;
                            match decision {
                                Choice::Wait if since.elapsed() < Duration::from_millis(900) => {
                                    input_pending = true;
                                    continue;
                                }
                                Choice::Withdrawn | Choice::Ignored => {
                                    gate.discard();
                                    clauses.clear();
                                    transcript.clear();
                                    parallel.clear();
                                    response = false;
                                    waiting_since = None;
                                    recording = None;
                                    prime = None;
                                    self.idle_if_free();
                                    match decision {
                                        Choice::Ignored => {
                                            measure!(probe, "speech_reported");
                                            bridge::voice_stage(bridge::VoiceStage::Unhandled);
                                        }
                                        _ => {
                                            measure!(probe, "speech_withdrawn");
                                            self.tip("已取消这条语音指令");
                                        }
                                    }
                                    continue;
                                }
                                Choice::Run(words) => {
                                    let quick = streaming::quick(&words).is_some();
                                    measure!(
                                        probe,
                                        "voice_ready",
                                        parallel = parallel.active(),
                                        check = false,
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
                                    if response {
                                        let _ = socket.cancel();
                                    }
                                    gate.discard();
                                    transcript.clear();
                                    parallel.clear();
                                    ahead.revoke();
                                    response = false;
                                    empty_response_in_speech = false;
                                    field = None;
                                    waiting_since = None;
                                    let original = opening.get();
                                    let prefetch = prime.take();
                                    turn += 1;
                                    let handoff = streaming::Handoff {
                                        words,
                                        stamp: at_onset,
                                        audio,
                                        original,
                                        frame: latest.borrow().clone(),
                                        latest: latest.clone(),
                                        prime: prefetch,
                                        plan,
                                    };
                                    if !handoff.start(self, active) {
                                        self.idle_if_free();
                                    }
                                    continue;
                                }
                                _ => {}
                            }
                        }
                    }
                    if !vad.is_in_speech() && !response && !busy {
                        if !gate.armed && waiting_since.is_none() {
                            receipts.decline(&mut seen, &socket, probe)?;
                        }
                        if !clauses.needed() && gate.take_control(waiting_since.is_some()) {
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
                            speech.take();
                            self.idle_if_free();
                            continue;
                        }
                        // Adaptive clause-join window measured from VAD endpoint (`waiting_since`):
                        // 120ms fast-pass for complete utterances, 650ms only when trailing off mid-thought.
                        if clauses.needed() {
                            if let Some(since) = waiting_since {
                                let preview = clauses.join(&caption);
                                let remaining = if unfinished || browser_lead {
                                    Duration::from_millis(650).saturating_sub(since.elapsed())
                                } else {
                                    joined::adaptive_pause(&preview, since.elapsed())
                                };
                                if !remaining.is_zero() {
                                    continue;
                                }
                                if !committed {
                                    socket.commit()?;
                                    committed = true;
                                }
                                let merged = clauses.join(&caption);
                                let item = gate.complete.clone();
                                let audio = clauses.take_audio(&mut recording);
                                let supervised = gate.supervised;
                                gate.discard();
                                transcript.clear();
                                parallel.clear();
                                waiting_since = None;
                                prime = None;
                                ahead.revoke();
                                caption.clear();
                                if merged.trim().is_empty() {
                                    self.idle_if_free();
                                    continue;
                                }
                                if focus::private_call(&merged) {
                                    measure!(probe, "private_stop");
                                    if self.mute_source(Some(active)) {
                                        self.tip("麦克风已关 · 点麦克风恢复");
                                    }
                                    break;
                                }
                                if supervised {
                                    control::Input {
                                        text: &merged,
                                        stamp: at_onset,
                                        split: false,
                                        audio: &audio,
                                        opening: &opening,
                                        active,
                                    }
                                    .apply(
                                        self,
                                        &mut repairs,
                                        probe,
                                    );
                                    turn += 1;
                                    speech.take();
                                    self.idle_if_free();
                                    continue;
                                }
                                if streaming::withdrawn(&merged) {
                                    measure!(probe, "speech_withdrawn");
                                    self.idle_if_free();
                                    if self.stamp() == at_onset {
                                        self.record_tip_quietly("已取消这条语音指令");
                                    }
                                    continue;
                                }
                                measure!(
                                    probe,
                                    "split_result",
                                    ok = true,
                                    chars = recognized_chars(&merged)
                                );
                                if streaming::quick(&merged).is_some() {
                                    let handoff = streaming::Handoff {
                                        words: merged,
                                        stamp: at_onset,
                                        audio,
                                        original: opening.get(),
                                        frame: latest.borrow().clone(),
                                        latest: latest.clone(),
                                        prime: None,
                                        plan: None,
                                    };
                                    if handoff.start(self, active) {
                                        turn += 1;
                                    } else {
                                        self.idle_if_free();
                                    }
                                    continue;
                                }
                                let request = prompt::Reviewed {
                                    words: merged,
                                    stamp: at_onset,
                                    audio,
                                    original: opening.get(),
                                    sent: latest.borrow().as_ref().and_then(|f| f.surface.clone()),
                                };
                                let (peer, progress) = (brain::compound(&request.words)
                                    && !brain::sensitive(&request.words))
                                .then(|| receipts.review(item.as_deref(), turn + 1, &output_tx))
                                .flatten()
                                .unzip();
                                if request.deliver(self, active, progress) {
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
                                continue;
                            }
                        }
                        // Independent public question fast path.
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
                                ahead.revoke();
                                turn += 1;
                                if let Some(goal) = self.admit(&caption, at_onset, Some(active)) {
                                    measure!(
                                        probe,
                                        "public_question",
                                        chars = recognized_chars(goal)
                                    );
                                    bridge::voice_stage(bridge::VoiceStage::Planning);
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
                        // Immediate local "continue" handling.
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
                            self.idle_if_free();
                            let _ = self.admit(&caption, at_onset, Some(active));
                            continue;
                        }
                    }
                    if !committed
                        && gate.armed
                        && !vad.is_in_speech()
                        && waiting_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(950))
                    {
                        #[cfg(feature = "desktop-check")]
                        eprintln!("ENDPOINT client backstop");
                        socket.commit()?;
                        committed = true;
                    }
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
                            if len >= 400 && focus::plain_request(&caption) {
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
                    // Timeout fallback: if we ALREADY have a valid non-empty caption,
                    // immediately execute it via start_caption() instead of waiting long.
                    let wait_limit = if gate.final_matched() && !response {
                        Duration::from_millis(750)
                    } else {
                        Duration::from_millis(2400)
                    };
                    if waiting_since.is_some_and(|t| t.elapsed() >= wait_limit) {
                        let merged = clauses.join(&caption);
                        let had_words = !merged.trim().is_empty();
                        measure!(
                            probe,
                            "timeout",
                            chars = recognized_chars(&merged),
                            busy = busy,
                            response = response,
                            has_final = gate.complete.is_some()
                        );
                        waiting_since = None;
                        let supervised = gate.supervised;
                        let audio = clauses.take_audio(&mut recording);
                        let prefetch = prime.take();
                        gate.discard();
                        transcript.clear();
                        parallel.clear();
                        response = false;
                        caption.clear();
                        if !busy && !acted && had_words {
                            if supervised {
                                control::Input {
                                    text: &merged,
                                    stamp: at_onset,
                                    split: false,
                                    audio: &audio,
                                    opening: &opening,
                                    active,
                                }
                                .apply(self, &mut repairs, probe);
                                turn += 1;
                                speech.take();
                                self.idle_if_free();
                                continue;
                            }
                            if !self.api_key.read().0.is_empty()
                                || streaming::quick(&merged).is_some()
                            {
                                let handoff = streaming::Handoff {
                                    words: merged,
                                    stamp: at_onset,
                                    audio,
                                    original: opening.get(),
                                    frame: latest.borrow().clone(),
                                    latest: latest.clone(),
                                    prime: prefetch,
                                    plan: None,
                                };
                                if handoff.start(self, active) {
                                    turn += 1;
                                    continue;
                                }
                            }
                        }
                        if !at_onset.occupied && !at_onset.paused && !require_address && !had_words
                        {
                            bridge::append_log("已收音，未收到语音识别文字");
                            if audible {
                                bridge::voice_stage(bridge::VoiceStage::Missed);
                            }
                        }
                        self.idle_if_free();
                    }
                }
                StreamInput::FirstFrame => {
                    video_ready = true;
                    if !vad.is_in_speech() && waiting_since.is_none() {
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
                        if field.is_none() {
                            response = false;
                        }
                    }
                }
                StreamInput::Remote(event) => {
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
                            let (item, finalized) = gate.part();
                            let previous = item.map(str::to_owned);
                            if !response && gate.observe(&id) {
                                ahead.revoke();
                                if let Some(previous) = previous {
                                    repairs.boundary(&caption);
                                    if !caption.trim().is_empty() || clauses.needed() {
                                        clauses.boundary(&caption, Some(&previous), finalized);
                                    }
                                    if gate.supervised || !require_address {
                                        gate.split = true;
                                    }
                                    #[cfg(feature = "desktop-check")]
                                    eprintln!(
                                        "GATE remote boundary chars={}",
                                        caption.chars().count()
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
                            if !text.is_empty() && focus::private_call(&text) {
                                measure!(probe, "private_stop");
                                if self.mute_source(Some(active)) {
                                    self.tip("麦克风已关 · 点麦克风恢复");
                                }
                                break;
                            }
                            // Cloud-arm soft speech when local VAD missed onset!
                            if !gate.armed
                                && !response
                                && !busy
                                && !self.editing_command.load(Ordering::Acquire)
                                && recognized_chars(&text) > 0
                                && !item_id.is_empty()
                                && !gate.is_retired(&item_id)
                            {
                                let now = self.stamp();
                                at_onset = now;
                                opening = if !at_onset.occupied && !at_onset.paused {
                                    focus::OnsetWindow::begin(track_window)
                                } else {
                                    focus::OnsetWindow::default()
                                };
                                gate.arm_cloud(&item_id, now);
                            }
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
                                if !busy && !at_onset.occupied && !at_onset.paused {
                                    let count = clauses.total_chars(&caption);
                                    if count > 0 {
                                        bridge::set_voice_progress(count, !vad.is_in_speech());
                                    }
                                }
                                continue;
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
                                gate.caption =
                                    (!item_id.is_empty()).then(|| (item_id.clone(), finalized));
                                caption = text.chars().take(4096).collect();
                                if at_onset.occupied
                                    && speech.is_none()
                                    && super::native_speech::is_brake_or_pivot_utterance(&caption)
                                {
                                    speech = self.interrupting_speech(at_onset);
                                    bridge::append_log(&format!(
                                        "[VOICE] 实时通道检测到刹车/转向词「{}」，立即冻结当前写入",
                                        caption.trim()
                                    ));
                                }
                                brief =
                                    brief_pointer_caption(&caption) || streaming::brief(&caption);
                                unfinished = unfinished_clause(&caption);
                                browser_lead = research::browser_lead(&caption);
                                // Instant visual acknowledgment (<200ms) on the floating pill
                                // for every live partial or final caption update.
                                if !busy && !at_onset.occupied && !at_onset.paused {
                                    let count = clauses.total_chars(&caption);
                                    if count > 0 {
                                        bridge::set_voice_progress(
                                            count,
                                            finalized || !vad.is_in_speech(),
                                        );
                                    }
                                    if finalized {
                                        bridge::append_log(&format!("最终识别 {count} 字"));
                                    }
                                }
                                if finalized
                                    && !vad.is_in_speech()
                                    && !response
                                    && !busy
                                    && waiting_since.is_none()
                                {
                                    waiting_since = Some(Instant::now());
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
                            }
                        }
                        Event::TranscriptionFailed(id) => {
                            let matched = gate.fail_input(&id, transcript.waiting_for(&id));
                            measure!(probe, "asr_failed", matched = matched);
                            if matched {
                                bridge::append_log("实时转写异常，等待本句恢复");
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
                            // When a single utterance was split across items, let `clauses`
                            // concatenate all parts cleanly rather than acting on a tail fragment.
                            if clauses.needed() && gate.armed {
                                response = false;
                                continue;
                            }
                            // Cloud-arm if server returned a valid transcript/response for soft
                            // speech where local VAD missed onset.
                            if !gate.armed
                                && !busy
                                && !id.is_empty()
                                && !gate.is_retired(&id)
                                && !caption.trim().is_empty()
                                && !self.editing_command.load(Ordering::Acquire)
                            {
                                let now = self.stamp();
                                at_onset = now;
                                opening = if !at_onset.occupied && !at_onset.paused {
                                    focus::OnsetWindow::begin(track_window)
                                } else {
                                    focus::OnsetWindow::default()
                                };
                                gate.arm_cloud(&id, now);
                            }
                            // Keep independent public lookups / local "continue" on their fast paths
                            // once local speech has ended and final ASR is pending.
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
                                response = false;
                                continue;
                            }
                            let wait_for_final = gate.complete.as_ref() != Some(&id)
                                && !at_onset.occupied
                                && !at_onset.paused
                                && !gate.split
                                && !(!vad.is_in_speech() && streaming::brief(&caption));
                            // Accept valid server responses smoothly even if local VAD hangover
                            // has not ended yet (`vad.is_in_speech()` or `last_voiced < 120ms`).
                            if !gate.claim(&id) {
                                measure!(
                                    probe,
                                    "response_blocked",
                                    armed = gate.armed,
                                    retired = gate.retired.contains(&id)
                                );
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
                            if wait_for_final {
                                transcript.begin_settled(&id, &caption, !vad.is_in_speech());
                                response = true;
                                acted = false;
                                field = None;
                                committed = true;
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
                                #[cfg(feature = "desktop-check")]
                                eprintln!("at={} cancelled", start.elapsed().as_millis());
                            }
                            let should_fallback = response
                                && !acted
                                && !busy
                                && !gate.armed
                                && !vad.is_in_speech()
                                && !at_onset.occupied
                                && !at_onset.paused
                                && !self.editing_command.load(Ordering::Acquire);
                            if response && !acted && !busy && !gate.armed && vad.is_in_speech() {
                                empty_response_in_speech = true;
                            }
                            response = false;
                            if should_fallback {
                                let merged = clauses.join(&caption);
                                if !merged.trim().is_empty()
                                    && (!self.api_key.read().0.is_empty()
                                        || streaming::quick(&merged).is_some())
                                {
                                    let audio = clauses.take_audio(&mut recording);
                                    let prefetch = prime.take();
                                    waiting_since = None;
                                    transcript.clear();
                                    parallel.clear();
                                    caption.clear();
                                    let handoff = streaming::Handoff {
                                        words: merged,
                                        stamp: at_onset,
                                        audio,
                                        original: opening.get(),
                                        frame: latest.borrow().clone(),
                                        latest: latest.clone(),
                                        prime: prefetch,
                                        plan: None,
                                    };
                                    if handoff.start(self, active) {
                                        turn += 1;
                                        continue;
                                    }
                                }
                            }
                            if !busy && !vad.is_in_speech() {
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
                            if !acted && !caption.trim().is_empty() {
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
                            let continuation = if acted {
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
                            acted = true;
                            empty_response_in_speech = false;
                            waiting_since = None;
                            busy = true;
                            let context = caption.clone();
                            let tx = output_tx.clone();
                            let audio = recording.take();
                            let prefetch = prime.take();
                            let at = Instant::now();
                            let delay = last_voiced.map(|t: Instant| t.elapsed().as_millis());
                            info!(turn, after_voice_ms=?delay, calls=calls.len(), "Realtime tool ready");
                            #[cfg(feature = "desktop-check")]
                            {
                                doudive_macos_sys::control_stamp("admitted");
                                eprintln!("turn={turn} tool_ready_ms={delay:?}");
                            }
                            let original = opening.get();
                            let initial_frame = held_frame.or_else(|| latest.borrow().clone());
                            let mut frame_rx = latest.clone();
                            let frames = self.frames.clone();
                            if initial_frame.is_none() {
                                self.ensure_capture();
                            }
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
                            bridge::voice_stage(bridge::VoiceStage::Accepted);
                            let started = self.start_work(
                                origin,
                                Some(context.clone()),
                                move |mut job| async move {
                                    if let Some(connect) = connect {
                                        let _ = connect.send((job.feed.clone(), job.token.clone()));
                                    }
                                    *job.field.lock() = continuation;
                                    let is_compound = brain::compound(&context);
                                    let result = async {
                                        let frame = match initial_frame {
                                            Some(obs) => Some(obs),
                                            None => {
                                                wait_for_observation(
                                                    &mut frame_rx,
                                                    &frames,
                                                    track_window,
                                                    Duration::from_millis(450),
                                                )
                                                .await
                                            }
                                        };
                                        if revised {
                                            if let (Some(quick), Some(frame)) = (
                                                streaming::quick_for_desktop(&context),
                                                frame.as_ref(),
                                            ) {
                                                let (open_s, sent_s) = resolve_voice_surfaces(
                                                    original,
                                                    frame.surface.clone(),
                                                    track_window,
                                                )
                                                .await;
                                                if !is_window_independent(std::slice::from_ref(
                                                    &quick,
                                                )) && open_s.is_some()
                                                    && sent_s.is_some()
                                                {
                                                    job.accept_voice_window(
                                                        open_s,
                                                        sent_s.as_ref(),
                                                    )
                                                    .await?;
                                                }
                                                return job
                                                    .run_batch(
                                                        &[quick],
                                                        frame,
                                                        &context,
                                                        audio,
                                                        prefetch,
                                                    )
                                                    .await;
                                            }
                                            let (open_s, sent_s) = resolve_voice_surfaces(
                                                original,
                                                frame.as_ref().and_then(|f| f.surface.clone()),
                                                track_window,
                                            )
                                            .await;
                                            return job
                                                .fresh_voice(context, audio, open_s, sent_s.as_ref())
                                                .await;
                                        }
                                        let Some(frame) = frame else {
                                            if !context.trim().is_empty()
                                                && !job.api_key.read().0.is_empty()
                                            {
                                                return job
                                                    .start_caption(context, audio, prefetch)
                                                    .await;
                                            }
                                            anyhow::bail!("暂时未能获取屏幕画面");
                                        };
                                        let (open_s, sent_s) = resolve_voice_surfaces(
                                            original,
                                            frame.surface.clone(),
                                            track_window,
                                        )
                                        .await;
                                        if !is_window_independent(&calls)
                                            && open_s.is_some()
                                            && sent_s.is_some()
                                        {
                                            job.accept_voice_window(open_s, sent_s.as_ref())
                                                .await?;
                                        }
                                        job.run_batch(&calls, &frame, &context, audio, prefetch)
                                            .await
                                    }
                                    .await;
                                    let anchor = if !revised
                                        && result.is_ok()
                                        && calls.len() == 1
                                        && calls[0].name == "gui_click"
                                        && !job.controller.lock().limited()
                                    {
                                        job.field.lock().take()
                                    } else {
                                        None
                                    };
                                    let status = if result.is_err() {
                                        "本轮未能完成，已交回主流程处理。".to_owned()
                                    } else if anchor.is_some() {
                                        "输入框已获得焦点。如果用户要求填写内容，只调用 gui_type 输入原文，否则结束。".to_owned()
                                    } else {
                                        let refreshed_obs = revised
                                            || calls.iter().any(|c| c.name == "gui_task")
                                            || is_compound;
                                        realtime_tool_summary(&job, refreshed_obs)
                                    };
                                    let outputs = calls
                                        .iter()
                                        .map(|c| (c.call_id.clone(), status.clone()))
                                        .collect();
                                    let elapsed = at.elapsed().as_millis();
                                    #[cfg(feature = "desktop-check")]
                                    eprintln!("turn={turn} execution_ms={elapsed}");
                                    info!(
                                        turn,
                                        execution_ms = elapsed,
                                        success = result.is_ok(),
                                        "Realtime actions finished"
                                    );
                                    let lag = delay
                                        .map(|d| format!("语音末尾至指令 {d}ms · "))
                                        .unwrap_or_default();
                                    bridge::set_telemetry(&format!(
                                        "Seed-Realtime · {lag}操作 {elapsed}ms"
                                    ));
                                    let _ = tx.send((turn, outputs, anchor)).await;
                                    result
                                },
                                false,
                            );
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
                            // Never cancel an active response on empty `output_text.done`;
                            // Seed-Realtime may emit an empty text frame before `Event::Calls`.
                            if text.trim().is_empty() {
                                continue;
                            }
                            let (revised, held_frame) = transcript.take();
                            waiting_since = None;
                            if !acted && !caption.trim().is_empty() {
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
                            let mut finished_reply = false;
                            if !acted
                                && !caption.trim().is_empty()
                                && (revised
                                    || brain::compound(&caption)
                                    || brain::Plan::catalog(&caption).is_some()
                                    || dialogue::should_understand(
                                        &caption,
                                        self.dialogue.lock().engaged(),
                                    )
                                    || !grounding::wants_reply(&caption)
                                    || grounding::needs_observation(&caption))
                                && !self.api_key.read().0.is_empty()
                            {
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
                                bridge::voice_stage(bridge::VoiceStage::Planning);
                                busy = self.start_work(
                                    Origin::Voice(active, at_onset),
                                    Some(context.clone()),
                                    move |mut job| async move {
                                        let result = async {
                                            let (open_s, sent_s) = resolve_voice_surfaces(
                                                original,
                                                sent,
                                                track_window,
                                            )
                                            .await;
                                            if revised {
                                                return job
                                                    .fresh_voice(
                                                        context,
                                                        audio,
                                                        open_s,
                                                        sent_s.as_ref(),
                                                    )
                                                    .await;
                                            }
                                            if open_s.is_some() && sent_s.is_some() {
                                                job.accept_voice_window(open_s, sent_s.as_ref())
                                                    .await?;
                                            }
                                            job.start_caption(context, audio, prefetch).await
                                        }
                                        .await;
                                        let _ = tx.send((turn, Vec::new(), None)).await;
                                        result
                                    },
                                    false,
                                );
                            } else if !acted
                                && (grounding::wants_reply(&caption) || caption.trim().is_empty())
                            {
                                acted = true;
                                finished_reply = true;
                                if !caption.trim().is_empty() {
                                    self.dialogue.lock().record_answer(&caption, &text);
                                }
                                self.reply(&text);
                                self.idle_if_free();
                            }
                            // Only cancel/close the response if we actually completed a verbal reply
                            // or escalated to the planner; otherwise preserve `response = true` so
                            // any trailing `Event::Calls` in the same response is NOT murdered!
                            if !busy && finished_reply {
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
    supervised: bool,
    pending: Option<String>,
    complete: Option<String>,
    failed: bool,
    caption: Option<(String, bool)>,
    final_wait: Option<Instant>,
    split: bool,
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

    fn retire(&mut self, id: String) {
        if !id.is_empty() {
            self.retired.push_front(id);
            self.retired.truncate(32);
        }
    }

    fn is_retired(&self, id: &str) -> bool {
        !id.is_empty() && self.retired.iter().any(|old| old == id)
    }

    fn discard(&mut self) {
        self.failed = false;
        if let Some((id, _)) = self.caption.take() {
            if self.armed && self.pending.is_none() && !self.retired.contains(&id) {
                self.retire(id);
            }
        }
        self.split = false;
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

    /// Arm the gate directly from a cloud transcript/response when local VAD
    /// missed soft speech onset, while still guarding against replaying retired IDs.
    fn arm_cloud(&mut self, id: &str, stamp: focus::Stamp) -> bool {
        if id.is_empty() || self.is_retired(id) {
            return false;
        }
        self.new_speech(stamp);
        self.pending = Some(id.to_owned());
        true
    }

    fn observe(&mut self, id: &str) -> bool {
        if !self.armed
            || id.is_empty()
            || self.pending.as_deref() == Some(id)
            || self.is_retired(id)
        {
            return false;
        }
        self.failed = false;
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
            && !self.is_retired(id)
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
        if self.final_matched()
            || !(buffered
                || (self.armed
                    && self.pending.as_deref().unwrap_or("") == id
                    && !self.is_retired(id)))
        {
            return false;
        }
        self.failed = true;
        true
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
            "最终识别已更新，需要方舟重新规划"
        );
        bridge::append_log("已收到补全的语音，按完整指令重新规划");
        let plan = brain::Plan::independent_request(&goal, &self.settings.read());
        if let Some(plan) = plan {
            return self.run_independent(plan).await;
        }
        if original.is_some() && sent.is_some() {
            self.accept_voice_window(original, sent).await?;
        }
        self.start_caption(goal, audio, None).await
    }

    async fn align_control(
        &self,
        action: &mut AgentAction,
        geom: DisplayGeometry,
    ) -> Result<AlignOutcome> {
        if self
            .observation
            .lock()
            .as_ref()
            .is_some_and(|s| grounding::search_anchor(action, s).is_some())
        {
            return Ok(AlignOutcome::Keep);
        }
        let field = matches!(action, AgentAction::Fill { .. });
        let (x, y, name) = match action {
            AgentAction::Click { x, y, target }
            | AgentAction::DoubleClick { x, y, target }
            | AgentAction::RightClick { x, y, target }
            | AgentAction::LongPress { x, y, target, .. }
            | AgentAction::ModifierClick { x, y, target, .. }
            | AgentAction::Hover { x, y, target }
            | AgentAction::Select { x, y, target, .. }
            | AgentAction::Fill { x, y, target, .. } => (x, y, target.to_owned()),
            _ => return Ok(AlignOutcome::Keep),
        };
        let (nx, ny) = (*x, *y);
        let (lx, ly) = geom.norm_to_logical(nx, ny);
        #[cfg(feature = "desktop-check")]
        let fixture = *self.fixture_pid.lock();
        let ax = self.ax.isolated_read();
        let outcome = tokio::task::spawn_blocking(move || -> Result<AlignOutcome> {
            let _pass = bridge::PillPassThrough::acquire();
            let Some(hit) = doudive_macos_sys::hit_test(lx, ly) else {
                return Ok(AlignOutcome::Keep);
            };
            if hit.matches_name(&name) {
                return Ok(AlignOutcome::Keep);
            }
            let Some((pid, app)) = bridge::frontmost_app_info() else {
                return Ok(AlignOutcome::Keep);
            };
            if hit.pid != pid || pid == std::process::id() as i32 {
                return Ok(AlignOutcome::Keep);
            }
            #[cfg(feature = "desktop-check")]
            ensure!(
                fixture.is_none_or(|expected| pid == expected),
                "测试窗口失去焦点"
            );
            let snapshot = ax.capture_frontmost_with_hint(Some(pid), Some(&app), geom, 80);
            let matched = if field {
                snapshot
                    .unique_control(&name, true)
                    .or_else(|| snapshot.find_click_target(&name, nx, ny))
            } else {
                snapshot
                    .find_click_target(&name, nx, ny)
                    .or_else(|| snapshot.unique_control(&name, false))
            };
            let Some(target) = matched else {
                let explicit_button =
                    name.ends_with("按钮") || name.to_lowercase().ends_with(" button");
                let empty_bg = hit.label.is_empty()
                    && matches!(
                        hit.role.as_str(),
                        "AXGroup" | "AXWebArea" | "AXScrollArea" | "AXWindow" | "AXSheet"
                    );
                if empty_bg || (explicit_button && hit.role == "AXButton" && !hit.label.is_empty())
                {
                    return Ok(AlignOutcome::Reobserve);
                }
                return Ok(AlignOutcome::Keep);
            };
            let center = (target.cx as f64, target.cy as f64);
            let (new_x, new_y) = geom.norm_to_logical(center.0, center.1);
            let actual = doudive_macos_sys::hit_test(new_x, new_y);
            if actual.is_some_and(|h| h.pid == pid && h.pid != std::process::id() as i32) {
                Ok(AlignOutcome::Moved(center.0, center.1))
            } else {
                Ok(AlignOutcome::Reobserve)
            }
        })
        .await??;
        if let AlignOutcome::Moved(new_x, new_y) = outcome {
            #[cfg(feature = "desktop-check")]
            eprintln!("AX realigned ({x:.0},{y:.0}) to ({new_x:.0},{new_y:.0})");
            *x = new_x;
            *y = new_y;
        }
        Ok(outcome)
    }

    /// Skyfall-inspired Tier-1 0ms local AX click: if an unambiguous single-click
    /// voice utterance uniquely matches one visible enabled interactive control in
    /// the frontmost window, click its exact AX center directly without a cloud VLM hop.
    async fn try_instant_ax_click(
        &mut self,
        label: &str,
        frame: &Observation,
        context: &str,
    ) -> Result<bool> {
        self.check()?;
        let settings = self.settings.read().clone();
        if !settings.enable_ax_tree
            || settings.operating_mode != OperatingMode::Live
            || self.has_fixture()
        {
            return Ok(false);
        }
        let started = Instant::now();
        let geom = frame.geom;
        let ax = self.ax.clone();
        let label_owned = label.to_owned();
        let front = bridge::frontmost_app_info();
        let hit = tokio::task::spawn_blocking(move || {
            let (pid, app) = front?;
            if pid == std::process::id() as i32 {
                return None;
            }
            let snapshot = ax.capture_frontmost_with_hint(Some(pid), Some(&app), geom, 120);
            let el = snapshot.instant_voice_target(&label_owned)?.clone();
            Some((snapshot, el))
        })
        .await?;
        let Some((snapshot, el)) = hit else {
            return Ok(false);
        };
        self.check()?;
        let title = if el.title.is_empty() {
            label.to_owned()
        } else {
            el.title.clone()
        };
        let action = AgentAction::Click {
            x: el.cx as f64,
            y: el.cy as f64,
            target: title.clone(),
        };
        self.adopt_observation(Some(snapshot));
        let inv = ToolInvocation {
            call_id: format!("local-ax-{}", started.elapsed().as_micros()),
            name: "gui_click".into(),
            arguments_raw: String::new(),
            action,
        };
        match self
            .execute_invocation(&inv, geom, &frame.jpeg, None, context, &settings)
            .await
        {
            Ok(_) => {
                let elapsed = started.elapsed().as_millis();
                bridge::append_log(&format!(
                    "[ACT] 本地 AX 精确直击「{title}」@({},{}) · {elapsed}ms",
                    el.cx, el.cy
                ));
                bridge::set_telemetry(&format!("本地 AX 直击 · {elapsed}ms"));
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    async fn start_caption(
        &mut self,
        text: String,
        audio: Option<(Vec<i16>, u64)>,
        prefetch: Option<desktop::Prime>,
    ) -> Result<()> {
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
        let Some(text) = self.understand_if_needed(text, true).await? else {
            return Ok(());
        };
        if let Some(label) = streaming::simple_click_label(&text) {
            if let Some(raw) = self.frames.latest() {
                let ax_enabled = self.settings.read().enable_ax_tree;
                if let Ok(obs) = Observation::encode(raw, ax_enabled).await {
                    if self.try_instant_ax_click(&label, &obs, &text).await? {
                        return Ok(());
                    }
                }
            }
        }
        self.run_caption_task(UserInputTurn::Text(text), audio, opening, true, navigation)
            .await
    }

    pub(super) async fn run_quick_call(
        &mut self,
        call: RealtimeCall,
        context: String,
    ) -> Result<()> {
        self.check()?;
        let ax = self.settings.read().enable_ax_tree;
        let raw = match self.frames.latest() {
            Some(frame) => frame,
            None => self.grab_frame().await?.0,
        };
        let frame = Observation::encode(raw, ax).await?;
        let (open_s, sent_s) = resolve_voice_surfaces(None, frame.surface.clone(), ax).await;
        if !is_window_independent(std::slice::from_ref(&call))
            && open_s.is_some()
            && sent_s.is_some()
        {
            self.accept_voice_window(open_s, sent_s.as_ref()).await?;
        }
        self.run_batch(&[call], &frame, &context, None, None).await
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
        let raw_pointer = geom.logical_to_norm(x, y);
        let pointer = if calls.iter().any(|c| c.name == "gui_scroll") {
            let live_surface = self
                .active_task
                .lock()
                .surface
                .clone()
                .or_else(|| frame.surface.clone());
            resolve_scroll_point(raw_pointer, geom, live_surface.as_ref()).await
        } else {
            raw_pointer
        };
        let settings = self.settings.read().clone();
        let can_replan = !context.trim().is_empty() && !self.api_key.read().0.is_empty();
        if (brain::compound(context)
            || brain::Plan::catalog(context).is_some()
            || sequence::Sequence::read(context, &settings).is_some()
            || grounding::needs_observation(context)
            || (streaming::quick_for_desktop(context).is_none()
                && dialogue::should_understand(context, self.dialogue.lock().engaged()))
            || (document::requested(context)
                && bridge::frontmost_bundle_id().as_deref() == Some("com.microsoft.Word")))
            && !self.api_key.read().0.is_empty()
        {
            bridge::append_log("按完整语音目标规划，持续观察执行进度");
            return self
                .start_caption(context.to_owned(), audio, prefetch)
                .await;
        }
        let plans = calls
            .iter()
            .map(|c| c.decode(pointer))
            .collect::<Result<Vec<_>>>();
        let plans = match plans {
            Ok(plans) => plans,
            Err(err) => {
                #[cfg(feature = "desktop-check")]
                eprintln!("realtime invalid schema count={}", calls.len());
                if can_replan {
                    bridge::append_log("实时指令参数不完整，转由主视觉流程继续");
                    return self
                        .start_caption(context.to_owned(), audio, prefetch)
                        .await;
                }
                if let Some((pcm16, duration_ms)) =
                    audio.filter(|_| !self.api_key.read().0.is_empty())
                {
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
        if plans.len() > 1
            && plans
                .iter()
                .any(|plan| matches!(plan, Instruction::Task(_)))
        {
            if can_replan {
                return self
                    .start_caption(context.to_owned(), audio, prefetch)
                    .await;
            }
            anyhow::bail!("收到冲突的多步指令");
        }
        if let [Instruction::Task(instruction)] = plans.as_slice() {
            let goal = if context.trim().is_empty() {
                instruction.clone()
            } else {
                context.to_owned()
            };
            return self.start_caption(goal, audio, prefetch).await;
        }
        let untouched = self.field.lock().is_none();
        if untouched
            && grounding::entry_requested(context)
            && plans.iter().all(|p| {
                matches!(
                    p,
                    Instruction::Actions(actions)
                        if !actions.is_empty()
                            && actions
                                .iter()
                                .all(|a| matches!(a, AgentAction::Click { .. } | AgentAction::DoubleClick { .. }))
                )
            })
            && !self.api_key.read().0.is_empty()
        {
            return self
                .start_caption(context.to_owned(), audio, prefetch)
                .await;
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
        if settings.enable_ax_tree
            && (audit
                || grounding::page_request(context)
                || plans.iter().any(|p| {
                    matches!(
                        p,
                        Instruction::Actions(a)
                            if a.iter()
                                .filter_map(grounding::target_label)
                                .any(grounding::page_request)
                    )
                }))
        {
            let cached = match prefetch {
                Some(warm) if untouched => warm.direct(self, geom, frame.surface.as_ref()).await?,
                _ => None,
            };
            let ax = self.ax.clone();
            let front = bridge::frontmost_app_info();
            #[cfg(feature = "desktop-check")]
            if let Some(pid) = *self.fixture_pid.lock() {
                ensure!(
                    front.as_ref().is_some_and(|f| f.0 == pid),
                    "测试窗口失去焦点"
                );
            }
            let snapshot = if let Some(tree) =
                cached.filter(|tree| front.as_ref().is_some_and(|p| p.0 == tree.app_pid))
            {
                tree
            } else {
                tokio::task::spawn_blocking(move || {
                    let pid = front.as_ref().map(|v| v.0);
                    let app = front.as_ref().map(|v| v.1.as_str());
                    let snap = ax.capture_frontmost_with_hint(pid, app, geom, 80);
                    if grounding::address_only(&snap) || (audit && snap.elements.is_empty()) {
                        std::thread::sleep(Duration::from_millis(36));
                        ax.retry_frontmost_with_hint(pid, app, geom, 96)
                    } else {
                        snap
                    }
                })
                .await?
            };
            if audit && settings.operating_mode == OperatingMode::Live {
                let batch = forms::dictation::Batch::new(&snapshot, context, &fills);
                #[cfg(feature = "desktop-check")]
                eprintln!(
                    "voice audit fields={} calls={} fills={} batch={} review={}",
                    snapshot
                        .elements
                        .iter()
                        .filter(|f| matches!(f.role.as_str(), "AXTextArea" | "AXTextField"))
                        .count(),
                    plans.len(),
                    fills.len(),
                    batch.is_some(),
                    batch.as_ref().is_some_and(|b| b.review)
                );
                if let Some(batch) =
                    batch.filter(|p| fills.len() == plans.len() && (p.review || fills.len() > 1))
                {
                    let pid = snapshot.app_pid;
                    self.adopt_observation(Some(snapshot));
                    let mut wav = None;
                    let reviewed = if batch.review {
                        self.check()?;
                        if let Some((pcm, _)) =
                            audio.as_ref().filter(|_| !self.api_key.read().0.is_empty())
                        {
                            bridge::append_log("复核原声和画面中的字段");
                            let bytes = encode_wav_16k_mono(pcm);
                            let client = self.ark.read().clone();
                            let result = client
                                .review_dictation(
                                    settings.model_for_audio_turn(),
                                    &batch.input(context),
                                    &bytes,
                                    &frame.jpeg,
                                )
                                .await;
                            match result {
                                Ok(r) => {
                                    wav = Some(bytes);
                                    Some(r)
                                }
                                Err(_) if can_replan => {
                                    return self
                                        .start_caption(context.to_owned(), audio, None)
                                        .await;
                                }
                                Err(e) => return Err(e),
                            }
                        } else if can_replan {
                            return self.start_caption(context.to_owned(), audio, None).await;
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    self.check()?;
                    let inv = match batch.resolve(reviewed) {
                        Ok(inv) => inv,
                        Err(_) if can_replan => {
                            return self.start_caption(context.to_owned(), audio, None).await;
                        }
                        Err(e) => return Err(e),
                    };
                    let screen_shifted = self.frames.latest().is_none_or(|now| {
                        now.geometry.display_id != geom.display_id
                            || doudive_vision::luma_diff_ratio(&frame.luma, &now.luma_sig) >= 0.24
                            || !bridge::frontmost_app_info().is_some_and(|f| f.0 == pid)
                    });
                    if screen_shifted && can_replan {
                        bridge::append_log("画面有变化，正在用最新画面继续填写");
                        return self.start_caption(context.to_owned(), audio, None).await;
                    }
                    let mut feedback = feedback::Review::default();
                    self.execute_proposal(
                        &inv,
                        &mut feedback,
                        None,
                        forms::Observation {
                            desktop: None,
                            geom,
                            jpeg: &frame.jpeg,
                            audio: wav.as_deref(),
                            context,
                            settings: &settings,
                            research: None,
                            copies: &[],
                        },
                    )
                    .await?;
                    return Ok(());
                }
                if forms::dictation::unverified_dictation(&snapshot, context, &fills) && can_replan
                {
                    return self.start_caption(context.to_owned(), audio, None).await;
                }
            }
            self.adopt_observation(Some(snapshot));
        } else {
            drop(prefetch);
        }
        if plans.len() > 1
            && !matches!(
                plans.as_slice(),
                [Instruction::Actions(first), Instruction::Actions(second)]
                if matches!(first.as_slice(), [AgentAction::Click { .. }])
                    && matches!(second.as_slice(), [AgentAction::TypeText { submit: false, .. }])
            )
            && can_replan
        {
            return self.start_caption(context.to_owned(), audio, None).await;
        }
        let origin = self.controller.lock().source();
        for (call, plan) in calls.iter().zip(plans) {
            self.check()?;
            match plan {
                Instruction::Task(goal) => {
                    let target = if context.trim().is_empty() {
                        goal
                    } else {
                        context.to_owned()
                    };
                    return self.start_caption(target, audio, None).await;
                }
                Instruction::Actions(actions) => {
                    ensure!(
                        settings.operating_mode == OperatingMode::Live,
                        "当前模式不允许直接执行"
                    );
                    for mut action in actions {
                        if !self.current_proposal(origin, &action) {
                            if can_replan {
                                bridge::append_log("控件状态已更新，正在用最新画面继续执行");
                                return self.start_caption(context.to_owned(), audio, None).await;
                            }
                            return Ok(());
                        }
                        if matches!(
                            action,
                            AgentAction::Click { .. }
                                | AgentAction::RightClick { .. }
                                | AgentAction::DoubleClick { .. }
                                | AgentAction::LongPress { .. }
                                | AgentAction::ModifierClick { .. }
                                | AgentAction::Select { .. }
                                | AgentAction::Drag { .. }
                                | AgentAction::Hover { .. }
                                | AgentAction::Fill { .. }
                        ) {
                            let screen_shifted = self.frames.latest().is_some_and(|now| {
                                geom.display_id != now.geometry.display_id
                                    || doudive_vision::luma_diff_ratio(&frame.luma, &now.luma_sig)
                                        >= 0.24
                            });
                            if screen_shifted && can_replan {
                                bridge::append_log("画面有变化，正在用最新画面继续执行");
                                return self.start_caption(context.to_owned(), audio, None).await;
                            }
                            if settings.enable_ax_tree {
                                match self.align_control(&mut action, geom).await {
                                    Ok(AlignOutcome::Reobserve) if can_replan => {
                                        bridge::append_log("控件位置已更新，正在用最新画面定位");
                                        return self
                                            .start_caption(context.to_owned(), audio, None)
                                            .await;
                                    }
                                    Ok(_) => {}
                                    Err(e) if can_replan && can_reobserve(&e.to_string()) => {
                                        return self
                                            .start_caption(context.to_owned(), audio, None)
                                            .await;
                                    }
                                    Err(e) => return Err(e),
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
                                if can_replan
                                    && (e.is::<doudive_macos_sys::input::StaleClick>()
                                        || can_reobserve(&e.to_string())
                                        || e.to_string().starts_with("网页操作误指向")
                                        || e.to_string().starts_with("网页已变化")) =>
                            {
                                bridge::append_log("目标位置已变化，正在用当前画面重新定位");
                                return self.start_caption(context.to_owned(), audio, None).await;
                            }
                            Err(e) => return Err(e),
                        };
                        if self.controller.lock().exhausted() {
                            return Ok(());
                        }
                        if result.starts_with("Opened dropdown") && can_replan {
                            return self.start_caption(context.to_owned(), audio, None).await;
                        }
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
    fn pcm_queue_drops_oldest_packet_without_error_on_overflow() {
        let queue = PcmQueue::new();
        for i in 0..(PcmQueue::MAX_CHUNKS + 5) {
            queue.push(vec![i as f32]);
        }
        assert_eq!(queue.take_dropped(), 5);
        // Oldest 5 chunks (0..5) were dropped; newest 240 chunks remain in order.
        assert_eq!(queue.try_pop().unwrap(), vec![5.0]);
        assert_eq!(queue.chunks.lock().len(), PcmQueue::MAX_CHUNKS - 1);
    }

    #[test]
    fn barge_in_strict_syncs_cleanly_without_resetting_active_onset() {
        let vad = AudioPipeline::realtime();
        let mut strict = false;
        sync_barge_in_strict(&vad, true, &mut strict);
        assert!(strict);

        // Moderate noise should not trigger barge-in when strict is active.
        for _ in 0..20 {
            sync_barge_in_strict(&vad, true, &mut strict);
            assert!(vad.push_f32_samples(&[0.04; 320]).is_none());
        }

        // Loud sustained speech (>=220ms) MUST still trigger barge-in even when
        // sync_barge_in_strict is called every 20ms tick!
        let mut started = false;
        for _ in 0..16 {
            sync_barge_in_strict(&vad, true, &mut strict);
            if matches!(
                vad.push_f32_samples(&[0.25; 320]),
                Some(VadEvent::SpeechStarted)
            ) {
                started = true;
            }
        }
        assert!(started, "loud user speech must barge in cleanly");
        assert!(vad.is_in_speech());

        // While inside speech, toggling task_running=false waits until speech ends.
        sync_barge_in_strict(&vad, false, &mut strict);
        assert!(strict);
    }

    #[test]
    fn early_server_response_is_accepted_while_local_vad_is_still_in_speech() {
        let vad = AudioPipeline::realtime();
        // Drive local VAD into active speech.
        for _ in 0..12 {
            let _ = vad.push_f32_samples(&[0.2; 320]);
        }
        assert!(vad.is_in_speech());

        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("early-1"));
        gate.update_final("early-1", true);
        // Server response arrives BEFORE local VAD hangover ends: gate claims it directly!
        assert!(gate.claim("early-1"));
        assert!(gate.is_current("early-1"));
        assert!(!gate.armed);
        // Late duplicate response with same retired ID cannot replay.
        assert!(!gate.claim("early-1"));
    }

    #[test]
    fn soft_speech_cloud_arming_accepts_new_item_and_blocks_retired_replay() {
        let mut gate = TurnGate::default();
        assert!(!gate.armed);
        // Cloud returns valid text even though local VAD missed soft onset.
        assert!(gate.arm_cloud("soft-1", focus::Stamp::default()));
        assert!(gate.accepts("soft-1"));
        gate.update_final("soft-1", true);
        assert!(gate.claim("soft-1"));
        // Retired ID can never re-arm via cloud.
        assert!(!gate.arm_cloud("soft-1", focus::Stamp::default()));
        assert!(!gate.claim("soft-1"));
    }

    #[test]
    fn reconnect_boundary_is_short_120ms_and_never_resets_on_speech() {
        assert_eq!(Boundary::GAP, 16 * 120);
        let mut gap = Boundary::default();
        let mut spoken = [0.2; 320];
        gap.silence_partial(&mut spoken);
        assert_eq!(spoken[0], 0.2);

        gap.arm();
        // Even loud speech during reconnect only gets silenced for exactly 120ms (6 * 320 samples).
        for _ in 0..6 {
            let mut loud = [0.25; 320];
            gap.silence_partial(&mut loud);
            assert!(loud.iter().all(|v| *v == 0.));
        }
        // Immediately after 120ms, speech passes through unimpeded (no infinite black hole).
        let mut next = [0.25; 320];
        gap.silence_partial(&mut next);
        assert_eq!(next[0], 0.25);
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
    fn leave_short_utterances_and_steering_on_the_immediate_path() {
        let stamp = focus::Stamp::default();
        for enable_session_cache in [false, true] {
            let settings = Settings {
                enable_session_cache,
                ..Settings::default()
            };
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
