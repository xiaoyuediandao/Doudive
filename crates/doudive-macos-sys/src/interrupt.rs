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

mod held;
use held::{Held, ReleaseCheck, MODIFIERS};

/// A coarse reason for yielding input. Never include a key code, a
/// modifier combination or text from the focused application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputBlock {
    Editor,
    Key,
    Modifier,
    Button,
    Motion,
    RecentInput,
    ContextChange,
}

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

const COOLDOWN_POINTER_MS: u64 = 140;
const COOLDOWN_GESTURE_MS: u64 = 220;
const COOLDOWN_CLICK_MS: u64 = 260;
const COOLDOWN_KEY_MS: u64 = 400;
const COOLDOWN_INVALIDATE_MS: u64 = 180;

const SHORTCUT_FLAG_MASK: CGEventFlags = MODIFIERS | 0x0080_0000;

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
    held: Held,
    release: ReleaseCheck,
    editor: bool,
    // Track our registered voice toggle shortcut (e.g. Cmd+D) across its full
    // modifier-down -> key-down -> key-up -> modifier-up lifecycle (in either
    // release order, and even if Carbon consumes KeyDown) so toggling the mic
    // during a running task never triggers a HumanKeyPress cooldown lock.
    mic_key_down: bool,
    mic_modifiers_exempt: bool,
    last_mic_mod_at: Option<Instant>,
    // No listener on launch is different from losing it mid-gesture.
    listening: bool,
    suspended: bool,
    takeover_epoch: u64,
    // AX observation invalidation excludes the routine cancellation of a
    // previous worker at the beginning of each command. Never a write permit.
    observation_epoch: u64,
}
impl PhysicalInput {
    fn lose_listener(&mut self) {
        self.suspended = true;
        self.listening = false;
        self.invalidate(Instant::now(), COOLDOWN_INVALIDATE_MS, true);
    }

    fn revoke(&mut self) {
        self.pointer.store(true, Ordering::Release);
        self.other.store(true, Ordering::Release);
    }
    fn yield_input(&mut self, reason: InterruptReason, now: Instant) -> bool {
        self.observation_epoch = self.observation_epoch.wrapping_add(1);
        self.takeover_epoch = self.takeover_epoch.wrapping_add(1);
        let first = !self.pointer.swap(true, Ordering::AcqRel);
        if reason == InterruptReason::HumanMouseMove {
            self.pointer_until = Some(now + Duration::from_millis(COOLDOWN_POINTER_MS));
            return first;
        }
        self.human = Some(now);
        let delay = match reason {
            InterruptReason::HumanKeyPress => COOLDOWN_KEY_MS,
            InterruptReason::HumanGesture => COOLDOWN_GESTURE_MS,
            _ => COOLDOWN_CLICK_MS,
        };
        self.invalidate(now, delay, true);
        first
    }
    fn invalidate(&mut self, now: Instant, delay: u64, confirmed: bool) {
        self.observation_epoch = self.observation_epoch.wrapping_add(1);
        self.takeover_epoch = self.takeover_epoch.wrapping_add(1);
        self.revoke();
        self.release.changed(now);
        self.changed = Some(now);
        if confirmed {
            self.readback_lost = Some(now);
        }
        let until = now + Duration::from_millis(delay);
        self.busy_until = Some(self.busy_until.map_or(until, |old| old.max(until)));
    }
    fn blocker(&self, pointer: bool, now: Instant) -> Option<InputBlock> {
        if self.suspended {
            return Some(InputBlock::ContextChange);
        }
        if self.editor {
            return Some(InputBlock::Editor);
        }
        if self.busy_until.is_some_and(|end| now < end) {
            return Some(if self.changed == self.human {
                InputBlock::RecentInput
            } else {
                InputBlock::ContextChange
            });
        }
        if pointer && self.pointer_until.is_some_and(|end| now < end) {
            return Some(InputBlock::Motion);
        }
        self.held.blocker()
    }
    fn available(&self, pointer: bool, now: Instant) -> bool {
        self.blocker(pointer, now).is_none()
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
    /// Inert monitor without a physical `CGEventTap` thread (for isolated automated tests).
    pub fn inert() -> Self {
        Self {
            physical: Arc::default(),
            agent_executing: Arc::new(AtomicBool::new(false)),
            interrupted: Arc::new(Mutex::new(Arc::new(AtomicBool::new(false)))),
            last_reason: Arc::new(Mutex::new(None)),
        }
    }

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
                    // A denied listen-only port can be non-null and emit a
                    // disable notice on our first move. Do not subscribe or
                    // ask for access unless the user has enabled monitoring.
                    if CGPreflightListenEventAccess() {
                        let p = CGEventTapCreate(
                            kCGSessionEventTap,
                            kCGHeadInsertEventTap,
                            kCGEventTapOptionListenOnly,
                            mask,
                            event_tap_callback,
                            ctx_ptr,
                        );
                        if !p.is_null() {
                            if CGEventTapIsEnabled(p) {
                                break p;
                            }
                            CFRelease(p as CFTypeRef);
                        }
                    }
                    if !warned {
                        warn!("Input Monitoring unavailable; use the stop button or the dedicated stop shortcut");
                        warned = true;
                    }
                    thread::sleep(Duration::from_secs(2));
                };

                let ctx_ref = &*(ctx_ptr as *const TapContext);
                *ctx_ref.tap_port.lock() = Some(port as usize);

                let src = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
                let rl = CFRunLoopGetCurrent();
                CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
                ctx_ref.physical.lock().listening = true;
                info!("CGEventTap Human-Wins & Double-Esc kill switch active");
                CFRunLoopRun();
                ctx_ref.physical.lock().lose_listener();
            })
            .expect("spawn doudive-event-tap thread");

        Self {
            physical,
            agent_executing,
            interrupted,
            last_reason,
        }
    }

    pub fn monitoring(&self) -> bool {
        self.physical.lock().listening
    }

    /// Clears any prior interrupt flag before starting a brand-new user turn.
    pub fn reset(&self) {
        let mut flag = self.interrupted.lock();
        // A spawn_blocking task may outlive its parent. Never clear its token.
        flag.store(true, Ordering::Release);
        {
            let mut state = self.physical.lock();
            state.revoke();
            // Keep a real hold across tasks, never an earlier probe result.
            state.release.changed(Instant::now());
        }
        *flag = Arc::new(AtomicBool::new(false));
        self.agent_executing.store(false, Ordering::Release);
        *self.last_reason.lock() = None;
    }

    pub fn set_agent_executing(&self, executing: bool) {
        self.agent_executing
            .store(executing && !self.is_interrupted(), Ordering::Release);
    }

    /// Adjust takeover monitoring only for the caller's task. Double Esc and
    /// observation of real key/button holds remain active in read-only mode.
    pub fn observe_execution(&self, token: &Arc<AtomicBool>, can_write: bool) {
        let current = self.interrupted.lock();
        if Arc::ptr_eq(&current, token) {
            self.agent_executing.store(
                can_write && !current.load(Ordering::Acquire),
                Ordering::Release,
            );
        }
    }

    pub fn cancel(&self) {
        let owner = self.interrupted.lock();
        owner.store(true, Ordering::Release);
        let mut state = self.physical.lock();
        state.takeover_epoch = state.takeover_epoch.wrapping_add(1);
        state.revoke();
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
            // Editor focus itself revokes the previous observation. The
            // editor bit blocks input until dismissal. Preserve any real
            // hardware cooldown without synthesizing a 1200ms key delay.
            let now = Instant::now();
            state.human = Some(now);
            state.invalidate(now, 0, true);
        }
    }

    pub fn invalidate_input(&self) {
        self.physical
            .lock()
            .invalidate(Instant::now(), COOLDOWN_INVALIDATE_MS, true);
    }

    /// Loss of AX availability is enough to revoke all outstanding
    /// permits and all old proposals. Only a read-only recheck using the
    /// original window and complete contents may survive this gap.
    pub fn window_unavailable(&self) {
        self.physical
            .lock()
            .invalidate(Instant::now(), COOLDOWN_INVALIDATE_MS, false);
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
        self.input_block(pointer).is_none()
    }

    pub fn input_block(&self, pointer: bool) -> Option<InputBlock> {
        self.check_release(pointer, Instant::now, Held::released)
    }

    fn check_release(
        &self,
        pointer: bool,
        clock: impl Fn() -> Instant,
        released: impl FnOnce(Held) -> bool,
    ) -> Option<InputBlock> {
        let (held, revision) = {
            let state = self.physical.lock();
            let now = clock();
            let reason = state.blocker(pointer, now)?;
            if !matches!(
                reason,
                InputBlock::Key | InputBlock::Button | InputBlock::Modifier
            ) {
                return Some(reason);
            }
            let Some(revision) = state.release.due(now) else {
                return Some(reason);
            };
            (state.held, revision)
        };
        // Quartz may call into the window server. Do not delay an incoming
        // key, drag, or emergency stop by holding the event tap's mutex.
        let up = released(held);
        let mut state = self.physical.lock();
        let now = clock();
        if state.release.confirm(revision, up, now) {
            state.held = Held::default();
            state.revoke();
            info!("Reconciled a missed input release with Quartz");
        }
        state.blocker(pointer, now)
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

    /// For read-only prefetches only. A dispatcher still obtains a fresh
    /// takeover epoch and one-shot input permit for every actual write.
    pub fn observation_epoch(&self) -> u64 {
        self.physical.lock().observation_epoch
    }

    /// Monotonic human-takeover generation. Increments on every mouse move, click, gesture,
    /// keypress, focus invalidation, or manual/Double-Esc stop.
    pub fn takeover_epoch(&self) -> u64 {
        self.physical.lock().takeover_epoch
    }

    /// Issues a one-shot physical input permit ONLY if no human takeover (including a mouse move
    /// whose 140ms cooldown already elapsed) has occurred since `expected_epoch` was observed.
    pub fn input_flag_for_epoch(
        &self,
        owner: &Arc<AtomicBool>,
        pointer: bool,
        expected_epoch: u64,
    ) -> Option<Arc<AtomicBool>> {
        self.input_flag_for_epoch_with(
            owner,
            pointer,
            expected_epoch,
            Instant::now,
            Held::released,
            |wait| {
                if !wait.is_zero() {
                    thread::sleep(wait);
                }
            },
        )
    }

    fn input_flag_for_epoch_with(
        &self,
        owner: &Arc<AtomicBool>,
        pointer: bool,
        expected_epoch: u64,
        clock: impl Fn() -> Instant + Copy,
        released: impl Fn(Held) -> bool + Copy,
        sleep: impl FnOnce(Duration),
    ) -> Option<Arc<AtomicBool>> {
        // Reconcile any missed KeyUp/MouseUp/FlagsChanged release via Quartz before
        // acquiring the permit so a single swallowed release (e.g. global screenshot
        // hotkey) cannot permanently lock out future actions.
        if matches!(
            self.check_release(pointer, clock, released),
            Some(InputBlock::Key | InputBlock::Button | InputBlock::Modifier)
        ) {
            let recheck_wait = self.physical.lock().release.recheck_delay(clock());
            if let Some(wait) = recheck_wait.filter(|w| *w <= Duration::from_millis(120)) {
                sleep(wait);
                let _ = self.check_release(pointer, clock, released);
            }
        }
        let current = self.interrupted.lock();
        if !Arc::ptr_eq(owner, &current) || owner.load(Ordering::Acquire) {
            return None;
        }
        let mut state = self.physical.lock();
        if state.takeover_epoch != expected_epoch {
            return None;
        }
        state.acquire(pointer, clock())
    }

    /// Returns true iff `owner` is still the active task generation and has not been aborted
    /// (Double-Esc / ManualStop / superseded by a newer turn).
    pub fn is_owner_active(&self, owner: &Arc<AtomicBool>) -> bool {
        let current = self.interrupted.lock();
        Arc::ptr_eq(owner, &current) && !owner.load(Ordering::Acquire)
    }

    /// Coarse diagnostic label explaining why `input_flag_for_epoch` refused a permit.
    pub fn diagnose_epoch_block(
        &self,
        owner: &Arc<AtomicBool>,
        pointer: bool,
        expected_epoch: u64,
    ) -> String {
        let current = self.interrupted.lock();
        if !Arc::ptr_eq(owner, &current) {
            return "owner_replaced".into();
        }
        if owner.load(Ordering::Acquire) {
            return "owner_aborted".into();
        }
        drop(current);
        let state = self.physical.lock();
        if state.takeover_epoch != expected_epoch {
            return format!(
                "epoch_mismatch(hw={} != ticket={})",
                state.takeover_epoch, expected_epoch
            );
        }
        match state.blocker(pointer, Instant::now()) {
            Some(reason) => format!("blocked({reason:?})"),
            None => "none".into(),
        }
    }

    /// Records a synthetic or programmatic human takeover event (used by deterministic R1 tests
    /// to verify takeover during confirmation wait, post-confirmation, mid-typing, and post-cooldown).
    pub fn record_human_takeover(&self, reason: InterruptReason) {
        if reason == InterruptReason::DoubleEscape || reason == InterruptReason::ManualStop {
            self.trigger_manual_stop();
            return;
        }
        let mut state = self.physical.lock();
        state.yield_input(reason, Instant::now());
        // Also revoke any active non-pointer permit so mid-typing/Return in the stale batch halts!
        state.other.store(true, Ordering::Release);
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

fn mic_shortcut_flags(registered: u64) -> CGEventFlags {
    (registered & 0xffff_ffff) & MODIFIERS
}

extern "C" fn event_tap_callback(
    _proxy: CGEventTapProxy,
    event_type: u32,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef {
    if user_info.is_null() {
        return event;
    }
    unsafe {
        let ctx = &*(user_info as *const TapContext);
        handle_tap_event(ctx, event_type, event, crate::input::shortcuts())
    }
}

unsafe fn handle_tap_event(
    ctx: &TapContext,
    event_type: u32,
    event: CGEventRef,
    registered: u64,
) -> CGEventRef {
    // Re-enable tap if macOS temporarily disabled it on timeout.
    if event_type == kCGEventTapDisabledByTimeout || event_type == kCGEventTapDisabledByUserInput {
        // This notification can have a null event. Invalidate pending
        // input through the observation gap before re-enabling the tap.
        ctx.physical.lock().lose_listener();
        if let Some(port_addr) = *ctx.tap_port.lock() {
            let port = port_addr as CFMachPortRef;
            if CGPreflightListenEventAccess() {
                CGEventTapEnable(port, true);
                if CGEventTapIsEnabled(port) {
                    let mut state = ctx.physical.lock();
                    state.listening = true;
                    state.suspended = false;
                }
            }
        }
        return event;
    }
    if event.is_null() {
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

    let mic_mods = mic_shortcut_flags(registered);

    // Double-Escape within 1 second is ALWAYS an immediate global kill switch.
    if event_type == kCGEventKeyDown {
        let keycode = CGEventGetIntegerValueField(event, 9); // kCGKeyboardEventKeycode = 9
        let flags = CGEventGetFlags(event);
        if toggles_our_mic(keycode, flags, registered) {
            let mut state = ctx.physical.lock();
            state.mic_key_down = true;
            state.mic_modifiers_exempt = true;
            state.last_mic_mod_at = Some(Instant::now());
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

    // Exempt KeyUp of our registered voice shortcut (including reverse release
    // order where Cmd is released before D, or when Carbon consumed KeyDown).
    if event_type == kCGEventKeyUp {
        let keycode = CGEventGetIntegerValueField(event, 9);
        let flags = CGEventGetFlags(event);
        if keycode == 2 && mic_mods != 0 {
            let mut state = ctx.physical.lock();
            let d_held_normally = (state.held.keys & (1u128 << 2)) != 0;
            let now = Instant::now();
            let recent_mic_mod = state
                .last_mic_mod_at
                .is_some_and(|t| now.duration_since(t) <= Duration::from_secs(2));
            if toggles_our_mic(keycode, flags, registered)
                || state.mic_key_down
                || (!d_held_normally && recent_mic_mod)
            {
                state.mic_key_down = false;
                state.held.keys &= !(1u128 << 2);
                state.release.changed(now);
                return event;
            }
        }
    }

    // Track releases even when a confirmation is showing, or a task
    // begins halfway through a real drag. Caps Lock is not a held modifier.
    let active = ctx.agent_executing.load(Ordering::Acquire);
    let mut exempt_flags_change = false;
    if event_type != kCGEventMouseMoved {
        let now = Instant::now();
        let mut state = ctx.physical.lock();
        state.release.changed(now);
        match event_type {
            kCGEventLeftMouseDown | kCGEventLeftMouseDragged => state.held.buttons |= 1,
            kCGEventRightMouseDown | kCGEventRightMouseDragged => state.held.buttons |= 2,
            kCGEventLeftMouseUp => state.held.buttons &= !1,
            kCGEventRightMouseUp => state.held.buttons &= !2,
            kCGEventOtherMouseDown | kCGEventOtherMouseDragged | kCGEventOtherMouseUp => {
                let number = CGEventGetIntegerValueField(event, kCGMouseEventButtonNumber);
                let bit = 1u32 << number.clamp(2, 31);
                if event_type == kCGEventOtherMouseUp {
                    state.held.buttons &= !bit;
                } else {
                    state.held.buttons |= bit;
                }
            }
            kCGEventKeyDown | kCGEventKeyUp => {
                let key = CGEventGetIntegerValueField(event, 9) as u32;
                let bit = 1u128.checked_shl(key).unwrap_or(0);
                if event_type == kCGEventKeyDown {
                    // A non-mic key press cancels any pending mic-shortcut exemption.
                    state.mic_key_down = false;
                    state.mic_modifiers_exempt = false;
                    state.last_mic_mod_at = None;
                }
                if active
                    && !state.editor
                    && event_type == kCGEventKeyDown
                    && key != 53
                    && (CGEventGetFlags(event)
                        & (kCGEventFlagMaskControl | kCGEventFlagMaskCommand)
                        == 0
                        || matches!(key, 7 | 9))
                {
                    state.typed = Some(now);
                }
                if event_type == kCGEventKeyDown {
                    state.held.keys |= bit;
                } else {
                    state.held.keys &= !bit;
                }
            }
            kCGEventFlagsChanged => {
                let flags = CGEventGetFlags(event);
                let new_mods = flags & MODIFIERS;
                let all_flags = flags & SHORTCUT_FLAG_MASK;
                let prev_mods = state.held.modifiers;
                state.held.modifiers = new_mods;
                if mic_mods != 0 {
                    let new_within_mic = (all_flags & !mic_mods) == 0;
                    let prev_within_mic = (prev_mods & !mic_mods) == 0;
                    if (new_mods != 0 && new_within_mic)
                        || (new_within_mic && (state.mic_modifiers_exempt || prev_within_mic))
                    {
                        exempt_flags_change = true;
                        if new_mods != 0 {
                            state.last_mic_mod_at = Some(now);
                        } else {
                            state.mic_modifiers_exempt = false;
                        }
                    } else {
                        state.mic_modifiers_exempt = false;
                        state.last_mic_mod_at = None;
                    }
                }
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
        kCGEventFlagsChanged if exempt_flags_change => {}
        kCGEventKeyDown | kCGEventKeyUp | kCGEventFlagsChanged => {
            trip_interrupt(ctx, InterruptReason::HumanKeyPress);
        }
        _ => {}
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

    fn monitor() -> HumanInterruptMonitor {
        HumanInterruptMonitor {
            physical: Arc::default(),
            agent_executing: Arc::default(),
            interrupted: Arc::default(),
            last_reason: Arc::default(),
        }
    }

    #[test]
    fn losing_an_active_listener_revokes_input_until_restored() {
        let m = monitor();
        let old = m.input_flag(&m.abort_flag(), true).unwrap();
        let mut state = m.physical.lock();
        state.listening = true;
        state.lose_listener();
        assert!(old.load(Ordering::Acquire));
        let later = Instant::now() + Duration::from_secs(10);
        assert_eq!(state.blocker(true, later), Some(InputBlock::ContextChange));
        assert!(state.acquire(false, later).is_none());
        state.listening = true;
        state.suspended = false;
        let fresh = state.acquire(true, later).unwrap();
        assert!(!fresh.load(Ordering::Acquire));
        assert!(old.load(Ordering::Acquire));
    }

    #[test]
    fn editor_focus_dismissal_has_zero_synthetic_cooldown() {
        let m = monitor();
        let owner = m.abort_flag();
        m.editor_focus(true);
        assert_eq!(m.input_block(true), Some(InputBlock::Editor));
        assert!(m.input_flag(&owner, true).is_none());
        m.editor_focus(false);
        assert_eq!(m.input_block(true), None);
        assert!(m.input_flag(&owner, true).is_some());
    }

    #[test]
    #[ignore = "requires an idle macOS login session and a live WindowServer"]
    fn quartz_reconciles_an_orphaned_press_without_posting_any_event() {
        let m = monitor();
        m.physical.lock().held = Held {
            keys: 1 << 36,
            modifiers: kCGEventFlagMaskCommand,
            buttons: 1,
        };
        m.reset();
        let start = Instant::now();
        assert!(!m.input_idle(false));
        while !m.input_idle(false) {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(55));
        }
        assert!(start.elapsed() >= Duration::from_millis(270));
        assert!(m.input_flag(&m.abort_flag(), true).is_some());
    }

    #[test]
    fn lost_releases_are_rechecked_for_every_input_class_and_across_tasks() {
        for (held, reason) in [
            (
                Held {
                    keys: 1 << 36,
                    ..Held::default()
                },
                InputBlock::Key,
            ),
            (
                Held {
                    modifiers: kCGEventFlagMaskCommand,
                    ..Held::default()
                },
                InputBlock::Modifier,
            ),
            (
                Held {
                    buttons: 1,
                    ..Held::default()
                },
                InputBlock::Button,
            ),
            (
                Held {
                    buttons: 1 << 4,
                    ..Held::default()
                },
                InputBlock::Button,
            ),
            (
                Held {
                    keys: 1 << 127,
                    buttons: 3,
                    modifiers: MODIFIERS,
                },
                InputBlock::Button,
            ),
        ] {
            let m = monitor();
            let old = m.abort_flag();
            let permit = m.input_flag(&old, false).unwrap();
            m.physical.lock().held = held;
            m.reset();
            let owner = m.abort_flag();
            let now = Instant::now();
            let at = |ms| now + Duration::from_millis(ms);
            assert_eq!(
                m.check_release(false, || at(0), |_| unreachable!()),
                Some(reason)
            );
            for ms in [250, 500, 16_000, 300_000] {
                assert_eq!(m.check_release(false, || at(ms), |_| false), Some(reason));
                assert!(m.input_flag(&owner, false).is_none());
                assert!(m.input_flag(&owner, true).is_none());
            }
            let poll = |ms, up| {
                m.check_release(
                    false,
                    || at(ms),
                    |h| {
                        assert!(h == held);
                        up
                    },
                )
            };
            assert_eq!(poll(300_100, true), Some(reason));
            assert_eq!(poll(300_101, true), Some(reason));
            assert_eq!(poll(300_200, false), Some(reason));
            assert_eq!(poll(300_300, true), Some(reason));
            assert_eq!(poll(300_400, true), None);
            assert!(m.input_flag(&owner, true).is_some());
            assert!(old.load(Ordering::Acquire) && permit.load(Ordering::Acquire));
            assert!(m.input_flag(&old, false).is_none());
            assert_eq!(
                m.check_release(false, || at(300_500), |_| unreachable!()),
                None
            );
        }
    }

    #[test]
    fn input_or_a_task_change_racing_the_second_probe_invalidates_its_result() {
        for change in 0..4 {
            let m = monitor();
            m.physical.lock().held.keys = 1;
            m.reset();
            let owner = m.abort_flag();
            let now = Instant::now() + Duration::from_secs(1);
            let later = now + Duration::from_millis(120);
            assert_eq!(
                m.check_release(false, || now, |_| true),
                Some(InputBlock::Key)
            );
            let reason = m.check_release(
                false,
                || later,
                |_| {
                    match change {
                        0 => m.physical.lock().release.changed(later),
                        1 => m.editor_focus(true),
                        2 => m.reset(),
                        _ => m.window_unavailable(),
                    }
                    true
                },
            );
            assert!(reason.is_some());
            assert!(m.input_flag(&owner, false).is_none());
            assert_ne!(m.physical.lock().held.keys, 0);
        }
    }

    #[test]
    fn release_checks_cannot_end_a_pause_stop_cooldown_or_pointer_takeover() {
        let m = monitor();
        let owner = m.abort_flag();
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let poll = |ms| m.check_release(true, || at(ms), |_| unreachable!());
        m.physical
            .lock()
            .yield_input(InterruptReason::HumanMouseMove, now);
        assert_eq!(poll(100), Some(InputBlock::Motion));
        assert!(m.input_idle(false));
        m.physical
            .lock()
            .yield_input(InterruptReason::HumanGesture, now);
        assert_eq!(poll(200), Some(InputBlock::RecentInput));
        m.window_unavailable();
        assert_eq!(poll(150), Some(InputBlock::ContextChange));
        assert_eq!(poll(260), None);
        m.editor_focus(true);
        assert_eq!(poll(30_000), Some(InputBlock::Editor));
        m.editor_focus(false);
        m.physical.lock().held.buttons = 1;
        m.trigger_manual_stop();
        for ms in [31_000, 31_100] {
            m.check_release(true, || at(ms), |_| true);
        }
        assert!(owner.load(Ordering::Acquire));
        assert!(m.input_flag(&owner, false).is_none());
    }

    #[test]
    fn a_null_tap_notification_revokes_permits_without_forgetting_held_buttons() {
        let m = monitor();
        let ctx = TapContext {
            physical: m.physical.clone(),
            agent_executing: m.agent_executing.clone(),
            interrupted: m.interrupted.clone(),
            last_reason: m.last_reason.clone(),
            last_esc_at: Mutex::default(),
            last_mouse_pos: Mutex::default(),
            tap_port: Mutex::default(),
            on_interrupt: None,
        };
        let owner = m.abort_flag();
        let old = m.input_flag(&owner, true).unwrap();
        m.physical.lock().held.buttons = 1;
        for event in [kCGEventTapDisabledByTimeout, kCGEventTapDisabledByUserInput] {
            event_tap_callback(
                std::ptr::null_mut(),
                event,
                std::ptr::null_mut(),
                (&ctx as *const TapContext).cast_mut().cast(),
            );
            assert!(old.load(Ordering::Acquire));
            assert_eq!(m.physical.lock().held.buttons, 1);
            assert_eq!(m.input_block(false), Some(InputBlock::ContextChange));
        }
    }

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
        state.held.buttons = 1;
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

    #[test]
    fn mic_shortcut_flags_and_keyup_never_trigger_human_key_lock() {
        let cmd = kCGEventFlagMaskCommand;
        let shift_cmd = kCGEventFlagMaskShift | kCGEventFlagMaskCommand;

        let make_ctx = || {
            let interrupts = Arc::new(Mutex::new(Vec::new()));
            let log = interrupts.clone();
            let ctx = TapContext {
                physical: Arc::default(),
                agent_executing: Arc::new(AtomicBool::new(true)),
                interrupted: Arc::default(),
                last_reason: Arc::default(),
                last_esc_at: Mutex::default(),
                last_mouse_pos: Mutex::default(),
                tap_port: Mutex::default(),
                on_interrupt: Some(Arc::new(move |r| log.lock().push(r))),
            };
            (ctx, interrupts)
        };

        let dispatch =
            |ctx: &TapContext, kind: u32, key: CGKeyCode, flags: CGEventFlags, reg: u64| unsafe {
                let ev =
                    CGEventCreateKeyboardEvent(std::ptr::null_mut(), key, kind == kCGEventKeyDown);
                assert!(!ev.is_null());
                CGEventSetFlags(ev, flags);
                let ret = handle_tap_event(ctx, kind, ev, reg);
                assert_eq!(ret, ev);
                CFRelease(ev.cast());
            };

        // 1. Standard Cmd+D lifecycle: FlagsChanged(Cmd) -> KeyDown(D) -> KeyUp(D) -> FlagsChanged(0)
        let (ctx, interrupts) = make_ctx();
        let permit = ctx.physical.lock().acquire(false, Instant::now()).unwrap();
        dispatch(&ctx, kCGEventFlagsChanged, 55, cmd, cmd);
        dispatch(&ctx, kCGEventKeyDown, 2, cmd, cmd);
        dispatch(&ctx, kCGEventKeyUp, 2, cmd, cmd);
        dispatch(&ctx, kCGEventFlagsChanged, 55, 0, cmd);
        assert!(interrupts.lock().is_empty());
        assert!(!permit.load(Ordering::Acquire));
        assert_eq!(ctx.physical.lock().blocker(true, Instant::now()), None);
        assert_eq!(ctx.physical.lock().blocker(false, Instant::now()), None);
        assert_eq!(ctx.physical.lock().busy_until, None);

        // 2. Reverse release order: FlagsChanged(Cmd) -> KeyDown(D) -> FlagsChanged(0) -> KeyUp(D, 0)
        let (ctx, interrupts) = make_ctx();
        dispatch(&ctx, kCGEventFlagsChanged, 55, cmd, cmd);
        dispatch(&ctx, kCGEventKeyDown, 2, cmd, cmd);
        dispatch(&ctx, kCGEventFlagsChanged, 55, 0, cmd);
        dispatch(&ctx, kCGEventKeyUp, 2, 0, cmd);
        assert!(interrupts.lock().is_empty());
        assert_eq!(ctx.physical.lock().blocker(false, Instant::now()), None);
        assert_eq!(ctx.physical.lock().busy_until, None);

        // 3. Carbon consumed KeyDown: FlagsChanged(Shift|Cmd) -> KeyUp(D) -> FlagsChanged(0)
        let (ctx, interrupts) = make_ctx();
        dispatch(
            &ctx,
            kCGEventFlagsChanged,
            56,
            kCGEventFlagMaskShift,
            shift_cmd,
        );
        dispatch(&ctx, kCGEventFlagsChanged, 55, shift_cmd, shift_cmd);
        dispatch(&ctx, kCGEventKeyUp, 2, shift_cmd, shift_cmd);
        dispatch(
            &ctx,
            kCGEventFlagsChanged,
            55,
            kCGEventFlagMaskShift,
            shift_cmd,
        );
        dispatch(&ctx, kCGEventFlagsChanged, 56, 0, shift_cmd);
        assert!(interrupts.lock().is_empty());
        assert_eq!(ctx.physical.lock().blocker(false, Instant::now()), None);

        // 4. Non-mic Cmd+C MUST still trigger HumanKeyPress takeover
        let (ctx, interrupts) = make_ctx();
        dispatch(&ctx, kCGEventFlagsChanged, 55, cmd, cmd);
        dispatch(&ctx, kCGEventKeyDown, 8, cmd, cmd);
        assert_eq!(*interrupts.lock(), vec![InterruptReason::HumanKeyPress]);
        assert!(ctx.physical.lock().busy_until.is_some());

        // 5. Disabled mic shortcut (registered = 0): Cmd+D MUST trigger HumanKeyPress takeover
        let (ctx, interrupts) = make_ctx();
        dispatch(&ctx, kCGEventFlagsChanged, 55, cmd, 0);
        dispatch(&ctx, kCGEventKeyDown, 2, cmd, 0);
        assert_eq!(*interrupts.lock(), vec![InterruptReason::HumanKeyPress]);
    }

    #[test]
    fn interrupt_cooldown_bounds_are_tightened() {
        let now = Instant::now();
        let cases = [
            (
                InterruptReason::HumanMouseMove,
                true,
                COOLDOWN_POINTER_MS,
                140,
            ),
            (
                InterruptReason::HumanGesture,
                false,
                COOLDOWN_GESTURE_MS,
                220,
            ),
            (
                InterruptReason::HumanMouseClick,
                false,
                COOLDOWN_CLICK_MS,
                260,
            ),
            (InterruptReason::HumanKeyPress, false, COOLDOWN_KEY_MS, 400),
        ];
        for (reason, pointer, expected_const, expected_ms) in cases {
            assert_eq!(expected_const, expected_ms);
            let mut state = PhysicalInput::default();
            state.yield_input(reason, now);
            assert!(state
                .blocker(pointer, now + Duration::from_millis(expected_ms - 1))
                .is_some());
            assert_eq!(
                state.blocker(pointer, now + Duration::from_millis(expected_ms)),
                None
            );
        }

        // invalidate_input / window_unavailable / lose_listener use 180ms
        assert_eq!(COOLDOWN_INVALIDATE_MS, 180);
        let mut state = PhysicalInput::default();
        state.invalidate(now, COOLDOWN_INVALIDATE_MS, false);
        assert_eq!(
            state.blocker(false, now + Duration::from_millis(179)),
            Some(InputBlock::ContextChange)
        );
        assert_eq!(state.blocker(false, now + Duration::from_millis(180)), None);
    }

    #[test]
    fn input_flag_for_epoch_reconciles_missed_key_release_but_blocks_genuinely_held_key() {
        use std::cell::Cell;

        let m = monitor();
        let owner = m.abort_flag();
        let base = Instant::now();
        {
            let mut state = m.physical.lock();
            state.held.keys = 1u128 << 12;
            state.release.changed(base);
        }
        let epoch = m.takeover_epoch();

        // 1) Genuinely held key (`released == false`) MUST stay blocked without sleeping.
        let clock = Cell::new(base + Duration::from_millis(250));
        let slept = Cell::new(false);
        assert!(m
            .input_flag_for_epoch_with(
                &owner,
                true,
                epoch,
                || clock.get(),
                |_| false,
                |_| slept.set(true),
            )
            .is_none());
        assert!(!slept.get());

        // 2) Missed KeyUp (`released == true`) reconciles via two observations and issues permit.
        let clock2 = Cell::new(base + Duration::from_millis(500));
        let slept_ms = Cell::new(0u128);
        let permit = m.input_flag_for_epoch_with(
            &owner,
            true,
            epoch,
            || clock2.get(),
            |_| true,
            |wait| {
                slept_ms.set(wait.as_millis());
                clock2.set(clock2.get() + wait);
            },
        );
        assert!(
            permit.is_some(),
            "missed KeyUp should reconcile cleanly instead of permanently locking out future turns"
        );
        assert!(slept_ms.get() >= 80 && slept_ms.get() <= 120);
        assert!(m.physical.lock().held == Held::default());
    }
}
