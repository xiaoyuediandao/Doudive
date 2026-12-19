//! Pause listening when another app opens an audio input. No voiceprint,
//! device tap, app name or local transcription is involved. A user can
//! explicitly re-enable the microphone, including during an ongoing call.
use super::*;

#[derive(Default)]
pub(super) struct Inputs {
    known: Option<Vec<u32>>,
}

impl Inputs {
    fn opened(&mut self, sample: Option<Vec<u32>>) -> bool {
        let Some(now) = sample else {
            return false;
        };
        let changed = self
            .known
            .as_ref()
            .is_some_and(|old| now.iter().any(|id| !old.contains(id)));
        self.known = Some(now);
        changed
    }
}

impl DoudiveRuntime {
    fn input_sample(&self) -> Option<Vec<u32>> {
        #[cfg(feature = "desktop-check")]
        if self.has_fixture() {
            return Some(if self.fixture_call.load(Ordering::Acquire) {
                vec![1]
            } else {
                vec![]
            });
        }
        bridge::other_mic_inputs()
    }

    #[cfg(feature = "desktop-check")]
    pub fn test_call(&self, active: bool) {
        if self.has_fixture() {
            self.fixture_call.store(active, Ordering::Release);
        }
    }

    pub(super) fn input_baseline(&self) -> Inputs {
        Inputs {
            known: self.input_sample(),
        }
    }

    pub(super) fn watch_inputs(self: &Arc<Self>, session: Arc<()>, mut inputs: Inputs) {
        let weak = Arc::downgrade(self);
        let probe = self.diagnostic();
        self.rt_handle.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(220)).await;
                let Some(rt) = weak.upgrade() else {
                    return;
                };
                if rt
                    .voice_mode
                    .lock()
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(&session, current))
                {
                    return;
                }
                // HAL queries cannot obstruct the audio worker or websocket.
                let sample = rt.clone();
                let Ok(state) = tokio::task::spawn_blocking(move || sample.input_sample()).await
                else {
                    return;
                };
                if inputs.opened(state) {
                    measure!(probe, "other_mic_stop");
                    if rt.mute_session(Some(&session)) {
                        rt.tip("其他应用开始收音，麦克风已关");
                    }
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_new_input_is_a_signal() {
        let mut inputs = Inputs::default();
        assert!(!inputs.opened(None));
        assert!(!inputs.opened(Some(vec![3, 4])));
        assert!(!inputs.opened(Some(vec![4, 3])));
        assert!(!inputs.opened(None));
        assert!(!inputs.opened(Some(vec![4])));
        assert!(inputs.opened(Some(vec![4, 3])));
        assert!(!inputs.opened(Some(vec![])));
        assert!(inputs.opened(Some(vec![1])));
        // A new explicit start adopts already running clients.
        let mut restarted = Inputs::default();
        assert!(!restarted.opened(Some(vec![1])));
        assert!(restarted.opened(Some(vec![2])));
    }
}
