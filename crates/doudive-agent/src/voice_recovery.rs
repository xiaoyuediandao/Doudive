//! Automatic fallback voice transcription when the live realtime transport
//! is unavailable. Live realtime turns trust the primary ASR transcript
//! directly without multi-pass blind-listen rejections.
use super::*;

fn backup_failure(kind: &str) -> &'static str {
    match kind {
        "timeout" => "语音识别超时，请稍后再试",
        "connect" | "transport" | "http" => "语音识别服务暂不可用",
        _ => "未识别到有效语音内容",
    }
}

// A failed live transport has no more question IDs. In the automatic
// fallback, obtain the whole request from the cloud before choosing the
// first tool. Keep user-selected direct video/voice sessions independent.
#[derive(Default)]
pub(in crate::orchestrator) struct Backup {
    token: Arc<AtomicBool>,
    window: Option<JoinHandle<Option<focus::Surface>>>,
    review: Option<JoinHandle<()>>,
}

impl Backup {
    pub fn clear(&mut self) {
        self.token.store(false, Ordering::Release);
        if let Some(t) = self.window.take() {
            t.abort()
        }
        if let Some(t) = self.review.take() {
            t.abort()
        }
    }

    pub fn begin(&mut self, rt: &Arc<DoudiveRuntime>) {
        self.clear();
        self.token = Arc::new(AtomicBool::new(true));
        let ax = rt.settings.read().enable_ax_tree;
        self.window = Some(
            rt.rt_handle
                .spawn_blocking(move || focus::Surface::capture(ax)),
        );
    }

    pub fn finish(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        stamp: focus::Stamp,
        pcm: Vec<i16>,
        ms: u64,
    ) {
        let Some(window) = self.window.take() else {
            return;
        };
        let session = self.token.clone();
        let runtime = rt.clone();
        self.review = Some(rt.rt_handle.spawn(async move {
            let rt = runtime;
            let valid = || {
                session.load(Ordering::Acquire)
                    && rt.stamp() == stamp
                    && rt.fallback_active.load(Ordering::Acquire)
            };
            if !valid() {
                return;
            }
            let settings = rt.settings.read().clone();
            let client = rt.ark.read().clone();
            let start = Instant::now();
            let mut failure = None;
            let checked = async {
                if ms > 90_000
                    || pcm.len() > doudive_config::MAX_REVIEW_SECONDS * 16_000
                    || settings.require_wake_word
                    || settings.capture_strategy == CaptureStrategy::ImageOnly
                {
                    return None;
                }
                let compact = client.accepts_compact_review(&settings);
                let ((wav, aac), pcm) =
                    tokio::task::spawn_blocking(move || (encode_review_ref(&pcm, compact), pcm))
                        .await
                        .ok()?;
                let surface = window.await.ok()??;
                let request = client.review_recording(&settings, &wav, aac.as_deref());
                let (text, prefetch) =
                    desktop::Prime::during(&rt, &surface, stamp, ms, request).await;
                let text = text
                    .inspect_err(|e| failure = Some(ResponsesClient::audio_failure(e)))
                    .ok()?;
                (!text.trim().is_empty()).then_some((surface, text, prefetch, pcm))
            }
            .await;
            if !valid() {
                return;
            }
            tracing::debug!(
                verified = checked.is_some(),
                ms = start.elapsed().as_millis(),
                "Backup voice review"
            );
            let Some((surface, text, prefetch, pcm)) = checked else {
                rt.idle_if_free();
                rt.tip(backup_failure(failure.unwrap_or("incomplete")));
                return;
            };
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "BACKUP heard={} local_ms={ms} review_ms={}",
                text.chars().count(),
                start.elapsed().as_millis()
            );
            if rt.settings.read().require_wake_word {
                rt.idle_if_free();
                return;
            }
            let Some(goal) = rt.admit(&text, stamp, Some(&session)).map(str::to_owned) else {
                rt.idle_if_free();
                return;
            };
            if !valid() {
                return;
            }
            let voice = sequence::Sequence::read(&goal, &settings).map(|_| (pcm, ms));
            let accepted = rt.start_work(
                Origin::Voice(&session, stamp),
                Some(goal.clone()),
                move |mut job| async move {
                    job.accept_voice_window(Some(surface.clone()), Some(&surface))
                        .await?;
                    job.start_caption(goal, voice, prefetch).await
                },
                false,
            );
            if !accepted {
                rt.idle_if_free()
            }
        }));
    }
}

impl Drop for Backup {
    fn drop(&mut self) {
        self.clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_failure_messages_avoid_repeat_loops() {
        for kind in ["timeout", "connect", "transport", "http", "incomplete"] {
            let msg = backup_failure(kind);
            assert!(!msg.contains("请再说一次"), "{msg}");
            assert!(!msg.contains("请重说"), "{msg}");
        }
    }
}
