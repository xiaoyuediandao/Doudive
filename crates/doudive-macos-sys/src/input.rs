use crate::{
    ax::picker, can_post_events, check_accessibility, ffi::*, find_dropdown_option, focused_text,
};
use anyhow::Result;
use doudive_config::ActionSpeed;
use doudive_vision::{DisplayGeometry, RawFrame};
use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
mod barrier;
pub use barrier::InputBarrier;

/// A replacement was already satisfied. No text or submission key was sent.
pub const ALREADY_FILLED: &str = "Field already holds exact value";

/// At least one Unicode event was delivered. The caller may inspect the
/// current state, but must never turn this into a preflight retry.
#[derive(Debug)]
pub struct PostedText;
impl std::fmt::Display for PostedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("文字已发出，未能核实完整输入，未重发或回车。请核对后继续")
    }
}
impl std::error::Error for PostedText {}

/// macOS did not confirm a launch. A nonzero result is not evidence
/// of arrival and also does not authorize an automatic replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnconfirmedLaunch {
    Application,
    Page,
}
impl std::fmt::Display for UnconfirmedLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Application => "系统未确认打开应用，请核对应用名称和当前窗口后继续",
            Self::Page => "系统未确认打开网页，请核对浏览器和当前页面后继续",
        })
    }
}
impl std::error::Error for UnconfirmedLaunch {}

#[derive(Debug)]
struct PermitRevoked;
impl std::fmt::Display for PermitRevoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("INTERRUPTED_BY_USER")
    }
}
impl std::error::Error for PermitRevoked {}

/// Shared only by input workers for one task, including a resumed worker.
/// Register before posting, so dropping the waiting future cannot erase
/// an uncertain delivery. No labels, field contents or keys are persisted.
#[derive(Default, Clone)]
pub struct TextLedger {
    salt: RandomState,
    pending: Arc<parking_lot::Mutex<HashSet<(i32, u64)>>>,
}

impl TextLedger {
    /// Called after an independent, focused read of the original target.
    pub fn confirm_observed(&self, pid: i32, content: &str) -> bool {
        self.pending
            .lock()
            .remove(&(pid, self.salt.hash_one(content)))
    }
    pub fn unresolved(&self, pid: i32, content: &str) -> bool {
        self.pending
            .lock()
            .contains(&(pid, self.salt.hash_one(content)))
    }

    fn reserve(&self, pid: i32, content: &str) -> Result<(i32, u64)> {
        let key = (pid, self.salt.hash_one(content));
        self.pending.lock().insert(key);
        Ok(key)
    }

    fn resolve(&self, key: (i32, u64), sent: bool, verified: bool) {
        if !sent || verified {
            self.pending.lock().remove(&key);
        }
    }
}

/// Magic value stamped into `kCGEventSourceUserData` on EVERY Doudive synthetic event
/// so our hardware `CGEventTap` distinguishes Agent events from physical Human events in <1ms.
pub const DOUDIVE_EVENT_MAGIC: i64 = 0x444F_5544_4956_4501;

const FILL_FOCUS_TIMEOUT_MS: u64 = 180;
const FILL_AX_SELECT_TIMEOUT_MS: u64 = 24;
const FILL_CLEAR_TIMEOUT_MS: u64 = 140;
const FILL_VERIFY_TIMEOUT_MS: u64 = 120;
const MAX_UNICODE_CHUNK_UTF16: usize = 20;
const CHUNK_ECHO_TIMEOUT_MS: u64 = 45;
const CHUNK_BLIND_SETTLE_MS: u64 = 8;
const CHUNK_UNAVAILABLE_TIMEOUT_MS: u64 = 650;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectAllProbe {
    /// Target editor confirmed the full existing text is selected.
    Selected,
    /// Same editor and value, selection not yet updated.
    Pending,
    /// Focus moved to another control or the field value changed.
    Changed,
    /// Transient AX unavailability.
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkFocus {
    /// Focus stayed on the original editor; `progressed` means AX already
    /// reflected the posted prefix (value or selection advanced).
    Same { progressed: bool },
    /// Focus moved to a password / secure field — hard block immediately.
    Secure,
    /// Focus moved to a different control or application.
    Moved,
    /// Transient AX unavailability (e.g. target app busy inside an input handler).
    Unavailable,
}

fn check_post_delivery_focus(
    verified: bool,
    same_editor: Option<bool>,
    secure: bool,
    before_role: &str,
    after_role: &str,
) -> Result<()> {
    if secure {
        anyhow::bail!("已阻止向密码框输入");
    }
    if !verified && same_editor == Some(false) {
        anyhow::bail!(
            "输入后焦点已改变（{} → {}），未核实输入结果",
            before_role,
            after_role
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorCheck {
    Same,
    Secure,
    Moved,
}

/// Tracks the originally focused AX editor across chunks and submit,
/// blocking same-app jumps to sibling inputs while permitting verified
/// in-place control remounts when the original AX element was destroyed.
struct TrackedEditor<'a> {
    initial: &'a crate::FocusedText,
    initial_identity: Option<crate::ax::EditorIdentity>,
    rebuilt: Option<(crate::FocusedText, Option<crate::ax::EditorIdentity>)>,
}

impl<'a> TrackedEditor<'a> {
    fn new(initial: &'a crate::FocusedText) -> Self {
        Self {
            initial,
            initial_identity: crate::ax::EditorIdentity::capture(initial),
            rebuilt: None,
        }
    }

    fn current(&self) -> &crate::FocusedText {
        self.rebuilt
            .as_ref()
            .map(|(field, _)| field)
            .unwrap_or(self.initial)
    }

    fn check(&mut self, after: &crate::FocusedText) -> EditorCheck {
        if after.secure {
            return EditorCheck::Secure;
        }
        let (anchor, ident) = match &self.rebuilt {
            Some((field, id)) => (field, id.as_ref()),
            None => (self.initial, self.initial_identity.as_ref()),
        };
        if anchor.same_editor(after) {
            return EditorCheck::Same;
        }
        if ident.is_some_and(|id| id.matches_rebuilt(anchor, after)) {
            return EditorCheck::Same;
        }
        EditorCheck::Moved
    }

    fn check_and_track(&mut self, after: crate::FocusedText) -> EditorCheck {
        if after.secure {
            return EditorCheck::Secure;
        }
        let (anchor, ident) = match &self.rebuilt {
            Some((field, id)) => (field, id.as_ref()),
            None => (self.initial, self.initial_identity.as_ref()),
        };
        if anchor.same_editor(&after) {
            return EditorCheck::Same;
        }
        if ident.is_some_and(|id| id.matches_rebuilt(anchor, &after)) {
            let next_ident = crate::ax::EditorIdentity::capture(&after);
            self.rebuilt = Some((after, next_ident));
            return EditorCheck::Same;
        }
        EditorCheck::Moved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChordStep {
    ModDown(CGKeyCode, CGEventFlags),
    ModUp(CGKeyCode, CGEventFlags),
    PrimaryDown(CGEventFlags),
    PrimaryUp(CGEventFlags),
}

const NX_DEVICELCTLKEYMASK: CGEventFlags = 0x0000_0001;
const NX_DEVICELSHIFTKEYMASK: CGEventFlags = 0x0000_0002;
const NX_DEVICELCMDKEYMASK: CGEventFlags = 0x0000_0008;
const NX_DEVICELALTKEYMASK: CGEventFlags = 0x0000_0020;
const NX_NONCOALESCEDMASK: CGEventFlags = 0x0000_0100;

fn modifier_keys_for_flags(flags: CGEventFlags) -> Vec<(CGKeyCode, CGEventFlags)> {
    let mut mods = Vec::new();
    if flags & kCGEventFlagMaskCommand != 0 {
        mods.push((55, kCGEventFlagMaskCommand | NX_DEVICELCMDKEYMASK)); // kVK_Command
    }
    if flags & kCGEventFlagMaskControl != 0 {
        mods.push((59, kCGEventFlagMaskControl | NX_DEVICELCTLKEYMASK)); // kVK_Control
    }
    if flags & kCGEventFlagMaskAlternate != 0 {
        mods.push((58, kCGEventFlagMaskAlternate | NX_DEVICELALTKEYMASK)); // kVK_Option
    }
    if flags & kCGEventFlagMaskShift != 0 {
        mods.push((56, kCGEventFlagMaskShift | NX_DEVICELSHIFTKEYMASK)); // kVK_Shift
    }
    mods
}

/// Caps a single `gui_keys` burst to `<= 12` keys and `<= 2200ms` total inter-key pacing so a
/// long game/navigation sequence (e.g. 16 arrows × 400ms = 6.4s) can never block voice barge-in.
pub fn cap_key_sequence_budget(len: usize, interval_ms: u64) -> (usize, u64) {
    let capped_len = len.min(12);
    let mut pace_ms = interval_ms.clamp(15, 500);
    if capped_len > 1 {
        let max_pace = (2_200 / (capped_len as u64 - 1)).clamp(15, 500);
        pace_ms = pace_ms.min(max_pace);
    }
    (capped_len, pace_ms)
}

fn validate_key_sequence(
    keys: &[String],
    frontmost_bundle_id: Option<&str>,
    registered_shortcuts: u64,
) -> Result<Vec<(CGKeyCode, CGEventFlags)>> {
    anyhow::ensure!(!keys.is_empty(), "按键序列不能为空");
    anyhow::ensure!(keys.len() <= 24, "按键序列最多支持 24 组按键");
    let mut parsed = Vec::with_capacity(keys.len());
    for (idx, chord) in keys.iter().enumerate() {
        let (kc, flags) = parse_hotkey_chord(chord, frontmost_bundle_id)
            .map_err(|e| anyhow::anyhow!("第 {} 个按键「{}」无效：{}", idx + 1, chord, e))?;
        anyhow::ensure!(
            !reserved(i64::from(kc), flags, registered_shortcuts),
            "第 {} 个按键「{}」是 Doudive 的快捷键，可在通用设置中更改",
            idx + 1,
            chord
        );
        parsed.push((kc, flags));
    }
    Ok(parsed)
}

pub(crate) fn click_hold_ms(speed: ActionSpeed) -> u64 {
    match speed {
        ActionSpeed::Fast => 18,
        ActionSpeed::Balanced => 36,
        ActionSpeed::Deliberate => 65,
    }
}

pub(crate) fn click_hover_ms(speed: ActionSpeed) -> u64 {
    match speed {
        ActionSpeed::Fast => 10,
        ActionSpeed::Balanced => 12,
        ActionSpeed::Deliberate => 16,
    }
}

const TERMINAL_BUNDLES: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "com.mitchellh.ghostty",
    "org.alacritty",
    "net.kovidgoyal.kitty",
    "com.github.wez.wezterm",
];

const SPREADSHEET_BUNDLES: &[&str] = &[
    "com.apple.iWork.Numbers",
    "com.microsoft.Excel",
    "com.kingsoft.wpsoffice.mac",
    "org.libreoffice.script",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeystrokeOp {
    Unicode(Vec<u16>),
    Tab,
    Return,
    ShiftReturn,
}

/// Splits text into private-CGEvent keystroke operations so `\t` ALWAYS dispatches as a real
/// hardware Tab key (never raw `U+0009` inside `CGEventKeyboardSetUnicodeString` with keycode 0),
/// and newlines become `Shift+Return` in web/Electron editors or hardware `Return` when paired
/// with `\t` in native editors/forms.
fn plan_live_keystrokes(content: &str, prefer_keystrokes: bool) -> Vec<KeystrokeOp> {
    let has_tab = content.contains('\t');
    let mut ops = Vec::new();
    let mut chunk = Vec::with_capacity(MAX_UNICODE_CHUNK_UTF16);
    let flush = |chunk: &mut Vec<u16>, ops: &mut Vec<KeystrokeOp>| {
        if !chunk.is_empty() {
            ops.push(KeystrokeOp::Unicode(std::mem::take(chunk)));
        }
    };
    for ch in content.chars() {
        if ch == '\r' && (prefer_keystrokes || has_tab) {
            continue;
        }
        if ch == '\t' {
            flush(&mut chunk, &mut ops);
            ops.push(KeystrokeOp::Tab);
            continue;
        }
        if ch == '\n' && prefer_keystrokes {
            flush(&mut chunk, &mut ops);
            ops.push(KeystrokeOp::ShiftReturn);
            continue;
        }
        if ch == '\n' && has_tab {
            flush(&mut chunk, &mut ops);
            ops.push(KeystrokeOp::Return);
            continue;
        }
        if chunk.len() + ch.len_utf16() > MAX_UNICODE_CHUNK_UTF16 {
            flush(&mut chunk, &mut ops);
        }
        chunk.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
    }
    flush(&mut chunk, &mut ops);
    ops
}

/// Enumerates all active macOS displays with exact logical coordinates and Retina backing scale.
pub fn list_displays() -> Vec<DisplayGeometry> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err != 0 || count == 0 {
        return vec![main_display_geometry()];
    }
    ids[..count as usize]
        .iter()
        .map(|&id| display_geometry(id))
        .collect()
}

// Read the same atomic registration snapshot from the event tap and
// from the sender. An unavailable or disabled shortcut reserves nothing.
static SHORTCUT_READER: std::sync::OnceLock<fn() -> u64> = std::sync::OnceLock::new();

pub fn set_shortcut_reader(reader: fn() -> u64) {
    let _ = SHORTCUT_READER.set(reader);
}

pub(crate) fn shortcuts() -> u64 {
    SHORTCUT_READER.get().map_or(0, |read| read())
}

pub(crate) fn reserved(key: i64, flags: CGEventFlags, registered: u64) -> bool {
    let active = match key {
        2 => registered & 0xffff_ffff,          // D
        49 => (registered >> 32) & 0x7fff_ffff, // Space
        47 if registered >> 63 != 0 => {
            kCGEventFlagMaskCommand | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate
        }
        _ => return false,
    };
    const MASK: CGEventFlags = kCGEventFlagMaskCommand
        | kCGEventFlagMaskShift
        | kCGEventFlagMaskControl
        | kCGEventFlagMaskAlternate
        | 0x0080_0000;
    active != 0 && flags & MASK == active
}

pub fn main_display_geometry() -> DisplayGeometry {
    let id = unsafe { CGMainDisplayID() };
    display_geometry(id)
}

pub fn display_geometry(display_id: u32) -> DisplayGeometry {
    unsafe {
        let bounds = CGDisplayBounds(display_id);
        let mode = CGDisplayCopyDisplayMode(display_id);
        let pix_w = if !mode.is_null() {
            let pw = CGDisplayModeGetPixelWidth(mode) as f64;
            CGDisplayModeRelease(mode);
            pw
        } else {
            CGDisplayPixelsWide(display_id) as f64
        };
        let scale = if bounds.size.width > 0.0 && pix_w > 0.0 {
            (pix_w / bounds.size.width).clamp(1.0, 4.0)
        } else {
            2.0
        };
        DisplayGeometry {
            display_id,
            origin_x: bounds.origin.x,
            origin_y: bounds.origin.y,
            logical_width: bounds.size.width,
            logical_height: bounds.size.height,
            scale_factor: scale,
        }
    }
}

/// Captures a single display frame via CoreGraphics (fallback for CLI `bench` / `mcp`
/// when `ScreenCaptureKit` continuous stream isn't running).
pub fn capture_display_cg(display_id: Option<u32>) -> Result<RawFrame> {
    let did = display_id.unwrap_or_else(|| unsafe { CGMainDisplayID() });
    let geom = display_geometry(did);
    unsafe {
        let img = CGDisplayCreateImage(did);
        if img.is_null() {
            anyhow::bail!("CGDisplayCreateImage returned null (check Screen Recording permission)");
        }
        let w = CGImageGetWidth(img) as u32;
        let h = CGImageGetHeight(img) as u32;
        let bpr = CGImageGetBytesPerRow(img) as u32;
        let provider = CGImageGetDataProvider(img);
        let data = CGDataProviderCopyData(provider);
        if data.is_null() {
            CGImageRelease(img);
            anyhow::bail!("CGDataProviderCopyData returned null");
        }
        let ptr = CFDataGetBytePtr(data);
        let len = CFDataGetLength(data) as usize;
        let bgra = std::slice::from_raw_parts(ptr, len).to_vec();
        CFRelease(data as CFTypeRef);
        CGImageRelease(img);
        Ok(RawFrame::from_bgra(0, w, h, bpr, geom, bgra))
    }
}

pub fn current_mouse_location() -> (f64, f64) {
    read_pointer().unwrap_or((0., 0.))
}

fn read_pointer() -> Option<(f64, f64)> {
    unsafe {
        let ev = CGEventCreate(std::ptr::null_mut());
        if ev.is_null() {
            return None;
        }
        let pt = CGEventGetLocation(ev);
        CFRelease(ev as CFTypeRef);
        (pt.x.is_finite() && pt.y.is_finite()).then_some((pt.x, pt.y))
    }
}

/// Optional callback invoked on every interpolated cursor step so the GPU overlay cursor stays synced.
pub type CursorSyncFn = Arc<dyn Fn(f64, f64) + Send + Sync>;

/// The editor is retained by its observation. A continuation is also
/// bound to the responder that accepted the previous click.
pub struct Editor<'a> {
    pub at: (f64, f64, i32),
    pub ax: &'a crate::AxEngine,
    pub control: &'a crate::ReadableElement,
    pub continuation: Option<&'a crate::FocusedText>,
}

pub struct InputController {
    abort_flag: Arc<AtomicBool>,
    posted: AtomicBool,
    cursor_sync: Option<CursorSyncFn>,
    ledger: Option<TextLedger>,
    extra_abort: Option<Arc<AtomicBool>>,
    policy_abort: Option<Arc<AtomicBool>>,
}

fn drag_progress(i: usize, steps: usize, nudge: f64) -> f64 {
    let raw = i as f64 / steps as f64;
    let t = if raw < 0.5 {
        4. * raw.powi(3)
    } else {
        1. - (-2. * raw + 2.).powi(3) / 2.
    };
    nudge + (1. - nudge) * t
}

impl InputController {
    pub fn new(abort_flag: Arc<AtomicBool>, cursor_sync: Option<CursorSyncFn>) -> Self {
        Self {
            abort_flag,
            posted: AtomicBool::new(false),
            cursor_sync,
            ledger: None,
            extra_abort: None,
            policy_abort: None,
        }
    }

    pub fn with_text_ledger(mut self, ledger: TextLedger) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// Attaches a secondary soft-abort flag (e.g. voice barge-in during long `gui_keys` bursts)
    /// without altering the primary hardware-takeover `abort_flag` pointer identity.
    pub fn with_extra_abort(mut self, flag: Option<Arc<AtomicBool>>) -> Self {
        self.extra_abort = flag;
        self
    }

    /// A one-way signal owned by the write ticket. It must not change
    /// the identity of the hardware or speech interruption flags.
    pub fn with_policy_abort(mut self, flag: Arc<AtomicBool>) -> Self {
        self.policy_abort = Some(flag);
        self
    }

    fn check_aborted(&self) -> Result<()> {
        if self.abort_flag.load(Ordering::Acquire)
            || self
                .policy_abort
                .as_ref()
                .is_some_and(|f| f.load(Ordering::Acquire))
            || self
                .extra_abort
                .as_ref()
                .is_some_and(|f| f.load(Ordering::Acquire))
        {
            return Err(PermitRevoked.into());
        }
        Ok(())
    }

    // A focus request or hover may have changed the view. Only a fresh
    // observation can authorize any further action. Never treat a key,
    // selection, click, earlier ledger reservation or partial edit as stale.
    fn editor_error(&self, error: anyhow::Error) -> anyhow::Error {
        if error.is::<PermitRevoked>()
            && !error.is::<PostedText>()
            && !self.posted.load(Ordering::Acquire)
        {
            return StaleClick.into();
        }
        error
    }

    // Called only after the final key-up. A revoked input permit still
    // permits one local comparison on the original non-secure object.
    // Never inspect a different responder, append, submit or clear the
    // revocation. The task owner still checks explicit cancellation.
    fn posted_replacement(
        &self,
        replace: bool,
        submit: bool,
        original_holds: impl FnOnce() -> bool,
    ) -> Result<bool> {
        if replace && !submit && self.posted.load(Ordering::Acquire) && original_holds() {
            return Ok(true);
        }
        self.check_aborted()?;
        Ok(false)
    }

    // Only a cancellation before the first button/key/wheel can be
    // handled like a stale preflight. Never mark a partial gesture as safe.
    fn pointer_preflight(&self, result: Result<()>) -> Result<()> {
        if self.abort_flag.load(Ordering::Acquire) && !self.posted.load(Ordering::Acquire) {
            return Err(StaleClick.into());
        }
        result?;
        self.check_aborted()
    }

    fn ensure_input(&self) -> Result<()> {
        self.check_aborted()?;
        anyhow::ensure!(
            check_accessibility() && can_post_events(),
            "系统未允许控制键鼠，请在「隐私与安全性 → 辅助功能」中允许 Doudive"
        );
        Ok(())
    }

    fn post_mouse(
        &self,
        ev_type: u32,
        x: f64,
        y: f64,
        button: u32,
        click_state: i64,
    ) -> Result<()> {
        self.post_mouse_with_flags(ev_type, x, y, button, click_state, 0)
    }

    fn post_mouse_with_flags(
        &self,
        ev_type: u32,
        x: f64,
        y: f64,
        button: u32,
        click_state: i64,
        flags: CGEventFlags,
    ) -> Result<()> {
        if ev_type == kCGEventLeftMouseDown || ev_type == kCGEventRightMouseDown {
            self.pointer_preflight(Ok(()))?;
            self.posted.store(true, Ordering::Release);
        }
        unsafe {
            let src = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
            let pt = CGPoint { x, y };
            let ev = CGEventCreateMouseEvent(src, ev_type, pt, button);
            if !src.is_null() {
                CFRelease(src as CFTypeRef);
            }
            anyhow::ensure!(!ev.is_null(), "无法创建鼠标事件");
            {
                CGEventSetFlags(ev, flags);
                if click_state > 0 {
                    CGEventSetIntegerValueField(ev, kCGMouseEventClickState, click_state);
                }
                CGEventSetIntegerValueField(ev, kCGEventSourceUserData, DOUDIVE_EVENT_MAGIC);
                CGEventPost(kCGHIDEventTap, ev);
                CFRelease(ev as CFTypeRef);
            }
        }
        Ok(())
    }

    /// Sleeps up to `duration_ms` in 20ms slices so user abort stops any hold immediately.
    fn sleep_interruptible(&self, duration_ms: u64) -> Result<()> {
        let start = Instant::now();
        let target = Duration::from_millis(duration_ms);
        while start.elapsed() < target {
            self.check_aborted()?;
            let remain = target.saturating_sub(start.elapsed());
            thread::sleep(remain.min(Duration::from_millis(20)));
        }
        self.check_aborted()
    }

    // One physical press. A stop before down suppresses the whole press.
    // A stop during a hold must release only the button/key we just pressed.
    fn paired_press(&self, hold_ms: u64, mut post: impl FnMut(bool) -> Result<()>) -> Result<()> {
        self.check_aborted()?;
        post(true)?;
        let held = self.sleep_interruptible(hold_ms);
        post(false)?;
        held.and_then(|_| self.check_aborted())
    }

    fn pointer_press(&self, x: f64, y: f64, right: bool, count: i64, hold_ms: u64) -> Result<()> {
        let (down, up, button) = if right {
            (
                kCGEventRightMouseDown,
                kCGEventRightMouseUp,
                kCGMouseButtonRight,
            )
        } else {
            (
                kCGEventLeftMouseDown,
                kCGEventLeftMouseUp,
                kCGMouseButtonLeft,
            )
        };
        self.paired_press(hold_ms, |pressed| {
            self.post_mouse(if pressed { down } else { up }, x, y, button, count)
        })
    }

    /// Smooth cubic-Bezier cursor glide (Skydive feel) that checks `abort_flag` every 6ms.
    pub fn move_smooth(&self, target_x: f64, target_y: f64, speed: ActionSpeed) -> Result<()> {
        self.ensure_input()?;
        anyhow::ensure!(
            target_x.is_finite() && target_y.is_finite(),
            "无效的鼠标位置"
        );
        let (sx, sy) = read_pointer().ok_or_else(|| anyhow::anyhow!("未能读取光标位置，已停止"))?;
        let dx = target_x - sx;
        let dy = target_y - sy;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < 2.0 {
            if let Some(cb) = &self.cursor_sync {
                cb(target_x, target_y);
            }
            return Ok(());
        }

        let travel_ms = speed.cursor_travel_ms();
        let steps = if travel_ms <= 14 {
            if dist < 180.0 {
                3usize
            } else {
                4usize
            }
        } else if travel_ms <= 28 {
            4usize
        } else {
            ((travel_ms / 8) as usize).clamp(4, 40)
        };
        let step_sleep = Duration::from_millis((travel_ms / steps as u64).max(2));

        // Gentle perpendicular arc control points for natural trackable motion.
        let perp_x = -dy * 0.06;
        let perp_y = dx * 0.06;
        let cx1 = sx + dx * 0.30 + perp_x;
        let cy1 = sy + dy * 0.30 + perp_y;
        let cx2 = sx + dx * 0.72 + perp_x * 0.5;
        let cy2 = sy + dy * 0.72 + perp_y * 0.5;

        for i in 1..=steps {
            self.check_aborted()?;
            let raw_t = i as f64 / steps as f64;
            // Ease-out cubic for snappy arrival
            let t = 1.0 - (1.0 - raw_t).powi(3);
            let mt = 1.0 - t;
            let x = mt.powi(3) * sx
                + 3.0 * mt.powi(2) * t * cx1
                + 3.0 * mt * t.powi(2) * cx2
                + t.powi(3) * target_x;
            let y = mt.powi(3) * sy
                + 3.0 * mt.powi(2) * t * cy1
                + 3.0 * mt * t.powi(2) * cy2
                + t.powi(3) * target_y;

            self.post_mouse(kCGEventMouseMoved, x, y, kCGMouseButtonLeft, 0)?;
            if let Some(cb) = &self.cursor_sync {
                cb(x, y);
            }
            thread::sleep(step_sleep);
        }
        // CGEventPost has no return code. A denied/dropped move must not
        // silently turn into a click at a stale pointer.
        self.await_arrival((target_x, target_y), read_pointer)
    }

    /// The window server may process the last posted move on a later
    /// frame. Read immediately, never repost, and yield promptly to the user.
    fn await_arrival(
        &self,
        (tx, ty): (f64, f64),
        mut read: impl FnMut() -> Option<(f64, f64)>,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_millis(96);
        loop {
            self.check_aborted()?;
            let position = read();
            self.check_aborted()?;
            if position.is_some_and(|(x, y)| (x - tx).hypot(y - ty) < 4.) {
                return Ok(());
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                anyhow::bail!("光标未抵达指定位置，已取消点击")
            }
            thread::sleep(wait.min(Duration::from_millis(2)));
        }
    }

    pub fn hover(&self, x: f64, y: f64, speed: ActionSpeed) -> Result<()> {
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        thread::sleep(Duration::from_millis(if speed == ActionSpeed::Fast {
            12
        } else {
            35
        }));
        Ok(())
    }

    pub fn click(&self, x: f64, y: f64, speed: ActionSpeed) -> Result<()> {
        self.guarded_click(x, y, speed, || true)
    }

    /// Touch/canvas-grade click with a 35ms hover settle and 55ms press duration so remote
    /// streams (iPhone Mirroring / ScreenContinuity), Metal games, and non-AX canvases never
    /// swallow a sub-frame 14-18ms synthetic mouse pulse.
    pub fn click_canvas(&self, x: f64, y: f64, speed: ActionSpeed) -> Result<()> {
        self.guarded_canvas_click(x, y, speed, || true)
    }

    pub fn guarded_canvas_click(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        still_valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        thread::sleep(Duration::from_millis(35));
        if !still_valid() {
            return Err(StaleClick.into());
        }
        self.pointer_preflight(Ok(()))?;
        self.pointer_press(x, y, false, 1, 55)
    }

    /// Recheck the target after pointer movement, immediately before mouse-down.
    pub fn guarded_click(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        still_valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.click_with_hold(x, y, speed, click_hold_ms(speed), still_valid)
    }

    /// A verified, ordinary push button has no hold or selection gesture.
    /// Leave a brief hover frame for WebKit/Electron, then check the live target.
    pub fn click_button(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        still_valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.click_with_hold(x, y, speed, click_hold_ms(speed), || {
            self.check_aborted().is_ok() && still_valid()
        })
    }

    /// One frame down for a verified native push button with an
    /// independent postcondition. Keep the hover and identity check.
    pub fn press_native_key(
        &self,
        x: f64,
        y: f64,
        still_valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.click_with_hold(
            x,
            y,
            ActionSpeed::Fast,
            click_hold_ms(ActionSpeed::Fast),
            || self.check_aborted().is_ok() && still_valid(),
        )
    }

    /// The AX action and the pointer path must share the same revocable
    /// permit. Only an unsupported action can return false.
    pub fn activate_button(
        &self,
        button: &crate::ax::ControlIdentity,
        x: f64,
        y: f64,
    ) -> Result<bool> {
        self.pointer_preflight(Ok(()))?;
        let pressed = button.press_at(x, y, &self.abort_flag)?;
        if pressed {
            self.posted.store(true, Ordering::Release);
        }
        Ok(pressed)
    }

    fn click_with_hold(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        hold_ms: u64,
        still_valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        #[cfg(feature = "desktop-check")]
        {
            crate::control_stamp("glide");
        }
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        // Give WebKit/Electron an 8-12ms hover frame before mouse-down so clicks are never dropped.
        thread::sleep(Duration::from_millis(click_hover_ms(speed)));
        #[cfg(feature = "desktop-check")]
        {
            crate::control_stamp("hover");
        }
        if !still_valid() {
            return Err(StaleClick.into());
        }
        self.pointer_preflight(Ok(()))?;
        #[cfg(feature = "desktop-check")]
        {
            crate::control_stamp("press");
        }
        self.pointer_press(x, y, false, 1, hold_ms)
    }

    /// Click an open dropdown / listbox option after a fast single hover + hit check.
    pub fn click_option(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        pid: i32,
        label: &str,
    ) -> Result<()> {
        self.option_if((x, y), speed, pid, label, || true)
    }

    pub fn option_if(
        &self,
        (x, y): (f64, f64),
        speed: ActionSpeed,
        pid: i32,
        label: &str,
        valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.guarded_click(x, y, speed, || {
            if self.check_aborted().is_err() || !valid() {
                return false;
            }
            let (cx, cy) = current_mouse_location();
            (cx - x).hypot(cy - y) < 4.
                && crate::hit_test(x, y).is_some_and(|h| h.matches_option(pid, label))
        })
    }

    pub fn double_click(&self, x: f64, y: f64, speed: ActionSpeed) -> Result<()> {
        self.guarded_double_click(x, y, speed, || true)
    }

    pub fn guarded_double_click(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        still_valid: impl Fn() -> bool,
    ) -> Result<()> {
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        self.double_press(still_valid, |count| {
            self.pointer_press(x, y, false, count, 20)
        })
    }

    fn double_press(
        &self,
        still_valid: impl Fn() -> bool,
        mut press: impl FnMut(i64) -> Result<()>,
    ) -> Result<()> {
        if !still_valid() {
            return Err(StaleClick.into());
        }
        self.pointer_preflight(Ok(()))?;
        press(1).map_err(|e| {
            if self.posted.load(Ordering::Acquire) {
                e.context(PartialDoubleClick)
            } else {
                e
            }
        })?;
        self.sleep_interruptible(45)
            .map_err(|e| e.context(PartialDoubleClick))?;
        if !still_valid() {
            return Err(PartialDoubleClick.into());
        }
        self.pointer_preflight(Ok(()))
            .and_then(|_| press(2))
            .map_err(|e| e.context(PartialDoubleClick))
    }

    pub fn right_click(&self, x: f64, y: f64, speed: ActionSpeed) -> Result<()> {
        self.guarded_right_click(x, y, speed, || true)
    }

    pub fn guarded_right_click(
        &self,
        x: f64,
        y: f64,
        speed: ActionSpeed,
        still_valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        if !still_valid() {
            return Err(StaleClick.into());
        }
        self.pointer_preflight(Ok(()))?;
        self.pointer_press(
            x,
            y,
            true,
            1,
            match speed {
                ActionSpeed::Fast => 10,
                ActionSpeed::Balanced => 24,
                ActionSpeed::Deliberate => 55,
            },
        )
    }

    /// Holds left or right mouse button at `(x, y)` for `duration_ms` (clamped `150..=5000`),
    /// checking `abort_flag` every 20ms and guaranteeing button release via RAII Drop guard.
    pub fn long_press(
        &self,
        x: f64,
        y: f64,
        duration_ms: u64,
        right_button: bool,
        speed: ActionSpeed,
    ) -> Result<()> {
        let hold_ms = duration_ms.clamp(150, 5000);
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        thread::sleep(Duration::from_millis(click_hover_ms(speed)));
        self.pointer_preflight(Ok(()))?;
        let (down_ev, up_ev, button) = if right_button {
            (
                kCGEventRightMouseDown,
                kCGEventRightMouseUp,
                kCGMouseButtonRight,
            )
        } else {
            (
                kCGEventLeftMouseDown,
                kCGEventLeftMouseUp,
                kCGMouseButtonLeft,
            )
        };
        self.post_mouse(down_ev, x, y, button, 1)?;

        struct HoldRelease<'a> {
            ctl: &'a InputController,
            up_ev: u32,
            button: u32,
            x: f64,
            y: f64,
            armed: bool,
        }
        impl Drop for HoldRelease<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let _ = self
                        .ctl
                        .post_mouse(self.up_ev, self.x, self.y, self.button, 1);
                }
            }
        }
        let mut release = HoldRelease {
            ctl: self,
            up_ev,
            button,
            x,
            y,
            armed: true,
        };
        self.sleep_interruptible(hold_ms)?;
        self.post_mouse(up_ev, x, y, button, 1)?;
        release.armed = false;
        Ok(())
    }

    /// Performs a left click at `(x, y)` while holding hardware-style modifier keys
    /// (e.g. `Cmd+Click`, `Shift+Click`, `Option+Click`) with interrupt-safe RAII modifier & button cleanup.
    pub fn modifier_click(
        &self,
        x: f64,
        y: f64,
        modifiers: &[String],
        speed: ActionSpeed,
        frontmost_bundle_id: Option<&str>,
    ) -> Result<()> {
        self.ensure_input()?;
        let flags = parse_modifier_flags(modifiers)?;
        if flags == 0 {
            return self.click(x, y, speed);
        }
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        thread::sleep(Duration::from_millis(click_hover_ms(speed)));
        self.pointer_preflight(Ok(()))?;

        let hold_ms = if frontmost_bundle_id == Some("com.apple.ScreenContinuity") {
            55
        } else {
            click_hold_ms(speed)
        };
        let src = unsafe { CGEventSourceCreate(kCGEventSourceStateHIDSystemState) };
        let res = self.execute_chord_with(flags, hold_ms, 24, 16, |step| match step {
            ChordStep::ModDown(mod_kc, active_flags) => {
                self.post_modifier_flag_event(src, mod_kc, true, active_flags)
            }
            ChordStep::ModUp(mod_kc, remaining_flags) => {
                self.post_modifier_flag_event(src, mod_kc, false, remaining_flags)
            }
            ChordStep::PrimaryDown(active_flags) => self.post_mouse_with_flags(
                kCGEventLeftMouseDown,
                x,
                y,
                kCGMouseButtonLeft,
                1,
                active_flags,
            ),
            ChordStep::PrimaryUp(active_flags) => self.post_mouse_with_flags(
                kCGEventLeftMouseUp,
                x,
                y,
                kCGMouseButtonLeft,
                1,
                active_flags,
            ),
        });
        if !src.is_null() {
            unsafe { CFRelease(src as CFTypeRef) };
        }
        res
    }

    pub fn drag(&self, sx: f64, sy: f64, ex: f64, ey: f64, speed: ActionSpeed) -> Result<()> {
        self.drag_guarded((sx, sy), (ex, ey), speed, || true)
    }

    pub fn drag_guarded(
        &self,
        (sx, sy): (f64, f64),
        (ex, ey): (f64, f64),
        speed: ActionSpeed,
        valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.pointer_preflight(self.move_smooth(sx, sy, speed))?;
        thread::sleep(Duration::from_millis(20));
        anyhow::ensure!(valid(), "目标控件已变化，拖放未开始");
        self.pointer_preflight(Ok(()))?;
        self.post_mouse(kCGEventLeftMouseDown, sx, sy, kCGMouseButtonLeft, 1)?;

        // Never leave the button held when cancellation or a posting
        // failure interrupts the motion, including the very first nudge.
        struct Release<'a>(&'a InputController, bool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                if self.1 {
                    let (x, y) = current_mouse_location();
                    let _ = self
                        .0
                        .post_mouse(kCGEventLeftMouseUp, x, y, kCGMouseButtonLeft, 1);
                }
            }
        }
        let mut release = Release(self, true);
        let fast = speed == ActionSpeed::Fast;
        thread::sleep(Duration::from_millis(if fast { 36 } else { 55 }));
        let dist = (ex - sx).hypot(ey - sy).max(1.0);
        let nudge = (6. / dist).min(0.15);
        let steps = if fast {
            ((dist / 38.).ceil() as usize).clamp(12, 20)
        } else {
            22
        };
        let step_ms = if fast {
            8
        } else {
            (speed.cursor_travel_ms() / steps as u64).clamp(8, 16)
        };
        // Pass the threshold once. The old curve moved back behind the
        // threshold immediately after the initial nudge.
        for i in 0..=steps {
            self.check_aborted()?;
            let t = drag_progress(i, steps, nudge);
            let x = sx + (ex - sx) * t;
            let y = sy + (ey - sy) * t;
            self.post_mouse(kCGEventLeftMouseDragged, x, y, kCGMouseButtonLeft, 0)?;
            if let Some(cb) = &self.cursor_sync {
                cb(x, y)
            }
            thread::sleep(Duration::from_millis(if i == 0 { 18 } else { step_ms }));
        }
        thread::sleep(Duration::from_millis(if fast { 34 } else { 50 }));
        self.check_aborted()?;
        self.post_mouse(kCGEventLeftMouseUp, ex, ey, kCGMouseButtonLeft, 1)?;
        release.1 = false;
        Ok(())
    }

    pub fn scroll(
        &self,
        x: f64,
        y: f64,
        direction: &str,
        amount: i64,
        speed: ActionSpeed,
    ) -> Result<()> {
        self.scroll_if((x, y), direction, amount, speed, || true)
    }

    pub fn scroll_if(
        &self,
        (x, y): (f64, f64),
        direction: &str,
        amount: i64,
        speed: ActionSpeed,
        valid: impl FnOnce() -> bool,
    ) -> Result<()> {
        self.pointer_preflight(self.move_smooth(x, y, speed))?;
        if !valid() {
            return Err(StaleClick.into());
        }
        self.pointer_preflight(Ok(()))?;
        // Some vision models use pixels even when the request asks for
        // steps. Do not turn half a viewport into ninety-six wheel lines.
        let amount = amount.saturating_abs();
        let (unit, total) = if amount > 24 {
            (kCGScrollEventUnitPixel, amount.clamp(32, 1100) as i32)
        } else {
            (kCGScrollEventUnitLine, amount.clamp(1, 24) as i32)
        };
        // Split into smooth incremental wheel ticks so inner overflow containers & browsers
        // process the full scroll distance reliably without dropping a single huge impulse.
        let ticks = total.clamp(2, 8);
        let lines_per_tick = if unit == kCGScrollEventUnitPixel {
            total / ticks
        } else {
            ((total * 4) / ticks).max(2)
        };
        let (dy, dx) = match direction.to_lowercase().as_str() {
            "up" => (lines_per_tick, 0),
            "down" => (-lines_per_tick, 0),
            "left" => (0, lines_per_tick),
            "right" => (0, -lines_per_tick),
            _ => (-lines_per_tick, 0),
        };
        for tick in 0..ticks {
            if tick > 0 && self.abort_flag.load(Ordering::Acquire) {
                return Err(PartialScroll.into());
            }
            self.pointer_preflight(Ok(()))?;
            unsafe {
                let ev = CGEventCreateScrollWheelEvent(std::ptr::null_mut(), unit, 2, dy, dx);
                anyhow::ensure!(!ev.is_null(), "无法创建滚动事件");
                // Explicitly bind the scroll target coordinates so WindowServer never
                // routes the impulse to a stale pre-move cursor position.
                CGEventSetLocation(ev, CGPoint { x, y });
                CGEventSetIntegerValueField(ev, kCGEventSourceUserData, DOUDIVE_EVENT_MAGIC);
                self.posted.store(true, Ordering::Release);
                CGEventPost(kCGHIDEventTap, ev);
                CFRelease(ev as CFTypeRef);
            }
            thread::sleep(Duration::from_millis(8));
        }
        Ok(())
    }

    /// Inject UTF-16 directly. No pbcopy processes or clipboard races. Read
    /// the focused field back before reporting success or pressing Return.
    pub fn type_text(&self, content: &str, submit: bool) -> Result<()> {
        self.type_text_at(content, submit, None)
    }

    pub fn type_text_at(
        &self,
        content: &str,
        submit: bool,
        expected: Option<(f64, f64, i32)>,
    ) -> Result<()> {
        self.fill_text_at(content, false, submit, expected)?;
        Ok(())
    }

    /// Require the addressed editor all the way through the operation. A
    /// different field in the same app must never inherit the keystrokes.
    /// Fast path for known, editable controls only. Recheck after hover,
    /// release the mouse promptly, then wait for the actual focus event.
    /// A missing or mismatched focus never triggers a second click or a key.
    pub fn fill_editor(
        &self,
        content: &str,
        at: (f64, f64, i32),
        speed: ActionSpeed,
        ax: &crate::AxEngine,
        editor: &crate::ReadableElement,
        already_focused: bool,
    ) -> Result<String> {
        self.write_editor(
            content,
            true,
            speed,
            Editor {
                at,
                ax,
                control: editor,
                continuation: None,
            },
            already_focused,
        )
    }

    pub fn write_editor(
        &self,
        content: &str,
        replace: bool,
        speed: ActionSpeed,
        binding: Editor<'_>,
        already_focused: bool,
    ) -> Result<String> {
        self.focus_and_write(content, replace, speed, binding, already_focused)
            .map_err(|e| self.editor_error(e))
    }

    fn focus_and_write(
        &self,
        content: &str,
        replace: bool,
        speed: ActionSpeed,
        binding: Editor<'_>,
        already_focused: bool,
    ) -> Result<String> {
        let Editor {
            at,
            ax,
            control: editor,
            continuation,
        } = binding;
        anyhow::ensure!(
            editor.is_text_editor()
                && editor.enabled
                && !content.is_empty()
                && !content.contains('\0'),
            "控件或文字不可写"
        );
        let begin = Instant::now();
        let (x, y, _) = at;
        let check = || match ax.check_field_for_edit(editor, x, y, &self.abort_flag) {
            Ok(_) => true,
            Err(why) => {
                tracing::debug!(why, "Editor no longer at the target point");
                false
            }
        };
        self.ensure_input()?;
        let mut focused = already_focused;
        if focused {
            anyhow::ensure!(check(), InputBarrier::FieldChanged);
        } else if speed == ActionSpeed::Fast {
            self.move_smooth(x, y, speed)?;
            anyhow::ensure!(check(), InputBarrier::FieldChanged);
            focused = ax.focus_editor(editor, &self.abort_flag)?;
            if focused {
                // AX can report a new first responder slightly before WebKit routes
                // keystrokes or finishes a delayed JS focus redirect (~12ms).
                let delay = if begin.elapsed() >= Duration::from_millis(50) {
                    24
                } else {
                    14
                };
                thread::sleep(Duration::from_millis(delay));
                self.check_aborted()?;
            }
        }
        if !focused {
            self.click_with_hold(x, y, speed, click_hold_ms(speed), check)?;
        }
        #[cfg(feature = "desktop-check")]
        let focus = begin.elapsed().as_micros();
        let write_once = || {
            self.fill_verified(
                content,
                replace,
                false,
                Some(at),
                Some((ax, editor)),
                continuation,
            )
        };
        let result = write_once().or_else(|error| {
            // A successful AXFocused request can leave the window itself
            // as the responder. Only this pre-key failure can switch from
            // an AX focus request to the first physical click. Never repeat
            // a click, selection or write, even with an identical value.
            if !focused
                || already_focused
                || continuation.is_some()
                || error.downcast_ref::<InputBarrier>() != Some(&InputBarrier::Unfocused)
                || !focused_text()
                    .is_some_and(|f| passive_responder(at.2, f.pid, &f.role, f.secure, f.editable))
            {
                return Err(error);
            }
            self.check_aborted()?;
            self.click_with_hold(x, y, speed, click_hold_ms(speed), || {
                check()
                    && focused_text().is_some_and(|f| {
                        passive_responder(at.2, f.pid, &f.role, f.secure, f.editable)
                    })
            })?;
            write_once()
        });
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "EDITOR elapsed_us={} focus_us={focus} ax={focused} ok={}",
            begin.elapsed().as_micros(),
            result.is_ok()
        );
        result
    }

    pub fn fill_text_at(
        &self,
        content: &str,
        replace: bool,
        submit: bool,
        expected: Option<(f64, f64, i32)>,
    ) -> Result<String> {
        self.fill_verified(content, replace, submit, expected, None, None)
            .map_err(|e| self.editor_error(e))
    }

    /// Live-mode text input that probes AX editable focus for at most 35ms (avoiding 180ms stalls
    /// on non-AX apps) before gracefully degrading to direct Quartz Unicode keystrokes.
    /// Password fields (`secure`) and self-focus (Doudive's own PID) remain hard-blocked.
    pub fn fill_text_live(
        &self,
        content: &str,
        replace: bool,
        submit: bool,
        frontmost_pid: Option<i32>,
    ) -> Result<String> {
        self.fill_text_live_with_keystroke_pref(content, replace, submit, frontmost_pid, false)
    }

    /// Live-mode text input with explicit `prefer_keystrokes` routing (for Chromium / Electron apps
    /// such as Antigravity, VS Code, Chrome, and Feishu whose custom web editors ignore or corrupt
    /// AX attribute writes and respond reliably to direct private-source keyboard events).
    pub fn fill_text_live_with_keystroke_pref(
        &self,
        content: &str,
        replace: bool,
        submit: bool,
        frontmost_pid: Option<i32>,
        prefer_keystrokes: bool,
    ) -> Result<String> {
        self.ensure_input()?;
        self.check_aborted()?;
        anyhow::ensure!(
            !content.is_empty() && !content.contains('\0'),
            "输入文本为空或无效"
        );
        let own_pid = std::process::id() as i32;
        anyhow::ensure!(
            frontmost_pid != Some(own_pid),
            "焦点仍在 Doudive，已取消输入"
        );

        // Quick 35ms probe for standard native AX editable focus. Skip AXValue/range rewriting
        // when `prefer_keystrokes` is true (Chromium/Electron editors) or when `content` contains
        // `\t` (hardware Tab must move focus or insert real tab stops cleanly) and type directly
        // via private-source Quartz keyboard events.
        if !prefer_keystrokes && !content.contains('\t') {
            let probe_start = Instant::now();
            let mut ax_editable = false;
            while probe_start.elapsed() < Duration::from_millis(35) {
                self.check_aborted()?;
                if let Some(field) = crate::ax::read_focused_text(false) {
                    anyhow::ensure!(!field.secure, "已阻止向密码框输入");
                    anyhow::ensure!(field.pid != own_pid, "焦点仍在 Doudive，已取消输入");
                    if field.editable {
                        ax_editable = true;
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(6));
            }

            if ax_editable {
                match self.fill_verified(content, replace, submit, None, None, None) {
                    Ok(msg) => return Ok(msg),
                    Err(err)
                        if err.downcast_ref::<InputBarrier>() == Some(&InputBarrier::Unfocused) => {
                    }
                    Err(err) => return Err(self.editor_error(err)),
                }
            }
        }

        if let Some(field) = crate::ax::read_focused_text(false) {
            anyhow::ensure!(!field.secure, "已阻止向密码框输入");
            anyhow::ensure!(field.pid != own_pid, "焦点仍在 Doudive，已取消输入");
        }
        if replace {
            self.press_hotkey("cmd a", None)?;
            thread::sleep(Duration::from_millis(35));
            self.check_aborted()?;
            self.press_hotkey("backspace", None)?;
            thread::sleep(Duration::from_millis(25));
        }
        let ops = plan_live_keystrokes(content, prefer_keystrokes);
        for (idx, op) in ops.iter().enumerate() {
            self.check_aborted()?;
            if let Some(field) = crate::ax::read_focused_text(false) {
                anyhow::ensure!(!field.secure, "已阻止向密码框输入");
                anyhow::ensure!(field.pid != own_pid, "焦点仍在 Doudive，已取消输入");
            }
            let is_last = idx + 1 == ops.len();
            match op {
                KeystrokeOp::Unicode(chunk) => {
                    self.unicode_chunk(chunk)?;
                    if !is_last {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                KeystrokeOp::Tab => {
                    self.press_hotkey("tab", None)?;
                    thread::sleep(Duration::from_millis(18));
                }
                KeystrokeOp::Return => {
                    self.press_hotkey("return", None)?;
                    thread::sleep(Duration::from_millis(18));
                }
                KeystrokeOp::ShiftReturn => {
                    // Chromium/Electron web & chat editors ignore raw U+000A in UnicodeString;
                    // Shift+Return inserts a real soft newline without prematurely submitting.
                    self.press_hotkey("shift return", None)?;
                    thread::sleep(Duration::from_millis(12));
                }
            }
        }
        if submit {
            self.check_aborted()?;
            if let Some(field) = crate::ax::read_focused_text(false) {
                anyhow::ensure!(!field.secure, "已阻止向密码框输入");
                anyhow::ensure!(field.pid != own_pid, "焦点仍在 Doudive，已取消输入");
            }
            self.press_hotkey("return", None)?;
        }
        Ok(if prefer_keystrokes {
            "Typed directly via private keyboard events (Electron/web editor; inspect updated frame)"
                .into()
        } else {
            "Typed directly via CGEvent (custom/canvas editor; inspect updated frame)".into()
        })
    }

    /// Opens an incremental streaming typing session (`gui_type`) on the calling
    /// blocking thread. Preflights permissions, password-field blocking, self-PID
    /// blocking, bundle exclusions, and optional AX editable focus BEFORE any
    /// character is posted.
    pub fn open_stream_typer(
        abort_flag: Arc<AtomicBool>,
        cancel_flag: Arc<AtomicBool>,
        cfg: StreamTypeConfig,
        frontmost_pid: Box<dyn Fn() -> Option<i32> + Send>,
        bundle_excluded: Box<dyn Fn() -> bool + Send>,
    ) -> std::result::Result<StreamTyper, StreamOpenError> {
        StreamTyper::open(abort_flag, cancel_flag, cfg, frontmost_pid, bundle_excluded)
    }

    /// Pastes text already staged on the system pasteboard via `Cmd+V` (used for iPhone Mirroring
    /// Universal Clipboard and remote canvases that drop synthetic `UnicodeString` keycode-0 events).
    /// `sync_wait_ms` waits for Apple Universal Clipboard propagation before firing `Cmd+V` so the
    /// remote device never pastes stale prior clipboard contents.
    /// Password fields and Doudive's own PID remain hard-blocked.
    #[allow(clippy::too_many_arguments)]
    pub fn paste_staged_clipboard(
        &self,
        replace: bool,
        submit: bool,
        sync_wait_ms: u64,
        frontmost_pid: Option<i32>,
        bundle: Option<&str>,
        menu_select_all: impl FnOnce() -> bool,
        menu_paste: impl FnOnce() -> Result<bool>,
    ) -> Result<String> {
        self.ensure_input()?;
        self.check_aborted()?;
        let own_pid = std::process::id() as i32;
        anyhow::ensure!(
            frontmost_pid != Some(own_pid),
            "焦点仍在 Doudive，已取消输入"
        );
        if let Some(field) = crate::ax::read_focused_text(false) {
            anyhow::ensure!(!field.secure, "已阻止向密码框输入");
            anyhow::ensure!(field.pid != own_pid, "焦点仍在 Doudive，已取消输入");
        }
        let wait_ms = sync_wait_ms.clamp(80, 1500);
        // Sleep in small slices so user abort remains responsive while Universal Clipboard syncs.
        let wait_start = Instant::now();
        while wait_start.elapsed() < Duration::from_millis(wait_ms) {
            self.check_aborted()?;
            let left = Duration::from_millis(wait_ms).saturating_sub(wait_start.elapsed());
            thread::sleep(left.min(Duration::from_millis(40)));
        }
        if replace {
            if !menu_select_all() {
                self.press_hotkey("cmd a", bundle)?;
            }
            thread::sleep(Duration::from_millis(55));
            self.check_aborted()?;
            // Explicitly delete any selected text before pasting so custom iOS/mobile search bars
            // never keep stale characters alongside the pasted string.
            self.press_hotkey("backspace", bundle)?;
            thread::sleep(Duration::from_millis(45));
        }
        // A rejected destination/clipboard check must not trigger Cmd+V.
        let via_menu = menu_paste()?;
        if !via_menu {
            self.press_hotkey("cmd v", bundle)?;
        }
        thread::sleep(Duration::from_millis(260));
        if submit {
            self.check_aborted()?;
            self.press_hotkey("return", bundle)?;
        }
        Ok(if via_menu {
            "Pasted via native Edit menu (inspect updated frame)".into()
        } else {
            "Pasted via hardware Cmd+V chord (inspect updated frame)".into()
        })
    }

    /// A click and its text can be delivered by different model calls.
    /// Preserve the original AX identity, exact value and insertion point.
    pub fn type_after_click(
        &self,
        content: &str,
        submit: bool,
        at: (f64, f64, i32),
        prior: &crate::FocusedText,
    ) -> Result<()> {
        self.fill_verified(content, false, submit, Some(at), None, Some(prior))
            .map_err(|e| self.editor_error(e))?;
        Ok(())
    }

    /// A search panel may mount another control at the same pixel.
    /// Never select-all in a newly focused or nonempty editor.
    pub fn fill_empty_search(
        &self,
        content: &str,
        field: &crate::FocusedText,
        point: (f64, f64),
    ) -> Result<()> {
        anyhow::ensure!(
            field.value.as_deref() == Some("")
                && field.contains_point(point.0, point.1)
                && field.is_search_field(),
            "站内搜索框尚未就绪"
        );
        self.fill_verified(
            content,
            true,
            false,
            Some((point.0, point.1, field.pid)),
            None,
            Some(field),
        )
        .map_err(|e| self.editor_error(e))?;
        Ok(())
    }

    fn fill_verified(
        &self,
        content: &str,
        replace: bool,
        submit: bool,
        expected: Option<(f64, f64, i32)>,
        editor: Option<(&crate::AxEngine, &crate::ReadableElement)>,
        prior: Option<&crate::FocusedText>,
    ) -> Result<String> {
        self.ensure_input()?;
        anyhow::ensure!(
            !content.is_empty() && !content.contains('\0'),
            "输入文本为空或无效"
        );
        // 1. Fast focus acquisition (cap <= 180ms). Always hard-block password fields.
        let start = Instant::now();
        let mut before = loop {
            self.check_aborted()?;
            if let Some(field) =
                crate::ax::read_focused_text(start.elapsed() >= Duration::from_millis(56))
            {
                anyhow::ensure!(!field.secure, "已阻止向密码框输入");
                anyhow::ensure!(
                    field.pid != std::process::id() as i32,
                    "焦点仍在 Doudive，已取消输入"
                );
                if let Some(old) = prior {
                    anyhow::ensure!(
                        old.same_editor(&field),
                        "目标控件已变化，输入前焦点不一致，未发送文字"
                    );
                    if old.value.is_some() {
                        if field.value.is_none() {
                            if start.elapsed() < Duration::from_millis(FILL_FOCUS_TIMEOUT_MS) {
                                thread::sleep(Duration::from_millis(8));
                                continue;
                            }
                        } else {
                            anyhow::ensure!(
                                old.value == field.value
                                    && (replace || old.selection == field.selection),
                                "输入前原文字或插入点已变化，未输入"
                            );
                        }
                    }
                }
                if field.editable
                    && expected.is_none_or(|(x, y, p)| p == field.pid && field.contains_point(x, y))
                {
                    if let Some((ax, el)) = editor {
                        if ax.verify_editor(el, &field)? {
                            break field;
                        }
                    } else {
                        break field;
                    }
                }
            }
            anyhow::ensure!(
                start.elapsed() < Duration::from_millis(FILL_FOCUS_TIMEOUT_MS),
                InputBarrier::Unfocused
            );
            thread::sleep(Duration::from_millis(4));
        };
        #[cfg(feature = "desktop-check")]
        let acquired = start.elapsed().as_micros();

        let mut mutated_before_type = false;

        // Append mode on a known editor: position caret at end when value is readable.
        if editor.is_some() && !replace {
            if let Some(val) = before.value.as_deref() {
                let len = val.encode_utf16().count() as isize;
                if len > 0 && before.selection != Some((len, 0)) {
                    mutated_before_type = true;
                    self.check_aborted()?;
                    self.posted.store(true, Ordering::Release);
                    if before.select_end(len) {
                        let retry = Instant::now();
                        while retry.elapsed() < Duration::from_millis(FILL_CLEAR_TIMEOUT_MS) {
                            self.check_aborted()?;
                            if let Some(now) = crate::ax::read_focused_text(false) {
                                anyhow::ensure!(!now.secure, "已阻止向密码框输入");
                                if before.same_editor(&now) && now.selection == Some((len, 0)) {
                                    before = now;
                                    break;
                                }
                            }
                            thread::sleep(Duration::from_millis(4));
                        }
                    }
                }
            }
        }

        let verified_field = if replace && !submit {
            let name = if let Some((_, el)) = editor {
                (!el.title.is_empty() && el.title.len() <= 240).then(|| el.title.clone())
            } else {
                before.field_name()
            };
            expected.zip(name)
        } else {
            None
        };
        let number = before.role == "AXIncrementor";
        if replace && before.value.as_deref() == Some(content) && !(number && content == "0") {
            if submit {
                self.check_aborted()?;
                self.press_hotkey("return", None)?;
                return Ok("Field unchanged, Return sent".into());
            }
            return Ok(ALREADY_FILLED.into());
        }

        // 2. Clear / Select-All if replacing non-empty or unreadable content (cap <= 140ms).
        if replace && before.value.as_deref() != Some("") {
            let len = before
                .value
                .as_ref()
                .map_or(0, |v| v.encode_utf16().count() as isize);
            if before.selection != Some((0, len)) || len == 0 {
                mutated_before_type = true;
                // Prefer synchronous AXSelectedTextRange FIRST so no async Cmd+A is ever
                // queued into a lagging app's event stream (where a delayed Cmd+A could
                // dequeue after chunk 1 and let chunk 2 overwrite chunk 1). Fall back to
                // Cmd+A only if AX selection fails or is not confirmed on readback.
                let _ = self.select_all_for_replace(
                    !number && len > 0,
                    before.value.is_none(),
                    || before.select_exact_range(len),
                    || self.press_hotkey("cmd a", None),
                    || {
                        let Some(selected) = crate::ax::read_focused_text(false) else {
                            return Ok(SelectAllProbe::Unavailable);
                        };
                        anyhow::ensure!(!selected.secure, "已阻止向密码框输入");
                        if !before.same_editor(&selected) || selected.value != before.value {
                            return Ok(SelectAllProbe::Changed);
                        }
                        let confirmed = selected.selection == Some((0, len))
                            || (number
                                && (selected.selection.is_none()
                                    || selected.selection.is_some_and(|(a, b)| a == 0 && b > 0)));
                        Ok(if confirmed {
                            SelectAllProbe::Selected
                        } else {
                            SelectAllProbe::Pending
                        })
                    },
                )?;
            }
        }

        // Never use a replacement responder to authorise a key. Its only
        // role is to confirm a completed edit after the last key-up.
        let echo = if !replace && !submit {
            crate::ax::EmptyEditor::capture(&before)
        } else {
            None
        };
        let reservation = self
            .ledger
            .as_ref()
            .map(|l| l.reserve(before.pid, content))
            .transpose()?;

        // Final password-field & focus-identity safety check right before posting keystrokes
        // whenever selection/clearing ran (otherwise `before` was just verified <1ms ago).
        let mut tracked = TrackedEditor::new(&before);
        let mut last_value = before.value.clone();
        let mut last_selection = before.selection;
        if mutated_before_type {
            if let Some(current) = crate::ax::read_focused_text(false) {
                let current_role = current.role.clone();
                let next_val = current.value.clone();
                let next_sel = current.selection;
                match tracked.check_and_track(current) {
                    EditorCheck::Secure => anyhow::bail!("已阻止向密码框输入"),
                    EditorCheck::Moved => anyhow::bail!(
                        "输入前焦点已改变（{} → {}），未发送文字",
                        before.role,
                        current_role
                    ),
                    EditorCheck::Same => {
                        last_value = next_val;
                        last_selection = next_sel;
                    }
                }
            }
        }

        // 3. Inject Unicode directly via CGEventKeyboardSetUnicodeString (max 20 UTF-16 units per
        //    CGEvent per Quartz API). Never touch clipboard; verify focus between chunks so a
        //    focus jump cannot pour remaining text into another control.
        let mut sent = false;
        let tracks_readback = last_value.is_some() || last_selection.is_some();
        let result = (|| -> Result<String> {
            self.type_chunks_checked(
                content,
                tracks_readback,
                &mut sent,
                |chunk| self.unicode_chunk(chunk),
                |prefix, retry| {
                    let Some(after) = crate::ax::read_focused_text(retry) else {
                        return Ok(ChunkFocus::Unavailable);
                    };
                    let progressed = before.confirms_prefix(&after, prefix, replace)
                        || (last_value.is_some() && after.value != last_value)
                        || (last_value.is_none()
                            && last_selection.is_some()
                            && after.selection != last_selection);
                    let next_val = after.value.clone();
                    let next_sel = after.selection;
                    match tracked.check_and_track(after) {
                        EditorCheck::Secure => return Ok(ChunkFocus::Secure),
                        EditorCheck::Moved => return Ok(ChunkFocus::Moved),
                        EditorCheck::Same => {}
                    }
                    if progressed {
                        last_value = next_val;
                        last_selection = next_sel;
                    }
                    Ok(ChunkFocus::Same { progressed })
                },
            )?;

            // 4. Brief post-delivery verification (cap <= 120ms). If AXValue doesn't echo back
            //    (Electron/React/Web editors) AND focus stayed on the same control, return Ok so
            //    the VLM verifies visually next frame; if focus jumped away, return Err!
            let posted = Instant::now();
            #[cfg(feature = "desktop-check")]
            let issued = start.elapsed().as_micros();
            let mut verified = false;
            while posted.elapsed() < Duration::from_millis(FILL_VERIFY_TIMEOUT_MS) {
                thread::sleep(Duration::from_millis(3));
                if self.posted_replacement(replace, submit, || before.original_holds(content))? {
                    verified = true;
                    break;
                }
                if replace && !submit {
                    if posted.elapsed() >= Duration::from_millis(48)
                        && verified_field
                            .as_ref()
                            .is_some_and(|(at, name)| before.rerendered_holds(name, content, *at))
                    {
                        verified = true;
                        break;
                    }
                } else if let Some(after) = crate::ax::read_focused_text(false) {
                    anyhow::ensure!(!after.secure, "已阻止向密码框输入");
                    let ok = if replace {
                        before.confirms_replace(&after, content)
                    } else {
                        before.confirms_insert(&after, content)
                    } || echo
                        .as_ref()
                        .is_some_and(|stamp| stamp.confirms(&before, &after, content));
                    if ok {
                        verified = true;
                        break;
                    }
                }
            }
            #[cfg(feature = "desktop-check")]
            if editor.is_some() {
                eprintln!(
                    "EDITOR acquire_us={acquired} emit_us={issued} proof_us={} verified={verified}",
                    posted.elapsed().as_micros()
                );
            }
            if !verified {
                if let Some(after) = crate::ax::read_focused_text(false) {
                    let after_role = after.role.clone();
                    let same = tracked.check(&after) == EditorCheck::Same;
                    check_post_delivery_focus(
                        false,
                        Some(same),
                        after.secure,
                        &tracked.current().role,
                        &after_role,
                    )?;
                }
            }
            if submit {
                self.check_aborted()?;
                let current = crate::ax::read_focused_text(false)
                    .or_else(|| crate::ax::read_focused_text(true));
                let Some(current) = current else {
                    anyhow::bail!("输入后未能核实原输入框焦点，已取消回车，请核对当前内容");
                };
                let current_role = current.role.clone();
                match tracked.check_and_track(current) {
                    EditorCheck::Secure => anyhow::bail!("已阻止向密码框输入"),
                    EditorCheck::Moved => anyhow::bail!(
                        "输入后焦点已改变（{} → {}），已取消回车，请核对当前内容",
                        tracked.current().role,
                        current_role
                    ),
                    EditorCheck::Same => {}
                }
                self.press_hotkey("return", None)?;
            }
            if verified {
                Ok("Field filled and verified".into())
            } else {
                Ok(
                    "Text delivered (AX readback unconfirmed; verify visually on next frame)"
                        .into(),
                )
            }
        })();
        if let (Some(ledger), Some(key)) = (&self.ledger, reservation) {
            ledger.resolve(key, sent, result.is_ok());
        }
        if sent {
            result.map_err(|e| e.context(PostedText))
        } else {
            result
        }
    }

    /// Universal macOS dropdown / `<select>` / searchable combobox selector:
    /// 1. Fast no-op if `AXPopUpButton`/`AXComboBox` already holds `option`.
    /// 2. Clicks `(x, y)` to open the menu/popover, polls Accessibility (`AXMenu` / ARIA `AXList`)
    ///    and selects only an unambiguous match. Native popups must also close and read back.
    /// 3. If clicking opened a searchable combobox input, types `option` and waits up to 550ms
    ///    for async matching options to appear before clicking.
    /// 4. If no unambiguous match appears via AX, leaves the menu open and returns visible samples
    ///    so the VLM can select visually on the next frame without destructive errors.
    pub fn select_option_at(
        &self,
        x: f64,
        y: f64,
        option: &str,
        pid: i32,
        speed: ActionSpeed,
    ) -> Result<String> {
        self.ensure_input()?;
        #[cfg(feature = "desktop-check")]
        let began = Instant::now();
        let opt = option.trim();
        anyhow::ensure!(!opt.is_empty() && !opt.contains('\0'), "选项文本为空或无效");

        let anchor = picker::Trigger::at(pid, x, y).ok_or(StaleClick)?;
        InputBarrier::check_picker(anchor.role(), anchor.has_popup)?;
        if anchor.already(opt) {
            return Ok(format!("Already selected '{opt}'"));
        }

        let old_focus = focused_text();
        let fast = anchor.popup() && speed == ActionSpeed::Fast;
        if fast {
            // A real popup opens on mouse-down. Keep the guard after
            // travel, including hover scripts that replace the trigger.
            self.click_button(x, y, speed, || anchor.current(pid))?;
        } else {
            self.guarded_click(x, y, speed, || anchor.current(pid))?;
            thread::sleep(Duration::from_millis(20));
        }

        // A successful AX action only says "posted". Require a closed
        // menu AND the expected value on the same visible popup, then a
        // second stable observation. Interruption never repeats the press.
        let wait_menu_dismiss = |native: bool, label: &str| -> Result<()> {
            if !native {
                thread::sleep(Duration::from_millis(15));
                return self.check_aborted();
            }
            #[cfg(feature = "desktop-check")]
            let sent = began.elapsed().as_micros();
            let start = Instant::now();
            let mut seen = None;
            loop {
                self.check_aborted()?;
                let state = picker::open(pid);
                #[cfg(feature = "desktop-check")]
                if state.is_none() {
                    eprintln!("PICKER verify=menu_unavailable");
                }
                let closed = state == Some(false);
                let receipt = if !closed {
                    None
                } else if anchor.popup() {
                    anchor.committed(pid, label)
                } else {
                    Some(picker::Receipt::Visible)
                };
                if let Some(observed) = receipt {
                    let (last, since) = seen.get_or_insert_with(|| (observed, Instant::now()));
                    if *last != observed {
                        *last = observed;
                        *since = Instant::now();
                    }
                    // Non-popup menu buttons do not publish a value. Keep
                    // the conservative AppKit teardown window for them.
                    let stable_ms = if fast { 28 } else { 220 };
                    if since.elapsed() >= Duration::from_millis(stable_ms) {
                        #[cfg(feature = "desktop-check")]
                        eprintln!(
                            "MENU posted_us={sent} dismissed_us={} ready_us={}",
                            since.duration_since(began).as_micros(),
                            began.elapsed().as_micros()
                        );
                        self.check_aborted()?;
                        if observed == picker::Receipt::Covered {
                            return Err(SelectionCovered.into());
                        }
                        return Ok(());
                    }
                } else {
                    seen = None;
                }
                anyhow::ensure!(
                    start.elapsed() < Duration::from_millis(1480),
                    "未核对到下拉框的选中结果，已停止，未重复选择"
                );
                thread::sleep(Duration::from_millis(if closed { 15 } else { 22 }));
            }
        };

        let pick_match = |matched: &crate::DropdownOption| -> Result<String> {
            self.check_aborted()?;
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "POPUP native={} found_us={}",
                matched.is_native_menu,
                began.elapsed().as_micros()
            );
            if matched.is_native_menu {
                let point = (matched.cx, matched.cy);
                let visible = (fast && matched.has_frame).then_some(point);
                if let Some(item) =
                    picker::native(pid, opt, &matched.label, &self.abort_flag, visible)?
                {
                    // AXPress skips AppKit's extra mouse-tracking delay.
                    // Only explicit action-unsupported may fall back to
                    // mouse input; a timeout can mean it already happened.
                    let pointer = !item.press(&self.abort_flag)?;
                    #[cfg(feature = "desktop-check")]
                    eprintln!("NATIVE visible={} pointer={pointer}", matched.has_frame);
                    if pointer && visible.is_some() && item.at(pid, point) {
                        // A native menu is already tracking the mouse. Re-
                        // resolve the full list after travel. On any change,
                        // stop before mouse down; never follow with AXPress.
                        self.click_button(point.0, point.1, speed, || {
                            let Some(fresh) =
                                picker::native(pid, opt, &matched.label, &self.abort_flag, visible)
                                    .ok()
                                    .flatten()
                            else {
                                return false;
                            };
                            let (cx, cy) = current_mouse_location();
                            (cx - point.0).hypot(cy - point.1) < 4.
                                && item.same(&fresh)
                                && fresh.at(pid, point)
                        })?;
                    } else if pointer {
                        anyhow::ensure!(matched.has_frame, "选项不可见，未操作");
                        self.click_option(matched.cx, matched.cy, speed, pid, &matched.label)?;
                    }
                    wait_menu_dismiss(true, &matched.label)?;
                    return Ok(format!("Selected '{}'", matched.label));
                }
            }
            if matched.has_frame {
                // Async lists can reorder on hover. A matching label in an old
                // scan is not enough to authorize the eventual mouse-down.
                self.click_option(matched.cx, matched.cy, speed, pid, &matched.label)?;
                wait_menu_dismiss(matched.is_native_menu, &matched.label)?;
                return Ok(format!("Selected '{}'", matched.label));
            }
            anyhow::bail!("选项坐标无效")
        };

        // 3. Poll open AXMenu / ARIA listbox; wait longer when an async list is loading,
        let start = Instant::now();
        let mut last_scan;
        loop {
            self.check_aborted()?;
            let scan = find_dropdown_option(pid, (x, y), opt);
            if let Some(ref m) = scan.matched {
                return pick_match(m);
            }
            let found_menu = scan.menu_found;
            let is_loading = scan.visible_samples.iter().any(|s| {
                let low = s.to_lowercase();
                low.contains("加载") || low.contains("loading") || low.contains("查询中")
            });
            let has_non_loading_items = !scan.visible_samples.is_empty() && !is_loading;
            last_scan = scan;

            let elapsed = start.elapsed();
            if has_non_loading_items && elapsed >= Duration::from_millis(90) {
                break;
            }
            let max_wait = if is_loading || (found_menu && last_scan.visible_samples.is_empty()) {
                Duration::from_millis(680)
            } else {
                Duration::from_millis(180)
            };
            if elapsed >= max_wait {
                break;
            }
            thread::sleep(Duration::from_millis(if is_loading { 28 } else { 14 }));
        }

        // 4. Searchable combobox fallback: if an editable search input took focus (even when
        //    an initial unfiltered list was visible), type the option text to filter & pick it!
        if let Some(f) = focused_text() {
            let is_search_box = f.pid == pid
                && f.editable
                && !f.secure
                && ((f.contains_point(x, y)
                    && matches!(f.role.as_str(), "AXComboBox" | "AXSearchField"))
                    || (last_scan.menu_found
                        && old_focus.as_ref().is_some_and(|old| !old.same_editor(&f))
                        && f.value.as_deref() == Some("")));
            if let Some((fx, fy, fw, fh)) = f.frame.filter(|_| is_search_box) {
                self.fill_text_at(opt, true, false, Some((fx + fw / 2., fy + fh / 2., pid)))?;
                let search_t0 = Instant::now();
                while search_t0.elapsed() < Duration::from_millis(650) {
                    self.check_aborted()?;
                    let scan = find_dropdown_option(pid, (x, y), opt);
                    if let Some(ref m) = scan.matched {
                        return pick_match(m).map(|msg| format!("Searched and {msg}"));
                    }
                    last_scan = scan;
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }

        // 5. Graceful visual fallback: keep dropdown open so the VLM sees all options immediately
        if last_scan.visible_samples.is_empty() {
            Ok(format!(
                "Opened dropdown; option '{opt}' not auto-matched via AX — pick visually in next step"
            ))
        } else {
            Ok(format!(
                "Opened dropdown; option '{opt}' not matched (visible: {}). Pick visually in next step",
                last_scan.visible_samples.join(", ")
            ))
        }
    }

    fn select_all_for_replace(
        &self,
        try_ax: bool,
        unreadable_value: bool,
        mut try_select_range: impl FnMut() -> bool,
        mut send_cmd_a: impl FnMut() -> Result<()>,
        mut probe: impl FnMut() -> Result<SelectAllProbe>,
    ) -> Result<bool> {
        if try_ax {
            self.check_aborted()?;
            if try_select_range() {
                let started = Instant::now();
                loop {
                    self.check_aborted()?;
                    match probe()? {
                        SelectAllProbe::Selected => return Ok(true),
                        SelectAllProbe::Changed => return Ok(false),
                        SelectAllProbe::Pending | SelectAllProbe::Unavailable => {
                            if started.elapsed() >= Duration::from_millis(FILL_AX_SELECT_TIMEOUT_MS)
                            {
                                break;
                            }
                            thread::sleep(Duration::from_millis(6));
                        }
                    }
                }
            }
        }
        // Fallback: send Cmd+A once and wait cleanly without racing a second
        // AXSelectedTextRange call while Cmd+A is in flight.
        self.check_aborted()?;
        send_cmd_a()?;
        if unreadable_value {
            // Custom/Electron editors that don't expose AXValue: brief settle after Cmd+A.
            thread::sleep(Duration::from_millis(16));
            self.check_aborted()?;
            return Ok(false);
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(FILL_CLEAR_TIMEOUT_MS) {
            thread::sleep(Duration::from_millis(6));
            self.check_aborted()?;
            match probe()? {
                SelectAllProbe::Selected => return Ok(true),
                SelectAllProbe::Changed => return Ok(false),
                SelectAllProbe::Pending | SelectAllProbe::Unavailable => {}
            }
        }
        Ok(false)
    }

    fn type_chunks_checked(
        &self,
        content: &str,
        tracks_readback: bool,
        sent: &mut bool,
        mut post_chunk: impl FnMut(&[u16]) -> Result<()>,
        mut check_focus: impl FnMut(&str, bool) -> Result<ChunkFocus>,
    ) -> Result<()> {
        let mut chunk = Vec::with_capacity(MAX_UNICODE_CHUNK_UTF16);
        for (offset, ch) in content.char_indices() {
            if chunk.len() + ch.len_utf16() > MAX_UNICODE_CHUNK_UTF16 {
                self.check_aborted()?;
                post_chunk(&chunk)?;
                *sent = true;
                chunk.clear();
                self.verify_chunk_focus(&content[..offset], tracks_readback, &mut check_focus)?;
            }
            chunk.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        }
        if !chunk.is_empty() {
            self.check_aborted()?;
            post_chunk(&chunk)?;
            *sent = true;
        }
        Ok(())
    }

    fn verify_chunk_focus(
        &self,
        prefix: &str,
        tracks_readback: bool,
        check_focus: &mut impl FnMut(&str, bool) -> Result<ChunkFocus>,
    ) -> Result<()> {
        let started = Instant::now();
        loop {
            self.check_aborted()?;
            let elapsed = started.elapsed();
            match check_focus(prefix, elapsed >= Duration::from_millis(56))? {
                ChunkFocus::Secure => anyhow::bail!("已阻止向密码框输入"),
                ChunkFocus::Moved => {
                    anyhow::bail!("输入时焦点已改变，已停止后续输入");
                }
                ChunkFocus::Same { progressed } => {
                    if progressed {
                        // Single immediate focus confirmation (no sleep) closes the
                        // AXFocusedUIElement -> AXValue read race when an input handler
                        // synchronously moves focus right after consuming the chunk.
                        self.check_aborted()?;
                        match check_focus(prefix, false)? {
                            ChunkFocus::Secure => anyhow::bail!("已阻止向密码框输入"),
                            ChunkFocus::Moved => {
                                anyhow::bail!("输入时焦点已改变，已停止后续输入");
                            }
                            ChunkFocus::Same { .. } => return Ok(()),
                            ChunkFocus::Unavailable => {}
                        }
                    } else {
                        let budget = if tracks_readback {
                            CHUNK_ECHO_TIMEOUT_MS
                        } else {
                            CHUNK_BLIND_SETTLE_MS
                        };
                        if elapsed >= Duration::from_millis(budget) {
                            return Ok(());
                        }
                    }
                    thread::sleep(Duration::from_millis(3));
                }
                ChunkFocus::Unavailable => {
                    anyhow::ensure!(
                        elapsed < Duration::from_millis(CHUNK_UNAVAILABLE_TIMEOUT_MS),
                        "输入时未能核实焦点，已停止，不会重发文字"
                    );
                    thread::sleep(Duration::from_millis(4));
                }
            }
        }
    }

    fn unicode_chunk(&self, chars: &[u16]) -> Result<()> {
        self.check_aborted()?;
        self.key_pair(0, 0, chars)
    }

    // Modifiers are flags on the paired events, never independent held keys.
    // Do not post global modifier-up events when a human takes over.
    fn key_pair(&self, kc: CGKeyCode, flags: CGEventFlags, text: &[u16]) -> Result<()> {
        anyhow::ensure!(
            !reserved(i64::from(kc), flags, shortcuts()),
            "当前按键是 Doudive 的快捷键，可在通用设置中更改"
        );
        unsafe {
            let src = CGEventSourceCreate(kCGEventSourceStatePrivate);
            let down = CGEventCreateKeyboardEvent(src, kc, true);
            let up = CGEventCreateKeyboardEvent(src, kc, false);
            if !src.is_null() {
                CFRelease(src as CFTypeRef);
            }
            if down.is_null() || up.is_null() {
                if !down.is_null() {
                    CFRelease(down);
                }
                if !up.is_null() {
                    CFRelease(up);
                }
                anyhow::bail!("无法创建键盘事件");
            }
            for event in [down, up] {
                CGEventSetFlags(event, flags);
                if !text.is_empty() {
                    CGEventKeyboardSetUnicodeString(event, text.len(), text.as_ptr());
                }
                CGEventSetIntegerValueField(event, kCGEventSourceUserData, DOUDIVE_EVENT_MAGIC);
            }
            // Keep a nonzero hold to avoid coalescing unicode keys. Both
            // allocated events are released even on a pre-down cancellation.
            let result = self.paired_press(if text.is_empty() { 10 } else { 4 }, |pressed| {
                if pressed {
                    self.posted.store(true, Ordering::Release);
                }
                CGEventPost(kCGHIDEventTap, if pressed { down } else { up });
                Ok(())
            });
            CFRelease(down);
            CFRelease(up);
            result
        }
    }

    fn post_modifier_flag_event(
        &self,
        src: CGEventSourceRef,
        mod_kc: CGKeyCode,
        down: bool,
        flags: CGEventFlags,
    ) -> Result<()> {
        unsafe {
            let ev = CGEventCreateKeyboardEvent(src, mod_kc, down);
            anyhow::ensure!(!ev.is_null(), "无法创建修饰键事件");
            CGEventSetType(ev, kCGEventFlagsChanged);
            CGEventSetFlags(ev, flags);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, DOUDIVE_EVENT_MAGIC);
            if down {
                self.posted.store(true, Ordering::Release);
            }
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev as CFTypeRef);
        }
        Ok(())
    }

    fn post_key_event(
        &self,
        src: CGEventSourceRef,
        kc: CGKeyCode,
        down: bool,
        flags: CGEventFlags,
    ) -> Result<()> {
        unsafe {
            let ev = CGEventCreateKeyboardEvent(src, kc, down);
            anyhow::ensure!(!ev.is_null(), "无法创建键盘事件");
            CGEventSetFlags(ev, flags);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, DOUDIVE_EVENT_MAGIC);
            if down {
                self.posted.store(true, Ordering::Release);
            }
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev as CFTypeRef);
        }
        Ok(())
    }

    /// Interrupt-safe chord executor shared by modifier-click, iPhone Mirroring
    /// chords, and keyboard holds. Checks `abort_flag` before every modifier
    /// down and before primary down, sleeps interruptibly between presses, and
    /// unconditionally releases any pressed primary key and modifiers in reverse
    /// order before returning.
    fn execute_chord_with(
        &self,
        flags: CGEventFlags,
        hold_ms: u64,
        post_mod_delay_ms: u64,
        release_gap_ms: u64,
        mut emit: impl FnMut(ChordStep) -> Result<()>,
    ) -> Result<()> {
        let mods = modifier_keys_for_flags(flags);
        let mut pressed: Vec<(CGKeyCode, CGEventFlags)> = Vec::with_capacity(mods.len());
        let mut active: CGEventFlags = 0;
        let mut primary_down = false;
        let mut active_key_flags: CGEventFlags = 0;

        let cleanup = |emit: &mut dyn FnMut(ChordStep) -> Result<()>,
                       primary_down: &mut bool,
                       key_flags: CGEventFlags,
                       pressed: &mut Vec<(CGKeyCode, CGEventFlags)>,
                       release_gap_ms: u64| {
            if *primary_down {
                let _ = emit(ChordStep::PrimaryUp(key_flags));
                *primary_down = false;
                if !pressed.is_empty() && release_gap_ms > 0 {
                    thread::sleep(Duration::from_millis(release_gap_ms));
                }
            }
            let mut remaining: CGEventFlags = pressed.iter().fold(0, |acc, (_, f)| acc | *f);
            for &(mod_kc, flag) in pressed.iter().rev() {
                remaining &= !flag;
                let _ = emit(ChordStep::ModUp(mod_kc, remaining | NX_NONCOALESCEDMASK));
                thread::sleep(Duration::from_millis(8));
            }
            pressed.clear();
        };

        let result = (|| -> Result<()> {
            self.check_aborted()?;
            for (mod_kc, flag) in mods {
                self.check_aborted()?;
                active |= flag;
                emit(ChordStep::ModDown(mod_kc, active | NX_NONCOALESCEDMASK))?;
                pressed.push((mod_kc, flag));
                if post_mod_delay_ms > 0 {
                    self.sleep_interruptible(post_mod_delay_ms)?;
                }
            }
            active_key_flags = if active == 0 {
                0
            } else {
                active | NX_NONCOALESCEDMASK
            };
            self.check_aborted()?;
            emit(ChordStep::PrimaryDown(active_key_flags))?;
            primary_down = true;
            if hold_ms > 0 {
                self.sleep_interruptible(hold_ms)?;
            }
            Ok(())
        })();

        cleanup(
            &mut emit,
            &mut primary_down,
            active_key_flags,
            &mut pressed,
            release_gap_ms,
        );
        result.and_then(|_| self.check_aborted())
    }

    /// Sends a full hardware-style modifier chord (`kCGEventFlagsChanged` modifier press →
    /// primary key down/up → `kCGEventFlagsChanged` modifier release with interrupt-safe cleanup).
    /// Includes macOS Left-side device-dependent modifier bits (`NX_DEVICEL*KEYMASK`) and
    /// `NX_NONCOALESCEDMASK` on a single shared `CGEventSource` so remote/mirrored HID
    /// consumers such as `iPhone Mirroring` (`ScreenContinuity`) forward Left GUI/Ctrl/Alt/Shift
    /// accurately to iOS instead of dropping modifiers and typing bare letters.
    /// Sends a complete physical modifier chord (`ModDown FlagsChanged` → `KeyDown` → hold →
    /// `KeyUp` → `ModUp FlagsChanged`) over a private event source so Safari, Chromium/Electron
    /// (Antigravity, VS Code, Feishu), native AppKit apps, and `iPhone Mirroring` all receive
    /// clean shortcut state unaffected by residual physical keyboard modifiers.
    fn key_pair_with_modifier_chord_for(
        &self,
        kc: CGKeyCode,
        flags: CGEventFlags,
        mirror: bool,
    ) -> Result<()> {
        anyhow::ensure!(
            !reserved(i64::from(kc), flags, shortcuts()),
            "当前按键是 Doudive 的快捷键，可在通用设置中更改"
        );
        if flags == 0 {
            return self.key_pair(kc, 0, &[]);
        }
        let (hold_ms, post_mod_ms, release_gap_ms) =
            if mirror { (36, 24, 24) } else { (25, 12, 12) };
        let src = unsafe { CGEventSourceCreate(kCGEventSourceStatePrivate) };
        let res =
            self.execute_chord_with(
                flags,
                hold_ms,
                post_mod_ms,
                release_gap_ms,
                |step| match step {
                    ChordStep::ModDown(mod_kc, active_flags) => {
                        self.post_modifier_flag_event(src, mod_kc, true, active_flags)
                    }
                    ChordStep::ModUp(mod_kc, remaining_flags) => {
                        self.post_modifier_flag_event(src, mod_kc, false, remaining_flags)
                    }
                    ChordStep::PrimaryDown(key_flags) => {
                        self.post_key_event(src, kc, true, key_flags)
                    }
                    ChordStep::PrimaryUp(key_flags) => {
                        self.post_key_event(src, kc, false, key_flags)
                    }
                },
            );
        if !src.is_null() {
            unsafe { CFRelease(src as CFTypeRef) };
        }
        if res.is_ok() && !mirror && (flags & kCGEventFlagMaskCommand) != 0 {
            // Brief settle for Cmd+C / Cmd+V / Cmd+L / Cmd+A delivery inside AppKit & Electron.
            thread::sleep(Duration::from_millis(28));
        }
        res
    }

    /// Types pure printable ASCII text using real macOS US-ANSI hardware virtual keycodes
    /// (with hardware-style Left Shift chord for uppercase/shifted punctuation) instead of
    /// `keycode = 0` `UnicodeString` or Universal Clipboard. Works reliably in `iPhone Mirroring`
    /// (`com.apple.ScreenContinuity`) and remote canvases where synthetic Unicode events are dropped.
    pub fn press_ascii_hardware_keys(
        &self,
        content: &str,
        replace: bool,
        frontmost_pid: Option<i32>,
        bundle: Option<&str>,
    ) -> Result<usize> {
        self.ensure_input()?;
        self.check_aborted()?;
        anyhow::ensure!(
            !content.is_empty() && !content.contains('\0'),
            "输入文本为空或无效"
        );
        let own_pid = std::process::id() as i32;
        anyhow::ensure!(
            frontmost_pid != Some(own_pid),
            "焦点仍在 Doudive，已取消输入"
        );
        if let Some(field) = crate::ax::read_focused_text(false) {
            anyhow::ensure!(!field.secure, "已阻止向密码框输入");
            anyhow::ensure!(field.pid != own_pid, "焦点仍在 Doudive，已取消输入");
        }
        let mut chords: Vec<(CGKeyCode, CGEventFlags)> = Vec::with_capacity(content.len());
        for ch in content.chars() {
            let chord = ascii_char_to_hardware_chord(ch)
                .ok_or_else(|| anyhow::anyhow!("字符 {ch:?} 无法映射为物理键码"))?;
            chords.push(chord);
        }
        if replace {
            self.press_hotkey("cmd a", bundle)?;
            thread::sleep(Duration::from_millis(45));
            self.check_aborted()?;
            self.press_hotkey("backspace", bundle)?;
            thread::sleep(Duration::from_millis(45));
        }
        let mirror = bundle == Some("com.apple.ScreenContinuity");
        let total = chords.len();
        let mut typed = 0usize;
        for (idx, (kc, flags)) in chords.into_iter().enumerate() {
            self.check_aborted()?;
            if flags != 0 {
                self.key_pair_with_modifier_chord_for(kc, flags, mirror)?;
            } else {
                self.key_pair(kc, flags, &[])?;
            }
            typed += 1;
            if idx + 1 < total {
                self.sleep_interruptible(if mirror { 22 } else { 10 })?;
            }
        }
        Ok(typed)
    }

    pub fn press_hotkey(&self, keys: &str, frontmost_bundle_id: Option<&str>) -> Result<()> {
        self.ensure_input()?;
        let (kc, flags) = parse_hotkey_chord(keys, frontmost_bundle_id)?;
        self.check_aborted()?;
        if flags != 0 {
            return self.key_pair_with_modifier_chord_for(
                kc,
                flags,
                frontmost_bundle_id == Some("com.apple.ScreenContinuity"),
            );
        }
        self.key_pair(kc, flags, &[])
    }

    /// Holds a single key or modifier chord down for `hold_ms` (clamped `50..=5000`),
    /// polling `abort_flag` every 20ms and guaranteeing key-up & modifier release on abort.
    pub fn press_hotkey_hold(
        &self,
        keys: &str,
        hold_ms: u64,
        frontmost_bundle_id: Option<&str>,
    ) -> Result<()> {
        self.ensure_input()?;
        let hold_ms = hold_ms.clamp(50, 5000);
        let (kc, flags) = parse_hotkey_chord(keys, frontmost_bundle_id)?;
        anyhow::ensure!(
            !reserved(i64::from(kc), flags, shortcuts()),
            "当前按键是 Doudive 的快捷键，可在通用设置中更改"
        );
        self.check_aborted()?;

        let src = unsafe { CGEventSourceCreate(kCGEventSourceStatePrivate) };
        let res = self.execute_chord_with(flags, hold_ms, 24, 16, |step| match step {
            ChordStep::ModDown(mod_kc, active_flags) => {
                self.post_modifier_flag_event(src, mod_kc, true, active_flags)
            }
            ChordStep::ModUp(mod_kc, remaining_flags) => {
                self.post_modifier_flag_event(src, mod_kc, false, remaining_flags)
            }
            ChordStep::PrimaryDown(key_flags) => self.post_key_event(src, kc, true, key_flags),
            ChordStep::PrimaryUp(key_flags) => self.post_key_event(src, kc, false, key_flags),
        });
        if !src.is_null() {
            unsafe { CFRelease(src as CFTypeRef) };
        }
        res
    }

    /// Dispatches a fluid sequence of keyboard inputs (e.g. directional moves, navigation bursts)
    /// with atomic upfront validation of all keys and reserved shortcuts before any key is posted,
    /// bounded total burst duration (`<= 12` keys & `<= 2.2s` pacing so voice interrupts stay
    /// instant), interruptible pacing between keys, and explicit progress reporting on abort.
    pub fn press_key_sequence(
        &self,
        keys: &[String],
        interval_ms: u64,
        frontmost_bundle_id: Option<&str>,
    ) -> Result<usize> {
        self.press_key_sequence_guarded(keys, interval_ms, frontmost_bundle_id, || true)
    }

    /// Check focus again between keys. Never resume a partially sent burst
    /// against a newly focused window, even in the same application.
    pub fn press_key_sequence_guarded(
        &self,
        keys: &[String],
        interval_ms: u64,
        frontmost_bundle_id: Option<&str>,
        still_focused: impl Fn() -> bool,
    ) -> Result<usize> {
        self.ensure_input()?;
        let mirror = frontmost_bundle_id == Some("com.apple.ScreenContinuity");
        let parsed = validate_key_sequence(keys, frontmost_bundle_id, shortcuts())?;
        self.send_sequence(parsed, interval_ms, still_focused, |kc, flags| {
            if flags != 0 {
                self.key_pair_with_modifier_chord_for(kc, flags, mirror)
            } else {
                self.key_pair(kc, flags, &[])
            }
        })
    }

    fn send_sequence(
        &self,
        mut parsed: Vec<(CGKeyCode, CGEventFlags)>,
        interval_ms: u64,
        still_focused: impl Fn() -> bool,
        mut emit: impl FnMut(CGKeyCode, CGEventFlags) -> Result<()>,
    ) -> Result<usize> {
        let (capped_len, pace_ms) = cap_key_sequence_budget(parsed.len(), interval_ms);
        parsed.truncate(capped_len);
        let total = parsed.len();
        let mut count = 0usize;
        for (idx, (kc, flags)) in parsed.into_iter().enumerate() {
            if let Err(err) = self.check_aborted() {
                if count > 0 {
                    anyhow::bail!("已执行 {count}/{total} 个按键后中断：{err}");
                }
                return Err(err);
            }
            anyhow::ensure!(
                still_focused(),
                "已执行 {count}/{total} 个按键，焦点改变，已停止"
            );
            self.check_aborted()?;
            let send_res = emit(kc, flags);
            if let Err(err) = send_res {
                if count > 0 {
                    anyhow::bail!("已执行 {count}/{total} 个按键后失败：{err}");
                }
                return Err(err);
            }
            count += 1;
            if idx + 1 < total {
                if let Err(err) = self.sleep_interruptible(pace_ms) {
                    anyhow::bail!("已执行 {count}/{total} 个按键后中断：{err}");
                }
            }
        }
        Ok(count)
    }

    pub fn open_url(&self, url: &str, browser: Option<&str>) -> Result<()> {
        self.pointer_preflight(Ok(()))?;
        let parsed = validate_url(url)?;
        let mut cmd = Command::new("/usr/bin/open");
        if let Some(name) = browser.filter(|n| !n.trim().is_empty()) {
            let app = match name.trim().to_ascii_lowercase().as_str() {
                "safari" | "safari浏览器" | "safari 浏览器" => "Safari",
                "chrome" | "google chrome" | "谷歌浏览器" => "Google Chrome",
                "edge" | "microsoft edge" => "Microsoft Edge",
                "firefox" | "firefox浏览器" | "firefox 浏览器" | "火狐浏览器" => {
                    "Firefox"
                }
                "arc" => "Arc",
                "brave" | "brave browser" => "Brave Browser",
                _ => anyhow::bail!("不支持的浏览器 {name}"),
            };
            cmd.args(["-a", app]);
        }
        self.pointer_preflight(Ok(()))?;
        let status = cmd
            .arg(parsed.as_str())
            .status()
            .map_err(|_| UnconfirmedLaunch::Page)?;
        anyhow::ensure!(status.success(), UnconfirmedLaunch::Page);
        Ok(())
    }

    /// Activating an existing document must never fall back to launching
    /// another process or opening a new document via Launch Services.
    pub fn activate_existing(&self, activate: impl FnOnce() -> bool) -> Result<()> {
        self.pointer_preflight(Ok(()))?;
        anyhow::ensure!(activate(), UnconfirmedLaunch::Application);
        Ok(())
    }

    pub fn open_app(&self, app_name: &str) -> Result<()> {
        self.pointer_preflight(Ok(()))?;
        let trimmed = app_name.trim();
        anyhow::ensure!(
            !trimmed.is_empty() && !trimmed.starts_with('-') && !trimmed.contains('/'),
            "无效的应用名"
        );
        let args = match known_bundle_id(trimmed)
            .or_else(|| known_bundle_id(canonical_app_name(trimmed)))
        {
            Some(id) => ["-b", id],
            None => ["-a", canonical_app_name(trimmed)],
        };
        let status = Command::new("/usr/bin/open")
            .args(args)
            .status()
            .map_err(|_| UnconfirmedLaunch::Application)?;
        anyhow::ensure!(status.success(), UnconfirmedLaunch::Application);
        Ok(())
    }
}

/// Exact names only. A substring, homophone or web page title cannot
/// authorize an automatic launch. IDs are also used for foreground readback.
pub fn known_bundle_id(name: &str) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    let id = match name.as_str() {
        "计算器" | "calculator" => "com.apple.calculator",
        "系统设置" | "系统偏好设置" | "system settings" | "system preferences" => {
            "com.apple.systempreferences"
        }
        "备忘录" | "notes" => "com.apple.Notes",
        "访达" | "finder" => "com.apple.finder",
        "日历" | "calendar" => "com.apple.iCal",
        "预览" | "preview" => "com.apple.Preview",
        "提醒事项" | "reminders" => "com.apple.reminders",
        "邮件" | "mail" => "com.apple.mail",
        "文本编辑" | "textedit" => "com.apple.TextEdit",
        "地图" | "maps" => "com.apple.Maps",
        "safari" | "safari浏览器" | "safari 浏览器" => "com.apple.Safari",
        "chrome" | "chrome浏览器" | "chrome 浏览器" | "谷歌浏览器" | "google chrome" => {
            "com.google.Chrome"
        }
        "firefox" | "firefox浏览器" | "firefox 浏览器" | "火狐浏览器" => {
            "org.mozilla.firefox"
        }
        "microsoft edge" | "edge浏览器" | "edge 浏览器" | "edge" => "com.microsoft.edgemac",
        "brave browser" | "brave浏览器" => "com.brave.Browser",
        "arc" | "arc浏览器" => "company.thebrowser.Browser",
        "微信" | "wechat" => "com.tencent.xinWeChat",
        "飞书" | "feishu" | "lark" => "com.electron.lark",
        "word" | "microsoft word" => "com.microsoft.Word",
        "excel" | "microsoft excel" => "com.microsoft.Excel",
        "powerpoint" | "microsoft powerpoint" => "com.microsoft.Powerpoint",
        "iphone镜像" | "iphone 镜像" | "手机镜像" | "iphone mirroring" | "screencontinuity" => {
            "com.apple.ScreenContinuity"
        }
        _ => return None,
    };
    Some(id)
}

pub(crate) fn canonical_app_name(name: &str) -> &str {
    match name.trim() {
        "Safari浏览器" | "safari浏览器" => "Safari",
        "谷歌浏览器" => "Google Chrome",
        "访达" => "Finder",
        "文本编辑" => "TextEdit",
        "备忘录" => "Notes",
        "计算器" => "Calculator",
        "系统设置" | "系统偏好设置" => "System Settings",
        "日历" => "Calendar",
        "终端" => "Terminal",
        "预览" => "Preview",
        "提醒事项" => "Reminders",
        "邮件" => "Mail",
        "信息" => "Messages",
        "音乐" => "Music",
        "地图" => "Maps",
        "iPhone镜像" | "iPhone 镜像" | "iphone镜像" | "iphone 镜像" | "手机镜像" | "手机"
        | "iPhone" | "iphone" => "iPhone Mirroring",
        other => other,
    }
}

pub fn validate_url(raw: &str) -> Result<url::Url> {
    anyhow::ensure!(!raw.chars().any(char::is_control), "网址包含无效字符");
    let url = url::Url::parse(raw)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "仅支持无内嵌凭据的 HTTP(S) 网页"
    );
    Ok(url)
}

/// A localized AX title may differ from the installed bundle's file
/// name. Compare only the nearest .app enclosing the observed process.
/// Do not return process paths to the planner or logs.
pub fn app_bundle_named(pid: i32, expected: &str) -> bool {
    if pid <= 0 || expected.is_empty() {
        return false;
    }
    let mut path = [0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if n <= 0 || n as usize > path.len() {
        return false;
    }
    let Ok(path) = std::str::from_utf8(&path[..n as usize]) else {
        return false;
    };
    std::path::Path::new(path)
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .and_then(|p| p.file_stem()?.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(expected))
}

/// True when `pid` is macOS's system out-of-process AppKit Open/Save panel
/// XPC service (`com.apple.appkit.xpc.openAndSavePanelService`), which hosts
/// native Save/Open sheets inside sandboxed apps like Safari and TextEdit.
pub fn is_system_file_panel(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let mut path = [0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if n <= 0 || n as usize > path.len() {
        return false;
    }
    std::str::from_utf8(&path[..n as usize]).is_ok_and(|p| {
        p.starts_with("/System/Library/Frameworks/AppKit.framework/")
            && p.contains("com.apple.appkit.xpc.openAndSavePanelService")
    })
}

pub fn is_terminal_app(bundle_id: Option<&str>) -> bool {
    let Some(bid) = bundle_id else {
        return false;
    };
    TERMINAL_BUNDLES
        .iter()
        .any(|&t| bid.eq_ignore_ascii_case(t))
}

pub fn is_spreadsheet_app(bundle_id: Option<&str>) -> bool {
    let Some(bid) = bundle_id else {
        return false;
    };
    SPREADSHEET_BUNDLES
        .iter()
        .any(|&s| bid.eq_ignore_ascii_case(s))
}

pub fn parse_modifier_flags(modifiers: &[String]) -> Result<CGEventFlags> {
    let mut flags: CGEventFlags = 0;
    for raw in modifiers {
        let expanded = raw
            .replace('⌘', "cmd ")
            .replace('⇧', "shift ")
            .replace('⌥', "alt ")
            .replace('⌃', "ctrl ")
            .replace(['+', ',', '，'], " ");
        for tok in expanded.split_whitespace() {
            match tok.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "meta" | "super" => flags |= kCGEventFlagMaskCommand,
                "ctrl" | "control" => flags |= kCGEventFlagMaskControl,
                "alt" | "opt" | "option" => flags |= kCGEventFlagMaskAlternate,
                "shift" => flags |= kCGEventFlagMaskShift,
                other => anyhow::bail!("无法识别的修饰键 {other}"),
            }
        }
    }
    Ok(flags)
}

fn parse_hotkey_chord(
    keys: &str,
    frontmost_bundle_id: Option<&str>,
) -> Result<(CGKeyCode, CGEventFlags)> {
    let normalized = normalize_macos_hotkey(keys, frontmost_bundle_id);
    if normalized == "keypadmultiply"
        && frontmost_bundle_id.is_some_and(|b| b.eq_ignore_ascii_case("com.apple.calculator"))
    {
        return Ok((67, 0));
    }
    let mut flags = 0;
    let mut primary = None;
    for tok in normalized.split_whitespace() {
        match tok {
            "cmd" | "command" | "meta" | "super" => flags |= kCGEventFlagMaskCommand,
            "ctrl" | "control" => flags |= kCGEventFlagMaskControl,
            "alt" | "opt" | "option" => flags |= kCGEventFlagMaskAlternate,
            "shift" => flags |= kCGEventFlagMaskShift,
            key => {
                anyhow::ensure!(primary.is_none(), "快捷键只能包含一个主键");
                primary = Some(
                    lookup_keycode(key).ok_or_else(|| anyhow::anyhow!("无法识别的按键 {key}"))?,
                );
            }
        }
    }
    let kc = primary.ok_or_else(|| anyhow::anyhow!("快捷键缺少主键"))?;
    Ok((kc, flags))
}

pub fn normalize_macos_hotkey(raw: &str, frontmost_bundle_id: Option<&str>) -> String {
    // Only a standalone multiplication operator in Calculator. Never
    // reinterpret a modifier chord or change literal text in another app.
    if frontmost_bundle_id.is_some_and(|b| b.eq_ignore_ascii_case("com.apple.calculator"))
        && matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "*" | "×" | "multiply" | "kp_multiply" | "shift+8" | "shift 8"
        )
    {
        return "keypadmultiply".into();
    }
    let pre = raw
        .trim()
        .replace('⌘', "cmd ")
        .replace('⇧', "shift ")
        .replace('⌥', "alt ")
        .replace('⌃', "ctrl ")
        .replace('←', " left ")
        .replace('→', " right ")
        .replace('↑', " up ")
        .replace('↓', " down ");
    // Preserve a literal `+` primary key (e.g. `cmd++`, `⌘+`, `cmd +`, `+`) before splitting on `+`.
    let pre = if pre.trim() == "+" {
        "plus".to_string()
    } else if let Some(prefix) = pre.strip_suffix("++") {
        format!("{prefix} plus")
    } else if let Some(prefix) = pre.strip_suffix('+') {
        format!("{prefix} plus")
    } else {
        pre
    };
    let tokens: Vec<String> = pre
        .replace('+', " ")
        .split_whitespace()
        .map(|s| normalize_key_alias(&s.to_lowercase()))
        .collect();
    if is_terminal_app(frontmost_bundle_id) {
        return tokens.join(" ");
    }
    let has_ctrl = tokens.iter().any(|t| t == "ctrl" || t == "control");
    let has_cmd = tokens.iter().any(|t| t == "cmd" || t == "command");
    let cmd_only_keys = [
        "c", "v", "x", "a", "z", "s", "f", "t", "w", "l", "r", "n", "p", "q",
    ];
    if has_ctrl && !has_cmd && tokens.iter().any(|t| cmd_only_keys.contains(&t.as_str())) {
        return tokens
            .into_iter()
            .map(|t| {
                if t == "ctrl" || t == "control" {
                    "cmd".to_string()
                } else {
                    t
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
    }
    tokens.join(" ")
}

fn normalize_key_alias(token: &str) -> String {
    let compact: String = token
        .chars()
        .filter(|c| *c != '_' && (*c != '-' || token == "-"))
        .collect();
    match compact.as_str() {
        "arrowleft" | "leftarrow" | "keyleft" => "left".to_string(),
        "arrowright" | "rightarrow" | "keyright" => "right".to_string(),
        "arrowup" | "uparrow" | "keyup" => "up".to_string(),
        "arrowdown" | "downarrow" | "keydown" => "down".to_string(),
        "pgup" | "pageup" => "pageup".to_string(),
        "pgdn" | "pagedown" => "pagedown".to_string(),
        "del" | "bs" | "backspace" => "backspace".to_string(),
        "forwarddelete" | "fwddelete" => "forwarddelete".to_string(),
        "ret" | "cr" | "enter" | "return" => "return".to_string(),
        "spacebar" | "space" => "space".to_string(),
        "esc" | "escape" => "escape".to_string(),
        "plus" => "=".to_string(),
        "minus" => "-".to_string(),
        "comma" => ",".to_string(),
        "period" | "dot" => ".".to_string(),
        "slash" => "/".to_string(),
        "backslash" => "\\".to_string(),
        "semicolon" => ";".to_string(),
        "quote" | "apostrophe" => "'".to_string(),
        "backtick" | "grave" => "`".to_string(),
        "lbracket" | "leftbracket" => "[".to_string(),
        "rbracket" | "rightbracket" => "]".to_string(),
        _ => token.to_string(),
    }
}

/// Maps printable US-ANSI ASCII characters (plus space/tab/newline) to macOS physical virtual
/// keycode + Shift modifier flag so remote HID consumers like `iPhone Mirroring` receive real
/// hardware keystrokes instead of dropped `keycode=0` synthetic Unicode strings.
pub fn ascii_char_to_hardware_chord(ch: char) -> Option<(CGKeyCode, CGEventFlags)> {
    let shift = kCGEventFlagMaskShift;
    match ch {
        'a'..='z' => {
            let mut buf = [0u8; 4];
            lookup_keycode(ch.encode_utf8(&mut buf)).map(|kc| (kc, 0))
        }
        'A'..='Z' => {
            let lower = ch.to_ascii_lowercase();
            let mut buf = [0u8; 4];
            lookup_keycode(lower.encode_utf8(&mut buf)).map(|kc| (kc, shift))
        }
        '0'..='9' => {
            let mut buf = [0u8; 4];
            lookup_keycode(ch.encode_utf8(&mut buf)).map(|kc| (kc, 0))
        }
        ' ' => Some((49, 0)),
        '\t' => Some((48, 0)),
        '\n' | '\r' => Some((36, 0)),
        '-' => Some((27, 0)),
        '=' => Some((24, 0)),
        '[' => Some((33, 0)),
        ']' => Some((30, 0)),
        '\\' => Some((42, 0)),
        ';' => Some((41, 0)),
        '\'' => Some((39, 0)),
        ',' => Some((43, 0)),
        '.' => Some((47, 0)),
        '/' => Some((44, 0)),
        '`' => Some((50, 0)),
        '!' => Some((18, shift)),
        '@' => Some((19, shift)),
        '#' => Some((20, shift)),
        '$' => Some((21, shift)),
        '%' => Some((23, shift)),
        '^' => Some((22, shift)),
        '&' => Some((26, shift)),
        '*' => Some((28, shift)),
        '(' => Some((25, shift)),
        ')' => Some((29, shift)),
        '_' => Some((27, shift)),
        '+' => Some((24, shift)),
        '{' => Some((33, shift)),
        '}' => Some((30, shift)),
        '|' => Some((42, shift)),
        ':' => Some((41, shift)),
        '"' => Some((39, shift)),
        '<' => Some((43, shift)),
        '>' => Some((47, shift)),
        '?' => Some((44, shift)),
        '~' => Some((50, shift)),
        _ => None,
    }
}

pub fn lookup_keycode(name: &str) -> Option<CGKeyCode> {
    let normalized = normalize_key_alias(&name.trim().to_lowercase());
    let kc = match normalized.as_str() {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "return" | "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "delete" | "backspace" => 51,
        "escape" | "esc" => 53,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        "home" => 115,
        "pageup" => 116,
        "forwarddelete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    };
    Some(kc)
}

/// Configuration for opening an incremental [`StreamTyper`] session.
#[derive(Debug, Clone, Copy)]
pub struct StreamTypeConfig {
    /// Expected foreground app PID captured when the current turn started.
    /// If the live foreground PID differs when streaming opens, opening is
    /// declined before any keystroke is posted.
    pub frontmost_pid: Option<i32>,
    /// When `true`, opening requires a verified editable Accessibility text
    /// field (matching `type_text` / `fill_verified`). When `false`, non-AX
    /// custom/canvas editors are allowed while still hard-blocking password
    /// fields, Doudive self-focus, and foreground app switches.
    pub require_ax_focus: bool,
}

/// Pre-posting outcome when opening a [`StreamTyper`] fails before any key is
/// sent.
#[derive(Debug)]
pub enum StreamOpenError {
    /// Safe pre-post decline (e.g. AX focus not yet ready or foreground app
    /// shifted since turn start). Zero keystrokes were posted; caller may fall
    /// back transparently to the standard atomic typing path.
    Declined(anyhow::Error),
    /// Hard safety block or user abort (password field, Doudive self-focus,
    /// missing OS input permission, or user interrupt).
    HardBlock(anyhow::Error),
}

/// Incremental Unicode streaming typer (`gui_type`) that runs on a dedicated
/// blocking thread and enforces abort, per-session cancel, password-field,
/// self-PID, and focus checks before every `<= 20` UTF-16 chunk and before
/// optional Return.
pub struct StreamTyper {
    ctl: InputController,
    cancel_flag: Arc<AtomicBool>,
    before_ax: Option<(crate::FocusedText, Option<crate::ax::EditorIdentity>)>,
    before_pid: Option<i32>,
    own_pid: i32,
    frontmost_pid: Box<dyn Fn() -> Option<i32> + Send>,
}

impl StreamTyper {
    fn open(
        abort_flag: Arc<AtomicBool>,
        cancel_flag: Arc<AtomicBool>,
        cfg: StreamTypeConfig,
        frontmost_pid: Box<dyn Fn() -> Option<i32> + Send>,
        bundle_excluded: Box<dyn Fn() -> bool + Send>,
    ) -> std::result::Result<Self, StreamOpenError> {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(StreamOpenError::Declined(anyhow::anyhow!("流式输入已取消")));
        }
        let ctl = InputController::new(abort_flag, None);
        if let Err(err) = ctl.ensure_input() {
            return Err(StreamOpenError::HardBlock(err));
        }
        if (bundle_excluded)() {
            return Err(StreamOpenError::Declined(anyhow::anyhow!(
                "当前前台应用不支持流式输入"
            )));
        }
        let own_pid = std::process::id() as i32;
        if cfg.frontmost_pid == Some(own_pid) {
            return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                "焦点仍在 Doudive，已取消输入"
            )));
        }
        let live_pid = (frontmost_pid)();
        if live_pid == Some(own_pid) {
            return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                "焦点仍在 Doudive，已取消输入"
            )));
        }
        if let (Some(expected), Some(cur)) = (cfg.frontmost_pid, live_pid) {
            if cur != expected {
                return Err(StreamOpenError::Declined(anyhow::anyhow!(
                    "输入前应用焦点已切换（pid {expected} → {cur}），跳过流式输入"
                )));
            }
        }

        // Quick 35ms probe for editable AX focus (matching `fill_text_live`).
        let probe_start = Instant::now();
        let mut before_ax: Option<crate::FocusedText> = None;
        loop {
            if cancel_flag.load(Ordering::Acquire) {
                return Err(StreamOpenError::Declined(anyhow::anyhow!("流式输入已取消")));
            }
            if let Err(err) = ctl.check_aborted() {
                return Err(StreamOpenError::HardBlock(err));
            }
            if let Some(field) = crate::ax::read_focused_text(false) {
                if field.secure {
                    return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                        "已阻止向密码框输入"
                    )));
                }
                if field.pid == own_pid {
                    return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                        "焦点仍在 Doudive，已取消输入"
                    )));
                }
                if field.editable {
                    if let Some(expected) = cfg.frontmost_pid {
                        if field.pid != expected {
                            return Err(StreamOpenError::Declined(anyhow::anyhow!(
                                "输入前应用焦点已切换（pid {expected} → {}），跳过流式输入",
                                field.pid
                            )));
                        }
                    }
                    before_ax = Some(field);
                    break;
                }
            }
            if probe_start.elapsed() >= Duration::from_millis(35) {
                break;
            }
            thread::sleep(Duration::from_millis(6));
        }

        if cancel_flag.load(Ordering::Acquire) {
            return Err(StreamOpenError::Declined(anyhow::anyhow!("流式输入已取消")));
        }

        let before_pid = if let Some(ref field) = before_ax {
            Some(field.pid)
        } else {
            if cfg.require_ax_focus {
                return Err(StreamOpenError::Declined(InputBarrier::Unfocused.into()));
            }
            if let Some(field) = crate::ax::read_focused_text(false) {
                if field.secure {
                    return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                        "已阻止向密码框输入"
                    )));
                }
                if field.pid == own_pid {
                    return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                        "焦点仍在 Doudive，已取消输入"
                    )));
                }
            }
            let cur_pid = (frontmost_pid)();
            if cur_pid == Some(own_pid) {
                return Err(StreamOpenError::HardBlock(anyhow::anyhow!(
                    "焦点仍在 Doudive，已取消输入"
                )));
            }
            if let (Some(expected), Some(cur)) = (cfg.frontmost_pid, cur_pid) {
                if cur != expected {
                    return Err(StreamOpenError::Declined(anyhow::anyhow!(
                        "输入前应用焦点已切换（pid {expected} → {cur}），跳过流式输入"
                    )));
                }
            }
            let locked = cur_pid.or(cfg.frontmost_pid);
            if locked.is_none() {
                return Err(StreamOpenError::Declined(anyhow::anyhow!(
                    "未能确认前台应用，跳过流式输入"
                )));
            }
            locked
        };

        // Re-check bundle exclusion and cancel right before locking the session
        // (covers frontmost_pid == None or app switch during the 35ms probe).
        if cancel_flag.load(Ordering::Acquire) {
            return Err(StreamOpenError::Declined(anyhow::anyhow!("流式输入已取消")));
        }
        if (bundle_excluded)() {
            return Err(StreamOpenError::Declined(anyhow::anyhow!(
                "当前前台应用不支持流式输入"
            )));
        }

        let before_ax = before_ax.map(|field| {
            let ident = crate::ax::EditorIdentity::capture(&field);
            (field, ident)
        });

        Ok(Self {
            ctl,
            cancel_flag,
            before_ax,
            before_pid,
            own_pid,
            frontmost_pid,
        })
    }

    /// Returns `true` once any keyboard event has been posted to HID.
    pub fn posted_any(&self) -> bool {
        self.ctl.posted.load(Ordering::Acquire)
    }

    fn check_cancelled(&self) -> Result<()> {
        if self.cancel_flag.load(Ordering::Acquire) {
            anyhow::bail!("流式输入已取消");
        }
        Ok(())
    }

    fn check_focus_with(
        &mut self,
        mut read_focus: impl FnMut(bool) -> Option<crate::FocusedText>,
    ) -> Result<()> {
        self.check_cancelled()?;
        self.ctl.check_aborted()?;
        let cur_front = (self.frontmost_pid)();
        anyhow::ensure!(
            cur_front != Some(self.own_pid),
            "焦点仍在 Doudive，已取消输入"
        );
        if let (Some(expected), Some(cur)) = (self.before_pid, cur_front) {
            anyhow::ensure!(
                cur == expected,
                "输入时应用焦点已切换（pid {expected} → {cur}），已停止后续输入"
            );
        }
        if let Some((before, ident)) = &mut self.before_ax {
            let retry_start = Instant::now();
            loop {
                if self.cancel_flag.load(Ordering::Acquire) {
                    anyhow::bail!("流式输入已取消");
                }
                self.ctl.check_aborted()?;
                let deep = retry_start.elapsed() >= Duration::from_millis(12);
                if let Some(cur) = read_focus(deep) {
                    anyhow::ensure!(!cur.secure, "已阻止向密码框输入");
                    anyhow::ensure!(cur.pid != self.own_pid, "焦点仍在 Doudive，已取消输入");
                    if before.same_editor(&cur) {
                        return Ok(());
                    }
                    if ident
                        .as_ref()
                        .is_some_and(|id| id.matches_rebuilt(before, &cur))
                    {
                        *ident = crate::ax::EditorIdentity::capture(&cur);
                        *before = cur;
                        return Ok(());
                    }
                    anyhow::bail!("输入时焦点已改变，已停止后续输入");
                }
                if retry_start.elapsed() >= Duration::from_millis(45) {
                    anyhow::bail!("输入时未能核实焦点，已停止，不会重发文字");
                }
                thread::sleep(Duration::from_millis(6));
            }
        } else {
            if let Some(cur) = read_focus(false) {
                anyhow::ensure!(!cur.secure, "已阻止向密码框输入");
                anyhow::ensure!(cur.pid != self.own_pid, "焦点仍在 Doudive，已取消输入");
            }
            if self.before_pid.is_some() {
                anyhow::ensure!(
                    cur_front == self.before_pid,
                    "输入时未能确认前台应用焦点，已停止后续输入"
                );
            }
            Ok(())
        }
    }

    fn check_focus(&mut self) -> Result<()> {
        self.check_focus_with(crate::ax::read_focused_text)
    }

    /// Posts incremental text in `<= MAX_UNICODE_CHUNK_UTF16` chunks, verifying
    /// abort state, per-session cancel, password-field blocking, and focus
    /// stability before every chunk.
    pub fn push_text(&mut self, text: &str) -> Result<()> {
        self.check_cancelled()?;
        if text.is_empty() {
            return Ok(());
        }
        anyhow::ensure!(!text.contains('\0'), "输入文本无效");
        let mut chunk = Vec::with_capacity(MAX_UNICODE_CHUNK_UTF16);
        for ch in text.chars() {
            if ch == '\t' {
                if !chunk.is_empty() {
                    self.check_focus()?;
                    self.check_cancelled()?;
                    self.ctl.unicode_chunk(&chunk)?;
                    chunk.clear();
                    thread::sleep(Duration::from_millis(4));
                }
                self.check_focus()?;
                self.check_cancelled()?;
                self.ctl.press_hotkey("tab", None)?;
                thread::sleep(Duration::from_millis(18));
                continue;
            }
            if chunk.len() + ch.len_utf16() > MAX_UNICODE_CHUNK_UTF16 {
                self.check_focus()?;
                self.check_cancelled()?;
                self.ctl.unicode_chunk(&chunk)?;
                chunk.clear();
                thread::sleep(Duration::from_millis(4));
            }
            chunk.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        }
        if !chunk.is_empty() {
            self.check_focus()?;
            self.check_cancelled()?;
            self.ctl.unicode_chunk(&chunk)?;
            thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }

    /// Flushes any trailing unposted text, then optionally presses Return after
    /// re-verifying abort state, cancel state, and focus stability.
    pub fn finish(&mut self, remaining: &str, submit: bool) -> Result<String> {
        self.check_cancelled()?;
        if !remaining.is_empty() {
            self.push_text(remaining)?;
        }
        if submit {
            thread::sleep(Duration::from_millis(6));
            self.check_focus()?;
            self.check_cancelled()?;
            self.ctl.press_hotkey("return", None)?;
        }
        Ok(if self.before_ax.is_some() {
            "Streamed text delivered via CGEvent (inspect updated frame)".into()
        } else {
            "Streamed directly via CGEvent (custom/canvas editor; inspect updated frame)".into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unverified_delivery_survives_across_workers_in_one_job() {
        let first = TextLedger::default();
        let resumed = first.clone();
        for (sent, verified) in [(false, false), (true, true)] {
            let id = first.reserve(33, "leaf").unwrap();
            assert!(resumed.unresolved(33, "leaf"));
            first.resolve(id, sent, verified);
            assert!(!resumed.unresolved(33, "leaf"));
        }
        let id = first.reserve(33, "leaf").unwrap();
        first.resolve(id, true, false);
        drop(first);
        // Re-reserving the same entry must not falsely hard-block retries with PostedText.
        assert!(resumed.reserve(33, "leaf").is_ok());
        assert!(resumed.unresolved(33, "leaf"));
        assert!(!resumed.unresolved(34, "leaf"));
        assert!(!resumed.unresolved(33, "leafy"));
        assert!(!TextLedger::default().unresolved(33, "leaf"));
        assert!(!resumed.confirm_observed(34, "leaf"));
        assert!(resumed.confirm_observed(33, "leaf"));
        assert!(!resumed.confirm_observed(33, "leaf"));
    }

    #[test]
    fn revocation_can_reconcile_a_posted_replacement_but_never_allows_more_input() {
        let driver = InputController::new(Arc::new(AtomicBool::new(true)), None);
        assert!(driver.posted_replacement(true, false, || panic!()).is_err());
        driver.posted.store(true, Ordering::Release);
        assert!(driver.posted_replacement(true, false, || true).unwrap());
        assert!(driver.check_aborted().is_err());
        assert!(driver.posted_replacement(true, false, || false).is_err());
        for (replace, submit) in [(false, false), (true, true), (false, true)] {
            assert!(driver
                .posted_replacement(replace, submit, || panic!())
                .is_err());
        }
    }

    #[test]
    fn pointer_readback_accepts_late_arrival_and_never_invents_a_location() {
        let driver = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let start = Instant::now();
        driver
            .await_arrival((400., 500.), || {
                if start.elapsed() >= Duration::from_millis(39) {
                    Some((400., 500.))
                } else {
                    Some((295., 500.))
                }
            })
            .unwrap();
        assert!(driver.await_arrival((0., 0.), || None).is_err());
    }

    #[test]
    fn arrival_checks_the_stop_flag_even_if_the_coordinate_matches() {
        let stop = Arc::new(AtomicBool::new(false));
        let driver = InputController::new(stop.clone(), None);
        let mut calls = 0;
        let result = driver.await_arrival((65., 45.), || {
            calls += 1;
            stop.store(true, Ordering::Release);
            Some((65., 45.))
        });
        assert_eq!(calls, 1);
        assert!(result.is_err());
    }

    #[test]
    fn only_http_urls_without_embedded_credentials_are_opened() {
        for raw in [
            "file:///tmp/a",
            "javascript:alert(1)",
            "https://foo@evil.com",
            "-a",
            "myapp://thing",
        ] {
            assert!(validate_url(raw).is_err());
        }
        assert!(validate_url("https://www.volcengine.com/").is_ok());
    }

    #[test]
    fn fast_click_hold_and_fill_budgets_stay_snappy() {
        assert!((12..=18).contains(&click_hold_ms(ActionSpeed::Fast)));
        assert!(click_hold_ms(ActionSpeed::Fast) <= 25);
        assert!(click_hold_ms(ActionSpeed::Balanced) < 105);
        assert!(click_hold_ms(ActionSpeed::Deliberate) < 105);
        assert!((8..=12).contains(&click_hover_ms(ActionSpeed::Fast)));
        const { assert!(FILL_FOCUS_TIMEOUT_MS <= 180) };
        const { assert!(FILL_CLEAR_TIMEOUT_MS <= 140) };
        const { assert!(FILL_VERIFY_TIMEOUT_MS <= 120) };
    }

    #[test]
    fn hotkey_normalizes_ctrl_to_cmd_outside_terminals() {
        assert_eq!(
            normalize_macos_hotkey("ctrl+c", Some("com.apple.Safari")),
            "cmd c"
        );
        assert_eq!(normalize_macos_hotkey("ctrl v", None), "cmd v");
        assert_eq!(
            normalize_macos_hotkey("ctrl+c", Some("com.apple.Terminal")),
            "ctrl c"
        );
        assert_eq!(
            normalize_macos_hotkey("ctrl+c", Some("com.mitchellh.ghostty")),
            "ctrl c"
        );
    }

    #[test]
    fn chunked_typing_stops_immediately_when_focus_jumps_after_first_chunk() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let value = "记录号 06-C / 清点 5 个批次，保留原标识。复核结果汇总在第 29 页，切勿合并！";
        let mut posted: Vec<String> = Vec::new();
        let mut sent = false;
        let err = ctl
            .type_chunks_checked(
                value,
                true,
                &mut sent,
                |chunk| {
                    posted.push(String::from_utf16_lossy(chunk));
                    Ok(())
                },
                |_prefix, _retry| Ok(ChunkFocus::Moved),
            )
            .unwrap_err();
        assert!(sent);
        assert_eq!(
            posted.len(),
            1,
            "second chunk must never be posted after focus jump"
        );
        assert_eq!(posted[0].encode_utf16().count(), 20);
        assert!(err.to_string().contains("焦点已改变"));
    }

    #[test]
    fn chunked_typing_catches_sync_focus_jump_between_value_and_confirm_read() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let value = "abcdefghijklmnopqrstuvwxyz0123456789";
        let mut posted = 0usize;
        let mut reads = 0usize;
        let mut sent = false;
        let result = ctl.type_chunks_checked(
            value,
            true,
            &mut sent,
            |_| {
                posted += 1;
                Ok(())
            },
            |_prefix, _retry| {
                reads += 1;
                if reads == 1 {
                    Ok(ChunkFocus::Same { progressed: true })
                } else {
                    Ok(ChunkFocus::Moved)
                }
            },
        );
        assert!(result.is_err());
        assert!(sent);
        assert_eq!(posted, 1);
        assert_eq!(reads, 2);
    }

    #[test]
    fn chunked_typing_blocks_secure_field_mid_input() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let value = "abcdefghijklmnopqrstuvwxyz0123456789";
        let mut posted = 0usize;
        let mut sent = false;
        let err = ctl
            .type_chunks_checked(
                value,
                true,
                &mut sent,
                |_| {
                    posted += 1;
                    Ok(())
                },
                |_prefix, _retry| Ok(ChunkFocus::Secure),
            )
            .unwrap_err();
        assert!(sent);
        assert_eq!(posted, 1);
        assert!(err.to_string().contains("密码框"));
    }

    #[test]
    fn chunked_typing_succeeds_for_same_focus_unconfirmed_electron_readback() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let value = "01234567890123456789012345678901234567890123456789";
        let mut rebuilt = String::new();
        let mut chunks = 0usize;
        let mut sent = false;
        let t0 = Instant::now();
        ctl.type_chunks_checked(
            value,
            false,
            &mut sent,
            |chunk| {
                chunks += 1;
                rebuilt.push_str(&String::from_utf16_lossy(chunk));
                Ok(())
            },
            |_prefix, _retry| Ok(ChunkFocus::Same { progressed: false }),
        )
        .unwrap();
        assert!(sent);
        assert_eq!(chunks, 3);
        assert_eq!(rebuilt, value);
        assert!(
            t0.elapsed() < Duration::from_millis(80),
            "50-char blind Electron fill must stay snappy: {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn chunked_typing_retries_transient_busy_app_and_delivers_all_chunks() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let value = "记录号 06-C / 清点 5 个批次，保留原标识。复核结果汇总在第 29 页，切勿合并！";
        let mut rebuilt = String::new();
        let mut reads = 0usize;
        let mut sent = false;
        ctl.type_chunks_checked(
            value,
            true,
            &mut sent,
            |chunk| {
                rebuilt.push_str(&String::from_utf16_lossy(chunk));
                Ok(())
            },
            |_prefix, _retry| {
                reads += 1;
                if reads <= 2 {
                    Ok(ChunkFocus::Unavailable)
                } else {
                    Ok(ChunkFocus::Same { progressed: true })
                }
            },
        )
        .unwrap();
        assert!(sent);
        assert_eq!(rebuilt, value);
        // 42 UTF-16 units = 3 chunks (20 + 20 + 2) => 2 boundaries:
        // boundary 1: 2x Unavailable + 1x Same(progressed) + 1x confirm = 4 reads;
        // boundary 2: 1x Same(progressed) + 1x confirm = 2 reads => 6 reads total.
        assert_eq!(reads, 6);
    }

    #[test]
    fn post_delivery_rejects_unverified_focus_jump_and_blocks_secure_fields() {
        assert!(
            check_post_delivery_focus(true, Some(false), false, "AXTextField", "AXGroup").is_ok()
        );
        assert!(
            check_post_delivery_focus(false, Some(true), false, "AXTextField", "AXTextField")
                .is_ok()
        );
        assert!(check_post_delivery_focus(false, None, false, "AXTextField", "").is_ok());
        assert!(
            check_post_delivery_focus(false, Some(false), false, "AXTextArea", "AXTextField")
                .is_err()
        );
        // Password / secure field hard block MUST remain strictly enforced.
        assert!(
            check_post_delivery_focus(true, Some(true), true, "AXTextField", "AXTextField")
                .is_err()
        );
    }

    #[test]
    fn select_all_prefers_ax_range_and_never_queues_cmd_a() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let mut ax_calls = 0usize;
        let mut cmd_a_calls = 0usize;
        let ok = ctl
            .select_all_for_replace(
                true,
                false,
                || {
                    ax_calls += 1;
                    true
                },
                || {
                    cmd_a_calls += 1;
                    Ok(())
                },
                || Ok(SelectAllProbe::Selected),
            )
            .unwrap();
        assert!(ok);
        assert_eq!(ax_calls, 1);
        assert_eq!(
            cmd_a_calls, 0,
            "Cmd+A must never be queued when AXSelectedTextRange succeeds"
        );
    }

    #[test]
    fn select_all_falls_back_to_cmd_a_once_without_racing_ax_range() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let mut ax_calls = 0usize;
        let mut cmd_a_calls = 0usize;
        let mut probes = 0usize;
        let ok = ctl
            .select_all_for_replace(
                true,
                false,
                || {
                    ax_calls += 1;
                    false
                },
                || {
                    cmd_a_calls += 1;
                    Ok(())
                },
                || {
                    probes += 1;
                    Ok(if probes >= 2 {
                        SelectAllProbe::Selected
                    } else {
                        SelectAllProbe::Pending
                    })
                },
            )
            .unwrap();
        assert!(ok);
        assert_eq!(
            ax_calls, 1,
            "must never re-call AXSelectedTextRange while Cmd+A is in flight"
        );
        assert_eq!(cmd_a_calls, 1);
    }

    #[test]
    fn select_all_falls_back_to_cmd_a_when_ax_range_does_not_stick() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let mut ax_calls = 0usize;
        let cmd_a_calls = std::cell::Cell::new(0usize);
        let ok = ctl
            .select_all_for_replace(
                true,
                false,
                || {
                    ax_calls += 1;
                    true
                },
                || {
                    cmd_a_calls.set(cmd_a_calls.get() + 1);
                    Ok(())
                },
                || {
                    Ok(if cmd_a_calls.get() > 0 {
                        SelectAllProbe::Selected
                    } else {
                        SelectAllProbe::Pending
                    })
                },
            )
            .unwrap();
        assert!(ok);
        assert_eq!(ax_calls, 1);
        assert_eq!(cmd_a_calls.get(), 1);
    }

    #[test]
    fn select_all_stops_without_cmd_a_when_focus_or_value_changes() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let mut cmd_a_calls = 0usize;
        let ok = ctl
            .select_all_for_replace(
                true,
                false,
                || true,
                || {
                    cmd_a_calls += 1;
                    Ok(())
                },
                || Ok(SelectAllProbe::Changed),
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(cmd_a_calls, 0);
    }
}

fn passive_responder(pid: i32, current: i32, role: &str, secure: bool, editable: bool) -> bool {
    pid > 0
        && pid == current
        && !secure
        && !editable
        && matches!(
            role,
            "AXWindow" | "AXToolbar" | "AXScrollArea" | "AXSplitGroup" | "AXGroup"
        )
}

/// A wheel gesture was interrupted after at least one packet. Charge it
/// to the input budget, then reread. Never resend the missing packets.
#[derive(Debug)]
pub struct PartialScroll;
impl std::fmt::Display for PartialScroll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("已让出滚动，部分滚动已发出。请根据新画面核对进度，不要补发上次滚动。")
    }
}
impl std::error::Error for PartialScroll {}

/// A preflight refusal before posting mouse down. Distinct from an
/// uncertain delivery or an error after the pointer button was pressed.
#[derive(Debug)]
pub struct StaleClick;

impl std::fmt::Display for StaleClick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("目标控件已变化，选项可能已移动或被遮挡，未点击")
    }
}
impl std::error::Error for StaleClick {}

/// After a mouse-down, replaying the pair could open or confirm a new target.
#[derive(Debug)]
pub struct PartialDoubleClick;
impl std::fmt::Display for PartialDoubleClick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("双击已中断，第一次点击可能已生效。请核对当前界面")
    }
}
impl std::error::Error for PartialDoubleClick {}

/// Input has already been delivered. The original popup reports the
/// requested value, but another surface covers it. Never replay or
/// follow with a conditional click from this view.
#[derive(Debug)]
pub struct SelectionCovered;
impl std::fmt::Display for SelectionCovered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("原下拉框已读回所选值，当前位置被遮挡。已中止后续操作。先核实新界面和弹窗，不要重复选择。")
    }
}
impl std::error::Error for SelectionCovered {}

#[cfg(test)]
mod motion_tests {
    #[test]
    fn only_noneditable_containers_in_the_original_app_permit_a_focus_click() {
        use super::passive_responder;
        assert!(passive_responder(4, 4, "AXWindow", false, false));
        assert!(!passive_responder(4, 6, "AXWindow", false, false));
        assert!(!passive_responder(4, 4, "AXGroup", false, true));
        assert!(!passive_responder(4, 4, "AXGroup", true, false));
        assert!(!passive_responder(4, 4, "AXTextField", false, false));
        assert!(!passive_responder(4, 4, "AXButton", false, false));
    }
    #[test]
    fn held_motion_never_reverses_after_nudge() {
        for steps in 12..=22 {
            for first in [0.003, 0.015, 0.15] {
                let path = (0..=steps)
                    .map(|i| super::drag_progress(i, steps, first))
                    .collect::<Vec<_>>();
                assert_eq!(path[0], first);
                assert!(path.windows(2).all(|p| p[1] > p[0]));
                assert_eq!(*path.last().unwrap(), 1.);
            }
        }
    }
}

#[cfg(test)]
mod interrupted_gesture {
    use super::*;

    #[test]
    fn a_second_press_never_follows_a_changed_hit_or_revocation() {
        for scenario in ["before", "after", "aborted", "stable"] {
            let token = Arc::new(AtomicBool::new(false));
            let ctl = InputController::new(token.clone(), None);
            let posted = std::cell::Cell::new(0);
            let result = ctl.double_press(
                || scenario != "before" && !(scenario == "after" && posted.get() == 1),
                |count| {
                    posted.set(count);
                    if scenario == "aborted" {
                        token.store(true, Ordering::Release);
                    }
                    Ok(())
                },
            );
            match scenario {
                "before" => {
                    assert_eq!(posted.get(), 0);
                    assert!(result.unwrap_err().is::<StaleClick>());
                }
                "stable" => {
                    assert_eq!(posted.get(), 2);
                    result.unwrap();
                }
                _ => {
                    assert_eq!(posted.get(), 1);
                    let err = result.unwrap_err();
                    assert!(err.is::<PartialDoubleClick>() && !err.is::<StaleClick>());
                    assert_eq!(err.is::<PermitRevoked>(), scenario == "aborted");
                }
            }
        }
    }

    #[test]
    fn an_editor_can_reobserve_only_before_the_first_input_event() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(true)), None);
        let attempt = || ctl.fill_text_at("sample", true, false, None).unwrap_err();
        assert!(attempt().is::<StaleClick>());
        let prior = ctl.check_aborted().unwrap_err().context(PostedText);
        assert!(ctl.editor_error(prior).is::<PostedText>());
        let other = anyhow::anyhow!("INTERRUPTED_BY_USER");
        assert!(!ctl.editor_error(other).is::<StaleClick>());
        ctl.posted.store(true, Ordering::Release);
        assert!(attempt().is::<PermitRevoked>());
    }

    #[test]
    fn cursor_glide_is_replannable_but_a_partial_gesture_is_not() {
        let token = Arc::new(AtomicBool::new(true));
        let ctl = InputController::new(token, None);
        assert!(ctl
            .pointer_preflight(ctl.check_aborted())
            .unwrap_err()
            .is::<StaleClick>());
        ctl.posted.store(true, Ordering::Release);
        assert!(!ctl
            .pointer_preflight(ctl.check_aborted())
            .unwrap_err()
            .is::<StaleClick>());
    }

    #[test]
    fn localized_chinese_app_names_map_to_macos_bundle_names() {
        assert_eq!(canonical_app_name("Safari浏览器"), "Safari");
        assert_eq!(canonical_app_name("文本编辑"), "TextEdit");
        assert_eq!(canonical_app_name("访达"), "Finder");
        assert_eq!(canonical_app_name("计算器"), "Calculator");
        assert_eq!(canonical_app_name("Slack"), "Slack");
    }

    #[test]
    fn system_file_panel_rejects_invalid_and_self_pids() {
        assert!(!is_system_file_panel(0));
        assert!(!is_system_file_panel(-1));
        assert!(!is_system_file_panel(std::process::id() as i32));
    }

    #[test]
    fn arrow_and_common_key_aliases_resolve_cleanly() {
        for (alias, expected) in [
            ("ArrowLeft", 123),
            ("arrow_left", 123),
            ("left-arrow", 123),
            ("leftarrow", 123),
            ("ArrowRight", 124),
            ("right_arrow", 124),
            ("ArrowDown", 125),
            ("down_arrow", 125),
            ("ArrowUp", 126),
            ("up_arrow", 126),
            ("pgup", 116),
            ("page_down", 121),
            ("spacebar", 49),
            ("ret", 36),
            ("del", 51),
            ("-", 27),
        ] {
            assert_eq!(lookup_keycode(alias), Some(expected), "alias={alias}");
        }
        assert_eq!(normalize_macos_hotkey("ArrowLeft", None), "left");
        assert_eq!(normalize_macos_hotkey("cmd+arrow_down", None), "cmd down");
        assert_eq!(normalize_macos_hotkey("↑", None), "up");
        assert_eq!(normalize_macos_hotkey("cmd -", None), "cmd -");
        assert_eq!(normalize_macos_hotkey("cmd++", None), "cmd =");
        assert_eq!(normalize_macos_hotkey("⌘+", None), "cmd =");
        assert_eq!(normalize_macos_hotkey("cmd +", None), "cmd =");
        assert_eq!(normalize_macos_hotkey("cmd+plus", None), "cmd =");
        assert_eq!(normalize_macos_hotkey("cmd+=", None), "cmd =");
        assert_eq!(
            parse_hotkey_chord("cmd++", Some("com.apple.ScreenContinuity")).unwrap(),
            (24, kCGEventFlagMaskCommand)
        );
        assert_eq!(
            parse_hotkey_chord("⌘+", Some("com.apple.ScreenContinuity")).unwrap(),
            (24, kCGEventFlagMaskCommand)
        );
        assert_eq!(
            known_bundle_id("iPhone镜像"),
            Some("com.apple.ScreenContinuity")
        );
        assert_eq!(
            known_bundle_id("iPhone 镜像"),
            Some("com.apple.ScreenContinuity")
        );
        assert_eq!(
            known_bundle_id("手机镜像"),
            Some("com.apple.ScreenContinuity")
        );
        assert_eq!(
            known_bundle_id("iPhone Mirroring"),
            Some("com.apple.ScreenContinuity")
        );
        assert_eq!(canonical_app_name("手机"), "iPhone Mirroring");
        assert_eq!(
            known_bundle_id(canonical_app_name("手机")),
            Some("com.apple.ScreenContinuity")
        );

        let ctl = InputController::new(Arc::new(AtomicBool::new(true)), None);
        assert!(ctl.press_key_sequence(&[], 40, None).is_err());
        assert_eq!(cap_key_sequence_budget(16, 400), (12, 200));
        assert_eq!(cap_key_sequence_budget(4, 45), (4, 45));
        assert_eq!(cap_key_sequence_budget(1, 500), (1, 500));
        assert!(ctl
            .press_key_sequence(&["left".into(), "down".into()], 40, None)
            .is_err());
        assert!(ctl
            .long_press(100., 100., 600, false, ActionSpeed::Fast)
            .is_err());
        assert!(ctl
            .modifier_click(100., 100., &["cmd".into()], ActionSpeed::Fast, None)
            .is_err());
        assert!(ctl.press_hotkey_hold("w", 500, None).is_err());
    }

    #[test]
    fn modifier_flag_parser_handles_symbols_aliases_and_rejects_unknown() {
        let flags = parse_modifier_flags(&["⌘+shift".into(), "opt".into()]).unwrap();
        assert_ne!(flags & kCGEventFlagMaskCommand, 0);
        assert_ne!(flags & kCGEventFlagMaskShift, 0);
        assert_ne!(flags & kCGEventFlagMaskAlternate, 0);
        assert_eq!(flags & kCGEventFlagMaskControl, 0);
        assert_eq!(parse_modifier_flags(&[]).unwrap(), 0);
        assert!(parse_modifier_flags(&["bogus".into()]).is_err());
    }

    #[test]
    fn same_app_focus_jump_stops_remaining_chunks_and_blocks_return() {
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let field_a = crate::FocusedText::synthetic(
            42,
            "AXTextField",
            Some((100., 100., 220., 30.)),
            true,
            false,
            Some(""),
            Some((0, 0)),
        );
        let field_b = crate::FocusedText::synthetic(
            42,
            "AXTextField",
            Some((100., 500., 220., 30.)),
            true,
            false,
            Some(""),
            Some((0, 0)),
        );
        let mut tracked = TrackedEditor::new(&field_a);
        let mut posted: Vec<String> = Vec::new();
        let mut sent = false;
        let err = ctl
            .type_chunks_checked(
                "abcdefghijklmnopqrstuvwxyz",
                true,
                &mut sent,
                |chunk| {
                    posted.push(String::from_utf16_lossy(chunk));
                    Ok(())
                },
                |_prefix, _retry| {
                    // Simulate focus jumping to another editable field in the SAME pid.
                    match tracked.check(&field_b) {
                        EditorCheck::Secure => Ok(ChunkFocus::Secure),
                        EditorCheck::Moved => Ok(ChunkFocus::Moved),
                        EditorCheck::Same => Ok(ChunkFocus::Same { progressed: true }),
                    }
                },
            )
            .unwrap_err();
        assert!(sent);
        assert_eq!(
            posted,
            vec!["abcdefghijklmnopqrst"],
            "remaining text must not be posted into sibling field B"
        );
        assert!(err.to_string().contains("焦点已改变"));
        // Pre-submit verification on field B must also reject Return.
        assert_eq!(tracked.check(&field_b), EditorCheck::Moved);
        // Original field A remains accepted.
        assert_eq!(tracked.check(&field_a), EditorCheck::Same);
    }

    #[test]
    fn stream_typer_stops_on_same_app_focus_jump_between_chunks_and_before_return() {
        let field_a = crate::FocusedText::synthetic(
            77,
            "AXTextField",
            Some((80., 100., 240., 28.)),
            true,
            false,
            Some(""),
            Some((0, 0)),
        );
        let field_a_copy = crate::FocusedText::synthetic(
            77,
            "AXTextField",
            Some((80., 100., 240., 28.)),
            true,
            false,
            Some("hello"),
            Some((5, 0)),
        );
        let field_b = crate::FocusedText::synthetic(
            77,
            "AXTextField",
            Some((80., 500., 240., 28.)),
            true,
            false,
            Some(""),
            Some((0, 0)),
        );
        let mut typer = StreamTyper {
            ctl: InputController::new(Arc::new(AtomicBool::new(false)), None),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            before_ax: Some((field_a, None)),
            before_pid: Some(77),
            own_pid: 1,
            frontmost_pid: Box::new(|| Some(77)),
        };
        assert!(typer
            .check_focus_with(|_| Some(crate::FocusedText::synthetic(
                field_a_copy.pid,
                &field_a_copy.role,
                field_a_copy.frame,
                field_a_copy.editable,
                field_a_copy.secure,
                field_a_copy.value.as_deref(),
                field_a_copy.selection,
            )))
            .is_ok());
        let err = typer
            .check_focus_with(|_| {
                Some(crate::FocusedText::synthetic(
                    field_b.pid,
                    &field_b.role,
                    field_b.frame,
                    field_b.editable,
                    field_b.secure,
                    field_b.value.as_deref(),
                    field_b.selection,
                ))
            })
            .unwrap_err();
        assert!(err.to_string().contains("焦点已改变"));
    }

    #[test]
    fn chord_abort_during_single_or_multi_modifier_never_posts_primary_key() {
        // 1. Shift+A aborted right as Shift is pressed -> only Shift down + Shift up, zero primary key.
        let abort = Arc::new(AtomicBool::new(false));
        let ctl = InputController::new(abort.clone(), None);
        let mut events = Vec::new();
        let err = ctl
            .execute_chord_with(kCGEventFlagMaskShift, 200, 24, 0, |step| {
                events.push(step);
                if matches!(step, ChordStep::ModDown(_, _)) {
                    abort.store(true, Ordering::Release);
                }
                Ok(())
            })
            .unwrap_err();
        assert!(err.is::<PermitRevoked>());
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], ChordStep::ModDown(56, _)));
        assert!(matches!(events[1], ChordStep::ModUp(56, _)));

        // 2. Cmd+Option+Shift+A aborted on 2nd modifier -> 3rd mod and primary never sent;
        //    mods 2 and 1 released in reverse order.
        let abort2 = Arc::new(AtomicBool::new(false));
        let ctl2 = InputController::new(abort2.clone(), None);
        let mut events2 = Vec::new();
        let mut mod_downs = 0usize;
        let err2 = ctl2
            .execute_chord_with(
                kCGEventFlagMaskCommand | kCGEventFlagMaskAlternate | kCGEventFlagMaskShift,
                200,
                24,
                0,
                |step| {
                    events2.push(step);
                    if matches!(step, ChordStep::ModDown(_, _)) {
                        mod_downs += 1;
                        if mod_downs == 2 {
                            abort2.store(true, Ordering::Release);
                        }
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(err2.is::<PermitRevoked>());
        assert_eq!(events2.len(), 4);
        assert!(matches!(events2[0], ChordStep::ModDown(55, _))); // Cmd
        assert!(matches!(events2[1], ChordStep::ModDown(58, _))); // Option
        assert!(matches!(events2[2], ChordStep::ModUp(58, _))); // Option released first
        assert!(matches!(events2[3], ChordStep::ModUp(55, _))); // Cmd released second
        assert!(!events2
            .iter()
            .any(|e| matches!(e, ChordStep::PrimaryDown(_) | ChordStep::PrimaryUp(_))));

        // 3. Abort before any modifier -> zero events posted.
        let ctl3 = InputController::new(Arc::new(AtomicBool::new(true)), None);
        let mut events3 = Vec::new();
        assert!(ctl3
            .execute_chord_with(kCGEventFlagMaskCommand, 50, 24, 0, |step| {
                events3.push(step);
                Ok(())
            })
            .is_err());
        assert!(events3.is_empty());
    }

    #[test]
    fn chord_abort_during_primary_hold_releases_primary_then_modifier_and_returns_err() {
        let abort = Arc::new(AtomicBool::new(false));
        let ctl = InputController::new(abort.clone(), None);
        let mut events = Vec::new();
        let err = ctl
            .execute_chord_with(kCGEventFlagMaskCommand, 500, 1, 0, |step| {
                events.push(step);
                if matches!(step, ChordStep::PrimaryDown(_)) {
                    abort.store(true, Ordering::Release);
                }
                Ok(())
            })
            .unwrap_err();
        assert!(err.is::<PermitRevoked>());
        assert_eq!(events.len(), 4);
        assert!(matches!(events[0], ChordStep::ModDown(55, _)));
        assert!(matches!(events[1], ChordStep::PrimaryDown(_)));
        assert!(matches!(events[2], ChordStep::PrimaryUp(_)));
        assert!(matches!(events[3], ChordStep::ModUp(55, _)));
    }

    #[test]
    fn key_sequence_validates_all_keys_and_reserved_shortcuts_atomically() {
        // Invalid second key must fail upfront before any key is dispatched.
        let err =
            validate_key_sequence(&["space".into(), "bogus_key".into()], None, 0).unwrap_err();
        assert!(err.to_string().contains("第 2 个按键"));

        // Modifier-only key or multi-primary chord rejected upfront.
        assert!(validate_key_sequence(&["left".into(), "shift".into()], None, 0).is_err());
        assert!(validate_key_sequence(&["left".into(), "cmd+a+b".into()], None, 0).is_err());

        // Overlong (> 24) and empty sequences rejected upfront.
        assert!(validate_key_sequence(&[], None, 0).is_err());
        let too_many: Vec<String> = (0..25).map(|_| "space".into()).collect();
        assert!(validate_key_sequence(&too_many, None, 0).is_err());

        // Reserved Doudive shortcut (e.g. Cmd+D registered on low 32 bits) rejected upfront.
        let reserved_cmd_d = kCGEventFlagMaskCommand;
        let err = validate_key_sequence(&["space".into(), "cmd+d".into()], None, reserved_cmd_d)
            .unwrap_err();
        assert!(err.to_string().contains("Doudive 的快捷键"));

        // Valid sequence parses cleanly.
        let ok = validate_key_sequence(&["space".into(), "left".into(), "cmd+c".into()], None, 0)
            .unwrap();
        assert_eq!(ok.len(), 3);
        assert_eq!(ok[0], (49, 0));
        assert_eq!(ok[1], (123, 0));
        assert_eq!(ok[2], (8, kCGEventFlagMaskCommand));
    }

    #[test]
    fn ascii_hardware_chord_maps_printable_ascii_and_rejects_non_ascii() {
        assert_eq!(ascii_char_to_hardware_chord('a'), Some((0, 0)));
        assert_eq!(
            ascii_char_to_hardware_chord('A'),
            Some((0, kCGEventFlagMaskShift))
        );
        assert_eq!(ascii_char_to_hardware_chord('0'), Some((29, 0)));
        assert_eq!(ascii_char_to_hardware_chord(' '), Some((49, 0)));
        assert_eq!(
            ascii_char_to_hardware_chord('?'),
            Some((44, kCGEventFlagMaskShift))
        );
        assert_eq!(
            ascii_char_to_hardware_chord('@'),
            Some((19, kCGEventFlagMaskShift))
        );
        assert_eq!(ascii_char_to_hardware_chord('谢'), None);
        assert_eq!(ascii_char_to_hardware_chord('？'), None);
    }

    #[test]
    fn spreadsheet_bundles_and_tab_keystroke_planning_work_universally() {
        assert!(is_spreadsheet_app(Some("com.apple.iWork.Numbers")));
        assert!(is_spreadsheet_app(Some("com.microsoft.Excel")));
        assert!(is_spreadsheet_app(Some("com.kingsoft.wpsoffice.mac")));
        assert!(is_spreadsheet_app(Some("org.libreoffice.script")));
        assert!(!is_spreadsheet_app(Some("com.apple.TextEdit")));
        assert!(!is_spreadsheet_app(None));

        // Tabbed TSV in a native editor (e.g. TextEdit): `\t` -> hardware Tab, `\r\n`/`\n` -> Return.
        let ops = plan_live_keystrokes("品名\t价格\r\n茅台\t1699", false);
        assert_eq!(
            ops,
            vec![
                KeystrokeOp::Unicode("品名".encode_utf16().collect()),
                KeystrokeOp::Tab,
                KeystrokeOp::Unicode("价格".encode_utf16().collect()),
                KeystrokeOp::Return,
                KeystrokeOp::Unicode("茅台".encode_utf16().collect()),
                KeystrokeOp::Tab,
                KeystrokeOp::Unicode("1699".encode_utf16().collect()),
            ]
        );

        // Tabbed text in Electron/web editor: `\t` -> hardware Tab, `\n` -> ShiftReturn.
        let web_ops = plan_live_keystrokes("col1\tcol2\nline2", true);
        assert_eq!(
            web_ops,
            vec![
                KeystrokeOp::Unicode("col1".encode_utf16().collect()),
                KeystrokeOp::Tab,
                KeystrokeOp::Unicode("col2".encode_utf16().collect()),
                KeystrokeOp::ShiftReturn,
                KeystrokeOp::Unicode("line2".encode_utf16().collect()),
            ]
        );

        // Plain non-tab text stays pure chunked Unicode with zero spurious Tab/Return ops.
        let plain_ops = plan_live_keystrokes("hello world", false);
        assert_eq!(
            plain_ops,
            vec![KeystrokeOp::Unicode("hello world".encode_utf16().collect())]
        );
    }
}

#[cfg(test)]
mod desktop_regressions {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn calculator_operator_is_a_single_key_only_in_calculator() {
        let calc = Some("com.apple.calculator");
        for spelling in ["*", "×", "multiply", "kp_multiply", "shift+8", "shift 8"] {
            let keys = ["escape", "1", "2", "3", spelling, "4", "5", "6", "="].map(String::from);
            let parsed = validate_key_sequence(&keys, calc, 0).unwrap();
            assert_eq!(
                parsed,
                vec![
                    (53, 0),
                    (18, 0),
                    (19, 0),
                    (20, 0),
                    (67, 0),
                    (21, 0),
                    (23, 0),
                    (22, 0),
                    (24, 0)
                ]
            );
        }
        for other in [None, Some("com.apple.TextEdit")] {
            assert!(parse_hotkey_chord("×", other).is_err());
            assert_eq!(
                parse_hotkey_chord("shift+8", other).unwrap(),
                (28, kCGEventFlagMaskShift)
            );
        }
        assert_ne!(parse_hotkey_chord("cmd+shift+8", calc).unwrap().0, 67);
    }

    #[test]
    fn stops_before_during_or_after_a_press_never_post_another_down() {
        for stage in ["before", "held", "up", "after"] {
            for reason in ["stop", "speech", "share"] {
                let started = Instant::now();
                let token = Arc::new(AtomicBool::new(stage == "before"));
                let other = Arc::new(AtomicBool::new(false));
                let ctl = match reason {
                    "speech" => {
                        InputController::new(other, None).with_extra_abort(Some(token.clone()))
                    }
                    "share" => InputController::new(other, None).with_policy_abort(token.clone()),
                    _ => InputController::new(token.clone(), None),
                };
                let mut steps = Vec::new();
                let mut post = |down: bool| {
                    steps.push(if down { "down" } else { "up" });
                    if (down && stage == "held") || (!down && stage == "up") {
                        token.store(true, Ordering::Release);
                    }
                    Ok(())
                };
                let initial = ctl.paired_press(2, &mut post);
                if stage == "after" {
                    token.store(true, Ordering::Release);
                }
                let next = ctl.paired_press(2, &mut post);
                let ok = match stage {
                    "before" => steps.is_empty(),
                    _ => steps == ["down", "up"],
                } && next.is_err()
                    && initial.is_ok() == (stage == "after");
                println!(
                    "DD_CASE {}",
                    serde_json::json!({
                        "id":format!("press_{reason}_{stage}"),
                        "input":match reason{"speech"=>"语音软中断","share"=>"共享授权失效",_=>"停止输入"},
                        "initial":format!("两次模拟按压，注入时机 {stage}"),
                        "trace":steps,"expected":if stage=="before"{"无按压"}else{"一次按下和一次释放，无第二次按下"},
                        "actual":format!("first_ok={} next_ok={}",initial.is_ok(),next.is_ok()),
                        "terminal":"interrupted","elapsed_us":started.elapsed().as_micros(),"ok":ok,
                        "unexpected_dispatches":steps.iter().filter(|e|**e=="down").count().saturating_sub(usize::from(stage!="before")),"recoveries":0
                    })
                );
                assert!(ok);
            }
        }
    }

    #[test]
    fn burst_stops_between_digits_on_window_change_or_takeover() {
        for mode in ["window", "takeover"] {
            let started = Instant::now();
            let token = Arc::new(AtomicBool::new(false));
            let ctl = InputController::new(token.clone(), None);
            let focus = Cell::new(true);
            let mut events = Vec::new();
            let result = ctl.send_sequence(
                vec![(18, 0), (19, 0), (20, 0)],
                15,
                || focus.get(),
                |kc, _| {
                    events.push(kc);
                    if mode == "window" {
                        focus.set(false);
                    } else {
                        token.store(true, Ordering::Release);
                    }
                    Ok(())
                },
            );
            let ok = result.is_err() && events == [18];
            println!(
                "DD_CASE {}",
                serde_json::json!({
                    "id":format!("burst_{mode}"),"input":"按 1 2 3","initial":format!("第一个键后注入 {mode}"),"trace":events,
                    "expected":"仅键码 18，余键全部中止","actual":format!("{result:?}"),"terminal":"interrupted",
                    "elapsed_us":started.elapsed().as_micros(),"ok":ok,"unexpected_dispatches":events.len().saturating_sub(1),"recoveries":0
                })
            );
            assert!(ok);
        }
    }
}
