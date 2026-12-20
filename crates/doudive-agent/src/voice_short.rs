//! A short utterance can have a local endpoint and no usable transcript.
//! Two blind decoders may identify one local control, never a desktop
//! action. Review results are consumed only by the live media loop.
use super::*;
use focus::SessionControl;

#[derive(Default)]
pub(super) struct ShortReview {
    pending: tokio::task::JoinSet<(focus::Stamp, Outcome)>,
    last: Option<Instant>,
}

#[derive(PartialEq, Eq)]
enum Outcome {
    Control(SessionControl),
    Limit(brain::DeliveryLimit),
    Unclear,
    Cancelled,
}

fn corroborated(first: &str, other: Option<&str>) -> Option<SessionControl> {
    let key = |s: &str| {
        s.trim()
            .trim_end_matches(['。', '.', '!', '！'])
            .trim()
            .to_ascii_lowercase()
    };
    let second = other?;
    let control = focus::session_control(first, false)?;
    (key(first) == key(second) && focus::session_control(second, false) == Some(control))
        .then_some(control)
}

pub(super) fn agreed(first: &str, other: Option<&str>) -> bool {
    corroborated(first, other) == Some(SessionControl::Resume)
}

fn permitted(stamp: focus::Stamp, control: SessionControl) -> bool {
    match control {
        SessionControl::Pause | SessionControl::Stop | SessionControl::Mute => {
            stamp.occupied && !stamp.paused
        }
        SessionControl::Resume => stamp.paused && !stamp.occupied,
    }
}

// Keep both readers blind. A partial transcript can veto their result,
// never complete the control or supply missing words to either reader.
fn checked_control(
    stamp: focus::Stamp,
    partial: &str,
    first: &str,
    other: Option<&str>,
) -> Option<SessionControl> {
    let control = corroborated(first, other)?;
    let prefix = partial
        .trim()
        .trim_end_matches(['。', '.', '!', '！'])
        .trim();
    if !permitted(stamp, control)
        || (!partial.trim().is_empty() && prefix.is_empty())
        || !first
            .trim()
            .to_ascii_lowercase()
            .starts_with(&prefix.to_ascii_lowercase())
    {
        return None;
    }
    Some(control)
}

// Recovery may withdraw a pending effect. Never pass transcriber text
// to the planner. A disagreement about the sources must not turn a
// request for fewer sources into permission to look up all of them.
fn checked_limit(partial: &str, first: &str, other: Option<&str>) -> Option<brain::DeliveryLimit> {
    let other = other?;
    let limit = brain::DeliveryLimit::read(first)?;
    if brain::DeliveryLimit::read(other)? != limit {
        return None;
    }
    let prefix = partial
        .trim()
        .trim_end_matches(['。', '.', '!', '！'])
        .trim()
        .to_ascii_lowercase();
    if !partial.trim().is_empty()
        && (prefix.is_empty()
            || ![first, other]
                .iter()
                .any(|s| s.trim().to_ascii_lowercase().starts_with(&prefix)))
    {
        return None;
    }
    Some(limit)
}

impl ShortReview {
    pub(super) fn running(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn cancel(&mut self) {
        if !self.pending.is_empty() {
            self.pending = Default::default();
        }
    }

    pub(super) fn begin(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        stamp: focus::Stamp,
        partial: &str,
        audio: &mut Option<(Vec<i16>, u64)>,
        active: &Arc<AtomicBool>,
    ) -> bool {
        if stamp.occupied == stamp.paused
            || partial.chars().count() > 32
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
        let partial = partial.to_owned();
        let runtime = rt.clone();
        let session = active.clone();
        self.last = Some(Instant::now());
        bridge::append_log("短句转写不完整，正在核对任务控制指令");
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
            } else {
                checked.ok().map_or(Outcome::Unclear, |(a, b)| {
                    if let Some(command) = checked_control(stamp, &partial, &a, b.as_deref()) {
                        Outcome::Control(command)
                    } else {
                        checked_limit(&partial, &a, b.as_deref())
                            .map_or(Outcome::Unclear, Outcome::Limit)
                    }
                })
            };
            (stamp, outcome)
        });
        true
    }

    pub(super) fn poll(&mut self, rt: &Arc<DoudiveRuntime>, active: &AtomicBool) -> Option<bool> {
        let (stamp, outcome) = self.pending.try_join_next()?.ok()?;
        if !active.load(Ordering::Acquire)
            || rt.stamp() != stamp
            || rt.settings.read().require_wake_word
            || rt.editing_command.load(Ordering::Acquire)
            || outcome == Outcome::Cancelled
        {
            return None;
        }
        let matched = match outcome {
            Outcome::Control(_) => true,
            Outcome::Limit(limit) => rt.apply_limit(limit, stamp, Some(active)),
            _ => false,
        };
        measure!(
            rt.diagnostic(),
            "short_review",
            matched = matched,
            held = stamp.paused
        );
        rt.idle_if_free();
        if let Outcome::Control(control) = outcome {
            let phrase = match control {
                SessionControl::Pause => "暂停任务",
                SessionControl::Stop => "停止任务",
                SessionControl::Mute => "关闭麦克风",
                SessionControl::Resume => "继续",
            };
            bridge::append_log(&format!("两路复听一致 · {phrase}"));
            let _ = rt.admit(phrase, stamp, Some(active));
        } else if !matched && stamp.paused {
            rt.tip("短句未能确认，任务仍暂停");
        }
        Some(matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blind_readers_may_restrict_a_file_without_ever_supplying_an_action() {
        let words = "先不要保存到文件里";
        for partial in ["", "先不要", words] {
            assert_eq!(
                checked_limit(partial, words, Some("先不要保存到文件里。")),
                Some(brain::DeliveryLimit::NoFile)
            );
        }
        for bad in [
            None,
            Some("要保存"),
            Some("暂停任务"),
            Some("别保存？"),
            Some("只看这两家先不要保存"),
        ] {
            assert_eq!(checked_limit("", words, bad), None);
        }
        for bad in [
            "。",
            "不要取消保存",
            "他说不要保存",
            "保存",
            "要继续保存",
            "继续？",
        ] {
            assert_eq!(checked_limit(bad, words, Some(words)), None);
        }
    }

    #[test]
    fn missing_final_review_cannot_reverse_a_partial_direction() {
        let paused = focus::Stamp {
            paused: true,
            ..Default::default()
        };
        for partial in ["先不要继续", "继续？", "继续输入", "。", "他说继续"] {
            assert_eq!(
                checked_control(paused, partial, "继续", Some("继续。")),
                None
            );
        }
        assert_eq!(
            checked_control(paused, "继续刚", "继续刚才的任务", Some("继续刚才的任务。")),
            Some(SessionControl::Resume)
        );
    }

    #[test]
    fn only_matching_task_controls_are_eligible_for_missing_audio_review() {
        let running = focus::Stamp {
            occupied: true,
            ..Default::default()
        };
        let paused = focus::Stamp {
            paused: true,
            ..Default::default()
        };
        for phrase in ["暂停任务", "停止任务", "关闭麦克风"] {
            let command = corroborated(phrase, Some(&format!("{phrase}。"))).unwrap();
            assert!(permitted(running, command));
            assert!(!permitted(paused, command));
            assert!(!permitted(focus::Stamp::default(), command));
            assert!(!agreed(phrase, Some(phrase)));
        }
        assert!(!permitted(running, SessionControl::Resume));
        assert!(permitted(paused, SessionControl::Resume));
        assert_eq!(corroborated("暂停任务", Some("停止任务")), None);
        for t in [
            "他说暂停任务",
            "换个目标，打开地图",
            "暂停音乐",
            "继续发送",
            "继续？",
        ] {
            assert_eq!(corroborated(t, Some(t)), None);
        }
    }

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
