//! Direct voice command delivery. Never blocks normal voice commands
//! behind a 12-60s confirmation banner ("按这句语音执行吗？").
use super::*;

pub(super) struct Reviewed {
    pub stamp: focus::Stamp,
    pub words: String,
    pub audio: Option<(Vec<i16>, u64)>,
    pub original: Option<focus::Surface>,
    pub sent: Option<focus::Surface>,
}

impl Reviewed {
    pub(super) fn deliver(
        self,
        rt: &Arc<DoudiveRuntime>,
        active: &AtomicBool,
        progress: Option<watch::Review>,
    ) -> bool {
        let Self {
            stamp,
            words,
            audio,
            original,
            sent,
        } = self;
        if rt.stamp() != stamp || rt.editing_command.load(Ordering::Acquire) {
            return false;
        }
        let Some(text) = rt.admit(&words, stamp, Some(active)) else {
            return false;
        };
        let context = text.to_owned();
        let ax = rt.settings.read().enable_ax_tree;
        bridge::voice_stage(bridge::VoiceStage::Planning);
        rt.start_work(
            Origin::Voice(active, stamp),
            Some(context.clone()),
            move |mut job| async move {
                let report = progress.map(|link| link.attach(&job));
                let result = async {
                    job.check()?;
                    let independent =
                        brain::Plan::independent_request(&context, &job.settings.read());
                    if let Some(plan) = independent {
                        return job.run_independent(plan).await;
                    }
                    let (opening, surface) = resolve_voice_surfaces(original, sent, ax).await;
                    if opening.is_some() && surface.is_some() {
                        job.accept_voice_window(opening, surface.as_ref()).await?;
                    }
                    job.start_caption(context, audio, None).await
                }
                .await;
                if let Some(end) = report {
                    end.finish(result.is_ok()).await;
                }
                result
            },
            false,
        )
    }
}
