//! Admission and ownership for one native-audio microphone session.
use super::*;

use crate::openai_live_runner::{next_loop_id, register_inbox, RegisteredInbox, VoiceFrame};

pub(crate) struct AudioContext {
    pub(crate) onset: Instant,
    pub(crate) frame: Mutex<Option<VoiceFrame>>,
    pub(crate) answer: Option<String>,
    pub(crate) opened: Option<crate::native_launch::Opened>,
    pub(crate) hold: bool,
    pub(crate) inbox: Mutex<Option<RegisteredInbox<NativeAudioPacket>>>,
}

pub(crate) struct NativeAudioPacket {
    pub(crate) wav: Vec<u8>,
    pub(crate) duration_ms: u64,
    pub(crate) onset: Instant,
    pub(crate) speech_end: Instant,
    pub(crate) hold: bool,
    pub(crate) urgent_interrupt: bool,
    pub(crate) transcript: Option<String>,
    pub(crate) steering: Option<crate::native_action::Steering>,
    pub(crate) prepared: Option<VoiceFrame>,
}

impl std::fmt::Debug for NativeAudioPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeAudioPacket")
            .field("duration_ms", &self.duration_ms)
            .field("hold", &self.hold)
            .field("urgent_interrupt", &self.urgent_interrupt)
            .field("navigation", &self.steering.is_some())
            .finish_non_exhaustive()
    }
}

/// Returns `true` when spoken text expresses an explicit brake, stop, negation,
/// pause, or immediate redirection. Under concurrent listen+act execution, only
/// brake/pivot utterances freeze safe in-flight work; additive follow-ups stream
/// concurrently and merge into the next step without aborting current progress.
pub(crate) fn is_brake_or_pivot_utterance(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    if is_streaming_stop(t)
        || crate::task_ledger::contains_send_hold(t)
        || matches!(
            focus::session_control(t, false),
            Some(focus::SessionControl::Mute | focus::SessionControl::Pause)
        )
    {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    [
        "停",
        "停下",
        "停止",
        "别",
        "不要",
        "先别",
        "等等",
        "等一下",
        "等会",
        "暂停",
        "取消",
        "算了",
        "不对",
        "不是",
        "换一个",
        "换个",
        "重来",
        "关麦",
        "stop",
        "wait",
        "hold on",
        "cancel",
        "pause",
        "don't",
        "dont",
        "never mind",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn is_local_clear_marks_command(text: &str) -> bool {
    let cleaned = text
        .trim()
        .trim_end_matches(['。', '！', '!', '.', '？', '?', '吧'])
        .trim();
    let cleaned = cleaned.strip_suffix("一下").unwrap_or(cleaned).trim();
    let cleaned = cleaned
        .strip_prefix("帮我")
        .or_else(|| cleaned.strip_prefix("给我"))
        .or_else(|| cleaned.strip_prefix("请"))
        .unwrap_or(cleaned)
        .trim();
    matches!(
        cleaned,
        "清掉标注"
            | "清除标注"
            | "清空标注"
            | "取消标注"
            | "去掉标注"
            | "清掉画布"
            | "清除画布"
            | "清空画布"
            | "清掉红框"
            | "清除红框"
            | "去掉红框"
            | "clear marks"
            | "clear annotations"
    )
}

impl NativeAudioPacket {
    pub(crate) fn is_urgent(&self) -> bool {
        self.urgent_interrupt || self.hold || self.steering.is_some()
    }

    pub(crate) fn interrupt(self, exec: &Execution, settings: &Settings) -> Self {
        exec.task_ledger
            .clear_transient_ui_failures_for_audio_pivot();
        exec.task_ledger.apply_audio_policy(
            settings.enable_system_one_probe || self.steering.is_some(),
            self.hold,
        );
        if !exec.interrupt.is_interrupted() {
            exec.task_ledger
                .sync_takeover_epoch(exec.interrupt.takeover_epoch());
        }
        bridge::append_log(&format!(
            "[PERF] voice=correction post_speech_ms={}",
            self.speech_end.elapsed().as_millis()
        ));
        self
    }
}

/// One owner for the whole utterance, including its correction and any
/// provisional activation. A later typed command revokes this owner.
pub(crate) struct NativeTurn<'a> {
    rt: &'a Arc<DoudiveRuntime>,
    source: &'a Arc<AtomicBool>,
    onset: Instant,
    at: focus::Stamp,
    idle: bool,
    observation: u64,
    freeze: Option<u64>,
    point: Option<Arc<crate::pointing::Point>>,
    first_word: bool,
    hold: bool,
    frame: Option<VoiceFrame>,
    steering: Option<crate::native_action::SteeringCapture>,
}

impl<'a> NativeTurn<'a> {
    pub(crate) fn begin(
        rt: &'a Arc<DoudiveRuntime>,
        source: &'a Arc<AtomicBool>,
        settings: &Settings,
        onset: Instant,
    ) -> Option<Self> {
        let _change = rt.voice_change.lock();
        if !source.load(Ordering::Acquire) {
            return None;
        }
        let at = rt.stamp();
        let idle = !at.occupied
            && !at.paused
            && !rt.task_ledger.is_paused()
            && !rt.task_ledger.is_awaiting_answer()
            && !rt.editing_command.load(Ordering::Acquire);
        let observation = rt.interrupt.observation_epoch();
        rt.user_speaking.store(true, Ordering::Release);
        // Concurrent listen+act (Scheme A): do NOT eagerly freeze safe in-flight
        // execution on raw speech onset. Stop TTS voice playback so we never talk
        // over the user, start local navigation steering capture, and defer
        // write-freeze/abort to `feed()` only when explicit brake/negation words
        // appear in incremental ASR.
        rt.stop_voice_reply();
        if idle {
            rt.speech_scene.lock().take();
            rt.speech_article.lock().take();
            bridge::set_status(PillStatusCode::Listening, "聆听中");
            bridge::voice_input(bridge::VoiceInput::Receiving);
            crate::native_action::prime(rt, source);
        }
        drop(_change);
        if settings.use_openai_native_audio() {
            crate::openai_live_runner::begin_flagship_input(rt);
        } else {
            let client = rt.ark.read().clone();
            tokio::spawn(async move { client.warm_connection().await });
        }
        Some(Self {
            rt,
            source,
            onset,
            at,
            idle,
            observation,
            freeze: None,
            point: crate::pointing::Point::capture(rt),
            first_word: false,
            hold: false,
            frame: None,
            steering: at
                .occupied
                .then(|| crate::native_action::SteeringCapture::start(rt, settings))
                .flatten(),
        })
    }

    pub(crate) fn idle(&self) -> bool {
        self.idle
    }

    pub(crate) fn discontinuity(&self) {
        let _change = self.rt.voice_change.lock();
        if self.source.load(Ordering::Acquire)
            && self.freeze.is_some()
            && self.at.generation == self.rt.stamp().generation
        {
            self.rt
                .task_ledger
                .mark_paused("音频不完整，已暂停，请重说刚才的指令");
            self.rt.interrupt.cancel();
            self.rt.takeover.notify_one();
        }
    }

    pub(crate) fn feed(
        &mut self,
        lead: &mut crate::speech_lead::Lead,
        pcm: &[f32],
        quiet_ms: u64,
        captured_at: Instant,
    ) {
        let rt = self.rt;
        if let Some(token) = self.freeze {
            rt.task_ledger.speech_progress(token);
        }
        if let Some(words) = lead.stream_native(rt, self.source, pcm, quiet_ms) {
            // A late final or a mid-sentence decoder restart must not
            // restore permission once we have heard "don't send".
            if !self.hold && crate::task_ledger::contains_send_hold(words) {
                self.hold = true;
            }
            if self.at.occupied && (self.hold || is_brake_or_pivot_utterance(words)) {
                let _change = rt.voice_change.lock();
                if self.source.load(Ordering::Acquire)
                    && self.at.generation == rt.stamp().generation
                {
                    let token = *self.freeze.get_or_insert_with(|| {
                        bridge::append_log(&format!(
                            "[VOICE] 检测到刹车/转向词「{}」，立即冻结写入并中止可打断动作",
                            words.trim()
                        ));
                        rt.abort_interruptible_action_for_speech();
                        rt.task_ledger
                            .freeze_input(None, Some(rt.interrupt.abort_flag()))
                    });
                    if self.hold {
                        rt.task_ledger.veto_spoken_send(token);
                    }
                }
            }
            if !self.first_word {
                self.first_word = true;
                bridge::append_log(&format!(
                    "[PERF] voice=native first_word_ms={}",
                    self.onset.elapsed().as_millis()
                ));
            }
            let _change = rt.voice_change.lock();
            if self.source.load(Ordering::Acquire) && self.idle {
                bridge::voice_input(bridge::VoiceInput::Recognized(words.chars().count()));
            }
        }
        if captured_at.elapsed() > Duration::from_millis(200) {
            return; // decode the backlog but never act on an old prefix
        }
        if (self.idle || self.at.occupied)
            && quiet_ms == 100
            && self.frame.as_ref().is_none_or(|f| !f.fresh())
            && self.observation == rt.interrupt.observation_epoch()
            && self.at.generation == rt.stamp().generation
        {
            self.frame = VoiceFrame::start(rt, self.source);
        }
        if !self.idle
            || self.hold
            || quiet_ms != 0
            || self.observation != rt.interrupt.observation_epoch()
        {
            return;
        }
        if let Some(head) = lead.first_step(rt, "", false) {
            let _change = rt.voice_change.lock();
            if rt.try_native_command(self.source, self.at.generation, &head, self.onset, None) {
                self.at = self.at.after_first_action();
                bridge::append_log(&format!(
                    "[PERF] voice=first_clause onset_ms={}",
                    self.onset.elapsed().as_millis()
                ));
            }
        }
    }

    pub(crate) fn finish(
        &mut self,
        lead: &crate::speech_lead::Lead,
        pcm: &[i16],
        duration_ms: u64,
        speech_end: Instant,
    ) {
        let rt = self.rt;
        // Mute, submission of a new command, and the speech endpoint
        // serialize here. Keep the write freeze until the audio is queued.
        let _change = rt.voice_change.lock();
        if !self.source.load(Ordering::Acquire)
            || rt.stamp().generation != self.at.generation
            || rt.editing_command.load(Ordering::Acquire)
        {
            return;
        }
        if self.idle {
            rt.user_speaking.store(false, Ordering::Release);
        }
        let words = lead.native_final(rt);
        let cleared_marks_locally = words.is_some_and(|text| {
            if is_local_clear_marks_command(text) {
                rt.clear_marks();
                bridge::append_log("[VOICE] 本地秒清屏幕标注");
                true
            } else {
                false
            }
        });
        let local = cleared_marks_locally
            || words.is_some_and(|text| {
                text.is_empty()
                    || ((is_streaming_stop(text)
                        || matches!(
                            focus::session_control(text, false),
                            Some(focus::SessionControl::Mute | focus::SessionControl::Pause)
                        ))
                        && rt.handle_session_control(text))
                    || (self.idle
                        && !self.hold
                        && self.observation == rt.interrupt.observation_epoch()
                        && rt.try_native_command(
                            self.source,
                            self.at.generation,
                            text,
                            self.onset,
                            Some(speech_end),
                        ))
            });
        let steering = words
            .filter(|text| {
                !self.idle
                    && !local
                    && !self.hold
                    && self.observation == rt.interrupt.observation_epoch()
                    && !focus::declined(text)
                    && !focus::reported(text)
            })
            .and_then(|text| self.steering.take()?.finish(rt, text));
        let transcript = words
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let urgent_interrupt = self.hold
            || self.freeze.is_some()
            || steering.is_some()
            || transcript
                .as_deref()
                .is_some_and(is_brake_or_pivot_utterance);
        bridge::append_log(&format!(
            "[PERF] voice=native audio_ms={duration_ms} endpoint_ms={} local={local} onset_to_end_ms={} final={} busy={} navigation={} urgent={urgent_interrupt}",
            speech_end.elapsed().as_millis(),
            speech_end.saturating_duration_since(self.onset).as_millis(),
            words.is_some(), !self.idle, steering.is_some()
        ));
        if !local {
            rt.deliver_native_audio(
                self.source,
                NativeAudioPacket {
                    wav: doudive_audio::encode_wav_16k_mono(pcm),
                    duration_ms,
                    onset: self.onset,
                    speech_end,
                    hold: self.hold,
                    urgent_interrupt,
                    transcript,
                    steering,
                    prepared: self.frame.take(),
                },
                self.point.take(),
                lead.verified_launch(rt),
            );
        }
    }
}

impl Drop for NativeTurn<'_> {
    fn drop(&mut self) {
        let _change = self.rt.voice_change.lock();
        if self.source.load(Ordering::Acquire) {
            self.rt.user_speaking.store(false, Ordering::Release);
            bridge::voice_input(bridge::VoiceInput::Ready);
        }
        if let Some(token) = self.freeze {
            self.rt.task_ledger.release_speech_freeze(token);
        }
    }
}

impl DoudiveRuntime {
    /// Only a known application can run before finalization. Do not register
    /// a model inbox for this first step: the rest of the utterance is still
    /// owned by the microphone, even if app activation is slow.
    fn try_native_command(
        self: &Arc<Self>,
        source: &AtomicBool,
        generation: u64,
        text: &str,
        onset: Instant,
        spoken_end: Option<Instant>,
    ) -> bool {
        let launch = crate::native_launch::eligible(text) && !text.contains(['?', '？']);
        if !launch && spoken_end.is_none() {
            return false;
        }
        let at = self.stamp();
        if !source.load(Ordering::Acquire)
            || at.generation != generation
            || at.occupied
            || at.paused
            || self.task_ledger.is_awaiting_answer()
            || self.task_ledger.is_paused()
            || self.task_ledger.is_speech_frozen()
            || self.agent_inbox.lock().is_some()
        {
            return false;
        }
        let settings = self.settings.read().clone();
        let pref = self.effective_custom_instructions(&settings);
        if settings.operating_mode != OperatingMode::Live
            || settings.require_wake_word
            || !settings.use_unified_native_audio()
            || crate::safety::ask_each(&pref)
            || crate::page_read::fixed_view(&pref)
            || focus::reported(text)
            || focus::declined(text)
            || crate::safety::ask_each(text)
        {
            return false;
        }
        let goal = text.to_owned();
        if launch {
            if crate::task_ledger::derive_turn_capability(settings.operating_mode, text)
                != crate::task_ledger::TurnCapability::ExecuteAuthorized
            {
                return false;
            }
            return self.start_work(
                Origin::Voice(source, at),
                Some(goal.clone()),
                move |mut job| async move {
                    job.spoken_end = spoken_end;
                    job.task_ledger
                        .begin_execution(&goal, settings.operating_mode, &job.token)?;
                    let verified =
                        crate::native_launch::try_launch(&job, &goal, &settings, &pref, None).await;
                    if verified {
                        bridge::append_log(&format!(
                            "[PERF] voice=launch_verified onset_ms={} early={}",
                            onset.elapsed().as_millis(),
                            spoken_end.is_none()
                        ));
                    } else if !job.token.load(Ordering::Acquire) {
                        job.task_ledger.mark_paused("无法核实目标应用，请重新指定");
                    }
                    Ok(())
                },
                false,
            );
        }
        let scene = crate::native_action::bind_navigation(self, text);
        if scene.is_none() && !crate::speech_lead::local_marker(text) {
            return false;
        }
        self.start_work(
            Origin::Voice(source, at),
            Some(goal.clone()),
            move |mut job| async move {
                job.spoken_end = spoken_end;
                job.voice_scene = scene;
                job.run_task(UserInputTurn::Text(goal)).await
            },
            false,
        )
    }

    /// The caller serializes the endpoint with mute and task replacement.
    pub(crate) fn deliver_native_audio(
        self: &Arc<Self>,
        source: &AtomicBool,
        mut packet: NativeAudioPacket,
        point: Option<Arc<crate::pointing::Point>>,
        opened: Option<crate::native_launch::Opened>,
    ) {
        if !source.load(Ordering::Acquire) || packet.wav.is_empty() {
            return;
        }
        if point.is_some() {
            self.bind_utterance_point(point);
        }
        let duration_ms = packet.duration_ms;
        let (label, answer) = if let Some(q) = self.task_ledger.clear_pending_question_for_audio() {
            bridge::set_held(false);
            bridge::set_waiting(None);
            let prompt = format!("[系统接续提示：用户用原声语音回答了刚才的确认问题「{q}」。请直接听取本轮附带的用户音频，结合已有上下文和当前画面继续完成任务。]");
            (format!("原声回复（{duration_ms}ms）"), Some(prompt))
        } else {
            let slot = self.agent_audio_inbox.lock();
            if !self.task_ledger.is_awaiting_answer() && !self.task_ledger.is_paused() {
                if let Some((_, tx)) = slot.as_ref() {
                    match self
                        .task_ledger
                        .publish_audio(packet.hold, || tx.send(packet).map_err(Box::new))
                    {
                        Ok(()) => {
                            bridge::append_log(&format!("[VOICE] 原声追加 {duration_ms}ms"));
                            return;
                        }
                        Err(err) => packet = (*err).0,
                    }
                }
            }
            (format!("原声语音指令（{duration_ms}ms）"), None)
        };
        if self.stamp().paused {
            self.active_task.lock().invalidate();
            bridge::set_held(false);
            bridge::set_waiting(None);
        }
        // Install the real receiver before spawning the executor. Corrections
        // use the same FIFO during startup, streaming and action dispatch.
        let context = AudioContext {
            onset: packet.onset,
            frame: Mutex::new(packet.prepared.take()),
            answer,
            opened,
            hold: packet.hold,
            inbox: Mutex::new(Some(register_inbox(
                &self.agent_audio_inbox,
                next_loop_id(),
            ))),
        };
        self.start_work(
            Origin::Directed(Some(source), self.stamp()),
            Some(label),
            move |mut job| async move {
                job.spoken_end = Some(packet.speech_end);
                job.voice_context = Some(context);
                job.run_task(UserInputTurn::Voice {
                    wav_bytes: packet.wav,
                    mp4_clip: None,
                    start_frame: None,
                    duration_ms,
                })
                .await
            },
            false,
        );
    }
}

#[tokio::test]
async fn onset_is_nonblocking_while_brake_freezes_and_cancellation_never_revives_stale_utterance() {
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        Default::default(),
    );
    let settings = {
        let mut settings = rt.settings.write();
        settings.openai_model = "gpt-6.3-astra".into();
        settings.clone()
    };
    let source = Arc::new(AtomicBool::new(true));
    let abort = Arc::new(AtomicBool::new(false));
    *rt.interruptible_action_abort.lock() = Some(abort.clone());
    rt.active_task.lock().handle = Some(tokio::spawn(std::future::pending()));
    rt.task_ledger
        .begin_task_with_mode("打开计算器", OperatingMode::Live);
    let (_guard, mut rx) = register_inbox(&rt.agent_audio_inbox, next_loop_id());
    {
        let turn = NativeTurn::begin(&rt, &source, &settings, Instant::now()).unwrap();
        // Concurrent listen+act: raw speech onset marks user_speaking without freezing safe
        // in-flight execution or aborting interruptible actions prematurely.
        assert!(rt.user_speaking.load(Ordering::Acquire));
        assert!(!rt.task_ledger.is_speech_frozen());
        assert!(!abort.load(Ordering::Acquire));
        assert!(!turn.idle());
    }
    assert!(!rt.task_ledger.is_speech_frozen() && !rt.user_speaking.load(Ordering::Acquire));

    // Brake/pivot utterance classification:
    assert!(is_brake_or_pivot_utterance("先别发送"));
    assert!(is_brake_or_pivot_utterance("等等不对"));
    assert!(is_brake_or_pivot_utterance("停一下"));
    assert!(is_brake_or_pivot_utterance("换一个"));
    assert!(!is_brake_or_pivot_utterance("顺便把下面的也标出来"));
    assert!(!is_brake_or_pivot_utterance("帮我看看第二页"));
    assert!(is_local_clear_marks_command("帮我清掉标注"));
    assert!(is_local_clear_marks_command("取消标注。"));

    let lead = crate::speech_lead::Lead::start();
    let mut turn = NativeTurn::begin(&rt, &source, &settings, Instant::now()).unwrap();
    rt.active_task.lock().invalidate();
    rt.interrupt.reset();
    rt.task_ledger
        .begin_task_with_mode("替换任务", OperatingMode::Live);
    assert!(!rt.task_ledger.is_speech_frozen());
    turn.finish(&lead, &[600; 3200], 200, Instant::now());
    drop(turn);
    assert!(rx.try_recv().is_err());
    assert!(!rt.task_ledger.is_speech_frozen());
    source.store(false, Ordering::Release);
    assert!(NativeTurn::begin(&rt, &source, &settings, Instant::now()).is_none());
    rt.stop_active_task();
}
