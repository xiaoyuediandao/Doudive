//! Event-driven macOS Accessibility tree freshness tracker backed by `AXObserver`.
//!
//! Tracks whether the frontmost application has emitted any accessibility mutation
//! notifications (focus, window, sheet, menu, value, title, layout, selection, load)
//! since the last snapshot walk. When active and unchanged, callers can reuse a cached
//! `AxSnapshot` in 0ms instead of repeating an expensive IPC tree traversal, and settle
//! loops can detect UI quiescence without polling delays.

use crate::ffi::*;
use libc::c_void;
use parking_lot::{Condvar, Mutex};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const AX_ERR_NOTIFICATION_ALREADY_REGISTERED: AXError = -25209;

const AX_NOTIFICATIONS: &[&str] = &[
    "AXFocusedUIElementChanged",
    "AXFocusedWindowChanged",
    "AXMainWindowChanged",
    "AXWindowCreated",
    "AXSheetCreated",
    "AXMenuOpened",
    "AXMenuClosed",
    "AXValueChanged",
    "AXTitleChanged",
    "AXLayoutChanged",
    "AXRowCountChanged",
    "AXSelectedRowsChanged",
    "AXSelectedChildrenChanged",
    "AXUIElementDestroyed",
    "AXLoadComplete",
];

struct FreshnessCore {
    epoch: Instant,
    version: AtomicU64,
    /// Microseconds since `epoch` plus 1 (`0` = no event observed yet).
    last_change_us: AtomicU64,
    desired_pid: AtomicI32,
    observed_pid: AtomicI32,
    active: AtomicBool,
    stopped: AtomicBool,
    run_loop: Mutex<Option<usize>>,
    wake_mu: Mutex<()>,
    wake_cv: Condvar,
}

impl FreshnessCore {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            version: AtomicU64::new(1),
            last_change_us: AtomicU64::new(0),
            desired_pid: AtomicI32::new(0),
            observed_pid: AtomicI32::new(0),
            active: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            run_loop: Mutex::new(None),
            wake_mu: Mutex::new(()),
            wake_cv: Condvar::new(),
        }
    }

    fn record_change(&self) -> u64 {
        let us = self.epoch.elapsed().as_micros().min((u64::MAX - 1) as u128) as u64 + 1;
        self.last_change_us.store(us, Ordering::Release);
        self.version.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn wake(&self) {
        if let Some(rl) = *self.run_loop.lock() {
            unsafe {
                let rl_ref = rl as CFRunLoopRef;
                CFRunLoopStop(rl_ref);
                CFRunLoopWakeUp(rl_ref);
            }
        }
        let _guard = self.wake_mu.lock();
        self.wake_cv.notify_all();
    }
}

struct FreshnessInner {
    core: Arc<FreshnessCore>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for FreshnessInner {
    fn drop(&mut self) {
        self.core.stopped.store(true, Ordering::Release);
        self.core.wake();
        if let Some(handle) = self.thread.lock().take() {
            let _ = handle.join();
        }
    }
}

/// Thread-safe, cheaply cloneable `AXObserver` freshness monitor for macOS apps.
///
/// Degrades gracefully when Accessibility permissions are absent or an application
/// rejects observer attachment (`is_active_for(pid)` returns `false`, so callers
/// conservatively treat the tree as dirty and walk fresh).
#[derive(Clone)]
pub struct AxFreshness {
    inner: Arc<FreshnessInner>,
}

impl Default for AxFreshness {
    fn default() -> Self {
        Self::new()
    }
}

impl AxFreshness {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(FreshnessInner {
                core: Arc::new(FreshnessCore::new()),
                thread: Mutex::new(None),
            }),
        }
    }

    /// Start (or switch) `AXObserver` monitoring to `pid`.
    /// Passing `<= 0` or the current process PID detaches any active observer.
    pub fn observe_pid(&self, pid: i32) {
        let own = std::process::id() as i32;
        let target = if pid > 0 && pid != own { pid } else { 0 };
        let core = &self.inner.core;

        // Lock-free fast path when already observing this exact PID.
        if target > 0
            && core.desired_pid.load(Ordering::Acquire) == target
            && core.observed_pid.load(Ordering::Acquire) == target
            && core.active.load(Ordering::Acquire)
        {
            return;
        }
        if target == 0
            && core.desired_pid.load(Ordering::Acquire) == 0
            && core.observed_pid.load(Ordering::Acquire) == 0
        {
            return;
        }

        core.active.store(false, Ordering::Release);
        if target == 0 {
            core.observed_pid.store(0, Ordering::Release);
        }
        core.desired_pid.store(target, Ordering::Release);
        core.record_change();

        if target > 0 {
            self.ensure_worker_started();
        }
        core.wake();
    }

    /// Monotonically increasing version bumped on every AX mutation or PID switch.
    pub fn version(&self) -> u64 {
        self.inner.core.version.load(Ordering::Acquire)
    }

    /// Manually mark the accessibility tree dirty (e.g., right after posting synthetic input).
    pub fn mark_dirty(&self) -> u64 {
        self.inner.core.record_change()
    }

    /// Returns `true` only when a live `AXObserver` is currently attached to `pid`.
    pub fn is_active_for(&self, pid: i32) -> bool {
        pid > 0
            && self.inner.core.active.load(Ordering::Acquire)
            && self.inner.core.observed_pid.load(Ordering::Acquire) == pid
            && self.inner.core.desired_pid.load(Ordering::Acquire) == pid
    }

    /// Returns the PID currently attached to an active `AXObserver`, or `0` if none.
    pub fn observed_pid(&self) -> i32 {
        if self.inner.core.active.load(Ordering::Acquire) {
            self.inner.core.observed_pid.load(Ordering::Acquire)
        } else {
            0
        }
    }

    /// Timestamp of the most recent AX mutation or dirty mark, if any.
    pub fn last_change(&self) -> Option<Instant> {
        let us = self.inner.core.last_change_us.load(Ordering::Acquire);
        (us > 0).then(|| self.inner.core.epoch + Duration::from_micros(us - 1))
    }

    /// Returns `true` if `version()` has advanced past `since_version`.
    pub fn changed_since(&self, since_version: u64) -> bool {
        self.version() != since_version
    }

    /// Returns `true` when `AXObserver` is actively watching `pid` and no AX mutation
    /// has arrived for at least `duration`.
    pub fn quiet_for(&self, pid: i32, duration: Duration) -> bool {
        self.is_active_for(pid) && self.last_change().is_none_or(|at| at.elapsed() >= duration)
    }

    fn ensure_worker_started(&self) {
        let mut slot = self.inner.thread.lock();
        if slot.is_some() || self.inner.core.stopped.load(Ordering::Acquire) {
            return;
        }
        let core = Arc::clone(&self.inner.core);
        if let Ok(handle) = thread::Builder::new()
            .name("doudive-ax-freshness".into())
            .spawn(move || worker_loop(core))
        {
            *slot = Some(handle);
        }
    }
}

struct AttachedObserver {
    observer: AXObserverRef,
    app: AXUIElementRef,
    source: CFRunLoopSourceRef,
    registered: Vec<CFStringRef>,
    refcon: *const FreshnessCore,
}

extern "C" fn ax_observer_callback(
    _observer: AXObserverRef,
    _element: AXUIElementRef,
    _notification: CFStringRef,
    refcon: *mut c_void,
) {
    if refcon.is_null() {
        return;
    }
    // SAFETY: `refcon` was produced via `Arc::into_raw` and is only reclaimed on
    // this exact CFRunLoop thread after the observer source is removed and released.
    let core = unsafe { &*(refcon as *const FreshnessCore) };
    core.record_change();
}

unsafe fn attach_observer(
    pid: i32,
    rl: CFRunLoopRef,
    core: &Arc<FreshnessCore>,
) -> Option<AttachedObserver> {
    if !AXIsProcessTrusted() {
        return None;
    }
    let mut observer: AXObserverRef = std::ptr::null_mut();
    if AXObserverCreate(pid, ax_observer_callback, &mut observer) != kAXErrorSuccess
        || observer.is_null()
    {
        return None;
    }
    let app = AXUIElementCreateApplication(pid);
    if app.is_null() {
        CFRelease(observer as CFTypeRef);
        return None;
    }
    AXUIElementSetMessagingTimeout(app, 0.150);

    let refcon = Arc::into_raw(Arc::clone(core));
    let mut registered = Vec::with_capacity(AX_NOTIFICATIONS.len());
    for &name in AX_NOTIFICATIONS {
        let cf_name = cfstring_new(name);
        if cf_name.is_null() {
            continue;
        }
        let err = AXObserverAddNotification(observer, app, cf_name, refcon as *mut c_void);
        if err == kAXErrorSuccess || err == AX_ERR_NOTIFICATION_ALREADY_REGISTERED {
            registered.push(cf_name);
        } else {
            CFRelease(cf_name);
        }
    }

    if registered.is_empty() {
        CFRelease(app as CFTypeRef);
        CFRelease(observer as CFTypeRef);
        drop(Arc::from_raw(refcon));
        return None;
    }

    let source = AXObserverGetRunLoopSource(observer);
    if source.is_null() {
        for cf_name in registered {
            AXObserverRemoveNotification(observer, app, cf_name);
            CFRelease(cf_name);
        }
        CFRelease(app as CFTypeRef);
        CFRelease(observer as CFTypeRef);
        drop(Arc::from_raw(refcon));
        return None;
    }

    CFRunLoopAddSource(rl, source, kCFRunLoopDefaultMode);
    Some(AttachedObserver {
        observer,
        app,
        source,
        registered,
        refcon,
    })
}

unsafe fn detach_observer(slot: &mut Option<AttachedObserver>, rl: CFRunLoopRef) {
    let Some(att) = slot.take() else {
        return;
    };
    CFRunLoopRemoveSource(rl, att.source, kCFRunLoopDefaultMode);
    for cf_name in att.registered {
        AXObserverRemoveNotification(att.observer, att.app, cf_name);
        CFRelease(cf_name);
    }
    CFRelease(att.app as CFTypeRef);
    CFRelease(att.observer as CFTypeRef);
    // Reclaim the refcon Arc strictly after removal + CFRelease on the runloop thread.
    drop(Arc::from_raw(att.refcon));
}

fn worker_loop(core: Arc<FreshnessCore>) {
    let rl = unsafe { CFRunLoopGetCurrent() };
    *core.run_loop.lock() = Some(rl as usize);

    let mut current_pid = 0i32;
    let mut attached: Option<AttachedObserver> = None;

    while !core.stopped.load(Ordering::Acquire) {
        let target = core.desired_pid.load(Ordering::Acquire);
        if target != current_pid {
            unsafe { detach_observer(&mut attached, rl) };
            current_pid = target;
            if target > 0 {
                attached = unsafe { attach_observer(target, rl, &core) };
                if attached.is_some() {
                    core.observed_pid.store(target, Ordering::Release);
                    core.active.store(true, Ordering::Release);
                } else {
                    core.observed_pid.store(0, Ordering::Release);
                    core.active.store(false, Ordering::Release);
                }
            } else {
                core.observed_pid.store(0, Ordering::Release);
                core.active.store(false, Ordering::Release);
            }
        }

        if core.stopped.load(Ordering::Acquire) {
            break;
        }
        if core.desired_pid.load(Ordering::Acquire) != current_pid {
            continue;
        }

        if attached.is_some() {
            unsafe {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.15, false);
            }
        } else {
            let mut guard = core.wake_mu.lock();
            if !core.stopped.load(Ordering::Acquire)
                && core.desired_pid.load(Ordering::Acquire) == current_pid
            {
                core.wake_cv.wait(&mut guard);
            }
        }
    }

    unsafe { detach_observer(&mut attached, rl) };
    core.active.store(false, Ordering::Release);
    core.observed_pid.store(0, Ordering::Release);
    *core.run_loop.lock() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshness_tracks_dirty_versions_and_degrades_safely_on_invalid_pids() {
        let freshness = AxFreshness::new();
        let v0 = freshness.version();
        assert!(v0 >= 1);
        assert!(freshness.last_change().is_none());
        assert!(!freshness.is_active_for(0));
        assert!(!freshness.is_active_for(std::process::id() as i32));
        assert!(!freshness.changed_since(v0));

        let v1 = freshness.mark_dirty();
        assert!(v1 > v0);
        assert!(freshness.changed_since(v0));
        assert!(freshness.last_change().is_some());

        // Self PID and negative PID must never activate an observer.
        freshness.observe_pid(-1);
        freshness.observe_pid(std::process::id() as i32);
        assert_eq!(freshness.observed_pid(), 0);
        assert!(!freshness.is_active_for(std::process::id() as i32));

        // Non-existent PID degrades cleanly without panicking and drops cleanly.
        freshness.observe_pid(999_999);
        let cloned = freshness.clone();
        assert_eq!(cloned.version(), freshness.version());
        drop(cloned);
        drop(freshness);
    }
}
