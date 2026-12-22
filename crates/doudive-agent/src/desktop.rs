//! A task-local, continuously running desktop observer.
//!
//! Raw frames come from ScreenCaptureKit. An observation contains the image,
//! window and a separate, immutable set of AX handles. Sampling never writes
//! to the controller's current handles. Only the single input owner can adopt
//! a view, and only that owner can touch the keyboard or mouse.
//!
//! There is no FIFO of stale observations. The next view replaces the last.
//! A fresh sample can also be requested (AX changes without visible pixels).
#[path = "desktop/arrival.rs"]
mod arrival;
pub(super) use arrival::{launch_pid, names_app};
#[path = "desktop/detail.rs"]
pub(super) mod detail;
#[path = "desktop/effect.rs"]
pub(super) mod effect;
#[path = "desktop/list.rs"]
pub(super) mod list;
#[path = "desktop/prime.rs"]
mod prime;
pub(super) use prime::{can_prepare, Prime};
#[path = "desktop/readiness.rs"]
pub(super) mod readiness;
#[path = "desktop/revision.rs"]
pub(super) mod revision;
#[path = "desktop/scroll.rs"]
pub(super) mod scroll;
#[path = "desktop/settle.rs"]
pub(super) mod settle;
#[path = "desktop/transition.rs"]
pub(super) mod transition;
#[path = "desktop/visual.rs"]
mod visual;
use super::*;
use doudive_macos_sys::AxSnapshot;
use tokio::sync::{watch, Notify};

/// Limit expensive whole-window AX traversals during animation. Neither
/// this rate nor the provider's video limit gates the local pixel stream.
const PERIOD: Duration = Duration::from_millis(80);
const MAX_AGE: Duration = Duration::from_millis(350);
const AX_CACHE_TTL: Duration = Duration::from_millis(1500);

pub(super) struct Scene {
    pub frame: Arc<RawFrame>,
    pub surface: Option<focus::Surface>,
    pub controls: Option<AxSnapshot>,
    pub handles: AxEngine,
    pub number: u64,
    pub began: Instant,
    pub ready: Instant,
}

impl Scene {
    pub(super) fn pending_handoff(&self) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|s| s.pending_handoff(bridge::frontmost_app_info().map(|(pid, _)| pid)))
    }
    pub(super) fn command_panel(&self) -> bool {
        self.surface.as_ref().is_some_and(focus::Surface::is_own)
            || self
                .controls
                .as_ref()
                .is_some_and(|s| s.app_pid == std::process::id() as i32)
    }
}

struct Source {
    guard: Arc<Mutex<continuity::Watch>>,
    monitor: Arc<HumanInterruptMonitor>,
    frames: FrameHub,
    ax: AxEngine,
    freshness: doudive_macos_sys::ax::AxFreshness,
    read: bool,
    limit: usize,
    speed: ModelSpeed,
    stopped: Arc<AtomicBool>,
    retry: Arc<AtomicBool>,
    provisional: Arc<AtomicBool>,
    #[cfg(feature = "desktop-check")]
    fixture: Option<i32>,
}

pub(super) struct Desktop {
    guard: Arc<Mutex<continuity::Watch>>,
    monitor: Arc<HumanInterruptMonitor>,
    frames: FrameHub,
    freshness: doudive_macos_sys::ax::AxFreshness,
    pub visual: visual::Monitor,
    pub forecast: Option<decision::rank::Forecast>,
    current: watch::Receiver<Option<Arc<Scene>>>,
    request: Arc<Notify>,
    retry: Arc<AtomicBool>,
    provisional: Arc<AtomicBool>,
    task: JoinHandle<()>,
    taken: u64,
    barrier: Instant,
    notified_for: Option<Instant>,
    opening: Option<prime::Opening>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Desktop {
    pub fn start(job: &Execution, settings: &Settings, limit: usize) -> Self {
        Self::watch(
            job,
            &job.ax,
            job.token.clone(),
            settings,
            limit,
            Some(job.watch.clone()),
        )
    }

    fn watch(
        job: &DoudiveRuntime,
        ax: &AxEngine,
        stopped: Arc<AtomicBool>,
        settings: &Settings,
        limit: usize,
        watch: Option<continuity::Watch>,
    ) -> Self {
        let preparing = watch.is_none();
        let guard = Arc::new(Mutex::new(watch.unwrap_or_default()));
        let provisional = Arc::new(AtomicBool::new(preparing));
        let retry = Arc::new(AtomicBool::new(false));
        let freshness = doudive_macos_sys::ax::AxFreshness::new();
        let source = Source {
            guard: guard.clone(),
            monitor: job.interrupt.clone(),
            provisional: provisional.clone(),
            retry: retry.clone(),
            frames: job.frames.clone(),
            ax: ax.isolated_read(),
            freshness: freshness.clone(),
            read: settings.enable_ax_tree,
            limit,
            speed: settings.model_speed,
            stopped,
            #[cfg(feature = "desktop-check")]
            fixture: *job.fixture_pid.lock(),
        };
        let (publish, current) = watch::channel(None);
        let request = Arc::new(Notify::new());
        let barrier = Instant::now();
        let task = tokio::spawn(source.produce(publish, request.clone()));
        Self {
            guard,
            monitor: job.interrupt.clone(),
            frames: job.frames.clone(),
            freshness,
            visual: visual::Monitor::start(current.clone()),
            current,
            request,
            retry,
            task,
            taken: 0,
            barrier,
            notified_for: None,
            opening: None,
            forecast: None,
            provisional,
        }
    }

    /// Any future observation used to plan must have started *after*
    /// the local action it is supposed to show. Wakes the observer immediately
    /// without waiting for the background polling period.
    pub fn applied(&mut self) {
        self.freshness.mark_dirty();
        self.barrier = Instant::now();
        self.notified_for = Some(self.barrier);
        self.request.notify_one();
    }

    /// Lightweight post-action refresh for continuous keyboard / visual interactions:
    /// advances the frame barrier immediately without forcing a full synchronous AX
    /// re-walk when the macOS AXObserver has detected zero structural AX changes.
    pub fn applied_fast(&mut self) {
        self.barrier = Instant::now();
        self.notified_for = Some(self.barrier);
        self.request.notify_one();
    }

    /// Advance the observation barrier to a known post-action frame timestamp
    /// without discarding an AX scan that already started after the UI settled.
    pub fn settled_at(&mut self, at: Instant) {
        if at > self.barrier {
            self.barrier = at;
        }
        let fresh = self.latest().is_some_and(|s| {
            s.number > self.taken && s.began >= self.barrier && s.ready.elapsed() <= MAX_AGE
        });
        if !fresh && self.notified_for.is_none_or(|t| t < self.barrier) {
            self.notified_for = Some(self.barrier);
            self.request.notify_one();
        }
    }

    pub fn latest(&self) -> Option<Arc<Scene>> {
        self.current.borrow().clone()
    }

    pub async fn next(&mut self) -> Result<Arc<Scene>> {
        let mut failures = 0;
        loop {
            let guard = self.guard.lock().clone();
            let accept = |s: &Scene| {
                s.number > self.taken
                    && s.began >= self.barrier
                    && s.ready.elapsed() <= MAX_AGE
                    && guard.fresh(s.frame.received)
                    && !self.monitor.changed_since(s.began)
                    && self.frames.latest().is_some()
                    && guard.matches(s.surface.as_ref(), s.controls.as_ref(), &self.monitor)
            };
            let scene = if let Some(scene) = self.latest().filter(|s| accept(s)) {
                scene
            } else {
                let need_notify = self.notified_for.is_none_or(|t| t < self.barrier)
                    || self.latest().is_some_and(|s| s.began >= self.barrier)
                    || failures > 0;
                if need_notify && (self.taken > 0 || self.latest().is_some() || failures > 0) {
                    self.notified_for = Some(self.barrier);
                    self.request.notify_one();
                }
                let awaited = {
                    let wait = self
                        .current
                        .wait_for(|v| v.as_ref().is_some_and(|s| accept(s)));
                    match tokio::time::timeout(Duration::from_millis(2600), wait).await {
                        Ok(Ok(scene_ref)) => Ok(Some(scene_ref.clone())),
                        Ok(Err(err)) => Err(err),
                        Err(_) => Ok(None),
                    }
                };
                match awaited {
                    Ok(Some(scene)) => scene.context("未能读取桌面")?,
                    Err(err) => return Err(err).context("桌面观察已中断"),
                    Ok(None)
                        if guard.away()
                            || self.frames.latest().is_none()
                            || !self.monitor.input_idle(false) =>
                    {
                        self.request.notify_one();
                        continue;
                    }
                    Ok(None) if failures < 2 => {
                        failures += 1;
                        self.retry.store(true, Ordering::Release);
                        self.request.notify_one();
                        bridge::append_log("画面更新较慢，正在重新读取");
                        continue;
                    }
                    Ok(None) => {
                        // Vision-first fallback: if ScreenCaptureKit has a live frame,
                        // NEVER abort the task just because AX or window identity timed out
                        // (common on Electron/heavy pages or right after command bar handoff).
                        if let Some(frame) = self.frames.latest() {
                            let now = Instant::now();
                            let surface =
                                tokio::task::spawn_blocking(|| focus::Surface::capture(false))
                                    .await
                                    .ok()
                                    .flatten()
                                    .filter(|s| !s.is_own());
                            let fallback = Arc::new(Scene {
                                frame,
                                surface,
                                controls: None,
                                handles: AxEngine::new(),
                                number: self.taken.saturating_add(1),
                                began: now,
                                ready: now,
                            });
                            self.taken = fallback.number;
                            bridge::append_log("控件树响应超时，直接基于实时屏幕画面继续");
                            return Ok(fallback);
                        }
                        return Err(continuity::Exhausted(
                            "未能读取桌面画面，请检查屏幕录制权限是否开启",
                        )
                        .into());
                    }
                }
            };
            self.taken = scene.number;
            guard.observe(&scene, &self.monitor);
            return Ok(scene);
        }
    }

    /// Consume changes from capture first. On a quiet display only, ask
    /// for a fresh AX scan. A notification can arrive before this method.
    pub async fn on_change(&mut self, quiet: Duration, retry: bool) -> Result<Arc<Scene>> {
        let min = self.taken;
        let after = self.barrier;
        let ready = self.current.wait_for(|v| {
            v.as_ref()
                .is_some_and(|s| s.number > min && s.began >= after && s.ready.elapsed() <= MAX_AGE)
        });
        if tokio::time::timeout(quiet, ready).await.is_err() && retry {
            self.retry.store(true, Ordering::Release);
        }
        self.next().await
    }

    /// Time spent yielding the desktop is not a failed page read.
    /// Resume on a fresh sample and leave a small window for verification.
    pub async fn until(
        &mut self,
        end: &mut tokio::time::Instant,
        quiet: Duration,
    ) -> Result<Option<Arc<Scene>>> {
        let start = tokio::time::Instant::now();
        let remaining = end.saturating_duration_since(start);
        let held = self.guard.lock().away()
            || self.frames.latest().is_none()
            || !self.monitor.input_idle(false);
        let view = match tokio::time::timeout_at(*end, self.on_change(quiet, true)).await {
            Ok(view) => view?,
            Err(_)
                if self.guard.lock().away()
                    || self.frames.latest().is_none()
                    || !self.monitor.input_idle(false) =>
            {
                self.next().await?
            }
            Err(_) => return Ok(None),
        };
        if held || tokio::time::Instant::now() >= *end {
            *end = tokio::time::Instant::now() + remaining.max(Duration::from_millis(1100));
        }
        Ok(Some(view))
    }

    #[allow(dead_code)]
    pub(super) fn freshness(&self) -> &doudive_macos_sys::ax::AxFreshness {
        &self.freshness
    }

    pub(super) fn refresh_handle(&self) -> Arc<Notify> {
        self.request.clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<Option<Arc<Scene>>> {
        self.current.clone()
    }
}

struct CachedAx {
    pid: i32,
    ax_version: u64,
    frame_pixel_seq: u64,
    frame_luma_sig: Vec<u8>,
    snapshot: AxSnapshot,
    handles: AxEngine,
    captured_at: Instant,
}

impl Source {
    async fn produce(self, out: watch::Sender<Option<Arc<Scene>>>, request: Arc<Notify>) {
        let mut seen = 0;
        let mut sample = 0;
        let mut next = Instant::now();
        let mut input_resume = None::<Instant>;
        let mut published: Option<Arc<RawFrame>> = None;
        let mut last_document: Option<(i32, Instant)> = None;
        let mut waiting_for_handoff = None::<Instant>;
        let mut last_loss = None::<focus::FocusLoss>;
        let mut cached_ax: Option<CachedAx> = None;
        let mut last_published_ax_version = 0u64;
        while !self.stopped.load(Ordering::Acquire) && !out.is_closed() {
            let manual = tokio::select! {
                biased;
                _ =request.notified()=>true,
                frame=self.frames.newer_than(seen)=> {
                    if frame.is_none(){
                        seen = 0;
                        published = None;
                        out.send_replace(None);
                        continue;
                    }
                    if Instant::now()<next {
                        tokio::select!{
                            _=request.notified()=>true,
                            _=tokio::time::sleep_until(next.into())=>false,
                        }
                    }else{false}
                }
            };
            let guard = self.guard.lock().clone();
            let presence = guard.presence(self.monitor.clone()).await;
            if guard.launching() || (presence.is_err() && guard.switching()) {
                published = None;
                out.send_replace(None);
                tokio::time::sleep(Duration::from_millis(25)).await;
                request.notify_one();
                continue;
            }
            if let Err(reason) = presence {
                let first_loss = guard.mark_away(Some(reason));
                let changed_loss = first_loss || last_loss != Some(reason);
                last_loss = Some(reason);
                // A later definitive mismatch must still revoke pending
                // readback if the first probe only timed out.
                if reason != focus::FocusLoss::Unavailable {
                    self.monitor.invalidate_input();
                } else if first_loss {
                    self.monitor.window_unavailable();
                }
                if changed_loss {
                    tracing::info!(?reason, "desktop presence unavailable");
                    let (status, message) = match reason {
                        focus::FocusLoss::OtherApp => {
                            ("等原窗口回来", "前台应用已切换，回到原窗口后自动核对")
                        }
                        focus::FocusLoss::OtherWindow => {
                            ("等原窗口回来", "同一应用的窗口已切换，等待原窗口")
                        }
                        focus::FocusLoss::OtherDocument => {
                            ("等原页面回来", "标签页或文档暂时无法核实，等待原页面")
                        }
                        _ => ("重新核对窗口", "暂未读到窗口身份，保留原目标，不发送输入"),
                    };
                    bridge::set_waiting(Some(status));
                    bridge::append_log(message);
                    published = None;
                    out.send_replace(None);
                }
                // Do not inspect a foreign AX tree or continually encode its frames.
                let wait = if reason == focus::FocusLoss::Unavailable {
                    75
                } else {
                    260
                };
                tokio::time::sleep(Duration::from_millis(wait)).await;
                request.notify_one();
                continue;
            }
            last_loss = None;
            if guard.mark_away(None) {
                bridge::set_waiting(None);
                bridge::append_log("原窗口已返回，重新读取控件和画面");
                // Let the compositor replace any frame of the covering app.
                seen = self.frames.latest().map_or(0, |f| f.seq);
                published = None;
                tokio::time::sleep(Duration::from_millis(105)).await;
                request.notify_one();
                continue;
            }
            let Some(frame) = self.frames.latest() else {
                seen = 0;
                published = None;
                continue;
            };
            seen = frame.seq;
            if !guard.fresh(frame.received) {
                // Wait for ScreenCaptureKit, do not pair the previous
                // application's image with the newly active AX tree.
                continue;
            }
            // The frontmost AX service handles hit tests, readback and
            // whole-tree scans on the same UI thread. Reserve headroom
            // for the current edit. Keep sampling during long actions,
            // always let explicit refreshes through, and never slow the
            // independent pixel, microphone or remote media producers.
            if !manual && self.ax.input_in_progress() {
                let resume = input_resume
                    .filter(|when| Instant::now() < *when)
                    .unwrap_or_else(|| Instant::now() + Duration::from_millis(45));
                next = next.max(resume);
                continue;
            }
            if !manual
                && published
                    .as_ref()
                    .is_some_and(|old| same_display(old, &frame))
            {
                let old = published.as_ref().unwrap().clone();
                let unchanged =
                    if old.pixel_seq == frame.pixel_seq || Arc::ptr_eq(&old.bgra, &frame.bgra) {
                        true
                    } else if old.luma_sig == frame.luma_sig {
                        let cur = frame.clone();
                        tokio::task::spawn_blocking(move || old.bgra == cur.bgra)
                            .await
                            .unwrap_or(false)
                    } else {
                        false
                    };
                if unchanged && !self.freshness.changed_since(last_published_ax_version) {
                    next = Instant::now() + PERIOD;
                    continue;
                }
            }
            let began = Instant::now();
            next = began + PERIOD;
            let ax = self.ax.isolated_read();
            let geom = frame.geometry;
            let enabled = self.read;
            let limit = self.limit;
            let retry = self.retry.swap(false, Ordering::AcqRel);
            let stopped = self.stopped.clone();
            let provisional = self.provisional.load(Ordering::Acquire);
            let freshness = self.freshness.clone();
            let cached_candidate = if !retry && enabled {
                cached_ax.as_ref().and_then(|c| {
                    // When the macOS AXObserver is active on this PID and reported zero
                    // AX mutations since the last snapshot, reuse the cached AX tree even
                    // if canvas/game/video pixels changed — avoiding 100-250ms IPC stalls.
                    let ax_clean = freshness.is_active_for(c.pid)
                        && freshness.version() == c.ax_version
                        && c.captured_at.elapsed() < AX_CACHE_TTL;
                    let pixels_same =
                        frame.pixel_seq == c.frame_pixel_seq || frame.luma_sig == c.frame_luma_sig;
                    if (ax_clean || (pixels_same && c.captured_at.elapsed() < AX_CACHE_TTL))
                        && !c.snapshot.incomplete
                        && !c.snapshot.elements.is_empty()
                    {
                        Some((c.pid, c.ax_version, c.snapshot.clone(), c.handles.clone()))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            #[cfg(feature = "desktop-check")]
            let fixture = self.fixture;
            let controls = tokio::task::spawn_blocking(move || {
                if stopped.load(Ordering::Acquire) || !enabled {
                    return (ax, None, 0u64, false);
                }
                let front = bridge::frontmost_app_info();
                if let Some((pid, _)) = front.as_ref() {
                    freshness.observe_pid(*pid);
                }
                #[cfg(feature = "desktop-check")]
                if fixture.is_some() && fixture != front.as_ref().map(|f| f.0) {
                    return (ax, None, 0u64, false);
                }
                if let Some((cached_pid, cached_ver, mut snap, cached_handles)) = cached_candidate {
                    if front.as_ref().is_some_and(|(pid, _)| *pid == cached_pid)
                        && freshness.is_active_for(cached_pid)
                        && freshness.version() == cached_ver
                    {
                        snap.elapsed_ms = 0.0;
                        return (cached_handles, Some(snap), cached_ver, true);
                    }
                }
                let ax_ver_before = freshness.version();
                let read = if provisional {
                    AxEngine::observe_frontmost_with_hint
                } else if retry {
                    AxEngine::retry_frontmost_with_hint
                } else {
                    AxEngine::capture_frontmost_with_hint
                };
                let mut data = read(
                    &ax,
                    front.as_ref().map(|p| p.0),
                    front.as_ref().map(|p| p.1.as_str()),
                    geom,
                    limit,
                );
                // Missing identity on a busy renderer is not evidence
                // of a new page. Request one independent read on the same
                // worker before publishing it. Never carry the old handles
                // into the new scene. A positive mismatch still stops work.
                let lost_document = data.document.is_none()
                    && last_document.is_some_and(|(pid, then)| {
                        pid == data.app_pid && then.elapsed() < Duration::from_millis(1700)
                    });
                // Repair a partial opening observation *before* selecting
                // the planner tools. A count of visible controls alone
                // cannot tell us whether a renderer lost a reply.
                if data.app_pid != std::process::id() as i32
                    && (lost_document || sample == 0)
                    && !provisional
                    && !retry
                    && data.incomplete
                    && !stopped.load(Ordering::Acquire)
                {
                    #[cfg(feature = "desktop-check")]
                    eprintln!("AX identity retry");
                    data = ax.retry_frontmost_with_hint(
                        front.as_ref().map(|p| p.0),
                        front.as_ref().map(|p| p.1.as_str()),
                        geom,
                        limit,
                    );
                }
                // WebKit may briefly return only the window title, even
                // after a successful AX walk. Do not plan a pixel click
                // while the actual controls are still being attached.
                if sample == 0 && !provisional && !retry && title_only(&data) {
                    std::thread::sleep(Duration::from_millis(25));
                    if !stopped.load(Ordering::Acquire)
                        && bridge::frontmost_app_info().is_some_and(|a| a.0 == data.app_pid)
                    {
                        data = ax.retry_frontmost_with_hint(
                            Some(data.app_pid),
                            Some(&data.app_name),
                            geom,
                            limit,
                        );
                    }
                }
                let ax_ver_after = freshness.version();
                let stable_ver = if ax_ver_before == ax_ver_after {
                    ax_ver_after
                } else {
                    0
                };
                (ax, Some(data), stable_ver, false)
            });
            let window = tokio::task::spawn_blocking(move || focus::Surface::capture(enabled));
            let image = frame.clone();
            let speed = self.speed;
            let encode = tokio::task::spawn_blocking(move || {
                image.jpeg(speed.max_image_width(), speed.jpeg_quality())
            });
            let (Ok((handles, controls, ax_ver, cache_hit)), Ok(surface), Ok(Ok(_))) =
                tokio::join!(controls, window, encode)
            else {
                break;
            };
            if self.stopped.load(Ordering::Acquire) || out.is_closed() {
                break;
            }
            // Do not pin the command bar while AppKit is returning the
            // keyboard. No wait on the normal external-window path. If
            // there is no other app, an explicit launch can still run
            // without any local controls or window handles.
            let own_view = controls
                .as_ref()
                .is_some_and(|s| s.app_pid == std::process::id() as i32);
            let own_surface = surface.as_ref().is_some_and(focus::Surface::is_own);
            if own_view || own_surface {
                let since = waiting_for_handoff.get_or_insert_with(|| {
                    bridge::append_log("指令栏仍在前台，跳过自身窗口，等待键盘交还");
                    Instant::now()
                });
                if (self.read && own_view != own_surface)
                    || since.elapsed() < Duration::from_millis(180)
                {
                    published = None;
                    tokio::time::sleep(Duration::from_millis(24)).await;
                    request.notify_one();
                    continue;
                }
            } else {
                waiting_for_handoff = None;
            }
            // A switch can arrive while AX is being enumerated. Only reject
            // genuine human mouse/keyboard takeovers, never block indefinitely on
            // transient own-pill handoffs or incomplete Electron AX snapshots.
            if self.monitor.changed_since(began) || self.frames.latest().is_none() {
                published = None;
                tokio::time::sleep(Duration::from_millis(60)).await;
                request.notify_one();
                continue;
            }
            let (surface, controls) =
                if guard.matches(surface.as_ref(), controls.as_ref(), &self.monitor) {
                    (surface, controls)
                } else {
                    (
                        surface.filter(|s| !s.is_own()),
                        controls.filter(|s| s.app_pid != std::process::id() as i32),
                    )
                };
            guard.pin_first(surface.as_ref(), controls.as_ref(), began);
            // Measure from completion, not from the start of the walk:
            // a slow AX server could otherwise spend almost its entire
            // budget traversing the page while we're typing into it.
            input_resume = controls
                .as_ref()
                .map(|s| Instant::now() + input_gap(s.elapsed_ms));
            if let Some(s) = &controls {
                if s.document.is_some() {
                    last_document = Some((s.app_pid, Instant::now()));
                } else if last_document.is_some_and(|(pid, _)| pid != s.app_pid) {
                    last_document = None;
                }
                // A long AX read can use up its entire scheduling period.
                // Leave a short gap for the renderer, hit tests and input
                // callbacks before an unsolicited walk. Requests, capture
                // and media continue without waiting for that gap.
                let pause = render_gap(s.elapsed_ms);
                if !pause.is_zero() {
                    next = next.max(Instant::now() + pause);
                } else if s.elapsed_ms >= 60.0 {
                    // Adaptive backoff on moderately busy AX trees so unsolicited
                    // background walks don't contend with renderer UI threads.
                    let adaptive =
                        Duration::from_millis((s.elapsed_ms * 3.0).clamp(176.0, 390.0) as u64);
                    next = next.max(Instant::now() + adaptive);
                }
            }
            sample += 1;
            #[cfg(feature = "desktop-check")]
            if let Some(s) = &controls {
                if sample <= 2 {
                    eprintln!("INITIAL sample={sample} speculative={provisional} web={} doc={} count={} buttons={}",s.web.is_some(),s.document.is_some(),s.elements.len(),s.elements.iter().filter(|el|el.role=="AXButton").count());
                }
                if s.incomplete {
                    eprintln!(
                        "AX interrupted id={sample} size={} elapsed={:.0}",
                        s.elements.len(),
                        s.elapsed_ms
                    );
                }
            }
            published = Some(frame.clone());
            last_published_ax_version = self.freshness.version();
            if !cache_hit {
                if let Some(s) = &controls {
                    if ax_ver > 0
                        && s.app_pid > 0
                        && s.app_pid != std::process::id() as i32
                        && !s.incomplete
                        && !s.elements.is_empty()
                    {
                        cached_ax = Some(CachedAx {
                            pid: s.app_pid,
                            ax_version: ax_ver,
                            frame_pixel_seq: frame.pixel_seq,
                            frame_luma_sig: frame.luma_sig.clone(),
                            snapshot: s.clone(),
                            handles: handles.clone(),
                            captured_at: Instant::now(),
                        });
                    } else {
                        cached_ax = None;
                    }
                }
            }
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "PERCEIVE id={sample} seq={seen} ms={} at={}",
                began.elapsed().as_millis(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            );
            out.send_replace(Some(Arc::new(Scene {
                frame,
                handles,
                surface,
                controls,
                number: sample,
                began,
                ready: Instant::now(),
            })));
        }
    }
}

pub(super) fn title_only(view: &AxSnapshot) -> bool {
    view.web.is_none() && matches!(view.elements.as_slice(), [item] if item.role == "AXStaticText")
}

fn input_gap(elapsed: f64) -> Duration {
    Duration::from_millis((elapsed * 2.5).clamp(225., 550.) as u64)
}

fn render_gap(elapsed: f64) -> Duration {
    if elapsed < 150.0 {
        return Duration::ZERO;
    }
    Duration::from_millis((elapsed / 4.).clamp(35., 96.) as u64)
}
#[test]
fn busy_renderers_have_bounded_recovery_time() {
    assert_eq!(input_gap(5.), Duration::from_millis(225));
    assert_eq!(input_gap(160.), Duration::from_millis(400));
    assert_eq!(input_gap(930.), Duration::from_millis(550));
    assert_eq!(render_gap(55.), Duration::ZERO);
    assert_eq!(render_gap(205.), Duration::from_millis(51));
    assert_eq!(render_gap(780.), Duration::from_millis(96));
}

fn same_display(a: &RawFrame, b: &RawFrame) -> bool {
    a.width == b.width && a.height == b.height && a.geometry == b.geometry
}
