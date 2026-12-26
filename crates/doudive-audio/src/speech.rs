//! Streaming speech evidence for endpoint timing only. The wire and review
//! recording always keep the original PCM. There is no transcription here.
use earshot::{Detector, FRAME_SIZE};

pub(super) struct Speech {
    detector: Box<Detector>,
    carry: [f32; FRAME_SIZE],
    used: usize,
    votes: u8,
    quiet_frames: u16,
    unheard_frames: u16,
    heard: bool,
    score: f32,
}

impl Default for Speech {
    fn default() -> Self {
        Self {
            detector: Detector::default_boxed(),
            carry: [0.; FRAME_SIZE],
            used: 0,
            votes: 0,
            quiet_frames: 0,
            unheard_frames: 0,
            heard: false,
            score: 0.,
        }
    }
}

impl Speech {
    // Each network packet is 20 ms. Feed consecutive 16 ms frames without
    // padding, skipping or counting any sample twice across packet boundaries.
    pub(super) fn observe(&mut self, mut samples: &[f32]) {
        while !samples.is_empty() {
            let n = samples.len().min(FRAME_SIZE - self.used);
            self.carry[self.used..self.used + n].copy_from_slice(&samples[..n]);
            self.used += n;
            samples = &samples[n..];
            if self.used == FRAME_SIZE {
                self.used = 0;
                let score = self.detector.predict(self.carry.as_slice()).as_f32();
                self.vote(score);
            }
        }
    }

    fn vote(&mut self, score: f32) {
        self.score = score;
        self.votes = self.votes << 1 | u8::from(score >= 0.65);
        self.heard |= self.votes.count_ones() >= 4;
        self.quiet_frames = if score < 0.5 {
            self.quiet_frames.saturating_add(1)
        } else {
            0
        };
        self.unheard_frames = if self.heard {
            0
        } else {
            self.unheard_frames.saturating_add(1)
        };
    }

    // A high RMS on its own is not continued speech: an open mic can stay
    // above -55 dBFS all day. Only supplement the energy test after actual
    // speech. Loud new sounds still revoke a pending endpoint immediately.
    pub(super) fn background(&self, rms: f32) -> bool {
        self.heard && self.quiet_frames >= 2 && rms <= 0.04
    }

    pub(super) fn present(&self) -> bool {
        self.heard && self.quiet_frames == 0
    }

    pub(super) fn unvoiced(&self) -> bool {
        !self.heard && (self.quiet_frames >= 80 || self.unheard_frames >= 110)
    }

    /// True when an earlier brief burst set `heard = true` without opening an utterance and the
    /// channel has since been quiet for ~400ms (`25 x 16ms`), so stale `heard` can be cleared.
    pub(super) fn stale_heard(&self) -> bool {
        self.heard && self.quiet_frames >= 25
    }

    pub(super) fn next_turn(&mut self) {
        // Keep the continuous stream and its partial frame, never a vote
        // from the preceding instruction.
        self.votes = 0;
        self.unheard_frames = 0;
        self.heard = false;
    }

    pub(super) fn level(&self) -> (u8, bool) {
        ((self.score * 100.).round() as u8, self.heard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_partial_frames_between_twenty_millisecond_packets() {
        let mut direct = Speech::default();
        let mut packets = Speech::default();
        let data: Vec<_> = (0..320 * 29)
            .map(|i| ((i as f32) * 0.103).sin() * 0.05)
            .collect();
        for frame in data.chunks(FRAME_SIZE) {
            direct.observe(frame);
        }
        for packet in data.chunks(320) {
            packets.observe(packet);
        }
        assert_eq!(packets.level(), direct.level());
        assert_eq!(packets.used, data.len() % FRAME_SIZE);
        assert_eq!(
            &packets.carry[..packets.used],
            &data[data.len() - packets.used..]
        );
        assert_eq!(packets.votes, direct.votes);
        assert_eq!(packets.quiet_frames, direct.quiet_frames);
    }

    #[test]
    fn room_tone_is_quiet_only_after_sustained_speech_and_never_grants_an_action() {
        let mut s = Speech::default();
        for _ in 0..100 {
            s.vote(0.02);
        }
        assert!(s.unvoiced());
        assert!(!s.present());
        for _ in 0..3 {
            s.vote(0.99);
        }
        assert!(!s.present());
        s.vote(0.75);
        assert!(s.present());
        s.vote(0.12);
        assert!(!s.background(0.009));
        s.vote(0.12);
        assert!(s.background(0.009));
        assert!(!s.background(0.10));
        s.vote(0.87);
        assert!(!s.background(0.009));
        s.next_turn();
        assert!(!s.present());
    }

    #[test]
    fn flickering_mid_score_room_noise_eventually_counts_as_unvoiced() {
        let mut s = Speech::default();
        for i in 0..120 {
            // Room noise oscillating around 0.55 never hits speech >= 0.65
            s.vote(if i % 3 == 0 { 0.55 } else { 0.35 });
        }
        assert!(!s.present());
        assert!(s.unvoiced());
    }
}
