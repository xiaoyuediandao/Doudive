pub mod ax;
pub mod ffi;
pub mod input;
pub mod interrupt;
pub mod permissions;

pub use ax::{
    control_value_at, find_dropdown_option, focused_text, has_open_native_menu, hit_test,
    press_native_menu_item, AxEngine, AxSnapshot, DropdownOption, DropdownScan, FocusedText,
    HitTarget, ReadableElement, WebPage,
};
pub use input::{
    capture_display_cg, current_mouse_location, display_geometry, is_spreadsheet_app,
    is_terminal_app, list_displays, main_display_geometry, normalize_macos_hotkey, CursorSyncFn,
    InputController, StreamOpenError, StreamTypeConfig, StreamTyper, DOUDIVE_EVENT_MAGIC,
};
pub use interrupt::{HumanInterruptMonitor, InterruptCallback, InterruptReason};
pub use permissions::{
    can_post_events, check_accessibility, check_permissions, check_screen_recording,
    open_system_settings, request_post_events, request_screen_recording, PermissionKind,
    PermissionSnapshot,
};

/// System calendar date for recent-information requests. No network or shell.
pub fn local_date() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
        if libc::localtime_r(&now, tm.as_mut_ptr()).is_null() {
            return String::new();
        }
        let tm = tm.assume_init();
        format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        )
    }
}

/// Timestamp labels only. No payloads from the desktop or the microphone.
/// The signed fixture uses the same clock for trusted pointer events.
#[cfg(feature = "desktop-check")]
pub fn control_stamp(stage: &'static str) {
    eprintln!(
        "CONTROL {stage} at_us={}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
    );
}
