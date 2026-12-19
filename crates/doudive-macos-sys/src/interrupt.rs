#![allow(non_upper_case_globals)]
use crate::ffi::*;
use crate::input::DOUDIVE_EVENT_MAGIC;
use libc::c_void;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptReason {
    DoubleEscape,
    HumanMouseMove,
    HumanMouseClick,
    HumanKeyPress,
    ManualStop,
}

impl InterruptReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::DoubleEscape => "双击 Esc 急停",
            Self::HumanMouseMove => "物理鼠标接管 (Human Wins)",
            Self::HumanMouseClick => "物理点击接管 (Human Wins)",
            Self::HumanKeyPress => "物理键盘接管 (Human Wins)",
            Self::ManualStop => "手动停止",
        }
    }
}

pub type InterruptCallback = Arc<dyn Fn(InterruptReason) + Send + Sync>;

struct TapContext {
    agent_executing: Arc<AtomicBool>,
    interrupted: Arc<Mutex<Arc<AtomicBool>>>,
    last_reason: Arc<Mutex<Option<InterruptReason>>>,
    last_esc_at: Mutex<Option<Instant>>,
    last_mouse_pos: Mutex<Option<(f64, f64)>>,
    tap_port: Mutex<Option<usize>>,
    on_interrupt: Option<InterruptCallback>,
}

/// Observe physical input and Double-Esc on a dedicated `CGEventTap` thread.
pub struct HumanInterruptMonitor {
    agent_executing: Arc<AtomicBool>,
    interrupted: Arc<Mutex<Arc<AtomicBool>>>,
    last_reason: Arc<Mutex<Option<InterruptReason>>>,
}

impl HumanInterruptMonitor {
    pub fn spawn(on_interrupt: Option<InterruptCallback>) -> Self {
        let agent_executing = Arc::new(AtomicBool::new(false));
        let interrupted = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));
        let last_reason = Arc::new(Mutex::new(None));

        let ctx = Box::new(TapContext {
            agent_executing: agent_executing.clone(),
            interrupted: interrupted.clone(),
            last_reason: last_reason.clone(),
            last_esc_at: Mutex::new(None),
            last_mouse_pos: Mutex::new(None),
            tap_port: Mutex::new(None),
            on_interrupt,
        });

        thread::Builder::new()
            .name("doudive-event-tap".into())
            .spawn(move || unsafe {
                let ctx_ptr = Box::into_raw(ctx) as *mut c_void;
                let mask: CGEventMask = (1u64 << kCGEventMouseMoved)
                    | (1u64 << kCGEventLeftMouseDown)
                    | (1u64 << kCGEventRightMouseDown)
                    | (1u64 << kCGEventScrollWheel)
                    | (1u64 << kCGEventLeftMouseDragged)
                    | (1u64 << kCGEventKeyDown);

                let mut warned = false;
                let port = loop {
                    let p = CGEventTapCreate(
                        kCGHIDEventTap,
                        kCGHeadInsertEventTap,
                        kCGEventTapOptionListenOnly,
                        mask,
                        event_tap_callback,
                        ctx_ptr,
                    );
                    if !p.is_null() {
                        break p;
                    }
                    if !warned {
                        warn!("CGEventTapCreate waiting for Accessibility permission (will hot-activate once granted)");
                        warned = true;
                    }
                    thread::sleep(Duration::from_secs(2));
                };

                let ctx_ref = &*(ctx_ptr as *const TapContext);
                *ctx_ref.tap_port.lock() = Some(port as usize);

                let src = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
                let rl = CFRunLoopGetCurrent();
                CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
                CGEventTapEnable(port, true);
                info!("CGEventTap Human-Wins & Double-Esc kill switch active");
                CFRunLoopRun();
            })
            .expect("spawn doudive-event-tap thread");

        Self {
            agent_executing,
            interrupted,
            last_reason,
        }
    }

    /// Clears any prior interrupt flag before starting a brand-new user turn.
    pub fn reset(&self) {
        let mut flag = self.interrupted.lock();
        // A spawn_blocking task may outlive its parent. Never clear its token.
        flag.store(true, Ordering::Release);
        *flag = Arc::new(AtomicBool::new(false));
        self.agent_executing.store(false, Ordering::Release);
        *self.last_reason.lock() = None;
    }

    pub fn set_agent_executing(&self, executing: bool) {
        self.agent_executing
            .store(executing && !self.is_interrupted(), Ordering::Release);
    }

    pub fn trigger_manual_stop(&self) {
        self.interrupted.lock().store(true, Ordering::Release);
        self.agent_executing.store(false, Ordering::Release);
        *self.last_reason.lock() = Some(InterruptReason::ManualStop);
    }

    pub fn abort_flag(&self) -> Arc<AtomicBool> {
        self.interrupted.lock().clone()
    }

    pub fn is_interrupted(&self) -> bool {
        self.interrupted.lock().load(Ordering::Acquire)
    }

    pub fn last_reason(&self) -> Option<InterruptReason> {
        *self.last_reason.lock()
    }
}

// If a competing application owns the shortcut, the same physical key
// must remain a human takeover. Never suppress a key or modify its flags.
fn toggles_our_mic(key: i64, flags: CGEventFlags, held: u64) -> bool {
    key == 2 && crate::input::reserved(key, flags, held)
}

extern "C" fn event_tap_callback(
    _proxy: CGEventTapProxy,
    event_type: u32,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef {
    if user_info.is_null() || event.is_null() {
        return event;
    }
    unsafe {
        let ctx = &*(user_info as *const TapContext);

        // Re-enable tap if macOS temporarily disabled it on timeout.
        if event_type == kCGEventTapDisabledByTimeout
            || event_type == kCGEventTapDisabledByUserInput
        {
            if let Some(port_addr) = *ctx.tap_port.lock() {
                CGEventTapEnable(port_addr as CFMachPortRef, true);
            }
            return event;
        }

        // Ignore synthetic Doudive events stamped with our magic tag.
        let tag = CGEventGetIntegerValueField(event, kCGEventSourceUserData);
        if tag == DOUDIVE_EVENT_MAGIC {
            if event_type == kCGEventMouseMoved {
                let pt = CGEventGetLocation(event);
                *ctx.last_mouse_pos.lock() = Some((pt.x, pt.y));
            }
            return event;
        }

        // Double-Escape within 1 second is ALWAYS an immediate global kill switch.
        if event_type == kCGEventKeyDown {
            let keycode = CGEventGetIntegerValueField(event, 9); // kCGKeyboardEventKeycode = 9
            if toggles_our_mic(keycode, CGEventGetFlags(event), crate::input::shortcuts()) {
                return event;
            }
            if keycode == 53 {
                let mut last = ctx.last_esc_at.lock();
                let now = Instant::now();
                if let Some(prev) = *last {
                    if now.duration_since(prev) <= Duration::from_millis(1000) {
                        *last = None;
                        trip_interrupt(ctx, InterruptReason::DoubleEscape);
                        return event;
                    }
                }
                *last = Some(now);
            }
        }

        // Track the idle pointer too. Starting a new task must not compare
        // the next human movement against a synthetic position from hours ago.
        if !ctx.agent_executing.load(Ordering::Acquire) {
            if event_type == kCGEventMouseMoved || event_type == kCGEventLeftMouseDown {
                let pt = CGEventGetLocation(event);
                *ctx.last_mouse_pos.lock() = Some((pt.x, pt.y));
            }
            return event;
        }

        match event_type {
            kCGEventMouseMoved => {
                let pt = CGEventGetLocation(event);
                let mut prev_guard = ctx.last_mouse_pos.lock();
                if let Some((px, py)) = *prev_guard {
                    let dist = ((pt.x - px).powi(2) + (pt.y - py).powi(2)).sqrt();
                    if dist >= 14.0 {
                        *prev_guard = Some((pt.x, pt.y));
                        drop(prev_guard);
                        trip_interrupt(ctx, InterruptReason::HumanMouseMove);
                    }
                } else {
                    *prev_guard = Some((pt.x, pt.y));
                }
            }
            kCGEventScrollWheel | kCGEventLeftMouseDragged => {
                trip_interrupt(ctx, InterruptReason::HumanMouseMove);
            }
            kCGEventLeftMouseDown | kCGEventRightMouseDown => {
                trip_interrupt(ctx, InterruptReason::HumanMouseClick);
            }
            kCGEventKeyDown => {
                trip_interrupt(ctx, InterruptReason::HumanKeyPress);
            }
            _ => {}
        }
    }
    event
}

fn trip_interrupt(ctx: &TapContext, reason: InterruptReason) {
    let was_already = ctx.interrupted.lock().swap(true, Ordering::AcqRel);
    ctx.agent_executing.store(false, Ordering::Release);
    *ctx.last_reason.lock() = Some(reason);
    if !was_already || reason == InterruptReason::DoubleEscape {
        if let Some(cb) = &ctx.on_interrupt {
            cb(reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_registered_voice_shortcut_bypasses_a_takeover() {
        let cmd = kCGEventFlagMaskCommand;
        let ctrl = kCGEventFlagMaskControl;
        let alternate = ctrl | kCGEventFlagMaskAlternate;
        for mic in [cmd, cmd | kCGEventFlagMaskShift, alternate] {
            let active = mic | (ctrl << 32);
            assert!(toggles_our_mic(2, mic, active));
            assert!(!toggles_our_mic(2, mic, 0));
            assert!(!toggles_our_mic(2, mic ^ kCGEventFlagMaskShift, active));
            assert!(!toggles_our_mic(2, mic | 0x0080_0000, active));
            assert!(!toggles_our_mic(53, mic, active));
            assert!(!toggles_our_mic(49, ctrl, active));
            assert!(crate::input::reserved(49, ctrl, active));
            assert!(!crate::input::reserved(49, ctrl, 0));
            assert!(!crate::input::reserved(49, alternate, active));
            assert!(!crate::input::reserved(2, 0, active));
        }
    }
    #[test]
    fn manual_stop_sets_interrupted_and_reset_clears_it() {
        let m = HumanInterruptMonitor {
            agent_executing: Arc::new(AtomicBool::new(false)),
            interrupted: Arc::new(Mutex::new(Arc::new(AtomicBool::new(false)))),
            last_reason: Arc::new(Mutex::new(None)),
        };
        let previous = m.abort_flag();
        m.trigger_manual_stop();
        m.set_agent_executing(true);
        assert!(m.is_interrupted());
        assert_eq!(m.last_reason(), Some(InterruptReason::ManualStop));
        m.reset();
        assert!(!m.is_interrupted());
        assert!(previous.load(Ordering::Acquire));
        assert_eq!(m.last_reason(), None);
    }
}
