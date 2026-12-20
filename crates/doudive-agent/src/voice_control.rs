//! An utterance that begins during a task or a pause belongs to that
//! generation. Only the user's input stream can steer it. The model can
//! answer, finish or cancel before the transcript has even started.
use super::*;
use focus::SessionControl;

impl TurnGate {
    pub(super) fn ignores_prediction(&self, event: &Event) -> bool {
        self.supervised
            && matches!(
                event,
                Event::Response(_) | Event::Reply { .. } | Event::Calls(_)
            )
    }

    /// Called from the media clock after the local endpoint. Leave an
    /// unmatched final intact in case the input start arrives out of order.
    pub(super) fn take_control(&mut self, ended: bool) -> bool {
        self.supervised && ended && self.final_matched() && self.claim_completed()
    }
}

pub(super) struct Input<'a> {
    pub text: &'a str,
    pub stamp: focus::Stamp,
    pub split: bool,
    pub audio: &'a Option<(Vec<i16>, u64)>,
    pub opening: &'a focus::OnsetWindow,
    pub active: &'a Arc<AtomicBool>,
}

impl Input<'_> {
    pub(super) fn apply(
        self,
        rt: &Arc<DoudiveRuntime>,
        repairs: &mut focus::prefix::Listener,
        probe: &voice_report::Probe,
    ) {
        #[cfg(not(feature = "desktop-check"))]
        let text = self.text;
        #[cfg(feature = "desktop-check")]
        let text = self.test_cut(rt, repairs);
        let strict = rt.settings.read().require_wake_word;
        let command = focus::session_control(text, strict);
        let restrictive = matches!(
            command,
            Some(SessionControl::Pause | SessionControl::Stop | SessionControl::Mute)
        );
        let review = !restrictive
            && repairs.consider(rt, text, self.stamp, self.active, self.audio, self.opening);
        measure!(
            probe,
            "control_input",
            chars = recognized_chars(text),
            held = self.stamp.paused,
            split = self.split,
            restrictive = restrictive,
            review = review,
            resume = command == Some(SessionControl::Resume)
        );
        if review {
            return;
        }
        // A second item may drop a leading negation. Only authority-
        // reducing commands may be acted on from such a suffix.
        if self.split && !restrictive {
            if !strict
                && !rt.editing_command.load(Ordering::Acquire)
                && rt.restrict_delivery(text, self.stamp, Some(self.active))
            {
                return;
            }
            if command == Some(SessionControl::Resume) && rt.stamp() == self.stamp {
                rt.tip("没听清完整的继续指令，任务仍暂停");
            }
            return;
        }
        if command == Some(SessionControl::Resume) {
            measure!(probe, "voice_resume", held = self.stamp.paused);
        }
        let _ = rt.admit(text, self.stamp, Some(self.active));
    }

    // Failure injection belongs at the input boundary, even when no
    // response.created event reaches the client.
    #[cfg(feature = "desktop-check")]
    fn test_cut<'a>(
        &'a self,
        rt: &DoudiveRuntime,
        repairs: &mut focus::prefix::Listener,
    ) -> &'a str {
        if rt.has_fixture() {
            if let Some(dir) = rt.fixture_navigation.lock().as_ref() {
                if self.stamp.occupied && dir.join("drop-prefix").is_file() {
                    if let Some(i) = self.text.find("任务") {
                        repairs.overlapped();
                        return &self.text[i..];
                    }
                }
                if self.stamp.paused {
                    if dir.join("drop-caption").is_file() {
                        return "";
                    }
                    if dir.join("drop-end").is_file() {
                        return "继续刚才的";
                    }
                }
            }
        }
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_input_is_independent_of_all_orders_of_final_endpoint_and_cloud_reply() {
        for paused in [true, false] {
            for order in ["efr", "erf", "fer", "fre", "ref", "rfe"] {
                let mut gate = TurnGate::default();
                gate.new_speech(focus::Stamp {
                    occupied: !paused,
                    paused,
                    generation: 42,
                });
                assert!(gate.observe("user"));
                let mut ended = false;
                let mut finalized = false;
                let mut accepted = 0;
                for e in order.bytes() {
                    match e {
                        b'e' => ended = true,
                        b'f' => {
                            finalized = true;
                            gate.update_final("user", true);
                        }
                        b'r' => {
                            for event in [
                                Event::Response("user".into()),
                                Event::Reply {
                                    question_id: "user".into(),
                                    text: "回答".into(),
                                },
                                Event::Calls(Vec::new()),
                                Event::Response("old".into()),
                            ] {
                                assert!(gate.ignores_prediction(&event));
                            }
                            assert!(!gate.ignores_prediction(&Event::Done));
                            assert!(!gate.ignores_prediction(&Event::Cancelled));
                        }
                        _ => unreachable!(),
                    }
                    if gate.take_control(ended) {
                        assert!(ended && finalized);
                        accepted += 1;
                    }
                    assert!(!gate.take_control(ended));
                }
                assert_eq!(accepted, 1, "{order}");
                assert!(!gate.claim("user"));
                gate.new_speech(focus::Stamp::default());
                assert!(!gate.ignores_prediction(&Event::Response("next".into())));
                assert!(gate.claim("next"));
            }
        }
    }

    #[test]
    fn control_never_consumes_a_prefix_retracted_or_superseded_caption() {
        let mut gate = TurnGate::default();
        let stamp = focus::Stamp {
            paused: true,
            ..Default::default()
        };
        gate.new_speech(stamp);
        gate.observe("first");
        gate.update_final("first", false);
        assert!(!gate.take_control(true));
        gate.update_final("first", true);
        gate.update_final("first", false);
        assert!(!gate.take_control(true));
        gate.new_speech(stamp);
        gate.observe("second");
        gate.update_final("first", true);
        assert!(!gate.take_control(true));
        gate.update_final("second", true);
        assert!(!gate.take_control(false));
        gate.discard();
        assert!(!gate.take_control(true));
    }

    #[test]
    fn a_slow_final_can_supersede_a_partial_while_the_review_is_already_ready() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        gate.observe("q");
        let started = Instant::now() - Duration::from_millis(1600);
        gate.update_final("q", false);
        assert!(!gate.final_matched());
        assert!(gate.missing_final(Some(started), ""));
        assert!(!gate.missing_final(Some(started), "请打开"));
        let stale = Instant::now() - Duration::from_secs(3);
        assert!(gate.missing_final(Some(stale), "请打开"));
        gate.update_final("q", true);
        assert!(gate.final_matched());
        assert!(!gate.missing_final(Some(stale), "请打开"));
        assert!(gate.observe("next"));
        assert!(!gate.final_matched());
    }

    #[test]
    fn matching_start_may_arrive_after_final() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp {
            occupied: true,
            ..Default::default()
        });
        gate.update_final("late", true);
        gate.caption = Some(("late".into(), true));
        assert!(!gate.take_control(true));
        assert!(!gate.observe("late"));
        assert!(gate.take_control(true));
    }
}
