//! Read-only feedback from the input clock. Never make an endpoint,
//! commit a command or display a transcript from these hints.
use super::bridge::VoiceInput;

#[derive(Default)]
pub(super) struct Feedback {
    previous: Option<VoiceInput>,
    characters: usize,
    unchanged: u8,
}

impl Feedback {
    /// Called at 10 Hz while the local gate is open. A tentative count
    /// can go down when the cloud revises a partial transcription.
    pub(super) fn observe(&mut self, characters: usize) -> Option<VoiceInput> {
        if self.characters != characters {
            self.characters = characters;
            self.unchanged = 0;
        }
        self.unchanged = self.unchanged.saturating_add(1);
        let next = match (characters, self.unchanged >= 40) {
            (0, false) => VoiceInput::Receiving,
            (0, true) => VoiceInput::NoWords,
            (_, true) => VoiceInput::AwaitingPause,
            (n, false) => VoiceInput::Recognized(n),
        };
        (self.previous.replace(next) != Some(next)).then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_capturing_recognizing_and_waiting_without_repeating_prompts() {
        let mut ui = Feedback::default();
        assert_eq!(ui.observe(0), Some(VoiceInput::Receiving));
        assert_eq!(ui.observe(0), None);
        assert_eq!(ui.observe(2), Some(VoiceInput::Recognized(2)));
        assert_eq!(ui.observe(24), Some(VoiceInput::Recognized(24)));
        for _ in 1..39 {
            assert_eq!(ui.observe(24), None);
        }
        assert_eq!(ui.observe(24), Some(VoiceInput::AwaitingPause));
        assert_eq!(ui.observe(23), Some(VoiceInput::Recognized(23)));
        let mut next = Feedback::default();
        assert_eq!(next.observe(0), Some(VoiceInput::Receiving));
        for _ in 1..39 {
            assert_eq!(next.observe(0), None);
        }
        assert_eq!(next.observe(0), Some(VoiceInput::NoWords));
        assert_eq!(next.observe(2), Some(VoiceInput::Recognized(2)));
    }
}
