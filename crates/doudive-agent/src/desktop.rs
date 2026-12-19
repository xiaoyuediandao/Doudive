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
const PERIOD: Duration = Duration::from_millis(105);
const MAX_AGE: Duration = Duration::from_millis(300);

pub(super) struct Scene {
    pub frame: Arc<RawFrame>,
    pub surface: Option<focus::Surface>,
    pub controls: Option<AxSnapshot>,
    pub handles: AxEngine,
    pub number: u64,
    pub began: Instant,
    pub ready: Instant,
}

struct Source {
    frames: FrameHub,
    ax: AxEngine,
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
    pub visual: visual::Monitor,
    pub forecast: Option<decision::rank::Forecast>,
    current: watch::Receiver<Option<Arc<Scene>>>,
    request: Arc<Notify>,
    retry: Arc<AtomicBool>,
    provisional: Arc<AtomicBool>,
    task: JoinHandle<()>,
    taken: u64,
    barrier: Instant,
    opening: Option<prime::Opening>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Desktop {
    pub fn start(job: &Execution, settings: &Settings, limit: usize) -> Self {
        Self::watch(job, &job.ax, job.token.clone(), settings, limit, false)
    }

    fn watch(
        job: &DoudiveRuntime,
        ax: &AxEngine,
        stopped: Arc<AtomicBool>,
        settings: &Settings,
        limit: usize,
        preparing: bool,
    ) -> Self {
        let provisional = Arc::new(AtomicBool::new(preparing));
        let retry = Arc::new(AtomicBool::new(false));
        let source = Source {
            provisional: provisional.clone(),
            retry: retry.clone(),
            frames: job.frames.clone(),
            ax: ax.isolated_read(),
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
            visual: visual::Monitor::start(current.clone()),
            current,
            request,
            retry,
            task,
            taken: 0,
            barrier,
            opening: None,
            forecast: None,
            provisional,
        }
    }

    /// Any future observation used to plan must have started *after*
    /// the local action it is supposed to show. Does not force a sleep.
    pub fn applied(&mut self) {
        self.barrier = Instant::now();
    }

    pub fn latest(&self) -> Option<Arc<Scene>> {
        self.current.borrow().clone()
    }

    pub async fn next(&mut self) -> Result<Arc<Scene>> {
        let accept = |s: &Scene| {
            s.number > self.taken && s.began >= self.barrier && s.ready.elapsed() <= MAX_AGE
        };
        let scene = if let Some(scene) = self.latest().filter(|s| accept(s)) {
            scene
        } else {
            // Never block the producer on a receiver. If a scan predates a
            // local action, request another even on a visually static page.
            if self.taken > 0 || self.latest().is_some() {
                self.request.notify_one();
            }
            let wait = self
                .current
                .wait_for(|v| v.as_ref().is_some_and(|s| accept(s)));
            tokio::time::timeout(Duration::from_millis(2600), wait)
                .await
                .context("尚未收到新的桌面画面")?
                .context("桌面观察已中断")?
                .clone()
                .context("未能读取桌面")?
        };
        self.taken = scene.number;
        Ok(scene)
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

    pub(super) fn refresh_handle(&self) -> Arc<Notify> {
        self.request.clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<Option<Arc<Scene>>> {
        self.current.clone()
    }
}

impl Source {
    async fn produce(self, out: watch::Sender<Option<Arc<Scene>>>, request: Arc<Notify>) {
        let mut seen = 0;
        let mut sample = 0;
        let mut next = Instant::now();
        let mut input_resume = None::<Instant>;
        let mut published: Option<Arc<RawFrame>> = None;
        let mut last_document: Option<(i32, Instant)> = None;
        while !self.stopped.load(Ordering::Acquire) && !out.is_closed() {
            let manual = tokio::select! {
                biased;
                _ =request.notified()=>true,
                frame=self.frames.newer_than(seen)=> {
                    if frame.is_none(){break;}
                    if Instant::now()<next {
                        tokio::select!{
                            _=request.notified()=>true,
                            _=tokio::time::sleep_until(next.into())=>false,
                        }
                    }else{false}
                }
            };
            let Some(frame) = self.frames.latest() else {
                break;
            };
            seen = frame.seq;
            // The frontmost AX service handles hit tests, readback and
            // whole-tree scans on the same UI thread. Reserve headroom
            // for the current edit. Keep sampling during long actions,
            // always let explicit refreshes through, and never slow the
            // independent pixel, microphone or remote media producers.
            if !manual
                && self.ax.input_in_progress()
                && input_resume.is_some_and(|when| Instant::now() < when)
            {
                continue;
            }
            if !manual
                && published.as_ref().is_some_and(|old| {
                    same_display(old, &frame) && old.luma_sig == frame.luma_sig
                    // A short status, an individual digit or a checkbox can
                    // fall entirely between two luminance samples.
                    && old.bgra == frame.bgra
                })
            {
                continue;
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
            #[cfg(feature = "desktop-check")]
            let fixture = self.fixture;
            let controls = tokio::task::spawn_blocking(move || {
                if stopped.load(Ordering::Acquire) || !enabled {
                    return (ax, None);
                }
                let front = bridge::frontmost_app_info();
                #[cfg(feature = "desktop-check")]
                if fixture.is_some() && fixture != front.as_ref().map(|f| f.0) {
                    return (ax, None);
                }
                let read = if provisional {
                    AxEngine::observe_frontmost_with_hint
                } else if retry {
                    AxEngine::retry_frontmost_with_hint
                } else {
                    AxEngine::capture_frontmost_with_hint
                };
                let data = read(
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
                if (lost_document || sample == 0)
                    && !provisional
                    && !retry
                    && data.incomplete
                    && !stopped.load(Ordering::Acquire)
                {
                    #[cfg(feature = "desktop-check")]
                    eprintln!("AX identity retry");
                    let second = ax.retry_frontmost_with_hint(
                        front.as_ref().map(|p| p.0),
                        front.as_ref().map(|p| p.1.as_str()),
                        geom,
                        limit,
                    );
                    return (ax, Some(second));
                }
                (ax, Some(data))
            });
            let window = tokio::task::spawn_blocking(move || focus::Surface::capture(enabled));
            let image = frame.clone();
            let speed = self.speed;
            let encode = tokio::task::spawn_blocking(move || {
                image.jpeg(speed.max_image_width(), speed.jpeg_quality())
            });
            let (Ok((handles, controls)), Ok(surface), Ok(Ok(_))) =
                tokio::join!(controls, window, encode)
            else {
                break;
            };
            if self.stopped.load(Ordering::Acquire) || out.is_closed() {
                break;
            }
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
                    next = next.max(Instant::now() + pause)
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
