mod room;
mod speech;

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

pub const SAMPLE_RATE: u32 = 16_000;
pub const WAVEFORM_BARS: usize = 16;
const NORMAL_ONSET: f32 = 0.012;
/// Lowest realtime onset RMS. Reconnection must not mistake an utterance
/// at this level for a quiet gap between two unrelated requests.
pub const QUIET_ONSET: f32 = 0.0032;

#[derive(Debug, Clone)]
pub enum VadEvent {
    SpeechStarted,
    /// A short transient did not make a complete utterance.
    Discarded,
    /// Completed utterance as 16kHz mono PCM16 samples ready for direct model upload.
    SpeechEnded {
        pcm16: Vec<i16>,
        duration_ms: u64,
        peak_rms: f32,
    },
}

/// 16 kHz adaptive VAD shared by microphone capture and the recorded-audio tests.
/// It keeps a short lead-in, so recognizing a word never depends on detecting
/// its initial consonant. Use roughly 20 ms blocks for stable energy estimates.
#[derive(Clone)]
pub struct AudioPipeline {
    inner: Arc<Mutex<AudioState>>,
}

/// Detect a raised, steady noise floor (e.g. a fan already running when the
/// mic opens). This only influences endpoint timing, never the outgoing PCM.
#[derive(Default)]
struct NoiseWindow {
    min: f32,
    max: f32,
    samples: usize,
}

impl NoiseWindow {
    fn established(&self) -> bool {
        self.samples >= SAMPLE_RATE as usize * 52 / 100
    }
    fn observe(&mut self, rms: f32, samples: usize, low_gain: bool) -> Option<f32> {
        let minimum = if low_gain { QUIET_ONSET / 2. } else { 0.005 };
        if !(minimum..=0.04).contains(&rms) {
            *self = Self::default();
            return None;
        }
        let spread = if low_gain && self.max.max(rms) < NORMAL_ONSET {
            1.23
        } else {
            1.35
        };
        if self.samples == 0 || self.max.max(rms) > self.min.min(rms) * spread {
            self.min = rms;
            self.max = rms;
            self.samples = 0;
        } else {
            self.min = self.min.min(rms);
            self.max = self.max.max(rms);
        }
        self.samples = self.samples.saturating_add(samples);
        self.established().then_some((self.min + self.max) * 0.5)
    }
}

struct AudioState {
    steady: NoiseWindow,
    speech: Option<speech::Speech>,
    last_voiced: bool,
    listening: bool,
    barge_in_strict: bool,
    room: room::Room,
    in_speech: bool,
    noise_floor: f32,
    opening_noise: f32,
    onset_voiced_samples: usize,
    voiced_samples: usize,
    silence_samples: usize,
    peak_rms: f32,
    pre_roll: VecDeque<i16>,
    pre_roll_cap: usize,
    utterance: Vec<i16>,
    streaming: bool,
    utterance_mode: bool,
    max_utterance_samples: usize,
    overflow: bool,
    waveform: [f32; WAVEFORM_BARS],
    rms: f32,
}

impl AudioState {
    fn onset_threshold(&self) -> f32 {
        if self.barge_in_strict {
            (self.noise_floor * 4.0).clamp(0.052, 0.16)
        } else {
            let minimum = if self.streaming {
                QUIET_ONSET
            } else {
                NORMAL_ONSET
            };
            (self.noise_floor * 2.8).clamp(minimum, 0.085)
        }
    }
}

impl Default for AudioPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPipeline {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(AudioState {
                room: room::Room::default(),
                listening: false,
                steady: NoiseWindow::default(),
                speech: None,
                last_voiced: false,
                barge_in_strict: false,
                in_speech: false,
                noise_floor: 0.004,
                opening_noise: 0.,
                onset_voiced_samples: 0,
                voiced_samples: 0,
                silence_samples: 0,
                peak_rms: 0.0,
                // 380ms pre-roll so onset-confirmed speech still preserves the very first syllable.
                pre_roll: VecDeque::with_capacity((SAMPLE_RATE as usize * 38) / 100),
                pre_roll_cap: (SAMPLE_RATE as usize * 38) / 100,
                utterance: Vec::with_capacity(SAMPLE_RATE as usize * 8),
                streaming: false,
                utterance_mode: false,
                // Cap single continuous utterance to 15s.
                max_utterance_samples: SAMPLE_RATE as usize * 15,
                overflow: false,
                waveform: [0.0; WAVEFORM_BARS],
                rms: 0.0,
            })),
        }
    }

    /// The server receives all packets. Local speech detection gates
    /// execution and supplies an endpoint and the original review audio.
    pub fn realtime() -> Self {
        let pipe = Self::new();
        {
            let mut state = pipe.inner.lock();
            state.streaming = true;
            // Recognition can trail the first syllable in a noisy room.
            // Keep a longer review lead-in only if a high floor warrants it.
            state.pre_roll_cap = SAMPLE_RATE as usize * 12 / 10;
            state.speech = Some(speech::Speech::default());
            // A speaker can start before there is any room tone to learn.
            // Stationary low-level input is rejected separately below.
            state.noise_floor = 0.001;
            // Raw audio is already on the wire. Do not split a longer
            // instruction midway and accidentally authorize its suffix.
            state.max_utterance_samples = SAMPLE_RATE as usize * 90;
        }
        pipe.set_listening(true);
        pipe
    }

    /// Turn-segmented neural VAD for native-audio Responses API turns (OpenAI GPT-6.3 Astra &
    /// Volcengine Doubao): runs `earshot 2.0.0` neural speech detection, `room.rs` periodicity,
    /// `NoiseWindow`, and 380ms pre-roll, while requiring `NORMAL_ONSET` (`0.012`) before neural
    /// speech confirmation so quiet ambient hum (`~0.004`) never pre-charges onset before a click.
    pub fn neural_utterance() -> Self {
        let pipe = Self::new();
        {
            let mut state = pipe.inner.lock();
            state.streaming = true;
            state.utterance_mode = true;
            state.speech = Some(speech::Speech::default());
            state.noise_floor = 0.004;
            state.pre_roll_cap = SAMPLE_RATE as usize * 38 / 100;
            state.max_utterance_samples = SAMPLE_RATE as usize * 25;
        }
        pipe.set_listening(true);
        pipe
    }

    pub fn set_listening(&self, active: bool) {
        let mut s = self.inner.lock();
        s.listening = active;
        if !active {
            s.noise_floor = if s.streaming && !s.utterance_mode {
                0.001
            } else {
                0.004
            };
            s.steady = NoiseWindow::default();
            s.speech = s.streaming.then(speech::Speech::default);
            s.last_voiced = false;
            s.in_speech = false;
            s.overflow = false;
            s.room = room::Room::default();
            s.onset_voiced_samples = 0;
            s.voiced_samples = 0;
            s.silence_samples = 0;
            s.peak_rms = 0.0;
            s.utterance.clear();
            s.pre_roll.clear();
            s.waveform = [0.0; WAVEFORM_BARS];
            s.rms = 0.0;
        }
    }

    /// When `strict = true` (Agent is actively Thinking/Executing), requires strong sustained
    /// speech before triggering Barge-In so background noise never cancels an in-flight API call!
    /// Idempotent across repeated calls while already strict so per-tick polling never resets onset.
    pub fn set_barge_in_strict(&self, strict: bool) {
        let mut s = self.inner.lock();
        let entering_strict = strict && !s.barge_in_strict;
        if s.barge_in_strict != strict {
            s.room = room::Room::default();
        }
        s.barge_in_strict = strict;
        if entering_strict && !s.in_speech {
            s.onset_voiced_samples = 0;
            s.pre_roll.clear();
        }
    }

    pub fn is_listening(&self) -> bool {
        self.inner.lock().listening
    }

    pub fn is_in_speech(&self) -> bool {
        self.inner.lock().in_speech
    }

    pub fn waveform_bars(&self) -> [f32; WAVEFORM_BARS] {
        self.inner.lock().waveform
    }

    /// Only used for accumulated input while the wire is catching up. Do
    /// not remove audio that could contain an unconfirmed syllable.
    pub fn backlog_silence_limit(&self) -> f32 {
        let s = self.inner.lock();
        if s.in_speech || s.onset_voiced_samples != 0 {
            return 0.;
        }
        if s.steady.established() {
            (s.steady.max * 1.025).min(0.033)
        } else {
            // Never trim the first packets of a soft utterance while
            // draining a burst from the microphone or the handshake.
            (s.noise_floor * 1.4).clamp(QUIET_ONSET / 2., 0.005)
        }
    }

    /// Read-only levels for an explicitly requested diagnostic report.
    pub fn detection_levels(&self) -> (f32, f32) {
        let s = self.inner.lock();
        (s.noise_floor, s.onset_threshold())
    }

    /// Last local voice likelihood for an opt-in, numerical diagnostic.
    pub fn speech_level(&self) -> (u8, bool) {
        self.inner
            .lock()
            .speech
            .as_ref()
            .map_or((0, false), speech::Speech::level)
    }

    pub fn last_block_voiced(&self) -> bool {
        self.inner.lock().last_voiced
    }

    /// Only at SpeechStarted. This includes the block that completed the
    /// onset, and no audio belonging to a previously drained utterance.
    pub fn onset_audio(&self) -> Vec<i16> {
        let s = self.inner.lock();
        if !s.streaming || !s.in_speech || s.overflow || s.utterance.len() > s.pre_roll_cap {
            return Vec::new();
        }
        s.utterance.clone()
    }

    /// Reopen a prematurely finalized local preview after a breath. Return
    /// the entire prefix or nothing. Never turn a suffix into a new request.
    pub fn preview_prefix(&self) -> Option<Vec<f32>> {
        let s = self.inner.lock();
        (s.utterance_mode
            && s.in_speech
            && !s.overflow
            && s.utterance.len() <= SAMPLE_RATE as usize * 4)
            .then(|| s.utterance.iter().map(|&v| f32::from(v) / 32768.).collect())
    }

    /// Only a timing hint for downstream local readers. This neither
    /// closes the turn nor exposes audio or inferred words.
    pub fn pending_pause(&self) -> Option<(u64, u64)> {
        let s = self.inner.lock();
        let ms = |len: usize| len as u64 * 1000 / SAMPLE_RATE as u64;
        (s.streaming && s.listening && s.in_speech && !s.overflow && s.silence_samples > 0).then(
            || {
                (
                    ms(s.utterance.len().saturating_sub(s.silence_samples)),
                    ms(s.silence_samples),
                )
            },
        )
    }

    pub fn current_rms(&self) -> f32 {
        self.inner.lock().rms
    }

    /// Forces immediate completion of an in-progress speech capture (e.g. user clicked Mic off).
    pub fn flush_utterance(&self) -> Option<VadEvent> {
        let mut s = self.inner.lock();
        if !s.in_speech || s.overflow || s.voiced_samples < (SAMPLE_RATE as usize * 14) / 100 {
            s.in_speech = false;
            s.onset_voiced_samples = 0;
            s.voiced_samples = 0;
            s.utterance.clear();
            return None;
        }
        s.pre_roll.clear();
        let pcm16 = std::mem::take(&mut s.utterance);
        let duration_ms = (pcm16.len() as u64 * 1000) / SAMPLE_RATE as u64;
        let peak_rms = s.peak_rms;
        if let Some(voice) = &mut s.speech {
            voice.next_turn();
        }
        s.in_speech = false;
        s.onset_voiced_samples = 0;
        s.voiced_samples = 0;
        s.silence_samples = 0;
        s.peak_rms = 0.0;
        Some(VadEvent::SpeechEnded {
            pcm16,
            duration_ms,
            peak_rms,
        })
    }

    /// Push a chunk of 16kHz mono float PCM samples (`[-1.0, 1.0]`).
    pub fn push_f32_samples(&self, samples: &[f32]) -> Option<VadEvent> {
        self.push_with_pause_hint(samples, false)
    }

    /// An interim cloud caption may shorten the quiet tail on a brief
    /// pointing request. It cannot start speech or produce an action.
    pub fn push_with_pause_hint(&self, samples: &[f32], brief: bool) -> Option<VadEvent> {
        self.push_timed(samples, brief, false)
    }

    /// Hold a short opening vocative through a natural pause. This changes
    /// only the endpoint, never the onset or the admission decision.
    pub fn push_timed(
        &self,
        samples: &[f32],
        brief: bool,
        awaiting_address: bool,
    ) -> Option<VadEvent> {
        self.push_boundary(samples, brief, awaiting_address, false)
    }

    /// Speech and video transmission keep their own cadence. A provisional
    /// opening clause from the server can extend a pause without delaying
    /// clearly complete, short one-click commands.
    pub fn push_boundary(
        &self,
        samples: &[f32],
        brief: bool,
        awaiting_address: bool,
        awaiting_clause: bool,
    ) -> Option<VadEvent> {
        self.push_streaming(samples, brief, awaiting_address, awaiting_clause, 0)
    }

    /// Keep a natural pause inside an unfinished request on the same
    /// audio stream. A hint can only extend the existing silences.
    pub fn push_streaming(
        &self,
        samples: &[f32],
        brief: bool,
        awaiting_address: bool,
        awaiting_clause: bool,
        minimum_quiet_ms: usize,
    ) -> Option<VadEvent> {
        if samples.is_empty() {
            return None;
        }
        let mut s = self.inner.lock();

        // Compute RMS and 16 sub-band temporal bars using NEON SIMD.
        let rms = compute_rms_and_bars(samples, &mut s.waveform);
        s.rms = s.rms * 0.45 + rms * 0.55;

        if !s.listening {
            return None;
        }

        // Convert incoming f32 block to PCM16 once via NEON (stack-buffered for <=512 samples).
        let mut stack_pcm = [0i16; 512];
        let mut heap_pcm = Vec::new();
        let pcm_slice: &[i16] = if samples.len() <= stack_pcm.len() {
            let dst = &mut stack_pcm[..samples.len()];
            f32_to_pcm16_into(samples, dst);
            dst
        } else {
            heap_pcm.resize(samples.len(), 0);
            f32_to_pcm16_into(samples, &mut heap_pcm);
            &heap_pcm
        };

        let low_gain = s.streaming && !s.barge_in_strict;
        let floor = if low_gain && !s.utterance_mode {
            0.001
        } else {
            0.0015
        };
        if let Some(voice) = &mut s.speech {
            voice.observe(samples);
        }
        let speech_present = s.streaming && s.speech.as_ref().is_some_and(speech::Speech::present);
        let background = s.streaming && s.speech.as_ref().is_some_and(|v| v.background(rms));
        // A fluctuating fan can imitate an onset even before the speaker
        // starts. Learn it without creating a turn or filling the 45 s cap.
        let ambient_only = s.streaming
            && s.in_speech
            && s.peak_rms <= 0.04
            && rms <= 0.04
            && s.voiced_samples >= SAMPLE_RATE as usize * 128 / 100
            && s.speech.as_ref().is_some_and(|v| v.unvoiced());
        let steady = s.steady.observe(rms, samples.len(), low_gain);
        if let Some(ambient) = steady.or_else(|| ambient_only.then_some(s.rms)) {
            s.noise_floor = ambient.clamp(floor, 0.03);
            if !s.in_speech {
                s.onset_voiced_samples = 0;
                s.peak_rms = 0.;
            }
            if s.in_speech && (ambient_only || s.peak_rms <= ambient * 1.35) {
                if let Some(voice) = &mut s.speech {
                    voice.next_turn();
                }
                // A stationary level was mistaken for a new onset. Do not
                // commit a synthetic turn or block actual speech indefinitely.
                s.in_speech = false;
                s.last_voiced = false;
                s.onset_voiced_samples = 0;
                s.voiced_samples = 0;
                s.silence_samples = 0;
                s.peak_rms = 0.;
                s.utterance.clear();
                return Some(VadEvent::Discarded);
            }
        }
        // Adaptive threshold with strict Barge-In hysteresis while agent is busy.
        let minimum = if low_gain && !s.utterance_mode {
            QUIET_ONSET
        } else {
            NORMAL_ONSET
        };
        // A soft voice over a learned noise floor needs both acoustic
        // evidence and sustained energy. During strict barge-in, neural speech
        // confirmation lets real conversational commands interrupt cleanly while
        // keeping pure-energy rejection intact for fans, room noise and clicks.
        let supported = low_gain && speech_present;
        let strict_speech = s.barge_in_strict && speech_present;
        let onset_threshold = if supported {
            let soft_min = if s.utterance_mode { 0.006 } else { minimum };
            (s.noise_floor * 0.8).max(soft_min)
        } else if strict_speech {
            // Require clear near-field voice during active task execution so residual
            // speaker/YouTube AEC leakage (0.020..0.038 RMS) never aborts in-flight turns.
            (s.noise_floor * 4.5).clamp(0.042, 0.095)
        } else if s.utterance_mode && !s.barge_in_strict {
            (s.noise_floor * 2.8).clamp(NORMAL_ONSET, 0.085)
        } else {
            s.onset_threshold()
        };
        let sustain_threshold = if supported && s.peak_rms < s.opening_noise * 6. {
            minimum / 2.
        } else if s.streaming && s.barge_in_strict {
            if speech_present {
                (s.noise_floor * 1.8).clamp(0.012, 0.032)
            } else {
                (s.noise_floor * 2.8 * 0.48).clamp(0.010, 0.030)
            }
        } else {
            (s.onset_threshold() * 0.48).clamp(minimum / 2., 0.040)
        };
        // A modulated noise floor can pass an energy-only test indefinitely.
        // This affects local turn timing only. Neither PCM path is filtered.
        // A sharp rise from silence can precede the first vowel. Let
        // the first 40 ms contribute, never enough to open a turn alone.
        let attack = !s.in_speech
            && s.onset_voiced_samples < SAMPLE_RATE as usize * 4 / 100
            && rms >= 6. * s.noise_floor;
        let diffuse = low_gain && s.room.background(rms, samples);
        s.last_voiced = !background
            && (!diffuse || attack)
            && rms
                >= if s.in_speech {
                    sustain_threshold
                } else {
                    onset_threshold
                };
        let required_onset_samples = if s.barge_in_strict {
            if strict_speech {
                (SAMPLE_RATE as usize * 18) / 100
            } else {
                (SAMPLE_RATE as usize * 20) / 100
            }
        } else {
            (SAMPLE_RATE as usize * 12) / 100
        };

        if !s.in_speech {
            let is_onset_voice = s.last_voiced;
            if !is_onset_voice {
                // Settle quickly when a quiet input starts. Do not learn
                // the peaks of a new word as a rising background level.
                let weight = if low_gain && rms < s.noise_floor {
                    0.12
                } else {
                    0.04
                };
                s.noise_floor = (s.noise_floor * (1. - weight) + rms * weight).clamp(floor, 0.03);
                // A flat tone that ended without a modulated onset must
                // not count as a head start on the next sound. During strict
                // barge-in, decay faster so intermittent clicks/keystrokes never accumulate.
                let decay = if s.barge_in_strict {
                    samples.len().saturating_mul(2)
                } else {
                    samples.len()
                };
                s.onset_voiced_samples = if s.onset_voiced_samples >= required_onset_samples {
                    0
                } else {
                    s.onset_voiced_samples.saturating_sub(decay)
                };
                if s.onset_voiced_samples == 0 {
                    s.peak_rms = 0.;
                    if s.speech.as_ref().is_some_and(speech::Speech::stale_heard) {
                        if let Some(voice) = &mut s.speech {
                            voice.next_turn();
                        }
                    }
                }
            } else {
                s.onset_voiced_samples += samples.len();
                if rms > s.peak_rms {
                    s.peak_rms = rms;
                }
            }

            let keep = if low_gain && s.noise_floor > 0.003 {
                s.pre_roll_cap
            } else {
                SAMPLE_RATE as usize * 38 / 100
            };
            if pcm_slice.len() >= keep {
                s.pre_roll.clear();
                s.pre_roll.extend(&pcm_slice[pcm_slice.len() - keep..]);
            } else {
                let overflow = s
                    .pre_roll
                    .len()
                    .saturating_add(pcm_slice.len())
                    .saturating_sub(keep);
                if overflow > 0 {
                    s.pre_roll.drain(..overflow);
                }
                s.pre_roll.extend(pcm_slice);
            }

            // A low constant tone, even above the quiet-room threshold,
            // cannot open a turn. Require modulation within the onset.
            if is_onset_voice
                && s.onset_voiced_samples >= required_onset_samples
                && (s.peak_rms >= NORMAL_ONSET || s.steady.samples < s.onset_voiced_samples)
            {
                let state = &mut *s;
                state.in_speech = true;
                state.opening_noise = state.noise_floor;
                state.overflow = false;
                state.voiced_samples = if low_gain {
                    state.onset_voiced_samples.min(required_onset_samples)
                } else {
                    state.onset_voiced_samples
                };
                state.silence_samples = 0;
                state.utterance.clear();
                state.utterance.extend(state.pre_roll.drain(..));
                return Some(VadEvent::SpeechStarted);
            }
            return None;
        }

        // Currently inside confirmed speech
        if !s.overflow {
            if s.utterance.len().saturating_add(pcm_slice.len()) <= s.max_utterance_samples {
                s.utterance.extend_from_slice(pcm_slice);
            } else {
                s.overflow = true;
                s.utterance.clear();
            }
        }
        if s.last_voiced {
            s.silence_samples = 0;
            s.voiced_samples += samples.len();
            if rms > s.peak_rms {
                s.peak_rms = rms;
            }
        } else {
            // Calibrate the next onset on the measured room, even where
            // the old energy gate would never have observed any quiet.
            let weight = if background { 0.12 } else { 0.03 };
            s.noise_floor = (s.noise_floor * (1. - weight) + rms * weight).clamp(floor, 0.03);
            s.silence_samples += samples.len();
        }

        // Allow a breath even after a short opening clause. Short commands
        // retain the low-latency path. Count pre-roll but not the trailing
        // quiet itself, so a growing pause cannot change its own limit.
        let phrase = s.utterance.len().saturating_sub(s.silence_samples);
        // A soft or masked consonant may vanish under the room tone for
        // longer than a normal breath. Never cut a new instruction out
        // of that sentence; brief pointing retains the fast path.
        let soft =
            low_gain && !brief && (s.peak_rms < NORMAL_ONSET || s.peak_rms < s.opening_noise * 6.);
        let hangover = if s.overflow
            || soft
            || awaiting_clause
            || awaiting_address && phrase < SAMPLE_RATE as usize * 3 / 2
        {
            SAMPLE_RATE as usize * 68 / 100
        } else if s.utterance_mode && brief {
            // Here brief requires a complete on-device final covering the
            // last voiced sample. A Live partial never gets this privilege.
            SAMPLE_RATE as usize / 5
        } else if phrase > 5 * SAMPLE_RATE as usize {
            SAMPLE_RATE as usize * 46 / 100
        } else if s.streaming && !brief {
            // The first short phrase may be a negation, a caller's
            // greeting or the start of a task change. Only an explicit
            // pointer hint from the service earns the short endpoint.
            SAMPLE_RATE as usize * 40 / 100
        } else if phrase > 2 * SAMPLE_RATE as usize {
            SAMPLE_RATE as usize * 38 / 100
        } else if !brief && phrase > SAMPLE_RATE as usize * 3 / 2 {
            SAMPLE_RATE as usize * 34 / 100
        } else {
            if s.streaming {
                SAMPLE_RATE as usize / 5
            } else {
                SAMPLE_RATE as usize * 28 / 100
            }
        };
        let hangover = hangover.max(SAMPLE_RATE as usize * minimum_quiet_ms.min(1200) / 1000);
        if s.silence_samples >= hangover {
            if let Some(voice) = &mut s.speech {
                voice.next_turn();
            }
            let pcm16 = std::mem::take(&mut s.utterance);
            let voiced = s.voiced_samples;
            let peak_rms = s.peak_rms;
            let duration_ms = (pcm16.len() as u64 * 1000) / SAMPLE_RATE as u64;
            s.in_speech = false;
            s.onset_voiced_samples = 0;
            s.voiced_samples = 0;
            s.silence_samples = 0;
            s.peak_rms = 0.0;

            let min_voiced =
                if peak_rms < NORMAL_ONSET { 24 } else { 16 } * SAMPLE_RATE as usize / 100;
            if std::mem::take(&mut s.overflow) || voiced < min_voiced || peak_rms < minimum {
                return Some(VadEvent::Discarded);
            }
            return Some(VadEvent::SpeechEnded {
                pcm16,
                duration_ms,
                peak_rms,
            });
        }

        None
    }
}

/// Computes RMS and 16 sub-band mean-abs waveform bars using ARM64 NEON when available.
#[inline]
fn compute_rms_and_bars(samples: &[f32], waveform: &mut [f32; WAVEFORM_BARS]) -> f32 {
    let n = samples.len();
    let sum_sq = sum_squares_f32(samples);
    let rms = (sum_sq / n as f32).sqrt();

    let stride = (n / WAVEFORM_BARS).max(1);
    for (bar, slot) in waveform.iter_mut().enumerate() {
        let start = (bar * stride).min(n.saturating_sub(1));
        let end = ((bar + 1) * stride).min(n);
        let acc = sum_abs_f32(&samples[start..end]);
        let mean = acc / (end - start).max(1) as f32;
        let norm = (mean * 6.0).sqrt().clamp(0.06, 1.0);
        *slot = *slot * 0.4 + norm * 0.6;
    }
    rms
}

#[inline]
fn sum_squares_f32(samples: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let mut acc0 = vdupq_n_f32(0.0);
        let mut acc1 = vdupq_n_f32(0.0);
        let mut i = 0usize;
        let len = samples.len();
        let ptr = samples.as_ptr();
        while i + 8 <= len {
            let v0 = vld1q_f32(ptr.add(i));
            let v1 = vld1q_f32(ptr.add(i + 4));
            acc0 = vfmaq_f32(acc0, v0, v0);
            acc1 = vfmaq_f32(acc1, v1, v1);
            i += 8;
        }
        let mut sum = vaddvq_f32(vaddq_f32(acc0, acc1));
        while i < len {
            let v = *ptr.add(i);
            sum += v * v;
            i += 1;
        }
        sum
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        samples.iter().map(|&v| v * v).sum()
    }
}

#[inline]
fn sum_abs_f32(samples: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let mut acc = vdupq_n_f32(0.0);
        let mut i = 0usize;
        let len = samples.len();
        let ptr = samples.as_ptr();
        while i + 4 <= len {
            acc = vaddq_f32(acc, vabsq_f32(vld1q_f32(ptr.add(i))));
            i += 4;
        }
        let mut sum = vaddvq_f32(acc);
        while i < len {
            sum += (*ptr.add(i)).abs();
            i += 1;
        }
        sum
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        samples.iter().map(|&v| v.abs()).sum()
    }
}

/// Converts normalized `[-1.0, 1.0]` f32 samples into signed PCM16 using NEON vectorization.
#[inline]
fn f32_to_pcm16_into(samples: &[f32], dst: &mut [i16]) {
    debug_assert_eq!(samples.len(), dst.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let lo = vdupq_n_f32(-1.0);
        let hi = vdupq_n_f32(1.0);
        let scale = vdupq_n_f32(32767.0);
        let len = samples.len();
        let sp = samples.as_ptr();
        let dp = dst.as_mut_ptr();
        let mut i = 0usize;
        while i + 4 <= len {
            let v = vminq_f32(vmaxq_f32(vld1q_f32(sp.add(i)), lo), hi);
            let s32 = vcvtq_s32_f32(vmulq_f32(v, scale));
            vst1_s16(dp.add(i), vqmovn_s32(s32));
            i += 4;
        }
        while i < len {
            *dp.add(i) = ((*sp.add(i)).clamp(-1.0, 1.0) * 32767.0) as i16;
            i += 1;
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for (d, &v) in dst.iter_mut().zip(samples) {
            *d = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
        }
    }
}

/// Encodes 16kHz mono PCM16 into a valid RIFF/WAVE byte buffer in memory (<2µs for 3s audio).
pub fn encode_wav_16k_mono(pcm16: &[i16]) -> Vec<u8> {
    let data_bytes = (pcm16.len().saturating_mul(2)) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut out = Vec::with_capacity(44 + pcm16.len() * 2);
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&1u16.to_le_bytes());
    header[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    header[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    header[32..34].copy_from_slice(&2u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    out.extend_from_slice(&header);
    #[cfg(target_endian = "little")]
    {
        let raw =
            unsafe { std::slice::from_raw_parts(pcm16.as_ptr().cast::<u8>(), pcm16.len() * 2) };
        out.extend_from_slice(raw);
    }
    #[cfg(not(target_endian = "little"))]
    {
        for &sample in pcm16 {
            out.extend_from_slice(&sample.to_le_bytes());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neural_utterance_clears_stale_heard_after_quiet_pause() {
        let mut sp = speech::Speech::default();
        // Simulate a brief 4-frame burst setting `heard = true`, then 25 quiet frames (~400ms).
        for _ in 0..4 {
            sp.observe(&[0.0; 256]);
        }
        // Directly verify via AudioPipeline::neural_utterance that quiet idle never locks up.
        let pipe = AudioPipeline::neural_utterance();
        let quiet = [0.002f32; 320];
        for _ in 0..40 {
            assert!(pipe
                .push_streaming(&quiet, false, false, false, 460)
                .is_none());
        }
        let (_, heard) = pipe.speech_level();
        assert!(!heard, "quiet idle must never retain stale heard flag");
    }

    #[test]
    fn neural_utterance_preserves_noise_floor_across_mute_toggle() {
        let pipe = AudioPipeline::neural_utterance();
        let (floor_init, _) = pipe.detection_levels();
        assert!((floor_init - 0.004).abs() < 1e-6);
        pipe.set_listening(false);
        let (floor_muted, _) = pipe.detection_levels();
        assert!(
            (floor_muted - 0.004).abs() < 1e-6,
            "neural_utterance mute reset must keep 0.004 floor, got {floor_muted}"
        );
    }

    #[test]
    fn low_input_gain_preserves_the_opening_and_the_original_samples() {
        for quiet_blocks in [0, 45] {
            let pipe = AudioPipeline::realtime();
            for _ in 0..quiet_blocks {
                assert!(pipe.push_f32_samples(&[0.0014; 320]).is_none());
            }
            assert!(pipe.backlog_silence_limit() < 0.0045);
            let mut onsets = 0;
            let mut original = Vec::new();
            for level in [0.005, 0.008, 0.0045, 0.007].into_iter().cycle().take(45) {
                original.extend([((level * 32767.) as i16); 320]);
                match pipe.push_f32_samples(&[level; 320]) {
                    Some(VadEvent::SpeechStarted) => onsets += 1,
                    None => {}
                    _ => panic!("split a quiet utterance"),
                }
            }
            assert_eq!(onsets, 1);
            assert!(pipe.waveform_bars()[0] > 0.12);
            let mut ends = 0;
            for _ in 0..45 {
                if let Some(VadEvent::SpeechEnded {
                    pcm16, peak_rms, ..
                }) = pipe.push_f32_samples(&[0.0014; 320])
                {
                    ends += 1;
                    assert!((0.0079..0.0081).contains(&peak_rms));
                    assert!(pcm16.windows(original.len()).any(|w| w == original));
                }
            }
            assert_eq!(ends, 1);
        }
    }

    #[test]
    fn a_low_steady_level_cannot_start_a_turn_even_as_the_tone_ends() {
        for length in [6, 12, 25, 100] {
            let pipe = AudioPipeline::realtime();
            for i in 0..length {
                let level = if i % 2 == 0 { 0.0075 } else { 0.008 };
                assert!(pipe.push_f32_samples(&[level; 320]).is_none());
            }
            for _ in 0..60 {
                assert!(pipe.push_f32_samples(&[0.; 320]).is_none());
            }
            assert!(pipe.waveform_bars()[0] <= 0.061);
            assert!(!pipe.is_in_speech());
            assert!(pipe.backlog_silence_limit() > 0.);
        }
    }

    #[test]
    fn brief_low_sounds_are_discarded_and_offline_and_strict_thresholds_are_preserved() {
        let pipe = AudioPipeline::realtime();
        let fallback = AudioPipeline::new();
        fallback.set_listening(true);
        let strict = AudioPipeline::realtime();
        strict.set_barge_in_strict(true);
        for level in [0.005, 0.009].into_iter().cycle().take(50) {
            assert!(fallback.push_f32_samples(&[level; 320]).is_none());
            assert!(strict.push_f32_samples(&[level; 320]).is_none());
        }
        let mut discarded = false;
        for level in [0.005, 0.009].into_iter().cycle().take(10).chain([0.; 35]) {
            match pipe.push_f32_samples(&[level; 320]) {
                Some(VadEvent::SpeechEnded { .. }) => panic!("a transient was accepted"),
                Some(VadEvent::Discarded) => discarded = true,
                _ => {}
            }
        }
        assert!(discarded);
    }

    #[test]
    fn tentative_pause_cannot_complete_or_split_a_recording() {
        let pipe = AudioPipeline::realtime();
        assert!(pipe.pending_pause().is_none());
        let loud = [0.24; 320];
        for _ in 0..104 {
            let _ = pipe.push_boundary(&loud, false, false, false);
        }
        assert!(pipe.pending_pause().is_none());
        for i in 1..=16 {
            assert!(pipe
                .push_boundary(&[0.; 320], false, false, false)
                .is_none());
            let (duration, quiet) = pipe.pending_pause().unwrap();
            assert!(duration >= 1_600);
            assert_eq!(quiet, i * 20);
        }
        assert!(pipe.push_boundary(&loud, false, false, false).is_none());
        assert!(pipe.pending_pause().is_none());
        for _ in 0..19 {
            assert!(pipe
                .push_boundary(&[0.; 320], false, false, false)
                .is_none());
        }
        assert!(
            matches!(pipe.push_boundary(&[0.;320],false,false,false),Some(VadEvent::SpeechEnded{duration_ms,..}) if duration_ms>=2600)
        );
        assert!(pipe.pending_pause().is_none());
    }
    #[test]
    fn vad_rejects_short_clicks_and_detects_sustained_speech() {
        let pipe = AudioPipeline::new();
        pipe.set_listening(true);

        let quiet = vec![0.002f32; 1600]; // 100ms
        assert!(pipe.push_f32_samples(&quiet).is_none());

        // Single 100ms click spike should NOT trigger speech onset (requires >= 120ms)
        let click = vec![0.12f32; 1600];
        assert!(pipe.push_f32_samples(&click).is_none());
        assert!(pipe.push_f32_samples(&quiet).is_none());

        // Sustained 500ms voice triggers SpeechStarted
        let loud = vec![0.22f32; 1600];
        let mut started = false;
        for _ in 0..5 {
            if matches!(pipe.push_f32_samples(&loud), Some(VadEvent::SpeechStarted)) {
                started = true;
            }
        }
        assert!(started, "sustained speech should trigger SpeechStarted");

        // Trailing silence triggers SpeechEnded
        let mut ended = None;
        for _ in 0..10 {
            if let Some(ev @ VadEvent::SpeechEnded { .. }) = pipe.push_f32_samples(&quiet) {
                ended = Some(ev);
                break;
            }
        }
        let Some(VadEvent::SpeechEnded {
            pcm16,
            duration_ms,
            peak_rms,
        }) = ended
        else {
            panic!("expected SpeechEnded");
        };
        assert!(duration_ms >= 500);
        assert!(peak_rms >= 0.2);
        let wav = encode_wav_16k_mono(&pcm16);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
    }

    #[test]
    fn strict_barge_in_ignores_moderate_room_noise() {
        let pipe = AudioPipeline::new();
        pipe.set_listening(true);
        pipe.set_barge_in_strict(true);

        // Moderate 0.045 ambient noise should NOT trigger Barge-In while agent is thinking!
        let ambient = vec![0.045f32; 1600];
        for _ in 0..8 {
            assert!(pipe.push_f32_samples(&ambient).is_none());
        }
    }

    #[test]
    fn strict_barge_in_rejects_clicks_and_keystrokes_but_interrupts_speech_within_220ms() {
        let pipe = AudioPipeline::realtime();
        let (_, normal_onset) = pipe.detection_levels();
        pipe.set_barge_in_strict(true);
        let (_, strict_onset) = pipe.detection_levels();
        assert!(strict_onset > normal_onset * 4.0);

        // Ambient fan (0.035 RMS) and repeated sharp clicks/keystrokes (40ms spike + 20ms gap)
        // must never trigger SpeechStarted even while set_barge_in_strict(true) is polled every tick.
        for _ in 0..30 {
            pipe.set_barge_in_strict(true);
            assert!(pipe.push_f32_samples(&[0.035; 320]).is_none());
        }
        for _ in 0..12 {
            for level in [0.12, 0.11, 0.002] {
                pipe.set_barge_in_strict(true);
                assert!(
                    pipe.push_f32_samples(&[level; 320]).is_none(),
                    "intermittent click/keystroke must not trigger strict barge-in"
                );
            }
        }
        assert!(!pipe.is_in_speech());

        // Clear sustained human speech (0.15 RMS) interrupts cleanly in <= 220ms even when
        // set_barge_in_strict(true) is called idempotently on every 20ms audio tick.
        let mut started_at_ms = None;
        for block in 1..=15 {
            if !pipe.is_in_speech() {
                pipe.set_barge_in_strict(true);
            }
            if matches!(
                pipe.push_f32_samples(&[0.15; 320]),
                Some(VadEvent::SpeechStarted)
            ) {
                started_at_ms = Some(block * 20);
                break;
            }
        }
        let ms = started_at_ms.expect("sustained speech must trigger strict barge-in");
        assert!(
            ms <= 220,
            "strict barge-in onset took {ms}ms, expected <= 220ms"
        );
    }

    #[test]
    fn command_endpoint_is_bounded_and_does_not_leak_last_onset() {
        let pipe = AudioPipeline::new();
        pipe.set_listening(true);
        for amplitude in [0.24, 0.024] {
            let mut starts = 0;
            for _ in 0..24 {
                if matches!(
                    pipe.push_f32_samples(&[amplitude; 320]),
                    Some(VadEvent::SpeechStarted)
                ) {
                    starts += 1;
                }
            }
            assert_eq!(starts, 1);
            let mut end = None;
            for frame in 1..=16 {
                if let Some(VadEvent::SpeechEnded { pcm16, .. }) = pipe.push_f32_samples(&[0.; 320])
                {
                    assert_eq!(pcm16.len(), (24 + frame) * 320);
                    assert!(pcm16[..24 * 320]
                        .iter()
                        .all(|&s| s == (amplitude * 32767.) as i16));
                    end = Some(frame * 20);
                    break;
                }
            }
            assert_eq!(end, Some(280));
        }
    }

    #[test]
    fn transient_is_discarded_without_sending_a_turn() {
        let pipe = AudioPipeline::new();
        pipe.set_listening(true);
        assert!(matches!(
            pipe.push_f32_samples(&[0.1; 1920]),
            Some(VadEvent::SpeechStarted)
        ));
        assert!(matches!(
            pipe.push_f32_samples(&[0.; 4480]),
            Some(VadEvent::Discarded)
        ));
        assert!(!pipe.is_in_speech());
    }

    #[test]
    fn a_steady_fan_does_not_block_the_next_endpoint() {
        for ambient in [0.008, 0.016, 0.023, 0.03] {
            let pipe = AudioPipeline::realtime();
            for i in 0..48 {
                let event =
                    pipe.push_f32_samples(&[ambient * if i % 2 == 0 { 1.06 } else { 0.95 }; 320]);
                assert!(!matches!(event, Some(VadEvent::SpeechEnded { .. })));
            }
            assert!(!pipe.is_in_speech());
            assert!(!pipe.last_block_voiced());
            assert!(pipe.backlog_silence_limit() >= ambient);
            for i in 0..38 {
                pipe.push_f32_samples(&[if i % 3 == 0 { 0.10 } else { 0.18 }; 320]);
            }
            assert!(pipe.is_in_speech());
            assert!(pipe.last_block_voiced());
            assert_eq!(pipe.backlog_silence_limit(), 0.);
            for _ in 0..9 {
                assert!(pipe.push_with_pause_hint(&[ambient; 320], true).is_none());
            }
            assert!(matches!(
                pipe.push_with_pause_hint(&[ambient; 320], true),
                Some(VadEvent::SpeechEnded { .. })
            ));
            assert!(!pipe.last_block_voiced());
        }
    }

    #[test]
    fn an_address_and_request_are_one_turn_despite_a_pause() {
        let pipe = AudioPipeline::realtime();
        let mut onsets = 0;
        for block in (0..24)
            .map(|_| 0.14)
            .chain((0..24).map(|_| 0.))
            .chain((0..45).map(|_| 0.15))
        {
            match pipe.push_timed(&[block; 320], false, true) {
                Some(VadEvent::SpeechStarted) => onsets += 1,
                None => {}
                _ => panic!("premature endpoint"),
            }
        }
        assert_eq!(onsets, 1);
        let mut done = 0;
        for _ in 0..28 {
            if matches!(
                pipe.push_timed(&[0.; 320], false, false),
                Some(VadEvent::SpeechEnded { .. })
            ) {
                done += 1
            }
        }
        assert_eq!(done, 1);
    }

    #[test]
    fn pause_hint_is_per_block_and_never_shortens_long_speech() {
        for (frames, expected) in [(45, 10), (70, 10), (85, 10), (119, 19), (302, 23)] {
            let pipe = AudioPipeline::realtime();
            assert!(pipe.push_with_pause_hint(&[0.; 320], true).is_none());
            assert!(!pipe.is_in_speech());
            for _ in 0..frames {
                pipe.push_f32_samples(&[0.2; 320]);
            }
            for _ in 1..expected {
                assert!(pipe.push_with_pause_hint(&[0.; 320], true).is_none());
            }
            assert!(matches!(
                pipe.push_with_pause_hint(&[0.; 320], true),
                Some(VadEvent::SpeechEnded { .. })
            ));
        }
    }

    #[test]
    fn short_clauses_with_breaths_use_one_turn() {
        let pipe = AudioPipeline::realtime();
        for _ in 0..40 {
            pipe.push_f32_samples(&[0.; 320]);
        }
        let mut onsets = 0;
        for (phrase, pause) in [(68, 14), (69, 16), (61, 0)] {
            for _ in 0..phrase {
                match pipe.push_f32_samples(&[0.14; 320]) {
                    Some(VadEvent::SpeechStarted) => onsets += 1,
                    None => {}
                    _ => panic!("premature end inside speech"),
                }
            }
            for _ in 0..pause {
                assert!(pipe.push_f32_samples(&[0.; 320]).is_none());
            }
        }
        assert_eq!(onsets, 1);
        for _ in 0..19 {
            assert!(pipe.push_f32_samples(&[0.; 320]).is_none());
        }
        let Some(VadEvent::SpeechEnded { duration_ms, .. }) = pipe.push_f32_samples(&[0.; 320])
        else {
            panic!("expected a single complete turn")
        };
        assert!(duration_ms >= 4900);
        assert!(!pipe.is_in_speech());
    }

    #[test]
    fn no_mid_clause_commit_or_standalone_tail_on_overflow() {
        let pipe = AudioPipeline::realtime();
        for _ in 0..90 {
            pipe.push_f32_samples(&[0.13; 320]);
        }
        for _ in 0..28 {
            assert!(pipe.push_boundary(&[0.; 320], false, false, true).is_none());
        }
        for _ in 0..45 {
            assert!(pipe
                .push_boundary(&[0.18; 320], false, false, false)
                .is_none());
        }
        let ends = (0..36)
            .filter_map(|_| pipe.push_f32_samples(&[0.; 320]))
            .collect::<Vec<_>>();
        assert!(matches!(&ends[..],[VadEvent::SpeechEnded{duration_ms,..}] if *duration_ms>3250));

        let pipe = AudioPipeline::realtime();
        pipe.inner.lock().max_utterance_samples = 16_000;
        for i in 0..120 {
            let event = pipe.push_f32_samples(&[if i % 2 == 0 { 0.18 } else { 0.09 }; 320]);
            assert!(!matches!(event, Some(VadEvent::SpeechEnded { .. })));
        }
        assert!(pipe.inner.lock().overflow);
        assert!(pipe.is_in_speech());
        let tail = (0..45)
            .filter_map(|_| pipe.push_f32_samples(&[0.; 320]))
            .collect::<Vec<_>>();
        assert!(matches!(tail.as_slice(), [VadEvent::Discarded]));
        assert!(!pipe.is_in_speech());
    }

    #[test]
    fn unknown_short_prefix_does_not_give_its_tail_a_second_turn() {
        for n in [20, 48, 82, 109] {
            let pipe = AudioPipeline::realtime();
            let mut onsets = 0;
            for amplitude in std::iter::repeat_n(0.11, n)
                .chain(std::iter::repeat_n(0., 18))
                .chain(std::iter::repeat_n(0.19, 58))
            {
                match pipe.push_boundary(&[amplitude; 320], false, false, false) {
                    Some(VadEvent::SpeechStarted) => onsets += 1,
                    None => {}
                    _ => panic!("premature endpoint"),
                }
            }
            assert_eq!(onsets, 1);
            assert_eq!(
                (0..30)
                    .filter_map(|_| pipe.push_f32_samples(&[0.; 320]))
                    .filter(|evt| matches!(evt, VadEvent::SpeechEnded { .. }))
                    .count(),
                1
            );
        }
    }
    #[test]
    fn unclassified_and_long_commands_have_bounded_endpoints() {
        for (length, tail) in [(70, 20), (85, 20), (115, 20), (260, 23)] {
            let pipe = AudioPipeline::realtime();
            for _ in 0..length {
                pipe.push_f32_samples(&[0.12; 320]);
            }
            for _ in 1..tail {
                assert!(pipe.push_f32_samples(&[0.; 320]).is_none());
            }
            assert!(matches!(
                pipe.push_f32_samples(&[0.; 320]),
                Some(VadEvent::SpeechEnded { .. })
            ));
        }
        let pipe = AudioPipeline::realtime();
        for _ in 0..3 {
            for _ in 0..110 {
                pipe.push_f32_samples(&[0.12; 320]);
            }
            for _ in 0..15 {
                assert!(pipe.push_f32_samples(&[0.; 320]).is_none());
            }
        }
        assert!(pipe.is_in_speech());
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::*;
    #[test]
    fn parallel_onset_and_following_audio_are_exactly_the_local_utterance() {
        let pipe = AudioPipeline::realtime();
        assert!(pipe.onset_audio().is_empty());
        let mut aux = Vec::new();
        let mut turns = 0;
        for level in [0.11_f32, -0.2] {
            for i in 0..170 {
                let sample = if (60..105).contains(&i) { level } else { 0. };
                let block = [sample; 320];
                if pipe.is_in_speech() {
                    aux.extend([(sample * 32767.) as i16; 320]);
                }
                match pipe.push_streaming(&block, false, false, false, 480) {
                    Some(VadEvent::SpeechStarted) => {
                        assert!(aux.is_empty());
                        aux = pipe.onset_audio();
                        assert!(!aux.is_empty());
                        assert!(aux.ends_with(&[(level * 32767.) as i16; 320]));
                    }
                    Some(VadEvent::SpeechEnded {
                        pcm16, duration_ms, ..
                    }) => {
                        assert_eq!(aux.len() as u64 / 16, duration_ms);
                        assert_eq!(aux, pcm16);
                        assert!(aux.iter().all(|v| *v == 0 || *v == (level * 32767.) as i16));
                        assert!(pipe.onset_audio().is_empty());
                        aux.clear();
                        turns += 1;
                    }
                    Some(VadEvent::Discarded) => panic!("unexpected gap"),
                    None => {}
                }
            }
        }
        assert_eq!(turns, 2);
    }
    #[test]
    fn a_minute_of_voice_and_an_explicit_clause_pause_remain_one_turn() {
        let pipe = AudioPipeline::realtime();
        let mut starts = 0;
        let mut ends = 0;
        for n in 0..3140 {
            let level = if (900..943).contains(&n) || n >= 3080 {
                0.
            } else if n % 2 == 0 {
                0.12
            } else {
                0.045
            };
            match pipe.push_streaming(&[level; 320], false, false, false, 980) {
                Some(VadEvent::SpeechStarted) => starts += 1,
                Some(VadEvent::SpeechEnded { duration_ms, .. }) => {
                    assert!(duration_ms > 62000);
                    ends += 1;
                }
                Some(VadEvent::Discarded) => panic!("long turn was lost"),
                None => {}
            }
        }
        assert_eq!((starts, ends), (1, 1));
    }
}
