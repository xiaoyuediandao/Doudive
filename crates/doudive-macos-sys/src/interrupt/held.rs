//! The event tap can miss a release (e.g. while disabled). A timeout is
//! never evidence that the user let go. Check only outstanding presses,
//! outside the tap lock, and require two independent all-up observations.
use super::*;

pub(super) const MODIFIERS: CGEventFlags = kCGEventFlagMaskCommand
    | kCGEventFlagMaskShift
    | kCGEventFlagMaskAlternate
    | kCGEventFlagMaskControl;

const SETTLE: Duration = Duration::from_millis(180);
const RECHECK: Duration = Duration::from_millis(90);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Held {
    pub keys: u128,
    pub buttons: u32,
    pub modifiers: CGEventFlags,
}

impl Held {
    pub fn blocker(self) -> Option<InputBlock> {
        if self.buttons != 0 {
            Some(InputBlock::Button)
        } else if self.keys != 0 {
            Some(InputBlock::Key)
        } else if self.modifiers != 0 {
            Some(InputBlock::Modifier)
        } else {
            None
        }
    }

    pub fn released(self) -> bool {
        self.released_in(|source| unsafe {
            // Never scan unrelated key codes or expose a key in diagnostics.
            let mut keys = self.keys;
            while keys != 0 {
                if CGEventSourceKeyState(source, keys.trailing_zeros() as CGKeyCode) {
                    return false;
                }
                keys &= keys - 1;
            }
            let mut buttons = self.buttons;
            while buttons != 0 {
                if CGEventSourceButtonState(source, buttons.trailing_zeros()) {
                    return false;
                }
                buttons &= buttons - 1;
            }
            CGEventSourceFlagsState(source) & MODIFIERS == 0
        })
    }

    fn released_in(self, up: impl Fn(i32) -> bool) -> bool {
        self.blocker().is_some()
            && up(kCGEventSourceStateHIDSystemState)
            && up(kCGEventSourceStateCombinedSessionState)
    }
}

#[derive(Default)]
pub(super) struct ReleaseCheck {
    revision: u64,
    after: Option<Instant>,
    sampled_up: bool,
}

impl ReleaseCheck {
    pub fn changed(&mut self, now: Instant) {
        self.revision = self.revision.wrapping_add(1);
        self.after = Some(now + SETTLE);
        self.sampled_up = false;
    }

    pub fn due(&self, now: Instant) -> Option<u64> {
        self.after.filter(|at| now >= *at).map(|_| self.revision)
    }

    pub fn recheck_delay(&self, now: Instant) -> Option<Duration> {
        if !self.sampled_up {
            return None;
        }
        self.after.map(|at| at.saturating_duration_since(now))
    }

    pub fn confirm(&mut self, revision: u64, up: bool, now: Instant) -> bool {
        // A repeat, a new press of the same key, or even another reader
        // finishing the same probe must invalidate this result.
        if self.revision != revision {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        self.after = Some(now + RECHECK);
        let confirmed = self.sampled_up && up;
        self.sampled_up = up && !confirmed;
        confirmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_a_held_device_nor_a_held_session_can_be_ignored() {
        let held = Held {
            keys: 1,
            ..Held::default()
        };
        for device in [false, true] {
            for session in [false, true] {
                assert_eq!(
                    held.released_in(|source| match source {
                        kCGEventSourceStateHIDSystemState => device,
                        kCGEventSourceStateCombinedSessionState => session,
                        _ => unreachable!(),
                    }),
                    device && session
                );
            }
        }
    }
}
