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
    HumanGesture,
    HumanKeyPress,
    ManualStop,
}

impl InterruptReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::DoubleEscape => "双击 Esc 急停",
            Self::HumanMouseMove => "物理鼠标接管 (Human Wins)",
            Self::HumanGesture => "滚动或拖动",
            Self::HumanMouseClick => "物理点击接管 (Human Wins)",
            Self::HumanKeyPress => "物理键盘接管 (Human Wins)",
            Self::ManualStop => "手动停止",
        }
    }
}

pub type InterruptCallback = Arc<dyn Fn(InterruptReason) + Send + Sync>;

// Each worker keeps a one-use cancellation flag. Never clear a revoked flag:
// a delayed AX call or blocking pointer operation can outlive its async owner.
// Pointer motion alone must leave unrelated keyboard/AX work intact.
#[derive(Default)]
struct PhysicalInput {
    pointer: Arc<AtomicBool>,
    other: Arc<AtomicBool>,
    pointer_until: Option<Instant>,
    busy_until: Option<Instant>,
    // All invalidations revoke old actions. An unavailable identity is
    // different from a confirmed change, and neither is a physical edit.
    changed: Option<Instant>,
    readback_lost: Option<Instant>,
    human: Option<Instant>,
    typed: Option<Instant>,
    buttons: u32,
    keys: u128,
    modifiers: u64,
    editor: bool,
}
impl PhysicalInput {
    fn revoke(&mut self) {
        self.pointer.store(true, Ordering::Release);
        self.other.store(true, Ordering::Release);
    }
    fn yield_input(&mut self, reason: InterruptReason, now: Instant) -> bool {
        let first = !self.pointer.swap(true, Ordering::AcqRel);
        if reason == InterruptReason::HumanMouseMove {
            self.pointer_until = Some(now + Duration::from_millis(350));
            return first;
        }
        self.human = Some(now);
        let delay = match reason {
            InterruptReason::HumanKeyPress => 1200,
            InterruptReason::HumanGesture => 650,
            _ => 800,
        };
        self.invalidate(now, delay, true);
        first
    }
    fn invalidate(&mut self, now: Instant, delay: u64, confirmed: bool) {
        self.revoke();
        self.changed = Some(now);
        if confirmed {
            self.readback_lost = Some(now);
        }
        let until = now + Duration::from_millis(delay);
        self.busy_until = Some(self.busy_until.map_or(until, |old| old.max(until)));
    }
    fn available(&self, pointer: bool, now: Instant) -> bool {
        !self.editor
            && self.buttons == 0
            && self.keys == 0
            && self.modifiers == 0
            && self.busy_until.is_none_or(|end| now >= end)
            && (!pointer || self.pointer_until.is_none_or(|end| now >= end))
    }
    fn acquire(&mut self, pointer: bool, now: Instant) -> Option<Arc<AtomicBool>> {
        if !self.available(pointer, now) {
            return None;
        }
        let flag = if pointer {
            &mut self.pointer
        } else {
            &mut self.other
        };
        if flag.load(Ordering::Acquire) {
            *flag = Arc::default();
        }
        Some(flag.clone())
    }
}
struct TapContext {
    physical: Arc<Mutex<PhysicalInput>>,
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
    physical: Arc<Mutex<PhysicalInput>>,
    agent_executing: Arc<AtomicBool>,
    interrupted: Arc<Mutex<Arc<AtomicBool>>>,
    last_reason: Arc<Mutex<Option<InterruptReason>>>,
}

impl HumanInterruptMonitor {
    pub fn spawn(on_interrupt: Option<InterruptCallback>) -> Self {
        let physical: Arc<Mutex<PhysicalInput>> = Arc::default();
        let agent_executing = Arc::new(AtomicBool::new(false));
        let interrupted = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));
        let last_reason = Arc::new(Mutex::new(None));

        let ctx = Box::new(TapContext {
            physical: physical.clone(),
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
                    | (1u64 << kCGEventRightMouseDragged)
                    | (1u64 << kCGEventLeftMouseUp)
                    | (1u64 << kCGEventRightMouseUp)
                    | (1u64 << kCGEventOtherMouseDown)
                    | (1u64 << kCGEventOtherMouseUp)
                    | (1u64 << kCGEventOtherMouseDragged)
                    | (1u64 << kCGEventFlagsChanged)
                    | (1u64 << kCGEventKeyUp)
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
            physical,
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
        self.physical.lock().revoke();
        *flag = Arc::new(AtomicBool::new(false));
        self.agent_executing.store(false, Ordering::Release);
        *self.last_reason.lock() = None;
    }

    pub fn set_agent_executing(&self, executing: bool) {
        self.agent_executing
            .store(executing && !self.is_interrupted(), Ordering::Release);
    }

    pub fn cancel(&self) {
        let owner = self.interrupted.lock();
        owner.store(true, Ordering::Release);
        self.physical.lock().revoke();
    }

    pub fn trigger_manual_stop(&self) {
        self.cancel();
        self.agent_executing.store(false, Ordering::Release);
        *self.last_reason.lock() = Some(InterruptReason::ManualStop);
    }

    pub fn editor_focus(&self, editing: bool) {
        let mut state = self.physical.lock();
        state.editor = editing;
        if editing {
            state.yield_input(InterruptReason::HumanKeyPress, Instant::now());
        }
    }

    pub fn invalidate_input(&self) {
        self.physical.lock().invalidate(Instant::now(), 650, true);
    }

    /// Loss of AX availability is enough to revoke all outstanding
    /// permits and all old proposals. Only a read-only recheck using the
    /// original window and complete contents may survive this gap.
    pub fn window_unavailable(&self) {
        self.physical.lock().invalidate(Instant::now(), 650, false);
    }

    pub fn readback_interrupted_since(&self, since: Instant) -> bool {
        self.physical
            .lock()
            .readback_lost
            .is_some_and(|at| at >= since)
    }

    pub fn human_changed_since(&self, since: Instant) -> bool {
        self.physical.lock().human.is_some_and(|at| at >= since)
    }

    pub fn changed_since(&self, since: Instant) -> bool {
        self.physical.lock().changed.is_some_and(|at| at >= since)
    }

    pub fn typed_since(&self, since: Instant) -> bool {
        self.physical.lock().typed.is_some_and(|at| at >= since)
    }

    pub fn input_idle(&self, pointer: bool) -> bool {
        self.physical.lock().available(pointer, Instant::now())
    }

    /// Check the task generation and issue the input flag under the same lock
    /// order as reset/stop. A stale caller can never borrow a successor's flag.
    pub fn input_flag(&self, owner: &Arc<AtomicBool>, pointer: bool) -> Option<Arc<AtomicBool>> {
        let current = self.interrupted.lock();
        if !Arc::ptr_eq(owner, &current) || owner.load(Ordering::Acquire) {
            return None;
        }
        self.physical.lock().acquire(pointer, Instant::now())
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
            if keycode == 53 && CGEventGetIntegerValueField(event, 8) == 0 {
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

        // Track releases even when a confirmation is showing, or a task
        // begins halfway through a real drag. Caps Lock is not a held modifier.
        let active = ctx.agent_executing.load(Ordering::Acquire);
        if event_type != kCGEventMouseMoved {
            let mut state = ctx.physical.lock();
            match event_type {
                kCGEventLeftMouseDown | kCGEventLeftMouseDragged => state.buttons |= 1,
                kCGEventRightMouseDown | kCGEventRightMouseDragged => state.buttons |= 2,
                kCGEventOtherMouseDown | kCGEventOtherMouseDragged => state.buttons |= 4,
                kCGEventLeftMouseUp => state.buttons &= !1,
                kCGEventRightMouseUp => state.buttons &= !2,
                kCGEventOtherMouseUp => state.buttons &= !4,
                kCGEventKeyDown | kCGEventKeyUp => {
                    let key = CGEventGetIntegerValueField(event, 9) as u32;
                    let bit = 1u128.checked_shl(key).unwrap_or(0);
                    if active
                        && !state.editor
                        && event_type == kCGEventKeyDown
                        && key != 53
                        && (CGEventGetFlags(event)
                            & (kCGEventFlagMaskControl | kCGEventFlagMaskCommand)
                            == 0
                            || matches!(key, 7 | 9))
                    {
                        state.typed = Some(Instant::now());
                    }
                    if event_type == kCGEventKeyDown {
                        state.keys |= bit;
                    } else {
                        state.keys &= !bit;
                    }
                }
                kCGEventFlagsChanged => {
                    state.modifiers = CGEventGetFlags(event)
                        & (kCGEventFlagMaskCommand
                            | kCGEventFlagMaskShift
                            | kCGEventFlagMaskAlternate
                            | kCGEventFlagMaskControl);
                }
                _ => {}
            }
        }
        // Track the idle pointer too. Starting a new task must not compare
        // the next human movement against a synthetic position from hours ago.
        if !active {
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
            kCGEventScrollWheel
            | kCGEventLeftMouseDragged
            | kCGEventRightMouseDragged
            | kCGEventOtherMouseDragged => {
                trip_interrupt(ctx, InterruptReason::HumanGesture);
            }
            kCGEventLeftMouseDown
            | kCGEventRightMouseDown
            | kCGEventOtherMouseDown
            | kCGEventLeftMouseUp
            | kCGEventRightMouseUp
            | kCGEventOtherMouseUp => {
                trip_interrupt(ctx, InterruptReason::HumanMouseClick);
            }
            kCGEventKeyDown | kCGEventKeyUp | kCGEventFlagsChanged => {
                trip_interrupt(ctx, InterruptReason::HumanKeyPress);
            }
            _ => {}
        }
    }
    event
}

fn trip_interrupt(ctx: &TapContext, reason: InterruptReason) {
    if reason != InterruptReason::DoubleEscape {
        let first = ctx.physical.lock().yield_input(reason, Instant::now());
        if first {
            if let Some(cb) = &ctx.on_interrupt {
                cb(reason);
            }
        }
        return;
    }
    let owner = ctx.interrupted.lock();
    owner.store(true, Ordering::Release);
    ctx.physical.lock().revoke();
    ctx.agent_executing.store(false, Ordering::Release);
    *ctx.last_reason.lock() = Some(reason);
    drop(owner);
    if let Some(cb) = &ctx.on_interrupt {
        cb(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_events_yield_without_stopping_until_a_real_double_escape() {
        let ctx = TapContext {
            physical: Arc::default(),
            agent_executing: Arc::new(AtomicBool::new(true)),
            interrupted: Arc::default(),
            last_reason: Arc::default(),
            last_esc_at: Mutex::default(),
            last_mouse_pos: Mutex::default(),
            tap_port: Mutex::default(),
            on_interrupt: None,
        };
        // Allocate local CGEvents and pass them directly to the callback.
        // Never install an event tap, post an event or move the actual cursor.
        let send = |kind, key, x, synthetic, repeated| unsafe {
            let event = match kind {
                kCGEventKeyDown | kCGEventKeyUp => {
                    CGEventCreateKeyboardEvent(std::ptr::null_mut(), key, kind == kCGEventKeyDown)
                }
                kCGEventScrollWheel => CGEventCreateScrollWheelEvent(
                    std::ptr::null_mut(),
                    kCGScrollEventUnitLine,
                    1,
                    2,
                ),
                _ => CGEventCreateMouseEvent(std::ptr::null_mut(), kind, CGPoint { x, y: 50. }, 0),
            };
            assert!(!event.is_null());
            CGEventSetFlags(event, 0);
            if synthetic {
                CGEventSetIntegerValueField(event, kCGEventSourceUserData, DOUDIVE_EVENT_MAGIC);
            }
            if repeated {
                CGEventSetIntegerValueField(event, 8, 1);
            }
            assert_eq!(
                event_tap_callback(
                    std::ptr::null_mut(),
                    kind,
                    event,
                    (&ctx as *const TapContext).cast_mut().cast()
                ),
                event
            );
            CFRelease(event.cast());
        };
        let task = ctx.interrupted.lock().clone();
        let pointer = ctx.physical.lock().pointer.clone();
        let keys = ctx.physical.lock().other.clone();
        send(kCGEventMouseMoved, 0, 40., true, false);
        send(kCGEventMouseMoved, 0, 53., false, false);
        assert!(!pointer.load(Ordering::Acquire));
        send(kCGEventMouseMoved, 0, 54., false, false);
        assert!(pointer.load(Ordering::Acquire));
        assert!(!keys.load(Ordering::Acquire));
        send(kCGEventScrollWheel, 0, 0., false, false);
        assert!(keys.load(Ordering::Acquire));
        send(kCGEventLeftMouseDown, 0, 40., false, false);
        send(kCGEventLeftMouseDragged, 0, 45., false, false);
        assert!(!ctx
            .physical
            .lock()
            .available(true, Instant::now() + Duration::from_secs(10)));
        send(kCGEventLeftMouseUp, 0, 50., false, false);
        send(kCGEventKeyDown, 0, 0., false, false);
        assert!(!ctx
            .physical
            .lock()
            .available(false, Instant::now() + Duration::from_secs(10)));
        send(kCGEventKeyUp, 0, 0., false, false);
        assert!(ctx
            .physical
            .lock()
            .available(true, Instant::now() + Duration::from_secs(10)));
        send(kCGEventKeyDown, 53, 0., true, false);
        send(kCGEventKeyDown, 53, 0., false, false);
        send(kCGEventKeyDown, 53, 0., false, true);
        assert!(!task.load(Ordering::Acquire));
        assert!(ctx.agent_executing.load(Ordering::Acquire));
        assert_eq!(*ctx.last_reason.lock(), None);
        ctx.agent_executing.store(false, Ordering::Release);
        send(kCGEventKeyUp, 53, 0., false, false);
        send(kCGEventKeyDown, 53, 0., false, false);
        assert!(task.load(Ordering::Acquire));
        assert_eq!(*ctx.last_reason.lock(), Some(InterruptReason::DoubleEscape));
    }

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
    fn motion_releases_pointer_only_and_never_rearms_a_worker() {
        let mut state = PhysicalInput::default();
        let now = Instant::now();
        let other = state.acquire(false, now).unwrap();
        let pointer = state.acquire(true, now).unwrap();
        state.yield_input(InterruptReason::HumanMouseMove, now);
        assert!(pointer.load(Ordering::Acquire));
        assert!(!other.load(Ordering::Acquire));
        assert!(state.acquire(true, now).is_none());
        assert_eq!(state.changed, None);
        let later = now + Duration::from_secs(1);
        assert!(!state.acquire(true, later).unwrap().load(Ordering::Acquire));
        assert!(pointer.load(Ordering::Acquire));
        state.yield_input(InterruptReason::HumanGesture, later);
        assert!(other.load(Ordering::Acquire));
        assert_eq!(state.changed, Some(later));
        state.buttons = 1;
        assert!(state
            .acquire(false, later + Duration::from_secs(30))
            .is_none());
    }

    #[test]
    fn transient_identity_loss_revokes_every_writer_but_is_not_a_human_edit() {
        let m = HumanInterruptMonitor {
            physical: Arc::default(),
            agent_executing: Arc::default(),
            interrupted: Arc::default(),
            last_reason: Arc::default(),
        };
        let owner = m.abort_flag();
        let key = m.input_flag(&owner, false).unwrap();
        let pointer = m.input_flag(&owner, true).unwrap();
        let before = Instant::now();
        m.window_unavailable();
        assert!(key.load(Ordering::Acquire) && pointer.load(Ordering::Acquire));
        assert!(m.changed_since(before));
        assert!(!m.readback_interrupted_since(before));
        assert!(!m.human_changed_since(before));
        assert!(m.input_flag(&owner, false).is_none());
        m.invalidate_input();
        m.window_unavailable();
        assert!(m.readback_interrupted_since(before));
        assert!(!m.human_changed_since(before));
        m.editor_focus(true);
        m.window_unavailable();
        assert!(m.human_changed_since(before) && m.readback_interrupted_since(before));
        assert!(!owner.load(Ordering::Acquire));
    }
    #[test]
    fn manual_stop_sets_interrupted_and_reset_clears_it() {
        let m = HumanInterruptMonitor {
            physical: Arc::default(),
            agent_executing: Arc::new(AtomicBool::new(false)),
            interrupted: Arc::new(Mutex::new(Arc::new(AtomicBool::new(false)))),
            last_reason: Arc::new(Mutex::new(None)),
        };
        let previous = m.abort_flag();
        let input = m.input_flag(&previous, true).unwrap();
        m.editor_focus(true);
        assert!(input.load(Ordering::Acquire));
        assert!(!previous.load(Ordering::Acquire));
        assert!(m.input_flag(&previous, true).is_none());
        m.editor_focus(false);
        m.trigger_manual_stop();
        m.set_agent_executing(true);
        assert!(m.is_interrupted());
        assert_eq!(m.last_reason(), Some(InterruptReason::ManualStop));
        m.reset();
        assert!(!m.is_interrupted());
        assert!(previous.load(Ordering::Acquire));
        assert_eq!(m.last_reason(), None);
        *m.physical.lock() = PhysicalInput::default();
        assert!(m.input_flag(&previous, true).is_none());
        let flag = m.input_flag(&m.abort_flag(), false).unwrap();
        m.cancel();
        assert!(flag.load(Ordering::Acquire));
    }
}
