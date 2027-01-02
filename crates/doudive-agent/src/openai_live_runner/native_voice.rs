//! One 16 kHz clock feeds the native WAV and the optional on-device decoder.
//! The decoder can get a head start, but never owns the microphone or the WAV.
use super::*;
use crate::orchestrator::NativeTurn;
use crate::speech_lead::Lead;
use doudive_audio::{AudioPipeline, VadEvent};

/// Pair a dispatch with the most recent speech revision, even if the
/// first model response was bookkeeping only. No transcripts or raw PCM.
pub(super) struct VoiceClock {
    rev: u64,
    onset: Instant,
    end: Instant,
}

impl VoiceClock {
    pub(super) fn new(rev: u64, onset: Instant, end: Instant) -> Self {
        Self { rev, onset, end }
    }

    pub(super) fn returned(
        slot: &mut Option<Self>,
        exec: &Execution,
        step: usize,
        started: Instant,
        route: &str,
    ) {
        let Some(clock) = slot.take() else { return };
        let (task, rev, _) = exec.task_ledger.current_ids();
        if rev != clock.rev || exec.token.load(Ordering::Acquire) {
            return;
        }
        bridge::append_log(&format!(
            "[PERF] voice=first_action task={task} rev={rev} step={step} route={route} onset_to_dispatch_ms={} post_speech_ms={} return_ms={}",
            started.saturating_duration_since(clock.onset).as_millis(),
            started.saturating_duration_since(clock.end).as_millis(),
            started.elapsed().as_millis()
        ));
    }
}

const FRAME: usize = 320; // Room analysis needs exactly 20 ms, even on a 10 ms device.

pub(super) struct AstraUtteranceGate {
    pipeline: AudioPipeline,
    carry: [f32; FRAME],
    filled: usize,
    last_voice: Option<Instant>,
    active_at_onset: bool,
    last_active_utterance: Option<Instant>,
}

pub(super) enum AstraGateEvent {
    SpeechOnset,
    SpeechDiscarded,
    Utterance {
        pcm16: Vec<i16>,
        duration_ms: u64,
        speech_end: Instant,
    },
}

impl AstraUtteranceGate {
    pub(super) fn new() -> Self {
        Self {
            pipeline: AudioPipeline::neural_utterance(),
            carry: [0.; FRAME],
            filled: 0,
            last_voice: None,
            active_at_onset: false,
            last_active_utterance: None,
        }
    }

    fn frame(&mut self, samples: &mut &[f32]) -> Option<[f32; FRAME]> {
        if self.filled == 0 && samples.len() >= FRAME {
            let (block, rest) = samples.split_first_chunk::<FRAME>()?;
            *samples = rest;
            return Some(*block);
        }
        let n = (FRAME - self.filled).min(samples.len());
        self.carry[self.filled..self.filled + n].copy_from_slice(&samples[..n]);
        *samples = &samples[n..];
        self.filled += n;
        if self.filled != FRAME {
            return None;
        }
        self.filled = 0;
        Some(self.carry)
    }

    fn step(
        &mut self,
        chunk: &[f32; FRAME],
        active: bool,
        tts: bool,
        brief: bool,
        captured_at: Instant,
    ) -> Option<AstraGateEvent> {
        if self.last_voice.is_none() {
            self.pipeline.set_barge_in_strict(active || tts);
            self.active_at_onset = active;
        }
        // A launch triggered by this very sentence cannot turn its tail into
        // a barge-in. Only a closed on-device command can shorten the pause.
        let quiet = if brief {
            200
        } else if self.active_at_onset {
            340
        } else {
            460
        };
        match self
            .pipeline
            .push_streaming(chunk, brief, false, false, quiet)
        {
            Some(VadEvent::SpeechStarted) => {
                self.last_voice = Some(captured_at);
                Some(AstraGateEvent::SpeechOnset)
            }
            Some(VadEvent::Discarded) => {
                self.last_voice = None;
                Some(AstraGateEvent::SpeechDiscarded)
            }
            Some(VadEvent::SpeechEnded {
                pcm16, duration_ms, ..
            }) => {
                let speech_end = self.last_voice.take().unwrap_or_else(Instant::now);
                // In a busy turn a brief final is restricted to explicit
                // brakes (stop, pause, mute, don't send). Never let the
                // cooldown for repeated background speech swallow a veto.
                if self.active_at_onset && !brief {
                    let cooling = self
                        .last_active_utterance
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
                    if cooling || duration_ms < 280 || weak_echo(&pcm16) {
                        return Some(AstraGateEvent::SpeechDiscarded);
                    }
                    self.last_active_utterance = Some(Instant::now());
                }
                Some(AstraGateEvent::Utterance {
                    pcm16,
                    duration_ms,
                    speech_end,
                })
            }
            None => {
                if self.last_voice.is_some() && self.pipeline.last_block_voiced() {
                    self.last_voice = Some(captured_at);
                }
                None
            }
        }
    }

    #[cfg(test)]
    pub(super) fn push(
        &mut self,
        mut samples: &[f32],
        active: bool,
        tts: bool,
    ) -> Vec<AstraGateEvent> {
        let mut events = Vec::new();
        while let Some(block) = self.frame(&mut samples) {
            events.extend(self.step(&block, active, tts, false, Instant::now()));
        }
        events
    }
}

fn weak_echo(pcm: &[i16]) -> bool {
    let energy: f64 = pcm.iter().map(|&s| f64::from(s).powi(2)).sum();
    energy < (0.032_f64 * 32768.).powi(2) * pcm.len() as f64
}

/// Speculative work stays on this Mac. An OS idle notice may advance seq,
/// but new pixels or a changed input/window/share identity require a fresh read.
#[derive(PartialEq)]
struct VoiceSurface {
    share: u64,
    observation: u64,
    pixels: u64,
    display: u32,
    pid: i32,
    window: u32,
    bundle: String,
    mouse: Option<(f64, f64)>,
    openai: bool,
    ax: bool,
}

impl VoiceSurface {
    fn current(rt: &DoudiveRuntime) -> Option<Self> {
        use crate::task_ledger::EgressKind;
        let frame = rt.frames.latest()?;
        let share = rt.task_ledger.share_epoch();
        let display = frame.geometry.display_id;
        let observation = rt.interrupt.observation_epoch();
        let (pid, bundle, window, mouse) = if cfg!(test) {
            (None, None, None, None)
        } else {
            (
                bridge::frontmost_app_info().map(|(pid, _)| pid),
                bridge::frontmost_bundle_id(),
                bridge::frontmost_window_id(),
                bridge::mouse_location(),
            )
        };
        let surface = build_egress_surface(rt, pid, bundle, window, Some(display));
        rt.task_ledger
            .verify_egress(EgressKind::TerraKeyframe, &surface, Some(share))
            .ok()?;
        let settings = rt.settings.read();
        if settings.require_wake_word
            || !settings.use_unified_native_audio()
            || settings.locked_display_id.is_some_and(|id| id != display)
        {
            return None;
        }
        Some(Self {
            share,
            observation,
            pixels: frame.pixel_seq,
            display,
            pid: surface.front_pid?,
            window: surface.window_id?,
            bundle: surface.front_bundle?,
            mouse,
            openai: settings.use_openai_native_audio(),
            ax: settings.enable_ax_tree,
        })
    }
}

struct Prepared {
    source: Arc<AtomicBool>,
    correction: Option<(u64, u64)>,
    surface: VoiceSurface,
    ax: Arc<AxEngine>,
    snapshot: LiveSnapshot,
}

/// A single, non-blocking handoff. The model never waits for speculative work.
pub(crate) struct VoiceFrame {
    started: Instant,
    result: tokio::sync::oneshot::Receiver<Prepared>,
}

impl VoiceFrame {
    pub(crate) fn start(rt: &Arc<DoudiveRuntime>, source: &Arc<AtomicBool>) -> Option<Self> {
        if !rt.task_ledger.is_screen_share_active() || rt.frames.latest().is_none() {
            return None;
        }
        let has_receiver = rt.agent_audio_inbox.lock().is_some();
        let correction = if rt.is_task_running() || has_receiver {
            // While the microphone owns the freeze the previous model
            // cannot issue input. Bind work to exactly one FIFO advance.
            if !rt.task_ledger.is_speech_frozen()
                || rt.task_ledger.is_awaiting_answer()
                || rt.task_ledger.is_paused()
                || !has_receiver
            {
                return None;
            }
            let (task, rev, _) = rt.task_ledger.current_ids();
            Some((task, rev.checked_add(1)?))
        } else {
            None
        };
        let started = Instant::now();
        let (tx, result) = tokio::sync::oneshot::channel();
        let (rt, source) = (rt.clone(), source.clone());
        tokio::spawn(async move {
            if tx.is_closed() || !source.load(Ordering::Acquire) {
                return;
            }
            let Some(surface) = VoiceSurface::current(&rt) else {
                return;
            };
            let profile = if surface.openai {
                AdaptiveJpegProfile {
                    max_width: 1440,
                    quality: 82,
                }
            } else {
                AdaptiveJpegProfile {
                    max_width: 2560,
                    quality: 88,
                }
            };
            let ax = Arc::new(rt.live_ax.isolated_read());
            if let Some(snapshot) = capture_live_desktop_snapshot_with_profile(
                &rt.frames, &ax, profile, surface.ax, false, false,
            )
            .await
            {
                if source.load(Ordering::Acquire)
                    && snapshot
                        .ax_snap
                        .as_ref()
                        .is_none_or(|s| s.app_pid == surface.pid)
                {
                    let _ = tx.send(Prepared {
                        source,
                        correction,
                        surface,
                        ax,
                        snapshot,
                    });
                }
            }
        });
        Some(Self { started, result })
    }

    pub(crate) fn fresh(&self) -> bool {
        self.started.elapsed() <= Duration::from_millis(480)
    }

    pub(super) fn take(mut self, rt: &DoudiveRuntime) -> Option<LiveSnapshot> {
        let mut ready = self.result.try_recv().ok()?;
        let (task, rev, _) = rt.task_ledger.current_ids();
        if !self.fresh()
            || !ready.source.load(Ordering::Acquire)
            || ready
                .correction
                .is_some_and(|expected| expected != (task, rev))
            || ready.surface != VoiceSurface::current(rt)?
        {
            return None;
        }
        let frame = rt.frames.latest()?;
        if frame.pixel_seq != ready.surface.pixels
            || frame.geometry != ready.snapshot.geometry
            || ready.surface.observation != rt.interrupt.observation_epoch()
            || (ready.snapshot.ax_snap.is_some() && !rt.live_ax.adopt(&ready.ax))
        {
            return None;
        }
        ready.snapshot.seq = frame.seq;
        bridge::append_log("[PERF] voice=prepared_frame");
        Some(ready.snapshot)
    }
}

// The callback never blocks. Bound both the number and age of queued
// microphone blocks. A missing block invalidates the whole utterance.
const MAX_PACKETS: usize = 128;
type Packet = (Instant, Vec<f32>);

pub(super) struct Microphone {
    queue: mpsc::Sender<Packet>,
    overrun: Arc<AtomicBool>,
}

impl Microphone {
    pub(super) fn start(
        rt: Arc<DoudiveRuntime>,
        key: SecretKey,
        settings: Settings,
        alive: Arc<AtomicBool>,
    ) -> Self {
        let (queue, rx) = mpsc::channel(MAX_PACKETS);
        let overrun = Arc::new(AtomicBool::new(false));
        rt.rt_handle.spawn(listen(
            rt.clone(),
            key,
            settings,
            rx,
            alive,
            overrun.clone(),
        ));
        Self { queue, overrun }
    }

    pub(super) fn push(&self, pcm: Vec<f32>) {
        if self.queue.try_send((Instant::now(), pcm)).is_err() {
            self.overrun.store(true, Ordering::Release);
        }
    }
}

async fn listen(
    rt: Arc<DoudiveRuntime>,
    api_key: SecretKey,
    settings: Settings,
    mut queue: mpsc::Receiver<Packet>,
    alive: Arc<AtomicBool>,
    overrun: Arc<AtomicBool>,
) {
    let _interaction = bridge::InteractionRate::request();
    let mut lead = Lead::start();
    if settings.use_openai_native_audio() {
        let (rt, settings) = (rt.clone(), settings.clone());
        tokio::spawn(async move { ensure_warm_responses_ws(&rt, &api_key, &settings).await });
    } else {
        let client = rt.ark.read().clone();
        tokio::spawn(async move { client.warm_connection().await });
    }
    rt.voice_route(&alive, VoiceRoute::Transcription);
    bridge::append_log(&format!(
        "[AUDIO] {} · 原声直达 · 本机增量识别可用时并行处理",
        settings.effective_action_model()
    ));
    let mut gate = AstraUtteranceGate::new();
    let mut turn: Option<NativeTurn<'_>> = None;
    let mut recovery = 0;
    while let Some((captured_at, samples)) = queue.recv().await {
        if !alive.load(Ordering::Acquire) {
            break;
        }
        if overrun.swap(false, Ordering::AcqRel)
            || captured_at.elapsed() > Duration::from_millis(1500)
        {
            // No suffix, even a clear "open X", may outlive a lost "don't".
            if let Some(t) = turn.take() {
                t.discontinuity();
                lead.reset_native();
            }
            for _ in 0..queue.len() {
                let _ = queue.try_recv();
            }
            gate = AstraUtteranceGate::new();
            recovery = 23;
            bridge::append_log("[AUDIO] 语音积压，已丢弃不完整指令，等待安静后重新收音");
            continue;
        }
        let mut remaining = samples.as_slice();
        while let Some(block) = gate.frame(&mut remaining) {
            if !alive.load(Ordering::Acquire) || overrun.load(Ordering::Acquire) {
                break;
            }
            if recovery > 0 {
                let _ = gate.step(&block, false, false, false, captured_at);
                recovery = if gate.pipeline.last_block_voiced() {
                    23
                } else {
                    recovery - 1
                };
                if recovery == 0 {
                    gate = AstraUtteranceGate::new();
                }
                continue;
            }
            let brief = turn
                .as_ref()
                .is_some_and(|t| lead.brief_native(&rt, !t.idle()));
            let active = gate.last_voice.is_none() && rt.is_task_running();
            let tts = gate.last_voice.is_none() && rt.is_tts_playing();
            match gate.step(&block, active, tts, brief, captured_at) {
                Some(AstraGateEvent::SpeechOnset) => {
                    turn = NativeTurn::begin(&rt, &alive, &settings, captured_at);
                    if let Some(t) = &mut turn {
                        // The prefix already includes the triggering block.
                        let pcm = gate.pipeline.preview_prefix().unwrap_or_default();
                        t.feed(&mut lead, &pcm, 0, captured_at);
                    }
                }
                Some(end) => {
                    if let Some(mut t) = turn.take() {
                        if let AstraGateEvent::Utterance {
                            pcm16,
                            duration_ms,
                            speech_end,
                        } = end
                        {
                            t.finish(&lead, &pcm16, duration_ms, speech_end);
                        }
                        drop(t);
                        lead.reset_native();
                    }
                }
                None => {
                    if let Some(t) = &mut turn {
                        let quiet = gate.pipeline.pending_pause().map_or(0, |(_, ms)| ms);
                        let replay = (quiet == 0)
                            .then(|| lead.resume_native(&gate.pipeline))
                            .flatten();
                        t.feed(
                            &mut lead,
                            replay.as_deref().unwrap_or(&block),
                            quiet,
                            captured_at,
                        );
                    }
                }
            }
        }
        if !alive.load(Ordering::Acquire) {
            break;
        }
    }
    drop(turn);
    rt.prewarm_openai_connections();
}

#[test]
fn a_confirmed_brake_survives_the_active_echo_window() {
    let mut gate = AstraUtteranceGate::new();
    gate.last_active_utterance = Some(Instant::now());
    let mut events = Vec::new();
    for (value, count) in [(0.08, 24), (0., 26)] {
        for n in 0..count {
            let confirmed = value == 0. && n >= 8;
            events.extend(gate.step(&[value; FRAME], true, false, confirmed, Instant::now()));
        }
    }
    assert!(matches!(
        events.as_slice(),
        [
            AstraGateEvent::SpeechOnset,
            AstraGateEvent::Utterance { .. }
        ]
    ));
}

#[test]
fn native_pcm_and_endpoints_do_not_depend_on_mic_packet_size() {
    let pcm: Vec<f32> = [(0., 6), (0.06, 22), (0., 18), (0.04, 23), (0., 38)]
        .into_iter()
        .flat_map(|(v, blocks)| std::iter::repeat_n(v, blocks * FRAME))
        .collect();
    let replay = |sizes: &[usize]| {
        let mut gate = AstraUtteranceGate::new();
        let mut events = Vec::new();
        let mut remaining = pcm.as_slice();
        for &size in sizes.iter().cycle() {
            if remaining.is_empty() {
                break;
            }
            let (packet, rest) = remaining.split_at(size.min(remaining.len()));
            remaining = rest;
            events.extend(gate.push(packet, false, false));
        }
        let [AstraGateEvent::SpeechOnset, AstraGateEvent::Utterance {
            pcm16, duration_ms, ..
        }] = events.as_slice()
        else {
            panic!("must see one complete utterance for {sizes:?}");
        };
        assert_eq!(pcm16.len(), *duration_ms as usize * 16);
        pcm16.clone()
    };
    let expected = replay(&[320]);
    assert!(expected.contains(&((0.06 * 32767.) as i16)));
    assert!(expected.contains(&((0.04 * 32767.) as i16)));
    for sizes in [&[160][..], &[1, 127, 291, 484, 509, 87], &[pcm.len()]] {
        assert!(expected == replay(sizes), "changed PCM at {sizes:?}");
    }
}

#[tokio::test]
async fn prepared_voice_frame_is_single_use_and_bound_to_pixels_window_input_and_share() {
    use crate::orchestrator::TestSceneOverride;
    use crate::task_ledger::ShareScopeMode;
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        Default::default(),
    );
    rt.settings.write().openai_model = "gpt-6.3-astra".into();
    let source = Arc::new(AtomicBool::new(true));
    let pixels = || {
        rt.frames
            .push_bgra(160, 100, 640, Default::default(), vec![42; 160 * 100 * 4])
    };
    for change in [
        "idle",
        "pixels",
        "window",
        "input",
        "share",
        "sensitive",
        "old",
        "muted",
        "geometry",
        "settings",
    ] {
        pixels();
        source.store(true, Ordering::Release);
        rt.settings.write().enable_ax_tree = true;
        *rt.test_scene_override.lock() = Some(TestSceneOverride {
            front_pid: Some(50),
            window_id: Some(101),
            front_bundle: Some("desktop.Fixture".into()),
            ..Default::default()
        });
        let frame = VoiceFrame::start(&rt, &source).unwrap();
        let prepared = frame.result.await.unwrap();
        let (tx, result) = tokio::sync::oneshot::channel();
        assert!(tx.send(prepared).is_ok());
        let mut frame = VoiceFrame {
            started: Instant::now(),
            result,
        };
        match change {
            "idle" => rt.frames.confirm_unchanged(),
            "pixels" => {
                pixels();
            }
            "window" => rt.test_scene_override.lock().as_mut().unwrap().window_id = Some(102),
            "input" => rt.interrupt.invalidate_input(),
            "share" => {
                rt.task_ledger.revoke_screen_share();
                rt.task_ledger
                    .grant_screen_share(ShareScopeMode::FullDisplay(0));
            }
            "sensitive" => {
                rt.test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .screen_has_sensitive_window = true
            }
            "old" => frame.started -= Duration::from_secs(1),
            "muted" => source.store(false, Ordering::Release),
            "geometry" => {
                rt.frames.push_bgra(
                    160,
                    100,
                    640,
                    doudive_vision::DisplayGeometry {
                        origin_x: -1920.,
                        scale_factor: 1.,
                        ..Default::default()
                    },
                    vec![42; 160 * 100 * 4],
                );
            }
            _ => rt.settings.write().enable_ax_tree = false,
        }
        let snap = frame.take(&rt);
        assert_eq!(snap.is_some(), change == "idle", "{change}");
        if let Some(snap) = snap {
            assert_eq!(snap.seq, rt.frames.latest().unwrap().seq);
        }
    }
}

#[tokio::test]
async fn a_prepared_correction_belongs_to_exactly_one_frozen_turn() {
    use crate::orchestrator::TestSceneOverride;
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        Default::default(),
    );
    rt.settings.write().openai_model = "gpt-6.3-astra".into();
    let source = Arc::new(AtomicBool::new(true));
    rt.frames
        .push_bgra(160, 100, 640, Default::default(), vec![42; 160 * 100 * 4]);
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(50),
        window_id: Some(101),
        front_bundle: Some("desktop.Fixture".into()),
        ..Default::default()
    });
    let (_guard, _rx) = register_inbox(&rt.agent_audio_inbox, next_loop_id());
    rt.task_ledger
        .begin_task_with_mode("原声语音指令（800ms）", OperatingMode::Live);
    assert!(VoiceFrame::start(&rt, &source).is_none());
    for updates in 0..=2 {
        let freeze = rt
            .task_ledger
            .freeze_input(None, Some(rt.interrupt.abort_flag()));
        let frame = VoiceFrame::start(&rt, &source).unwrap();
        let prepared = frame.result.await.unwrap();
        let (tx, result) = tokio::sync::oneshot::channel();
        assert!(tx.send(prepared).is_ok());
        let frame = VoiceFrame {
            started: Instant::now(),
            result,
        };
        for _ in 0..updates {
            rt.task_ledger
                .publish_audio(false, || Ok::<(), ()>(()))
                .unwrap();
        }
        rt.task_ledger.release_speech_freeze(freeze);
        assert_eq!(frame.take(&rt).is_some(), updates == 1);
    }
    rt.stop_active_task();
}

#[tokio::test]
async fn saturated_mic_discards_the_fragment_and_rearms_after_a_real_pause() {
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        Default::default(),
    );
    let settings = {
        let mut s = rt.settings.write();
        s.openai_model = "gpt-6.3-astra".into();
        s.enable_session_cache = false;
        s.clone()
    };
    let (_guard, mut rx) = register_inbox(&rt.agent_audio_inbox, next_loop_id());
    let alive = Arc::new(AtomicBool::new(true));
    let mic = Microphone::start(rt.clone(), SecretKey::default(), settings, alive.clone());
    for _ in 0..=MAX_PACKETS {
        mic.push(vec![0.08; FRAME]);
    }
    assert!(mic.overrun.load(Ordering::Acquire));
    let drain = || async {
        tokio::time::timeout(Duration::from_secs(2), async {
            while mic.queue.capacity() != MAX_PACKETS {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    };
    drain().await;
    let utterance = |levels: [f32; 35]| {
        for level in levels {
            mic.push(vec![level; FRAME]);
        }
        for _ in 0..42 {
            mic.push(vec![0.; FRAME]);
        }
    };
    utterance([0.06; 35]);
    drain().await;
    assert!(rx.is_empty());

    // A constant 0.04 sits on the stationary-noise cutoff and rounds
    // differently in scalar and NEON RMS. Vary the second turn's envelope
    // so we can also check the order and completeness of the recovered PCM.
    let levels = std::array::from_fn(|i| if i % 2 == 0 { 0.03 } else { 0.05 });
    utterance(levels);
    drain().await;
    let packet = rx
        .try_recv()
        .expect("the next complete utterance must survive");
    assert!(packet.wav.starts_with(b"RIFF") && rx.is_empty());
    let (samples, remainder) = packet.wav[44..].as_chunks::<2>();
    assert!(remainder.is_empty());
    let mut pcm = samples
        .iter()
        .map(|&sample| i16::from_le_bytes(sample))
        .skip_while(|&s| s == 0);
    for level in levels {
        let expected = (level * 32767.) as i16;
        for _ in 0..FRAME {
            assert_eq!(pcm.next(), Some(expected));
        }
    }
    assert!(pcm.all(|s| s == 0));
    assert!(!rt.user_speaking.load(Ordering::Acquire));
    alive.store(false, Ordering::Release);
}
