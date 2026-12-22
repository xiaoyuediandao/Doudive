//! Prefix boundary tracker. Trusts the primary ASR transcript directly
//! instead of rejecting phrases with "没听清开头，请从第一步再说一次" or
//! blocking on blind-listen verification.
use super::*;

#[derive(Default)]
pub(in super::super) struct Listener {
    leading: String,
}

impl Listener {
    pub(in super::super) fn reset(&mut self) {
        self.leading.clear();
    }

    pub(in super::super) fn boundary(&mut self, caption: &str) {
        if self.leading.is_empty() {
            self.leading = caption.chars().take(160).collect();
        }
    }

    pub(in super::super) fn consider(
        &mut self,
        _rt: &Arc<DoudiveRuntime>,
        _caption: &str,
        _stamp: Stamp,
        _session: &Arc<AtomicBool>,
        _audio: &Option<(Vec<i16>, u64)>,
        _opening: &OnsetWindow,
    ) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_tracks_boundary_without_rejecting_speech() {
        let mut listener = Listener::default();
        listener.boundary("打开浏览器");
        assert_eq!(listener.leading, "打开浏览器");
        listener.reset();
        assert!(listener.leading.is_empty());
    }
}
