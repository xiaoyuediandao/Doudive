//! A short utterance can have a local endpoint and no remote input item.
//! Two blind decoders may identify one local control, never a desktop
//! action. Review results are consumed only by the live media loop.
use super::*;

#[derive(Default)]
pub(super) struct ShortReview {
    pending: tokio::task::JoinSet<(focus::Stamp, Outcome)>,
    last: Option<Instant>,
}

#[derive(PartialEq, Eq)]
enum Outcome {
    Resume,
    Unclear,
    Cancelled,
}

pub(super) fn agreed(first: &str, other: Option<&str>) -> bool {
    let key = |s: &str| {
        s.trim()
            .trim_end_matches(['。', '.', '!', '！'])
            .trim()
            .to_ascii_lowercase()
    };
    other.is_some_and(|b| {
        focus::resume_request(first, false)
            && focus::resume_request(b, false)
            && key(first) == key(b)
    })
}

impl ShortReview {
    pub(super) fn cancel(&mut self) {
        if !self.pending.is_empty() {
            self.pending = Default::default();
        }
    }

    pub(super) fn begin(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        stamp: focus::Stamp,
        audio: &mut Option<(Vec<i16>, u64)>,
        active: &Arc<AtomicBool>,
    ) -> bool {
        if stamp.occupied
            || rt.stamp() != stamp
            || !active.load(Ordering::Acquire)
            || self
                .last
                .is_some_and(|at| at.elapsed() < Duration::from_secs(4))
            || !self.pending.is_empty()
            || rt.api_key.read().0.is_empty()
            || rt.editing_command.load(Ordering::Acquire)
        {
            return false;
        }
        let settings = rt.settings.read().clone();
        let client = rt.ark.read().clone();
        if settings.require_wake_word
            || settings.operating_mode != OperatingMode::Live
            || settings.capture_strategy == CaptureStrategy::ImageOnly
            || !client.accepts_compact_review(&settings)
            || settings.model_for_audio_review() == settings.model_for_audio_turn()
        {
            return false;
        }
        let Some((samples, ms)) = audio.as_ref() else {
            return false;
        };
        if !(500..=4300).contains(ms) || samples.is_empty() || samples.len() > 16_000 * 5 {
            return false;
        }
        let (pcm, _) = audio.take().unwrap();
        let runtime = rt.clone();
        let session = active.clone();
        self.last = Some(Instant::now());
        bridge::append_log("短句没有实时转写，正在核对是否要求继续");
        self.pending.spawn(async move {
            let current = || {
                session.load(Ordering::Acquire)
                    && runtime.stamp() == stamp
                    && !runtime.editing_command.load(Ordering::Acquire)
                    && !runtime.settings.read().require_wake_word
                    && client
                        .credential_epoch()
                        .ptr_eq(&runtime.ark.read().credential_epoch())
            };
            let Ok(wav) = tokio::task::spawn_blocking(move || encode_wav_16k_mono(&pcm)).await
            else {
                return (stamp, Outcome::Unclear);
            };
            if !current() {
                return (stamp, Outcome::Cancelled);
            }
            let checked = coverage::opinions(
                &client,
                &settings,
                &wav,
                None,
                |_| false,
                std::future::pending(),
            )
            .await;
            let outcome = if !current() {
                Outcome::Cancelled
            } else if checked.is_ok_and(|(a, b)| agreed(&a, b.as_deref())) {
                Outcome::Resume
            } else {
                Outcome::Unclear
            };
            (stamp, outcome)
        });
        true
    }

    pub(super) fn poll(&mut self, rt: &Arc<DoudiveRuntime>, active: &AtomicBool) {
        let Some(Ok((stamp, outcome))) = self.pending.try_join_next() else {
            return;
        };
        if !active.load(Ordering::Acquire)
            || rt.stamp() != stamp
            || rt.settings.read().require_wake_word
            || outcome == Outcome::Cancelled
        {
            return;
        }
        measure!(
            rt.diagnostic(),
            "short_review",
            matched = outcome == Outcome::Resume,
            held = stamp.paused
        );
        rt.idle_if_free();
        if outcome == Outcome::Resume {
            bridge::append_log("两次独立复听均识别为继续");
            let _ = rt.admit("继续", stamp, Some(active));
        } else {
            rt.tip("短句未能确认，请再说一次完整指令");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_asr_requires_two_readings_of_the_same_control() {
        assert!(agreed("继续。", Some("继续")));
        assert!(agreed("继续刚才的任务", Some("继续刚才的任务。")));
        assert!(!agreed("继续", None));
        assert!(!agreed("继续", Some("继续刚才的任务")));
        for s in [
            "",
            "不要继续",
            "继续？",
            "请他说继续",
            "继续输入密码",
            "打开浏览器",
            "继续，点删除",
        ] {
            assert!(!agreed(s, Some(s)), "{s}");
        }
    }
}
