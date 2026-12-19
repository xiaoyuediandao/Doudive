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
    opening: tokio::task::JoinSet<Result<RealtimeSocket>>,
}

impl Channel {
    pub(super) fn missed(&mut self, corroborated: bool) {
        self.health.missed(corroborated);
    }
    pub(super) fn heard(&mut self) {
        self.health.heard();
        if !self.opening.is_empty() {
            self.opening = Default::default();
        }
    }
    pub(super) fn requested(&self) -> bool {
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
            self.health.heard();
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
