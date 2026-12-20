//! Seed can emit a response, a tool and even response.done before the
//! last transcription delta. Only a post-endpoint, matched response can
//! enter this buffer. Never block the media clock while waiting for ASR.
use super::*;

#[derive(Default)]
pub(super) struct FinalInput {
    waiting: Option<(String, String, Instant)>,
    output: Option<Event>,
    frame: Option<Observation>,
    revised: bool,
}

impl FinalInput {
    pub(super) fn begin(&mut self, id: &str, text: &str) {
        *self = Self {
            waiting: Some((id.to_owned(), text.to_owned(), Instant::now())),
            ..Default::default()
        };
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Transcription and output have separate lifetimes. An outstanding
    /// reply cannot suppress whole-audio recovery indefinitely. The caller
    /// must retire the prediction before starting that review.
    pub(super) fn unconfirmed(&self) -> bool {
        self.waiting.is_some()
    }
    pub(super) fn waiting_for(&self, id: &str) -> bool {
        !id.is_empty() && self.waiting.as_ref().is_some_and(|(key, _, _)| key == id)
    }

    // One output for one locally ended turn. A cancelled turn never
    // leaves a runnable prediction, even if its transcript arrives later.
    pub(super) fn intercept(&mut self, event: Event, frame: Option<&Observation>) -> Option<Event> {
        self.defer(event, frame, false)
    }

    pub(super) fn defer(
        &mut self,
        event: Event,
        frame: Option<&Observation>,
        pending: bool,
    ) -> Option<Event> {
        if self.waiting.is_none() && !pending && self.output.is_none() {
            return Some(event);
        }
        match &event {
            Event::Calls(_) | Event::Reply { .. } => {
                if matches!(&event,Event::Reply{question_id,..} if !question_id.is_empty() && self.waiting.as_ref().is_some_and(|(id,_,_)|question_id!=id))
                {
                    return None;
                }
                if self.output.is_none() {
                    self.frame = frame.cloned();
                    self.output = Some(event);
                }
                None
            }
            Event::Done => {
                if self.output.is_none() {
                    // Keep the endpoint pending. The normal, non-mutating
                    // recovery decision must see the same item's FINAL
                    // transcript, never the provisional words.
                    self.output = Some(event);
                }
                None
            }
            Event::Cancelled | Event::Response(_) => {
                self.clear();
                Some(event)
            }
            _ => Some(event),
        }
    }

    pub(super) fn confirm(&mut self, id: &str, final_text: &str, probe: &voice_report::Probe) {
        let Some((expected, provisional, since)) = &self.waiting else {
            return;
        };
        if id != expected || id.is_empty() || final_text.trim().is_empty() {
            return;
        }
        let normalized = |s: &str| {
            s.trim()
                .trim_end_matches(['。', '！', '!'])
                .trim()
                .to_owned()
        };
        self.revised = normalized(provisional) != normalized(final_text)
            || since.elapsed() >= Duration::from_millis(1200);
        measure!(
            probe,
            "final_input",
            initial = recognized_chars(provisional),
            chars = recognized_chars(final_text),
            elapsed_ms = since.elapsed().as_millis(),
            revised = self.revised
        );
        self.waiting = None;
    }

    pub(super) fn ready(&mut self) -> Option<Event> {
        if self.waiting.is_some() {
            return None;
        }
        self.output.take()
    }

    pub(super) fn take(&mut self) -> (bool, Option<Observation>) {
        let prev = std::mem::take(self);
        (prev.revised, prev.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply() -> Event {
        Event::Reply {
            question_id: "1".into(),
            text: "answer".into(),
        }
    }
    #[test]
    fn wait_for_same_item_final_and_drop_any_guess_after_a_revision() {
        let mut hold = FinalInput::default();
        hold.begin("1", "打开火山引擎官网");
        assert!(hold.intercept(reply(), None).is_none());
        assert!(hold.intercept(Event::Done, None).is_none());
        let probe = voice_report::Probe::default();
        hold.confirm("2", "打开别的窗口", &probe);
        hold.confirm("1", "", &probe);
        assert!(hold.ready().is_none());
        hold.confirm("1", "打开火山引擎官网看看最近的新模型", &probe);
        assert!(matches!(hold.ready(), Some(Event::Reply { .. })));
        assert!(hold.ready().is_none());
        assert!(hold.take().0);
        assert!(!hold.take().0);
    }
    #[test]
    fn a_cancelled_or_superseded_prediction_cannot_be_replayed() {
        let probe = voice_report::Probe::default();
        for event in [Event::Cancelled, Event::Response("2".into())] {
            let mut hold = FinalInput::default();
            hold.begin("1", "继续");
            hold.intercept(reply(), None);
            hold.intercept(event, None);
            hold.confirm("1", "继续。", &probe);
            assert!(hold.ready().is_none());
        }
    }
    #[test]
    fn empty_response_before_final_waits_without_inventing_an_action() {
        let mut hold = FinalInput::default();
        hold.begin("q", "半句");
        assert!(hold.intercept(Event::Done, None).is_none());
        assert!(hold.ready().is_none());
        hold.confirm("q", "半句补全了", &voice_report::Probe::default());
        assert!(matches!(hold.ready(), Some(Event::Done)));
        assert!(hold.ready().is_none());
    }
    #[test]
    fn a_tool_waiting_on_missing_asr_cannot_escape_after_review_begins() {
        let mut hold = FinalInput::default();
        hold.begin("1", "请打开");
        assert!(hold.intercept(Event::Calls(vec![]), None).is_none());
        assert!(hold.intercept(Event::Done, None).is_none());
        assert!(hold.unconfirmed());
        hold.clear();
        hold.confirm("1", "请打开另一个窗口", &voice_report::Probe::default());
        assert!(!hold.unconfirmed());
        assert!(hold.ready().is_none());
        assert!(!hold.take().0);
    }
    #[test]
    fn same_words_do_not_require_an_extra_model_call() {
        let mut hold = FinalInput::default();
        hold.begin("1", "打开 Safari");
        hold.intercept(reply(), None);
        hold.confirm("1", "打开 Safari。", &voice_report::Probe::default());
        assert!(hold.ready().is_some());
        assert!(!hold.take().0);
    }
}

#[cfg(test)]
mod deferred_output_tests {
    use super::*;
    #[test]
    fn simultaneous_second_reading_defers_a_tool_once_and_cancel_always_wins() {
        let mut hold = FinalInput::default();
        assert!(hold.defer(Event::Calls(Vec::new()), None, true).is_none());
        assert!(hold.defer(Event::Done, None, true).is_none());
        assert!(matches!(hold.ready(), Some(Event::Calls(_))));
        assert!(hold.ready().is_none());
        assert!(hold.defer(Event::Calls(Vec::new()), None, true).is_none());
        assert!(matches!(
            hold.defer(Event::Cancelled, None, true),
            Some(Event::Cancelled)
        ));
        assert!(hold.ready().is_none());
        assert!(hold.defer(Event::Done, None, true).is_none());
        hold.clear();
        assert!(hold.ready().is_none());
    }
}
