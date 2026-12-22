//! Pause listening when another app opens an audio input. No voiceprint,
//! device tap, app name or local transcription is involved. A user can
//! explicitly re-enable the microphone, including during an ongoing call.
use super::*;

const POLL_INTERVAL: Duration = Duration::from_millis(1000);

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

async fn watch_loop<F, Fut>(
    interval: Duration,
    mut inputs: Inputs,
    is_active: impl Fn() -> bool,
    is_enabled: impl Fn() -> bool,
    mut sample: F,
    on_opened: impl FnOnce(),
) where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Option<Vec<u32>>>>,
{
    loop {
        tokio::time::sleep(interval).await;
        if !is_active() {
            return;
        }
        if !is_enabled() {
            // Stay completely idle when disabled: zero CoreAudio HAL / code-signing polls.
            inputs = Inputs::default();
            continue;
        }
        let Some(state) = sample().await else {
            return;
        };
        if inputs.opened(state) {
            on_opened();
            return;
        }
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
        if !self.settings.read().pause_on_other_mic {
            return Inputs::default();
        }
        Inputs {
            known: self.input_sample(),
        }
    }

    pub(super) fn watch_inputs(self: &Arc<Self>, session: Arc<()>, inputs: Inputs) {
        let weak = Arc::downgrade(self);
        let probe = self.diagnostic();
        self.rt_handle.spawn(async move {
            let active_rt = {
                let weak = weak.clone();
                let session = session.clone();
                move || {
                    weak.upgrade().is_some_and(|rt| {
                        rt.voice_mode
                            .lock()
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(&session, current))
                    })
                }
            };
            let enabled = {
                let weak = weak.clone();
                move || {
                    weak.upgrade()
                        .is_some_and(|rt| rt.settings.read().pause_on_other_mic)
                }
            };
            let sample = {
                let weak = weak.clone();
                move || {
                    let rt = weak.upgrade();
                    async move {
                        let rt = rt?;
                        // HAL queries cannot obstruct the audio worker or websocket.
                        tokio::task::spawn_blocking(move || rt.input_sample())
                            .await
                            .ok()
                    }
                }
            };
            watch_loop(POLL_INTERVAL, inputs, active_rt, enabled, sample, || {
                let Some(rt) = weak.upgrade() else {
                    return;
                };
                measure!(probe, "other_mic_stop");
                if rt.mute_session(Some(&session)) {
                    rt.tip("其他应用开始收音，麦克风已关");
                }
            })
            .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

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

    #[test]
    fn poll_interval_is_one_second() {
        assert_eq!(POLL_INTERVAL, Duration::from_millis(1000));
    }

    #[tokio::test]
    async fn input_watch_stays_idle_when_pause_on_other_mic_is_false() {
        let ticks = Arc::new(AtomicUsize::new(0));
        let hal_calls = Arc::new(AtomicUsize::new(0));
        let triggered = Arc::new(AtomicBool::new(false));
        let t = ticks.clone();
        let h = hal_calls.clone();
        let trig = triggered.clone();

        watch_loop(
            Duration::from_millis(2),
            Inputs {
                known: Some(vec![]),
            },
            move || t.fetch_add(1, Ordering::Relaxed) < 5,
            || false,
            move || {
                h.fetch_add(1, Ordering::Relaxed);
                async { Some(Some(vec![99])) }
            },
            move || trig.store(true, Ordering::Relaxed),
        )
        .await;

        assert_eq!(hal_calls.load(Ordering::Relaxed), 0);
        assert!(!triggered.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn input_watch_polls_and_triggers_when_pause_on_other_mic_is_true() {
        let hal_calls = Arc::new(AtomicUsize::new(0));
        let triggered = Arc::new(AtomicBool::new(false));
        let h = hal_calls.clone();
        let trig = triggered.clone();

        watch_loop(
            Duration::from_millis(2),
            Inputs {
                known: Some(vec![1]),
            },
            || true,
            || true,
            move || {
                let n = h.fetch_add(1, Ordering::Relaxed);
                async move { Some(Some(if n == 0 { vec![1] } else { vec![1, 2] })) }
            },
            move || trig.store(true, Ordering::Relaxed),
        )
        .await;

        assert_eq!(hal_calls.load(Ordering::Relaxed), 2);
        assert!(triggered.load(Ordering::Relaxed));
    }
}
