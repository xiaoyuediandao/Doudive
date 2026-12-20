//! A wire can keep acknowledging audio while the recognizer is silent.
//! Handshake a fresh, empty session in parallel. It receives no samples
//! or pictures until ownership passes at a quiet boundary. Never replay
//! speech or carry tool IDs / predictions across the boundary.
use super::*;

#[derive(Default)]
struct Health {
    misses: u8,
    requested: bool,
    last_attempt: Option<Instant>,
}

impl Health {
    fn missed(&mut self, corroborated: bool) {
        self.misses = self.misses.saturating_add(1);
        self.requested |= corroborated || self.misses >= 2;
    }
    fn heard(&mut self) {
        self.requested = false;
        self.misses = 0;
    }
    fn eligible(&self, quiet: bool) -> bool {
        quiet
            && self.requested
            && self
                .last_attempt
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(15))
    }
}

#[derive(Default)]
pub(super) struct Channel {
    health: Health,
    // Several service-side starts with no corresponding microphone
    // onset can be a peer stuck cycling through cancelled responses.
    unmatched: Option<(Instant, u8)>,
    // A faster auxiliary result may retire the primary item first.
    // Let the peer finish without holding the action or replaying it.
    expected: Option<Instant>,
    opening: tokio::task::JoinSet<Result<RealtimeSocket>>,
}

impl Channel {
    pub(super) fn local_onset(&mut self) {
        self.unmatched = None;
    }
    pub(super) fn remote_only(&mut self, now: Instant) -> bool {
        let (first, count) = self
            .unmatched
            .filter(|(first, _)| now.saturating_duration_since(*first) < Duration::from_secs(2))
            .unwrap_or((now, 0));
        self.unmatched = Some((first, count.saturating_add(1)));
        if count == 2 && !self.health.requested {
            self.missed(true);
            return true;
        }
        false
    }
    pub(super) fn expect(&mut self, ended: Instant) {
        self.expected.get_or_insert(ended);
    }
    pub(super) fn late_caption(&mut self) {
        if self.expected.is_some() {
            self.heard();
        }
    }
    pub(super) fn missed(&mut self, corroborated: bool) {
        self.expected = None;
        self.health.missed(corroborated);
    }
    pub(super) fn heard(&mut self) {
        self.unmatched = None;
        self.expected = None;
        self.health.heard();
        if !self.opening.is_empty() {
            self.opening = Default::default();
        }
    }
    pub(super) fn requested(&mut self) -> bool {
        if self
            .expected
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(1200))
        {
            self.missed(true);
        }
        self.health.requested
    }
    pub(super) fn poll(
        &mut self,
        rt: &DoudiveRuntime,
        quiet: bool,
        probe: &voice_report::Probe,
    ) -> Option<RealtimeSocket> {
        if !self.opening.is_empty() {
            // The original session wins if speech resumes. No part of a
            // sentence can be assigned to the replacement by a late task.
            if !quiet {
                self.opening = Default::default();
                measure!(probe, "asr_channel", stage = 2, misses = self.health.misses);
                return None;
            }
            let ready = self.opening.try_join_next()?.ok().and_then(Result::ok);
            measure!(
                probe,
                "asr_channel",
                stage = if ready.is_some() { 1 } else { 3 },
                misses = self.health.misses
            );
            self.heard();
            return ready;
        }
        if !self.health.eligible(quiet) {
            return None;
        }
        let settings = rt.settings.read().clone();
        let key = rt.realtime_key.read().0.clone();
        if key.is_empty() {
            self.health.heard();
            return None;
        }
        self.health.last_attempt = Some(Instant::now());
        measure!(probe, "asr_channel", stage = 0, misses = self.health.misses);
        self.opening.spawn(async move {
            RealtimeSocket::connect(&key, settings.operating_mode, &settings.custom_instructions)
                .await
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_burst_of_unmatched_starts_can_request_one_quiet_handoff() {
        let mut c = Channel::default();
        let first = Instant::now();
        assert!(!c.remote_only(first));
        assert!(!c.remote_only(first));
        c.local_onset();
        assert!(!c.remote_only(first));
        let later = first + Duration::from_secs(4);
        assert!(!c.remote_only(later));
        assert!(!c.remote_only(later));
        assert!(c.remote_only(later));
        assert!(!c.remote_only(later));
        assert!(c.requested());
        assert!(!c.health.eligible(false));
        c.heard();
        assert!(!c.requested());
    }
    #[test]
    fn slow_primary_may_finish_after_dispatch_but_a_silent_peer_is_replaced() {
        let mut c = Channel::default();
        c.expect(Instant::now());
        assert!(!c.requested());
        c.late_caption();
        assert!(c.expected.is_none());
        c.expect(Instant::now() - Duration::from_secs(2));
        assert!(c.requested());
        assert!(c.requested());
        assert_eq!(c.health.misses, 1);
        c.late_caption();
        assert!(c.requested());
        c.heard();
        assert!(!c.requested());
    }
    #[test]
    fn isolated_noise_never_forces_a_new_session() {
        let mut h = Health::default();
        h.missed(false);
        assert!(!h.eligible(true));
        h.heard();
        h.missed(false);
        assert!(!h.eligible(true));
        h.missed(false);
        assert!(h.eligible(true));
        assert!(!h.eligible(false));
        h.heard();
        assert!(!h.eligible(true));
        h.missed(true);
        assert!(h.eligible(true));
        h.last_attempt = Some(Instant::now());
        assert!(!h.eligible(true));
    }
}
