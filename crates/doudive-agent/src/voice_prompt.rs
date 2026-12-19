//! A disputed transcript is a draft. It holds no execution slot, tool,
//! coordinate or permission. A new utterance, editor, task or mic session
//! invalidates the draft. The audio, video and event pumps keep running.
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
        exact: bool,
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
        rt.start_work(
            Origin::Voice(active, stamp),
            Some(context.clone()),
            move |mut job| async move {
                let report = progress.map(|link| link.attach(&job));
                let result = async {
                    if exact {
                        // A human accepted this text. No subsequent ASR correction
                        // may substitute a different instruction or add a suffix.
                        job.check()?;
                        let independent =
                            brain::Plan::independent_request(&context, &job.settings.read());
                        if let Some(plan) = independent {
                            return job.run_independent(plan).await;
                        }
                        job.accept_voice_window(original, sent.as_ref()).await?;
                        return job
                            .run_caption_task(UserInputTurn::Text(context), audio, None, true, None)
                            .await;
                    }
                    job.fresh_voice(context, audio, original, sent.as_ref())
                        .await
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

// The existing non-activating confirmation panel fits two lines. Split
// explicitly and require every page, including the end, to be accepted.
fn pages(words: &str) -> VecDeque<String> {
    let mut lines = VecDeque::new();
    let mut page = String::new();
    for (i, c) in words.chars().enumerate() {
        if i > 0 && i % 40 == 0 {
            lines.push_back(std::mem::take(&mut page));
        }
        if i % 40 == 20 {
            page.push('\n');
        }
        page.push(c);
    }
    if !page.is_empty() {
        lines.push_back(page);
    }
    lines
}

pub(super) struct Prompt {
    rt: Arc<DoudiveRuntime>,
    input: Option<Reviewed>,
    reply: Option<oneshot::Receiver<bool>>,
    until: Instant,
    parts: VecDeque<String>,
    total: usize,
}

impl Prompt {
    pub(super) fn begin(
        rt: &Arc<DoudiveRuntime>,
        active: &AtomicBool,
        input: Reviewed,
    ) -> Option<Self> {
        let parts = pages(&input.words);
        let mut request = Self {
            rt: rt.clone(),
            input: Some(input),
            reply: None,
            until: Instant::now(),
            total: parts.len(),
            parts,
        };
        if !request.present(active) {
            return None;
        }
        bridge::append_log("语音核对有分歧，请确认听到的整句。重新说话会取消这次确认");
        Some(request)
    }
    fn current(&self, active: &AtomicBool, stamp: focus::Stamp) -> bool {
        active.load(Ordering::Acquire)
            && self
                .input
                .as_ref()
                .is_some_and(|input| input.stamp == stamp)
            && !stamp.occupied
            && !stamp.paused
            && !self.rt.editing_command.load(Ordering::Acquire)
            && !self.rt.settings.read().require_wake_word
    }
    fn present(&mut self, active: &AtomicBool) -> bool {
        let Some(page) = self.parts.pop_front() else {
            return false;
        };
        let guard = self.rt.active_task.lock();
        if !self.current(active, guard.stamp()) {
            return false;
        }
        let mut slot = self.rt.pending_confirm.lock();
        if slot.is_some() {
            return false;
        }
        let n = self.total - self.parts.len();
        let title = if self.total == 1 {
            "按这句语音执行吗？".to_string()
        } else if self.parts.is_empty() {
            format!("确认整句并执行吗？（{n}/{}）", self.total)
        } else {
            format!("核对语音，下一段（{n}/{}）", self.total)
        };
        let (tx, rx) = oneshot::channel();
        *slot = Some(tx);
        self.reply = Some(rx);
        let seconds = self.rt.settings.read().confirm_countdown_secs.clamp(12, 60);
        self.until = Instant::now() + Duration::from_secs(seconds);
        bridge::set_status(PillStatusCode::Confirming, "请核对语音");
        bridge::show_confirm_banner(&title, &page, 0., seconds as i32);
        true
    }
    pub(super) fn poll(&mut self, active: &AtomicBool) -> Option<bool> {
        use tokio::sync::oneshot::error::TryRecvError;
        if !self.current(active, self.rt.stamp()) || Instant::now() >= self.until {
            return Some(false);
        }
        match self.reply.as_mut()?.try_recv() {
            Ok(true) if self.parts.is_empty() => Some(true),
            Ok(true) if self.present(active) => None,
            Err(TryRecvError::Empty) => None,
            _ => Some(false),
        }
    }
    pub(super) fn take(mut self) -> Reviewed {
        self.input.take().unwrap()
    }
}

impl Drop for Prompt {
    fn drop(&mut self) {
        let Some(rx) = &mut self.reply else {
            return;
        };
        rx.close();
        let _guard = self.rt.active_task.lock();
        let mut pending = self.rt.pending_confirm.lock();
        // A newer task may already own the banner. Its channel is open.
        if pending.as_ref().is_some_and(|tx| tx.is_closed()) {
            pending.take();
            bridge::hide_confirm_banner();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_sees_every_word_including_final_restrictions() {
        for n in [1, 19, 20, 21, 39, 40, 41, 78, 219] {
            let s = format!("{}最后一步", "核".repeat(n));
            let all = pages(&s);
            assert!(all
                .iter()
                .all(|s| s.lines().count() <= 2 && s.lines().all(|l| l.chars().count() <= 20)));
            assert_eq!(all.into_iter().collect::<String>().replace('\n', ""), s);
        }
    }
}
