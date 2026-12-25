//! Invalidate a pending device start at the mute gesture, even when the
//! ordered controls thread is still waiting for echo cancellation setup.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(super) struct MicStart {
    revision: AtomicU64,
    receiving: AtomicU64,
    device: Mutex<()>,
}

impl MicStart {
    // Zero is reserved for a closed input.
    pub(super) fn ticket(&self) -> u64 {
        self.revision.load(Ordering::Acquire) + 1
    }

    pub(super) fn cancel(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn close(&self) {
        self.receiving.store(0, Ordering::Release);
    }

    pub(super) fn accepting(&self) -> bool {
        self.receiving.load(Ordering::Acquire) == self.ticket()
    }

    pub(super) fn prepare(&self, allocate: impl FnOnce()) {
        // A gesture that got here first already sets up the graph.
        if let Some(_device) = self.device.try_lock() {
            if !self.accepting() {
                allocate();
            }
        }
    }

    /// The network handshake can overlap preparation. Only the actual
    /// hardware start waits, and it must recheck the original gesture.
    pub(super) fn open(&self, ticket: u64, start: impl FnOnce() -> bool) -> Option<bool> {
        let _device = self.device.lock();
        if self.ticket() != ticket {
            return None;
        }
        self.receiving.store(ticket, Ordering::Release);
        let opened = start();
        if !opened || self.ticket() != ticket {
            self.close();
        }
        (self.ticket() == ticket).then_some(opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_during_graph_setup_prevents_late_input_and_allows_reopen() {
        let mic = MicStart::default();
        let ticket = mic.ticket();
        std::thread::scope(|workers| {
            mic.prepare(|| {
                workers.spawn(|| {
                    assert_eq!(mic.open(ticket, || panic!("stale start")), None);
                });
                mic.cancel();
                assert!(!mic.accepting());
            });
        });
        let next = mic.ticket();
        assert_eq!(mic.open(next, || true), Some(true));
        assert!(mic.accepting());
        mic.prepare(|| panic!("must not touch active input"));
        mic.close();
        assert!(!mic.accepting());
    }

    #[test]
    fn mute_while_driver_is_starting_blocks_late_packets() {
        let mic = MicStart::default();
        for _ in 0..100 {
            let ticket = mic.ticket();
            assert_eq!(
                mic.open(ticket, || {
                    assert!(mic.accepting());
                    mic.cancel();
                    assert!(!mic.accepting());
                    true
                }),
                None
            );
            assert!(!mic.accepting());
            assert_eq!(mic.open(mic.ticket(), || false), Some(false));
            assert!(!mic.accepting());
        }
    }
}
