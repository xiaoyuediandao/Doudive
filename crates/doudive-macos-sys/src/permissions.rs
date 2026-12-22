use crate::ffi;
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionKind {
    ScreenRecording,
    Accessibility,
    Microphone,
    InputMonitoring,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PermissionSnapshot {
    pub screen_recording: bool,
    pub accessibility: bool,
    pub post_events: bool,
    /// Microphone permission is checked via AVFoundation in `doudive-bridge` when GUI runs.
    pub microphone_hint_ok: bool,
}

pub fn check_screen_recording() -> bool {
    unsafe { ffi::CGPreflightScreenCaptureAccess() }
}

pub fn request_screen_recording() -> bool {
    unsafe { ffi::CGRequestScreenCaptureAccess() }
}

pub fn check_accessibility() -> bool {
    unsafe { ffi::AXIsProcessTrusted() }
}

pub fn can_post_events() -> bool {
    unsafe { ffi::CGPreflightPostEventAccess() }
}

pub fn request_post_events() -> bool {
    unsafe { ffi::CGRequestPostEventAccess() }
}

pub fn check_permissions() -> PermissionSnapshot {
    PermissionSnapshot {
        screen_recording: check_screen_recording(),
        accessibility: check_accessibility(),
        post_events: can_post_events(),
        microphone_hint_ok: true,
    }
}

/// Deep-links directly into the matching macOS Privacy & Security System Settings pane.
pub fn open_system_settings(kind: PermissionKind) {
    let url = match kind {
        PermissionKind::ScreenRecording => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        PermissionKind::Accessibility => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
        PermissionKind::Microphone => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        }
        PermissionKind::InputMonitoring => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
        }
    };
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}
