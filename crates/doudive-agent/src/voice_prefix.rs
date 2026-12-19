//! When a server reply and the start of a spoken correction overlap, a
//! caption may be missing its first words. A fragment alone cannot redirect
//! a running task. Verify the actual recording without priming the reader.
use super::*;

fn compact(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !"，。！？、,.!?：:".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase()
}
fn fragment(text: &str) -> bool {
    let s = trim(text);
    let Some(s) = strip(
        s,
        &[
            "一个任务",
            "个任务",
            "任务",
            "一个目标",
            "个目标",
            "目标",
            "task ",
            "goal ",
        ],
    ) else {
        return false;
    };
    s.chars().count() >= 4
        && s.chars().count() <= 150
        && strip(
            s,
            &[
                "直接", "现在", "改为", "改成", "去", "打开", "关闭", "点", "请", "帮我", "把",
                "切到", "go ", "open ", "click ",
            ],
        )
        .is_some()
}
fn verifies(fragment_text: &str, reheard: &str) -> bool {
    if !fragment(fragment_text) || !matches!(route(reheard, true, false, false), Route::Replace(_))
    {
        return false;
    }
    let old = compact(fragment_text);
    let full = compact(reheard);
    full.strip_suffix(&old)
        .is_some_and(|extra| (1..=12).contains(&extra.chars().count()))
}

fn resume_fragment(text: &str) -> bool {
    matches!(
        compact(text).as_str(),
        "继续刚才" | "继续刚才的" | "继续刚才的任" | "继续原" | "继续原任" | "恢复刚才的"
    )
}

fn verifies_resume(fragment_text: &str, reheard: &str) -> bool {
    ((fragment_text.trim().is_empty()
        && matches!(
            compact(reheard).as_str(),
            "继续刚才的任务"
                | "恢复刚才的任务"
                | "恢复任务"
                | "继续任务"
                | "继续原任务"
                | "resumethetask"
        ))
        || (matches!(compact(fragment_text).as_str(), "刚才的任务" | "原任务")
            && compact(reheard).ends_with(&compact(fragment_text)))
        || (resume_fragment(fragment_text)
            && compact(reheard).starts_with(&compact(fragment_text))))
        && matches!(route(reheard, true, false, false), Route::Resume)
}

#[derive(Default)]
pub(in super::super) struct Listener {
    pending: tokio::task::JoinSet<()>,
    overlap: bool,
    // Never persists past the current VAD recording.
    leading: String,
}

impl Listener {
    pub(in super::super) fn reset(&mut self) {
        // Dropping a JoinSet aborts all of its tasks, including on mic close.
        self.pending = tokio::task::JoinSet::new();
        self.overlap = false;
        self.leading.clear();
    }
    pub(in super::super) fn boundary(&mut self, caption: &str) {
        if self.leading.is_empty() {
            self.leading = caption.chars().take(160).collect();
        }
    }
    pub(in super::super) fn overlapped(&mut self) {
        self.overlap = true;
    }

    pub(in super::super) fn consider(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        caption: &str,
        stamp: Stamp,
        session: &Arc<AtomicBool>,
        audio: &Option<(Vec<i16>, u64)>,
        opening: &OnsetWindow,
    ) -> bool {
        if !stamp.occupied && !stamp.paused && !caption.is_empty() {
            use sequence::ordered::{classify, Decision};
            let settings = rt.settings.read().clone();
            let guard = match classify(&self.leading, caption, &settings) {
                Decision::Forward => return false,
                Decision::Reject => {
                    if session.load(Ordering::Acquire)
                        && rt.stamp() == stamp
                        && !settings.require_wake_word
                    {
                        rt.idle_if_free();
                        rt.tip("没听清开头，请从第一步再说一次");
                    }
                    #[cfg(feature = "desktop-check")]
                    eprintln!("SPLIT rejected");
                    return true;
                }
                Decision::Verify(g) => g,
            };
            if !session.load(Ordering::Acquire)
                || settings.require_wake_word
                || settings.capture_strategy == CaptureStrategy::ImageOnly
                || rt.api_key.read().0.is_empty()
            {
                rt.idle_if_free();
                return true;
            }
            let Some((pcm, _)) = audio.as_ref().filter(|(v, d)| {
                (650..=20000).contains(d) && !v.is_empty() && v.len() <= 16000 * 21
            }) else {
                rt.idle_if_free();
                return true;
            };
            let active = session.clone();
            let rt = rt.clone();
            let client = rt.ark.read().clone();
            let pcm = pcm.clone();
            let surface = opening.get().filter(Surface::has_window);
            self.pending.spawn(async move {
                if !active.load(Ordering::Acquire) || rt.stamp() != stamp {
                    return;
                }
                let transcript = voice_review::listen(&client, &settings, pcm, || {
                    active.load(Ordering::Acquire)
                        && rt.stamp() == stamp
                        && !rt.settings.read().require_wake_word
                })
                .await;
                let checked = transcript
                    .ok()
                    .and_then(|s| guard.verified(&s, &settings).map(|program| (s, program)));
                if !active.load(Ordering::Acquire)
                    || rt.stamp() != stamp
                    || rt.settings.read().require_wake_word
                {
                    return;
                }
                #[cfg(feature = "desktop-check")]
                eprintln!("SPLIT verified={}", checked.is_some());
                let (Some((text, program)), Some(surface)) = (checked, surface) else {
                    rt.idle_if_free();
                    rt.tip("没听清开头，请从第一步再说一次");
                    return;
                };
                // Only a verified, complete list can get here. No fallback
                // to unrestricted model actions if the first target moved.
                if !matches!(route(&text, false, false, false), Route::Forward(_)) {
                    rt.idle_if_free();
                    return;
                }
                if let Some(request) = rt.admit(&text, stamp, Some(&active)) {
                    let goal = request.to_owned();
                    rt.start_work(
                        Origin::Voice(&active, stamp),
                        Some(goal.clone()),
                        move |job| async move { job.run_reheard(program, goal, surface).await },
                        false,
                    );
                }
            });
            return true;
        }
        let paused = stamp.paused
            && !stamp.occupied
            && (resume_fragment(caption)
                || caption.trim().is_empty()
                || self.overlap && matches!(compact(caption).as_str(), "刚才的任务" | "原任务"));
        let switch = stamp.occupied && !stamp.paused && self.overlap && fragment(caption);
        if !(paused || switch) || !session.load(Ordering::Acquire) {
            return false;
        }
        let Some((pcm, _)) = audio.as_ref().filter(|(pcm, d)| {
            *d <= if paused { 4300 } else { 11000 } && *d > 350 && !pcm.is_empty()
        }) else {
            return false;
        };
        let settings = rt.settings.read().clone();
        if settings.require_wake_word
            || settings.capture_strategy == CaptureStrategy::ImageOnly
            || rt.api_key.read().0.is_empty()
        {
            return false;
        }
        let active = session.clone();
        let runtime = rt.clone();
        let original = caption.to_owned();
        let client = runtime.ark.read().clone();
        let samples = pcm.clone();
        self.overlap = false;
        let speech = runtime.interrupting_speech(stamp);
        self.pending.spawn(async move {
            let _speech = speech;
            if !active.load(Ordering::Acquire) {
                return;
            }
            let Ok(reheard) = voice_review::listen(&client, &settings, samples, || {
                active.load(Ordering::Acquire)
                    && runtime.stamp() == stamp
                    && !runtime.settings.read().require_wake_word
            })
            .await
            else {
                return;
            };
            #[cfg(feature = "desktop-check")]
            if runtime.has_fixture()
                && runtime
                    .fixture_navigation
                    .lock()
                    .as_ref()
                    .is_some_and(|dir| {
                        dir.join("synthetic-supervision").is_file()
                            && dir.join("drop-prefix").is_file()
                    })
            {
                eprintln!(
                    "SUPERVISION synthetic observed={:?} checked={:?}",
                    original.chars().take(80).collect::<String>(),
                    reheard.chars().take(80).collect::<String>()
                );
            }
            let ok = if paused {
                verifies_resume(&original, &reheard)
            } else {
                verifies(&original, &reheard)
            };
            #[cfg(feature = "desktop-check")]
            eprintln!("SUPERVISION verified={ok}");
            if ok && active.load(Ordering::Acquire) && !runtime.settings.read().require_wake_word {
                let _ = runtime.admit(&reheard, stamp, Some(&active));
            }
        });
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_requires_explicit_unclipped_audio() {
        let truncated = "继续刚才的";
        assert_eq!(route(truncated, true, false, false), Route::Ignore);
        assert!(verifies_resume(truncated, "继续刚才的任务。"));
        assert!(verifies_resume("", "继续刚才的任务"));
        assert!(verifies_resume("刚才的任务", "继续刚才的任务"));
        assert!(!verifies_resume("刚才的任务", "我在说刚才的任务"));
        assert!(!verifies_resume("刚才的电话", "继续刚才的电话"));
        for s in [
            "继续",
            "刚才的任务",
            "接着说",
            "接着做",
            "继续任务吗",
            "请他说继续任务",
            "播放音乐",
        ] {
            assert!(!verifies_resume("", s));
        }
        for bad in [
            "继续刚才的电话",
            "请你继续刚才的任务",
            "继续别的任务",
            "继续刚才的",
            "继续刚才的任务，但先点删除",
            "他说继续刚才的任务",
            "继续",
        ] {
            assert!(!verifies_resume(truncated, bad), "{bad}");
        }
    }
    #[test]
    fn an_overlapping_fragment_is_not_itself_a_command() {
        let clipped = "任务直接打开日历";
        assert_eq!(route(clipped, true, false, false), Route::Ignore);
        assert!(verifies(clipped, "换个任务，直接打开日历。"));
        assert!(verifies("目标，打开预约页面", "换个目标，打开预约页面"));
        for wrong in [
            "任务直接打开日历",
            "另一个任务直接打开日历",
            "他说换个任务直接打开日历",
            "换个任务，直接打开邮箱",
            "换个任务，打开日历",
            "任务列表发我",
        ] {
            assert!(!verifies(clipped, wrong));
        }
        for not_fragment in [
            "点最左边的按钮",
            "喂你好",
            "任务列表在哪",
            "个目标",
            "换个任务，打开邮件",
            "输入任务，直接打开日历",
        ] {
            assert!(!fragment(not_fragment));
        }
    }
}
