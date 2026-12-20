//! A local, read-only head start for voice commands. The provisional
//! producer has neither a task nor access to the input controller. It is
//! dropped on a new utterance, an interruption, or an unclaimed timeout.
//! Ownership can move to exactly one newly admitted job.
use super::*;

pub(super) struct Opening {
    surface: focus::Surface,
    document: Option<Arc<doudive_macos_sys::ax::Document>>,
}

impl Opening {
    pub(super) fn from_landing(
        surface: focus::Surface,
        document: Arc<doudive_macos_sys::ax::Document>,
    ) -> Self {
        Self {
            surface,
            document: Some(document),
        }
    }
    pub(super) fn matches(&self, view: &Scene) -> bool {
        view.surface
            .as_ref()
            .is_some_and(|current| self.surface.same_window(current))
            && self.document.as_ref().is_none_or(|prior| {
                view.controls
                    .as_ref()
                    .and_then(|snapshot| snapshot.document.as_ref())
                    .is_some_and(|doc| prior.same_page(doc))
            })
    }
}

const BEGIN: Duration = Duration::from_millis(120);
const REFRESH: Duration = Duration::from_millis(185);
const EXPIRE: Duration = Duration::from_millis(1450);

// Shared opt-in conditions for stateless speculative requests.
pub(in crate::orchestrator) fn can_prepare(settings: &Settings) -> bool {
    settings.operating_mode == OperatingMode::Live
        && settings.model_speed == ModelSpeed::Fastest
        && !settings.require_wake_word
        && settings.enable_ax_tree
        && !settings.enable_session_cache
        && settings.capture_strategy != CaptureStrategy::ImageOnly
        && settings.active_model == doudive_config::DEFAULT_ACTION_MODEL
        && settings.base_url == doudive_config::DEFAULT_ARK_BASE_URL
        && doudive_ark::verification::standard(&settings.custom_instructions)
        && !crate::safety::ask_each(&settings.custom_instructions)
}

pub(in crate::orchestrator) struct Prime {
    window: focus::Surface,
    speed: ModelSpeed,
    began: Instant,
    expires: Instant,
    refreshed: Instant,
    reader: AxEngine,
    pending: Option<Desktop>,
    examined: u64,
    selection: Option<decision::rank::Forecast>,
    navigation: Option<research::Suggestion>,
    provisional_caption: Option<(String, Instant)>,
}

impl Prime {
    pub fn arm(
        runtime: &DoudiveRuntime,
        window: Option<focus::Surface>,
        stamp: focus::Stamp,
        ms: u64,
    ) -> Option<Self> {
        // Do not read private windows in the background while waiting
        // for an address, for a call to finish or for a user to resume.
        if ms < 1400
            || stamp.occupied
            || stamp.paused
            || runtime.stamp() != stamp
            || runtime.editing_command.load(Ordering::Acquire)
        {
            return None;
        }
        let settings = runtime.settings.read();
        if settings.require_wake_word
            || settings.operating_mode != OperatingMode::Live
            || !settings.enable_ax_tree
        {
            return None;
        }
        #[cfg(feature = "desktop-check")]
        if runtime.fixture_word.lock().is_some() {
            return None;
        }
        let window = window?;
        if !window.has_window() {
            return None;
        }
        let now = Instant::now();
        Some(Self {
            window,
            speed: settings.model_speed,
            began: now,
            expires: now + EXPIRE,
            refreshed: now,
            reader: AxEngine::new().with_native_container(bridge::native_container),
            pending: None,
            examined: 0,
            selection: None,
            navigation: None,
            provisional_caption: None,
        })
    }

    /// The opening reader can already be running during the quiet
    /// portion of an utterance. Check the current window again when VAD
    /// actually ends. The tentative phase has no model or input handle.
    pub fn confirm(
        tentative: Option<Self>,
        runtime: &DoudiveRuntime,
        window: Option<focus::Surface>,
        stamp: focus::Stamp,
        ms: u64,
    ) -> Option<Self> {
        if let Some(mut previous) = tentative.filter(|p| {
            p.pending.is_some()
                && Instant::now() < p.expires
                && runtime.stamp() == stamp
                && !stamp.occupied
                && !stamp.paused
                && window.as_ref().is_some_and(|w| p.window.same_window(w))
        }) {
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "PREFETCH head_start_ms={}",
                previous.began.elapsed().as_millis()
            );
            previous.expires = Instant::now() + EXPIRE;
            return Some(previous);
        }
        Self::arm(runtime, window, stamp, ms)
    }

    /// Driven by audio time, no synchronous screen reads on that path.
    pub fn maintain(slot: &mut Option<Self>, runtime: &DoudiveRuntime, stamp: focus::Stamp) {
        let Some(this) = slot else { return };
        let elapsed = this.began.elapsed();
        if Instant::now() >= this.expires
            || runtime.stamp() != stamp
            || runtime.editing_command.load(Ordering::Acquire)
        {
            *slot = None;
            return;
        }
        if elapsed < BEGIN {
            return;
        }
        if let Some(view) = &this.pending {
            if view.latest().is_some_and(|scene| {
                let empty = scene.number == 1
                    && scene.controls.as_ref().is_none_or(|s| {
                        s.incomplete || s.elements.is_empty() || grounding::address_only(s)
                    });
                let wait = if empty {
                    Duration::from_millis(35)
                } else {
                    REFRESH
                };
                this.refreshed.elapsed() >= wait && scene.ready.elapsed() >= wait
            }) {
                // Even a completely static desktop can change its AX tree.
                view.request.notify_one();
                this.refreshed = Instant::now();
            }
            return;
        }
        let settings = runtime.settings.read();
        if !settings.enable_ax_tree
            || settings.require_wake_word
            || settings.model_speed != this.speed
            || settings.operating_mode != OperatingMode::Live
        {
            *slot = None;
            return;
        }
        this.refreshed = Instant::now();
        let mut view = Desktop::watch(
            runtime,
            &this.reader,
            Arc::new(AtomicBool::new(false)),
            &settings,
            168,
            None,
        );
        view.forecast = this.selection.take();
        this.pending = Some(view);
    }

    pub fn attach(&mut self, prediction: decision::rank::Forecast) {
        if let Some(view) = self.pending.as_mut() {
            view.forecast = Some(prediction);
        } else {
            self.selection = Some(prediction);
        }
    }

    pub fn navigation(mut self) -> Option<research::Suggestion> {
        (Instant::now() < self.expires)
            .then(|| self.navigation.take())
            .flatten()
    }

    pub fn prepare(&mut self, runtime: &DoudiveRuntime, caption: &str, complete: bool) {
        // Wait a few audio ticks before committing a speculative query to
        // a partial that is still changing. Final ASR skips the debounce.
        if self.navigation.is_some() || caption.len() > 720 {
            return;
        }
        if !complete {
            match self.provisional_caption.as_ref() {
                Some((old, at)) if old == caption => {
                    if at.elapsed() < Duration::from_millis(135) {
                        return;
                    }
                }
                _ => {
                    self.provisional_caption = Some((caption.to_owned(), Instant::now()));
                    return;
                }
            }
        }
        if grounding::public_request(caption) {
            self.navigation = research::Suggestion::begin(runtime, caption);
            return;
        }
        let Some(view) = self.pending.as_mut() else {
            return;
        };
        if view.forecast.is_some() {
            return;
        }
        let Some(scene) = view.latest().filter(|s| s.number > self.examined) else {
            return;
        };
        self.examined = scene.number;
        if !scene
            .surface
            .as_ref()
            .is_some_and(|w| self.window.same_window(w))
        {
            return;
        }
        view.forecast = decision::rank::Forecast::begin(runtime, &scene, caption);
    }

    /// The backup and interruption paths have no PCM tick while waiting
    /// for cloud review. Overlap the same short read-only observation with
    /// that request. It expires even if the network or server stalls.
    pub async fn during<F: std::future::Future>(
        runtime: &DoudiveRuntime,
        window: &focus::Surface,
        stamp: focus::Stamp,
        ms: u64,
        request: F,
    ) -> (F::Output, Option<Self>) {
        let mut prime = Self::arm(runtime, Some(window.clone()), stamp, ms);
        tokio::pin!(request);
        let mut delay = BEGIN;
        while prime.is_some() {
            tokio::select! {
                biased;
                result = &mut request => return (result, prime),
                _ = tokio::time::sleep(delay) => {
                    Self::maintain(&mut prime, runtime, stamp);
                    delay = Duration::from_millis(40);
                }
            }
        }
        (request.await, None)
    }

    /// A server-authorized goal is still required. No permission, window
    /// identity, or action is inferred from a partial voice transcript.
    pub async fn claim(self, job: &mut Execution) -> Result<Option<Desktop>> {
        let Some(mut desktop) = self.pending else {
            return Ok(None);
        };
        if Instant::now() >= self.expires || job.resumed.is_some() {
            return Ok(None);
        }
        {
            let settings = job.settings.read();
            if settings.model_speed != self.speed
                || settings.require_wake_word
                || !settings.enable_ax_tree
                || settings.operating_mode != OperatingMode::Live
            {
                return Ok(None);
            }
        }
        job.check()?;
        *desktop.guard.lock() = job.watch.clone();
        desktop.provisional.store(false, Ordering::Release);
        let scene = desktop.latest();
        let live = job.frames.latest();
        let window = self.window;
        desktop.opening = Some(Opening {
            surface: window.clone(),
            document: scene
                .as_ref()
                .and_then(|s| s.controls.as_ref()?.document.clone()),
        });
        let fresh = tokio::task::spawn_blocking(move || -> Result<bool> {
            ensure!(window.current(), "目标窗口已切换，暂停执行");
            let Some((scene, frame)) = scene.zip(live) else {
                return Ok(false);
            };
            let Some((surface, ax)) = scene.surface.as_ref().zip(scene.controls.as_ref()) else {
                return Ok(false);
            };
            Ok(!ax.incomplete
                && !ax.elements.is_empty()
                && !grounding::address_only(ax)
                && surface.identifies(ax.app_pid)
                && surface.same_window(&window)
                && surface.current()
                && same_display(&scene.frame, &frame)
                && (Arc::ptr_eq(&scene.frame, &frame) || scene.frame.bgra == frame.bgra)
                && scene.ready.elapsed() <= MAX_AGE
                && scene.began.elapsed() <= MAX_AGE + PERIOD)
        })
        .await??;
        job.check()?;
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "PREFETCH reuse={fresh} elapsed_ms={}",
            self.began.elapsed().as_millis()
        );
        if !fresh {
            desktop.applied();
            // A first scan can be halfway through when admission arrives.
            // Wake the observer even if pixels never change again.
            desktop.request.notify_one();
        }
        job.ax = self.reader;
        Ok(Some(desktop))
    }

    /// A direct fill or page-search invocation needs only one verified
    /// tree. On a miss, drop the reader before the ordinary fresh read.
    pub async fn direct(
        self,
        job: &mut Execution,
        geom: DisplayGeometry,
        window: Option<&focus::Surface>,
    ) -> Result<Option<AxSnapshot>> {
        let Some(desktop) = self.claim(job).await? else {
            return Ok(None);
        };
        let Some(view) = desktop.latest() else {
            return Ok(None);
        };
        if view.began < desktop.barrier
            || view.ready.elapsed() > MAX_AGE
            || view.frame.geometry != geom
            || !desktop.opening.as_ref().is_some_and(|anchor| {
                anchor.matches(&view) && window.is_some_and(|w| w.same_window(&anchor.surface))
            })
        {
            return Ok(None);
        }
        let Some(ax) = view.controls.as_ref().filter(|s| {
            !s.incomplete
                && !s.elements.is_empty()
                && !grounding::address_only(s)
                && view
                    .surface
                    .as_ref()
                    .is_some_and(|scope| scope.identifies(s.app_pid))
        }) else {
            return Ok(None);
        };
        if !job.ax.adopt(&view.handles) {
            return Ok(None);
        }
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "PREFETCH direct age_ms={}",
            view.ready.elapsed().as_millis()
        );
        Ok(Some(ax.clone()))
    }
}
