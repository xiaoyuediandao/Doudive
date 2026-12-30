mod preview;
pub use preview::{LocalPreview, PreviewResult};
mod text;
use doudive_config::SecretKey;
use doudive_vision::DisplayGeometry;
use libc::{c_char, c_void};
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
pub use text::{
    marker_text, may_review_qualifier, menu_text, product_text, same_mandarin_reading, screen_text,
    ScreenLine,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct RawCallbacks {
    on_frame_bgra: extern "C" fn(*const u8, u32, u32, u32, u32, f64, f64, f64, f64, f64),
    on_frame_unchanged: extern "C" fn(),
    on_audio_pcm: extern "C" fn(*const f32, u32),
    on_clip_ready: extern "C" fn(*const u8, u32),
    on_brief_action: extern "C" fn(*const c_char),
    on_text_submit: extern "C" fn(*const c_char),
    on_editor_focus: extern "C" fn(bool),
    on_stop_clicked: extern "C" fn(),
    on_toggle_voice: extern "C" fn(bool),
    on_cycle_mode: extern "C" fn(),
    on_clear_memory: extern "C" fn(),
    on_clear_annotations: extern "C" fn(),
    on_test_connection: extern "C" fn(),
    on_confirm_decision: extern "C" fn(u64, bool),
    on_settings_json: extern "C" fn(*const c_char),
    on_memory_json: extern "C" fn(*const c_char),
    on_save_api_key: extern "C" fn(*const c_char),
    on_save_realtime_key: extern "C" fn(*const c_char),
    on_save_openai_key: extern "C" fn(*const c_char),
    on_save_gemini_key: extern "C" fn(*const c_char),
    on_open_permission: extern "C" fn(i32),
    on_refresh_permissions: extern "C" fn(),
    on_capture_stopped: extern "C" fn(),
    on_voice_report: extern "C" fn(bool),
    on_ui_ready: extern "C" fn(),
    on_canvas_feedback: extern "C" fn(*const c_char),
}

extern "C" {
    fn doudive_bridge_init(callbacks: RawCallbacks);
    fn doudive_app_run();
    fn doudive_app_quit();
    fn doudive_request_stop();
    fn doudive_capture_start(display_id: u32) -> bool;
    fn doudive_capture_stop();
    fn doudive_capture_interaction(entering: bool);
    fn doudive_clip_start() -> bool;
    fn doudive_clip_stop();
    fn doudive_other_mic_inputs(active: *mut u32, capacity: u32) -> i32;
    fn doudive_mic_stats_enable(enable: bool);
    fn doudive_mic_stats(out: *mut MicStats);
    fn doudive_ui_voice_report(active: bool, media: bool);
    fn doudive_ui_voice_meter(db: i32, samples: u32, seconds_left: u32);
    fn doudive_ui_export_voice_report(
        bytes: *const u8,
        length: usize,
        log_path: *const c_char,
        media: bool,
    );
    fn doudive_ui_mic_ready();
    fn doudive_audio_prepare_idle() -> bool;
    fn doudive_audio_start() -> bool;
    fn doudive_audio_stop();
    fn doudive_encode_aac(samples: *const i16, count: u32, output: *mut u8, capacity: u32) -> u32;
    fn doudive_opus_enc_create(bitrate_bps: u32) -> *mut c_void;
    fn doudive_opus_enc_encode(
        encoder: *mut c_void,
        pcm16k_320: *const f32,
        output: *mut u8,
        capacity: u32,
    ) -> u32;
    fn doudive_opus_enc_destroy(encoder: *mut c_void);
    fn doudive_h264_enc_create(width: u32, height: u32, bitrate_bps: u32) -> *mut c_void;
    fn doudive_h264_enc_encode_bgra(
        encoder: *mut c_void,
        bgra: *const u8,
        src_width: u32,
        src_height: u32,
        src_bytes_per_row: u32,
        force_keyframe: bool,
        output: *mut u8,
        capacity: u32,
        out_is_keyframe: *mut bool,
    ) -> u32;
    fn doudive_h264_enc_destroy(encoder: *mut c_void);
    fn doudive_mic_permission_status() -> i32;
    fn doudive_mic_request_permission();
    fn doudive_tts_play_bytes(bytes: *const u8, len: usize) -> bool;
    fn doudive_tts_stop();
    fn doudive_audio_play_cue(cue_kind: i32);
    fn doudive_resume_browser(bundle: *const c_char) -> bool;
    fn doudive_return_to_native(pid: i32, from: i32) -> bool;
    fn doudive_running_native_pid(name: *const c_char) -> i32;
    fn doudive_system_app_name(name: *const c_char, buf: *mut c_char, buf_len: usize) -> bool;
    fn doudive_app_mentions(goal: *const c_char, buf: *mut c_char, buf_len: usize) -> bool;
    fn doudive_native_container(pid: i32, location: *const c_char) -> bool;
    fn doudive_frontmost_bundle_id(buf: *mut c_char, buf_len: usize) -> bool;
    fn doudive_frontmost_app_info(
        out_pid: *mut i32,
        name_buf: *mut c_char,
        name_len: usize,
    ) -> bool;
    fn doudive_running_apps_summary(buf: *mut c_char, buf_len: usize) -> bool;
    fn doudive_open_or_activate_app(
        query: *const c_char,
        out_pid: *mut i32,
        out_name: *mut c_char,
        out_name_len: usize,
    ) -> bool;
    fn doudive_suggest_similar_apps(query: *const c_char, buf: *mut c_char, buf_len: usize)
        -> bool;
    fn doudive_activate_window_at(
        lx: f64,
        ly: f64,
        out_switched: *mut bool,
        bundle_buf: *mut c_char,
        bundle_len: usize,
    ) -> bool;
    fn doudive_frontmost_window_rect(
        out_x: *mut f64,
        out_y: *mut f64,
        out_w: *mut f64,
        out_h: *mut f64,
    ) -> bool;
    fn doudive_frontmost_window_id() -> u32;
    fn doudive_screen_has_sensitive_window() -> bool;
    fn doudive_mouse_location(out_lx: *mut f64, out_ly: *mut f64) -> bool;
    fn doudive_clipboard_stage_paste(text: *const c_char) -> bool;
    fn doudive_clipboard_stage_paste_ttl(text: *const c_char, restore_delay_secs: f64) -> bool;
    fn doudive_clipboard_state(out_kind: *mut i32) -> i64;
    fn doudive_trigger_menu_cmd(pid: i32, cmd_char: c_char) -> bool;
    fn doudive_ime_select_ascii() -> *mut c_void;
    fn doudive_ime_restore(prev_source: *mut c_void);
    fn doudive_period_sub_guard_begin() -> bool;
    fn doudive_period_sub_guard_end(prev_enabled: bool);
    fn doudive_ui_return_keyboard_to_target();
    fn doudive_app_prefers_keystrokes(pid: i32) -> bool;

    fn doudive_ui_toggle_pill();
    fn doudive_pill_pass_through(enabled: bool);
    fn doudive_pill_avoid(x: f64, y: f64) -> bool;
    fn doudive_ui_set_task_caption(caption: *const c_char);
    fn doudive_ui_set_voice_route(route: *const c_char, sharing: bool);
    fn doudive_ui_set_status(state_code: i32, status_text: *const c_char);
    fn doudive_ui_set_voice_progress(characters: u32, ended: bool);
    fn doudive_ui_voice_stage(stage: u32);
    fn doudive_registered_shortcuts() -> u64;
    fn doudive_ui_set_held(paused: bool);
    fn doudive_ui_set_waiting(message: *const c_char);
    fn doudive_ui_voice_input(phase: u32, characters: u32);
    fn doudive_ui_set_voice_mode(voice_mode: bool);
    fn doudive_ui_set_mode_label(mode_short_label: *const c_char);
    fn doudive_ui_set_model_label(model_id: *const c_char);
    fn doudive_ui_set_waveform(bars16: *const f32);
    fn doudive_ui_set_telemetry(telemetry_line: *const c_char);
    fn doudive_ui_append_log(line: *const c_char);
    fn doudive_ui_answer(text: *const c_char);
    fn doudive_ui_present_brief(snapshot_json: *const c_char);
    fn doudive_ui_clear_session(new_session_gen: u64);
    fn doudive_ui_sync_settings_json(settings_json: *const c_char);
    fn doudive_ui_set_permissions(screen_ok: bool, ax_ok: bool, mic_ok: bool, monitor: bool);
    fn doudive_ui_show_confirm(
        title: *const c_char,
        detail: *const c_char,
        risk_pct: f64,
        countdown_secs: i32,
        request_id: u64,
    );
    fn doudive_ui_hide_confirm();

    fn doudive_overlay_move_cursor(lx: f64, ly: f64, visible: bool);
    fn doudive_overlay_click_ripple(lx: f64, ly: f64);
    fn doudive_overlay_add_circle(lx: f64, ly: f64, radius: f64, label: *const c_char) -> u64;
    fn doudive_overlay_add_box(
        lx1: f64,
        ly1: f64,
        lx2: f64,
        ly2: f64,
        label: *const c_char,
        dashed_dry_run: bool,
    ) -> u64;
    fn doudive_overlay_add_arrow(
        lx1: f64,
        ly1: f64,
        lx2: f64,
        ly2: f64,
        label: *const c_char,
    ) -> u64;
    fn doudive_overlay_add_callout(
        lx1: f64,
        ly1: f64,
        lx2: f64,
        ly2: f64,
        style: i32,
        step_number: i32,
        spotlight: bool,
        tip: *const c_char,
    ) -> u64;
    fn doudive_overlay_add_spotlight(
        lx1: f64,
        ly1: f64,
        lx2: f64,
        ly2: f64,
        label: *const c_char,
    ) -> u64;
    fn doudive_annotation_mounted(receipt: u64) -> bool;
    fn doudive_brief_mounted(session_gen: u64, display_rev: u64) -> bool;
    fn doudive_visible_marker() -> u64;
    fn doudive_overlay_point(
        epoch: u64,
        l: f64,
        t: f64,
        r: f64,
        b: f64,
        style: i32,
        text: *const c_char,
        rects: *const f64,
        count: i32,
        red_arrow: bool,
    );
    fn doudive_overlay_tip(text: *const c_char);
    fn doudive_overlay_add_note(lx: f64, ly: f64, text: *const c_char) -> u64;
    fn doudive_overlay_set_theme(
        bg_hex: *const c_char,
        text_hex: *const c_char,
        accent_hex: *const c_char,
    );
    fn doudive_overlay_flash_border();
    fn doudive_overlay_clear();
    fn doudive_skydive_canvas_apply_json(json_utf8: *const c_char) -> u64;
    fn doudive_skydive_canvas_retract(group_id: *const c_char);
    fn doudive_skydive_canvas_clear();
    fn doudive_skydive_canvas_mounted(receipt: u64) -> bool;
    fn doudive_ink_apply_json(json_utf8: *const c_char) -> u64;
    fn doudive_ink_clear();
    fn doudive_ink_set_interactive(enabled: bool);
    fn doudive_canvas_window_apply_json(
        json_utf8: *const c_char,
        out_buf: *mut c_char,
        out_len: usize,
    ) -> bool;
    fn doudive_camera_stage_apply_json(
        json_utf8: *const c_char,
        out_buf: *mut c_char,
        out_len: usize,
    ) -> bool;
    fn doudive_agent_cursor_point(lx: f64, ly: f64, angle_deg: f64, visible: bool);
    fn doudive_agent_cursor_hide();
    fn doudive_click_pill_show(
        lx: f64,
        ly: f64,
        title: *const c_char,
        detail: *const c_char,
        countdown_secs: i32,
        request_id: u64,
    );
    fn doudive_click_pill_hide();
}

#[derive(Debug, Clone)]
pub enum BridgeEvent {
    FrameBgra {
        bgra: Vec<u8>,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        geometry: DisplayGeometry,
    },
    /// Zero-copy notification from ScreenCaptureKit that the screen pixels did not change.
    FrameUnchanged,
    AudioPcm(Vec<f32>),
    ClipReady(Option<Vec<u8>>),
    BriefAction(String),
    TextSubmit(String),
    EditorFocus(bool),
    StopClicked,
    ToggleVoice(bool),
    StartVoiceReport(bool),
    CycleMode,
    ClearMemory,
    ClearAnnotations,
    TestConnection,
    ConfirmDecision {
        id: u64,
        approved: bool,
    },
    SettingsPatchJson(String),
    MemoryActionJson(String),
    SaveApiKey(SecretKey),
    SaveRealtimeKey(SecretKey),
    SaveOpenAiKey(SecretKey),
    SaveGeminiKey(SecretKey),
    OpenPermission(i32),
    RefreshPermissions,
    UiReady,
    CaptureStopped,
    CanvasFeedback(String),
}

#[derive(Debug, Clone, Copy)]
pub enum PillStatusCode {
    Idle = 0,
    Listening = 1,
    Thinking = 2,
    Executing = 3,
    Guiding = 4,
    Confirming = 5,
}

type EventHandler = Box<dyn Fn(BridgeEvent) + Send + Sync>;

static HANDLER: OnceLock<EventHandler> = OnceLock::new();
static CAPTURING: AtomicBool = AtomicBool::new(false);

fn emit(ev: BridgeEvent) {
    // Audio, screen capture and AppKit may re-enter one another. Never hold a
    // global callback lock while starting/stopping AVAudioEngine.
    if let Some(cb) = HANDLER.get() {
        cb(ev);
    }
}

extern "C" fn cb_frame(
    bgra: *const u8,
    width: u32,
    height: u32,
    bpr: u32,
    display_id: u32,
    ox: f64,
    oy: f64,
    lw: f64,
    lh: f64,
    scale: f64,
) {
    if !CAPTURING.load(Ordering::Acquire) || bgra.is_null() || width == 0 || height == 0 || bpr == 0
    {
        return;
    }
    let len = (bpr as usize).saturating_mul(height as usize);
    let slice = unsafe { std::slice::from_raw_parts(bgra, len) };
    emit(BridgeEvent::FrameBgra {
        bgra: slice.to_vec(),
        width,
        height,
        bytes_per_row: bpr,
        geometry: DisplayGeometry {
            display_id,
            origin_x: ox,
            origin_y: oy,
            logical_width: lw,
            logical_height: lh,
            scale_factor: scale,
        },
    });
}

extern "C" fn cb_frame_unchanged() {
    if !CAPTURING.load(Ordering::Acquire) {
        return;
    }
    emit(BridgeEvent::FrameUnchanged);
}

// The UI can cancel while the driver is opening. Only the first nonempty
// converted block may change "opening" into "listening".
static FIRST_MIC_PACKET: AtomicBool = AtomicBool::new(false);

extern "C" fn cb_audio(samples: *const f32, count: u32) {
    if samples.is_null() || count == 0 {
        return;
    }
    if FIRST_MIC_PACKET.load(Ordering::Acquire) && FIRST_MIC_PACKET.swap(false, Ordering::AcqRel) {
        unsafe { doudive_ui_mic_ready() };
    }
    let slice = unsafe { std::slice::from_raw_parts(samples, count as usize) };
    emit(BridgeEvent::AudioPcm(slice.to_vec()));
}

extern "C" fn cb_clip(mp4: *const u8, len: u32) {
    if mp4.is_null() || len == 0 {
        emit(BridgeEvent::ClipReady(None));
    } else {
        let slice = unsafe { std::slice::from_raw_parts(mp4, len as usize) };
        emit(BridgeEvent::ClipReady(Some(slice.to_vec())));
    }
}

fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
}

extern "C" fn cb_brief(s: *const c_char) {
    emit(BridgeEvent::BriefAction(cstr_to_string(s)));
}
extern "C" fn cb_text(s: *const c_char) {
    emit(BridgeEvent::TextSubmit(cstr_to_string(s)));
}
extern "C" fn cb_focus(editing: bool) {
    emit(BridgeEvent::EditorFocus(editing));
}
extern "C" fn cb_stop() {
    emit(BridgeEvent::StopClicked);
}
extern "C" fn cb_voice(active: bool) {
    emit(BridgeEvent::ToggleVoice(active));
}
extern "C" fn cb_voice_report(media: bool) {
    emit(BridgeEvent::StartVoiceReport(media));
}
extern "C" fn cb_cycle_mode() {
    emit(BridgeEvent::CycleMode);
}
extern "C" fn cb_clear_mem() {
    emit(BridgeEvent::ClearMemory);
}
extern "C" fn cb_clear_ann() {
    emit(BridgeEvent::ClearAnnotations);
}
extern "C" fn cb_test_conn() {
    emit(BridgeEvent::TestConnection);
}
extern "C" fn cb_confirm(id: u64, approved: bool) {
    emit(BridgeEvent::ConfirmDecision { id, approved });
}
extern "C" fn cb_settings(s: *const c_char) {
    emit(BridgeEvent::SettingsPatchJson(cstr_to_string(s)));
}
extern "C" fn cb_memory(s: *const c_char) {
    emit(BridgeEvent::MemoryActionJson(cstr_to_string(s)));
}
extern "C" fn cb_save_key(s: *const c_char) {
    emit(BridgeEvent::SaveApiKey(SecretKey::new(cstr_to_string(s))));
}
extern "C" fn cb_realtime_key(s: *const c_char) {
    emit(BridgeEvent::SaveRealtimeKey(SecretKey::new(
        cstr_to_string(s),
    )));
}
extern "C" fn cb_openai_key(s: *const c_char) {
    emit(BridgeEvent::SaveOpenAiKey(SecretKey::new(cstr_to_string(
        s,
    ))));
}
extern "C" fn cb_gemini_key(s: *const c_char) {
    emit(BridgeEvent::SaveGeminiKey(SecretKey::new(cstr_to_string(
        s,
    ))));
}
extern "C" fn cb_open_perm(kind: i32) {
    emit(BridgeEvent::OpenPermission(kind));
}
extern "C" fn cb_capture_stopped() {
    CAPTURING.store(false, Ordering::Release);
    emit(BridgeEvent::CaptureStopped);
}
extern "C" fn cb_ui_ready() {
    emit(BridgeEvent::UiReady);
}
extern "C" fn cb_canvas_feedback(s: *const c_char) {
    emit(BridgeEvent::CanvasFeedback(cstr_to_string(s)));
}
extern "C" fn cb_refresh_perm() {
    emit(BridgeEvent::RefreshPermissions);
}

pub fn init_bridge<F>(handler: F)
where
    F: Fn(BridgeEvent) + Send + Sync + 'static,
{
    assert!(
        HANDLER.set(Box::new(handler)).is_ok(),
        "duplicate bridge registration"
    );

    let raw = RawCallbacks {
        on_frame_bgra: cb_frame,
        on_frame_unchanged: cb_frame_unchanged,
        on_audio_pcm: cb_audio,
        on_clip_ready: cb_clip,
        on_brief_action: cb_brief,
        on_text_submit: cb_text,
        on_editor_focus: cb_focus,
        on_stop_clicked: cb_stop,
        on_toggle_voice: cb_voice,
        on_cycle_mode: cb_cycle_mode,
        on_clear_memory: cb_clear_mem,
        on_clear_annotations: cb_clear_ann,
        on_test_connection: cb_test_conn,
        on_confirm_decision: cb_confirm,
        on_settings_json: cb_settings,
        on_memory_json: cb_memory,
        on_save_api_key: cb_save_key,
        on_save_realtime_key: cb_realtime_key,
        on_save_openai_key: cb_openai_key,
        on_save_gemini_key: cb_gemini_key,
        on_open_permission: cb_open_perm,
        on_refresh_permissions: cb_refresh_perm,
        on_capture_stopped: cb_capture_stopped,
        on_voice_report: cb_voice_report,
        on_ui_ready: cb_ui_ready,
        on_canvas_feedback: cb_canvas_feedback,
    };
    unsafe { doudive_bridge_init(raw) };
}

pub fn run_cocoa_app() {
    unsafe { doudive_app_run() };
}

pub fn request_stop() {
    unsafe { doudive_request_stop() }
}

pub fn quit_app() {
    unsafe { doudive_app_quit() };
}

/// Raise the existing stream's local update ceiling while speaking or
/// controlling the desktop. Cancellation and task replacement release
/// independent leases. A lease by itself never starts screen capture.
#[must_use]
pub struct InteractionRate(());
impl InteractionRate {
    pub fn request() -> Self {
        unsafe { doudive_capture_interaction(true) };
        Self(())
    }
}
impl Drop for InteractionRate {
    fn drop(&mut self) {
        unsafe { doudive_capture_interaction(false) }
    }
}

/// Driver 1 is AVAudioEngine, 2 is AudioQueue. No device ID or name crosses
/// the bridge. Device kind is none, built-in, Bluetooth, USB, virtual,
/// aggregate or other (0..=6). Unsupported HAL properties return -1.
#[repr(C)]
#[derive(Default, serde::Serialize)]
pub struct MicStats {
    driver: i32,
    sink_rate: i32,
    sink_channels: i32,
    sink_status: i32,
    queue_status: i32,
    device_kind: i32,
    device_rate: i32,
    device_alive: i32,
    device_mute: i32,
    device_gain: i32,
    device_changed: i32,
    callbacks: u32,
    input_frames: u32,
    dropped: u32,
    conversion_errors: u32,
    macos_major: u32,
    macos_minor: u32,
    macos_patch: u32,
}

pub fn mic_stats() -> MicStats {
    let mut stats = MicStats::default();
    unsafe { doudive_mic_stats(&mut stats) };
    stats
}

pub fn voice_report(active: bool, media: bool) {
    unsafe {
        doudive_mic_stats_enable(active);
        doudive_ui_voice_report(active, media);
    }
}

pub fn voice_meter(db: i32, samples: u32, seconds_left: u32) {
    unsafe { doudive_ui_voice_meter(db, samples, seconds_left) }
}

pub fn export_voice_report(bytes: &[u8], log: Option<&std::path::Path>, media: bool) {
    let path = log
        .and_then(|p| CString::new(p.as_os_str().as_encoded_bytes()).ok())
        .unwrap_or_default();
    // Cocoa copies both arguments before scheduling the panel.
    unsafe { doudive_ui_export_voice_report(bytes.as_ptr(), bytes.len(), path.as_ptr(), media) }
}

pub fn start_screen_capture(display_id: u32) -> bool {
    CAPTURING.store(true, Ordering::Release);
    let ok = unsafe { doudive_capture_start(display_id) };
    if !ok {
        CAPTURING.store(false, Ordering::Release);
    }
    ok
}

pub fn stop_screen_capture() {
    CAPTURING.store(false, Ordering::Release);
    unsafe { doudive_capture_stop() };
}

/// Encode one finished, bounded voice clip. Never used on the streaming path.
/// Fail closed on unsupported codecs, incomplete PCM, or a larger payload.
pub fn encode_aac_16k_mono(samples: &[i16]) -> Option<Vec<u8>> {
    if !(16_000..=doudive_config::MAX_REVIEW_SECONDS * 16_000).contains(&samples.len()) {
        return None;
    }
    let mut out = vec![0; std::mem::size_of_val(samples)];
    // SAFETY: exclusive writable output and immutable PCM remain live until
    // the synchronous converter returns. Neither allocation escapes.
    let n = unsafe {
        doudive_encode_aac(
            samples.as_ptr(),
            samples.len() as u32,
            out.as_mut_ptr(),
            out.len() as u32,
        )
    } as usize;
    if n == 0 || n >= out.len() {
        return None;
    }
    out.truncate(n);
    Some(out)
}

/// Persistent streaming 16 kHz mono 20 ms Opus encoder backed by macOS AudioToolbox
/// (`kAudioFormatOpus`) for WebRTC UDP voice uplink. AudioConverter's band-limited resampler
/// lifts 16 kHz input to Opus' 48 kHz internally. Zero external C/C++ codec dependencies.
pub struct OpusStreamEncoder {
    raw: *mut c_void,
    out_buf: [u8; 1500],
}

// SAFETY: `DDOpusEncoder` wraps an exclusive `AudioConverterRef` owned by a single task at a time.
unsafe impl Send for OpusStreamEncoder {}

impl OpusStreamEncoder {
    pub fn new(bitrate_bps: u32) -> Option<Self> {
        let raw = unsafe { doudive_opus_enc_create(bitrate_bps) };
        if raw.is_null() {
            return None;
        }
        Some(Self {
            raw,
            out_buf: [0u8; 1500],
        })
    }

    /// Encodes one 20 ms 16 kHz mono frame (`320` f32 samples) into a single RFC 6716 Opus packet.
    /// The first call may return `None` while the internal resampler primes.
    pub fn encode_16k_frame_20ms(&mut self, pcm16k_320: &[f32]) -> Option<Vec<u8>> {
        if pcm16k_320.len() != 320 {
            return None;
        }
        let n = unsafe {
            doudive_opus_enc_encode(
                self.raw,
                pcm16k_320.as_ptr(),
                self.out_buf.as_mut_ptr(),
                self.out_buf.len() as u32,
            )
        } as usize;
        if n == 0 || n > self.out_buf.len() {
            return None;
        }
        Some(self.out_buf[..n].to_vec())
    }
}

impl Drop for OpusStreamEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { doudive_opus_enc_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

/// Real-time hardware H.264 Annex-B encoder backed by macOS VideoToolbox (Baseline, zero B-frames).
/// Prepends SPS/PPS automatically on IDR keyframes for WebRTC RTP packetization.
pub struct H264StreamEncoder {
    raw: *mut c_void,
    width: u32,
    height: u32,
    out_buf: Vec<u8>,
}

// SAFETY: `DDH264Encoder` wraps an exclusive `VTCompressionSessionRef` accessed serially by owner.
unsafe impl Send for H264StreamEncoder {}

impl H264StreamEncoder {
    pub fn new(width: u32, height: u32, bitrate_bps: u32) -> Option<Self> {
        let w = width.clamp(64, 1920) & !1;
        let h = height.clamp(64, 1200) & !1;
        let raw = unsafe { doudive_h264_enc_create(w, h, bitrate_bps) };
        if raw.is_null() {
            return None;
        }
        Some(Self {
            raw,
            width: w,
            height: h,
            out_buf: vec![0u8; 512 * 1024],
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Encodes one BGRA frame into an H.264 Annex-B access unit, returning `(annex_b_bytes, is_keyframe)`.
    pub fn encode_bgra(
        &mut self,
        bgra: &[u8],
        src_width: u32,
        src_height: u32,
        src_bytes_per_row: u32,
        force_keyframe: bool,
    ) -> Option<(Vec<u8>, bool)> {
        if src_width == 0 || src_height == 0 || src_bytes_per_row < src_width.saturating_mul(4) {
            return None;
        }
        let needed = (src_bytes_per_row as usize).saturating_mul(src_height as usize);
        if bgra.len() < needed {
            return None;
        }
        let mut is_keyframe = false;
        let n = unsafe {
            doudive_h264_enc_encode_bgra(
                self.raw,
                bgra.as_ptr(),
                src_width,
                src_height,
                src_bytes_per_row,
                force_keyframe,
                self.out_buf.as_mut_ptr(),
                self.out_buf.len() as u32,
                &mut is_keyframe,
            )
        } as usize;
        if n == 0 || n > self.out_buf.len() {
            return None;
        }
        Some((self.out_buf[..n].to_vec(), is_keyframe))
    }
}

impl Drop for H264StreamEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { doudive_h264_enc_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

pub fn start_video_audio_clip() -> bool {
    unsafe { doudive_clip_start() }
}

pub fn stop_video_audio_clip() {
    unsafe { doudive_clip_stop() };
}

/// Ephemeral identifiers only. Never log these or provide them to a model.
pub fn other_mic_inputs() -> Option<Vec<u32>> {
    let mut ids = [0u32; 32];
    let count = unsafe { doudive_other_mic_inputs(ids.as_mut_ptr(), ids.len() as u32) };
    ids.get(..usize::try_from(count).ok()?).map(<[u32]>::to_vec)
}

/// Allocate the echo cancellation graph without requesting authorization or
/// starting the device. Only for an already authorized, idle built-in route.
pub fn prepare_idle_mic() -> bool {
    unsafe { doudive_audio_prepare_idle() }
}

pub fn start_mic_capture() -> bool {
    FIRST_MIC_PACKET.store(true, Ordering::Release);
    let started = unsafe { doudive_audio_start() };
    if !started {
        FIRST_MIC_PACKET.store(false, Ordering::Release);
    }
    started
}

pub fn stop_mic_capture() {
    FIRST_MIC_PACKET.store(false, Ordering::Release);
    unsafe { doudive_audio_stop() };
}

pub fn request_mic_permission() {
    unsafe {
        if doudive_mic_permission_status() == 0 {
            doudive_mic_request_permission();
        }
    }
}

pub fn mic_permission_granted() -> bool {
    unsafe { doudive_mic_permission_status() == 2 }
}

/// Plays synthesized TTS audio bytes (MP3/AAC/WAV) asynchronously via `AVAudioPlayer`.
pub fn tts_play_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    unsafe { doudive_tts_play_bytes(bytes.as_ptr(), bytes.len()) }
}

/// Immediately silences any active TTS reply playback (barge-in on speech or stop).
pub fn tts_stop() {
    unsafe { doudive_tts_stop() };
}

/// Activate a single already running browser without opening a URL.
pub fn resume_browser(bundle: Option<&str>) -> bool {
    let Ok(id) = CString::new(bundle.unwrap_or_default()) else {
        return false;
    };
    unsafe { doudive_resume_browser(id.as_ptr()) }
}

/// Request activation only. The caller has to revalidate the retained AX
/// window before accepting a resume, even on a successful return.
pub fn return_to_native(pid: i32, from: i32) -> bool {
    pid > 0 && from > 0 && pid != from && unsafe { doudive_return_to_native(pid, from) }
}

/// A local identity for one unambiguous, already running native bundle.
/// Never return paths or an inventory to a caller.
pub fn running_native_pid(name: &str) -> Option<i32> {
    let name = CString::new(name).ok()?;
    let pid = unsafe { doudive_running_native_pid(name.as_ptr()) };
    (pid > 0).then_some(pid)
}

pub fn system_app_name(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    let mut buf = [0u8; 512];
    let ok = unsafe { doudive_system_app_name(name.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    ok.then(|| {
        unsafe { CStr::from_ptr(buf.as_ptr().cast()) }
            .to_string_lossy()
            .into_owned()
    })
}

/// Local planning hints. A mention alone does not authorize an app launch.
pub fn app_mentions(goal: &str) -> Vec<String> {
    let Ok(text) = CString::new(goal) else {
        return vec![];
    };
    let mut buf = [0u8; 4096];
    if !unsafe { doudive_app_mentions(text.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) } {
        return vec![];
    }
    let bytes = unsafe { CStr::from_ptr(buf.as_ptr().cast()) }.to_bytes();
    serde_json::from_slice::<Vec<String>>(bytes)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| !v.is_empty() && goal.contains(v))
        .collect()
}

pub fn native_container(pid: i32, location: &str) -> bool {
    let Ok(url) = CString::new(location) else {
        return false;
    };
    pid > 0 && unsafe { doudive_native_container(pid, url.as_ptr()) }
}

pub fn frontmost_bundle_id() -> Option<String> {
    let mut buf = [0u8; 256];
    let ok = unsafe { doudive_frontmost_bundle_id(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if ok {
        let s = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
            .to_string_lossy()
            .into_owned();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

pub fn frontmost_app_info() -> Option<(i32, String)> {
    let mut pid: i32 = 0;
    let mut buf = [0u8; 256];
    let ok =
        unsafe { doudive_frontmost_app_info(&mut pid, buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if ok && pid > 0 {
        let s = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
            .to_string_lossy()
            .into_owned();
        Some((pid, s))
    } else {
        None
    }
}

/// Compact summary of regular running macOS applications (foreground / visible / background)
/// so the vision model knows about apps on other Spaces or behind the active window.
pub fn running_apps_summary() -> Option<String> {
    let mut buf = [0u8; 2048];
    let ok = unsafe { doudive_running_apps_summary(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if !ok {
        return None;
    }
    let s = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .into_owned();
    (!s.is_empty()).then_some(s)
}

/// Resolves and opens/activates any running or installed macOS application by localized name,
/// bundle name, or bundle identifier tail (e.g. "Codex" -> ChatGPT / `com.openai.codex`,
/// "微信" -> WeChat, "豆包" -> Doubao), un-hiding and un-minimizing its window.
pub fn open_or_activate_app(query: &str) -> Option<(i32, String)> {
    let c_query = CString::new(query.trim()).ok()?;
    let mut pid: i32 = 0;
    let mut buf = [0u8; 256];
    let ok = unsafe {
        doudive_open_or_activate_app(
            c_query.as_ptr(),
            &mut pid,
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
        )
    };
    if !ok {
        return None;
    }
    let name = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .into_owned();
    Some((pid, name))
}

/// Suggests up to 5 closest installed macOS app names (by Pinyin / ASCII similarity) so the model
/// can self-correct ASR typos when `open_app` cannot locate a literal match.
pub fn suggest_similar_apps(query: &str) -> Option<String> {
    let c_query = CString::new(query.trim()).ok()?;
    let mut buf = [0u8; 512];
    let ok = unsafe {
        doudive_suggest_similar_apps(c_query.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len())
    };
    if !ok {
        return None;
    }
    let s = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .into_owned();
    (!s.is_empty()).then_some(s)
}

/// Identifies the topmost normal window under `(lx, ly)`, activates its owner application if it is
/// not already frontmost, and returns `(switched_focus, bundle_id)`.
pub fn activate_window_at(lx: f64, ly: f64) -> Option<(bool, String)> {
    let mut switched = false;
    let mut buf = [0u8; 256];
    let ok = unsafe {
        doudive_activate_window_at(
            lx,
            ly,
            &mut switched,
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
        )
    };
    if !ok {
        return None;
    }
    let bundle = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .into_owned();
    Some((switched, bundle))
}

/// Returns the topmost normal visible window bounds `(x, y, w, h)` in macOS global logical points
/// for the current frontmost non-self application.
pub fn frontmost_window_rect() -> Option<(f64, f64, f64, f64)> {
    let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
    let ok = unsafe { doudive_frontmost_window_rect(&mut x, &mut y, &mut w, &mut h) };
    if ok && w > 0.0 && h > 0.0 {
        Some((x, y, w, h))
    } else {
        None
    }
}

/// Returns the macOS `CGWindowID` (`kCGWindowNumber`) of the frontmost normal visible window
/// belonging to the frontmost non-self application, distinguishing multiple windows of one app.
pub fn frontmost_window_id() -> Option<u32> {
    let wid = unsafe { doudive_frontmost_window_id() };
    (wid > 0).then_some(wid)
}

/// Returns `true` if ANY visible normal window on screen belongs to Keychain Access, System
/// Passwords, 1Password, Bitwarden, or KeePass (including side-by-side non-frontmost windows).
pub fn screen_has_sensitive_window() -> bool {
    unsafe { doudive_screen_has_sensitive_window() }
}

/// Returns the user's live mouse cursor position `(lx, ly)` in macOS global top-left logical points.
pub fn mouse_location() -> Option<(f64, f64)> {
    let (mut lx, mut ly) = (0.0, 0.0);
    let ok = unsafe { doudive_mouse_location(&mut lx, &mut ly) };
    ok.then_some((lx, ly))
}

/// Temporarily stages UTF-8 text on the general pasteboard for a `Cmd+V` paste (e.g. iPhone
/// Mirroring Universal Clipboard) and restores the previous pasteboard contents 6.0s later.
pub fn stage_clipboard_for_paste(text: &str) -> bool {
    let Ok(c_text) = CString::new(text) else {
        return false;
    };
    unsafe { doudive_clipboard_stage_paste(c_text.as_ptr()) }
}

/// Temporarily stages UTF-8 text on the general pasteboard with a custom restore delay (seconds).
pub fn stage_clipboard_for_paste_ttl(text: &str, restore_delay_secs: f64) -> bool {
    let Ok(c_text) = CString::new(text) else {
        return false;
    };
    unsafe { doudive_clipboard_stage_paste_ttl(c_text.as_ptr(), restore_delay_secs) }
}

/// Yields keyboard focus & NSApp activation cleanly back from Doudive to the target application.
pub fn return_keyboard_to_target() {
    unsafe { doudive_ui_return_keyboard_to_target() }
}

/// Coarse privacy-safe pasteboard content classification (never exposes clipboard plaintext).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardKind {
    Empty,
    Text,
    ImageOnly,
    Other,
}

impl ClipboardKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "空",
            Self::Text => "纯文本",
            Self::ImageOnly => "图片(无文字)",
            Self::Other => "文件/其他对象",
        }
    }
}

/// Returns `(change_count, ClipboardKind)` for the system general pasteboard.
pub fn clipboard_state() -> (i64, ClipboardKind) {
    let mut raw_kind = 0i32;
    let cc = unsafe { doudive_clipboard_state(&mut raw_kind) };
    let kind = match raw_kind {
        1 => ClipboardKind::Text,
        2 => ClipboardKind::ImageOnly,
        3 => ClipboardKind::Other,
        _ => ClipboardKind::Empty,
    };
    (cc, kind)
}

/// True when `pid` is a Chromium/Electron application whose web editors should receive direct
/// keyboard events instead of `AXValue` attribute writes.
pub fn app_prefers_keystrokes(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    unsafe { doudive_app_prefers_keystrokes(pid) }
}

/// RAII guard that temporarily switches an active macOS IME (e.g. Chinese Pinyin) to a pure ASCII
/// keyboard layout while synthetic text keystrokes are posted, guaranteeing restoration on drop.
/// Zero overhead (0ms) when the user is already on a plain keyboard layout.
pub struct AsciiLayoutGuard {
    prev: *mut c_void,
}

// SAFETY: `TISInputSourceRef` is only touched on the macOS main thread inside `doudive_ime_*`.
unsafe impl Send for AsciiLayoutGuard {}

impl AsciiLayoutGuard {
    pub fn enter() -> Self {
        let prev = unsafe { doudive_ime_select_ascii() };
        if !prev.is_null() {
            std::thread::sleep(std::time::Duration::from_millis(55));
        }
        Self { prev }
    }
}

impl Drop for AsciiLayoutGuard {
    fn drop(&mut self) {
        if !self.prev.is_null() {
            // Allow target app to drain the trailing Unicode events under ASCII layout before
            // restoring the user's IME.
            std::thread::sleep(std::time::Duration::from_millis(110));
            unsafe { doudive_ime_restore(self.prev) };
            self.prev = std::ptr::null_mut();
        }
    }
}

/// Skydive-aligned RAII guard suppressing macOS global double-space-to-period substitution
/// during synthetic typing, restoring the prior preference on drop.
pub struct PeriodSubstitutionGuard {
    prev_enabled: bool,
}

impl PeriodSubstitutionGuard {
    pub fn enter(content: &str) -> Self {
        let prev_enabled = if content.contains("  ") {
            unsafe { doudive_period_sub_guard_begin() }
        } else {
            false
        };
        Self { prev_enabled }
    }
}

impl Drop for PeriodSubstitutionGuard {
    fn drop(&mut self) {
        if self.prev_enabled {
            unsafe { doudive_period_sub_guard_end(true) };
            self.prev_enabled = false;
        }
    }
}

/// Triggers an enabled native macOS menu bar `Cmd+<cmd_char>` action (e.g. `'V'` for Edit → Paste,
/// `'A'` for Edit → Select All) directly via `AXPress`, avoiding synthetic keystroke leakage.
pub fn trigger_menu_cmd(pid: i32, cmd_char: char) -> bool {
    if pid <= 0 || !cmd_char.is_ascii_alphabetic() {
        return false;
    }
    unsafe { doudive_trigger_menu_cmd(pid, cmd_char as c_char) }
}

/// Created only on the input worker. Even a cancelled operation must restore
/// hit testing for the stop button.
pub struct PillPassThrough;
impl PillPassThrough {
    pub fn avoid(x: f64, y: f64) -> bool {
        unsafe { doudive_pill_avoid(x, y) }
    }
    pub fn acquire() -> Self {
        unsafe { doudive_pill_pass_through(true) };
        Self
    }
}
impl Drop for PillPassThrough {
    fn drop(&mut self) {
        unsafe { doudive_pill_pass_through(false) };
    }
}

pub fn toggle_pill() {
    unsafe { doudive_ui_toggle_pill() };
}

/// Only the app's fixed display phrases may go to the desktop badge.
pub fn set_task_caption(text: Option<&'static str>) {
    if let Ok(s) = CString::new(text.unwrap_or("")) {
        unsafe { doudive_ui_set_task_caption(s.as_ptr()) }
    }
}

/// Maps any caller status hint onto a closed, leak-free stage phrase so raw user speech,
/// contact names, document titles, and coordinates can never appear on the Pill Bar.
pub fn sanitize_pill_status_text(code: PillStatusCode, raw_hint: &str) -> &'static str {
    match code {
        PillStatusCode::Idle => "待命",
        PillStatusCode::Listening => "Listening · 聆听中",
        PillStatusCode::Guiding => "Guiding · 屏幕领航",
        PillStatusCode::Confirming => "Paused · 需要确认",
        PillStatusCode::Thinking => {
            const STAGES: &[&str] = &[
                "Working · 定位目标",
                "Working · 等待视觉定位",
                "Working · 等待连接",
                "Working · 等待模型响应",
                "Working · 核对画面",
                "Working · 核对计算结果",
                "Working · 核对文件夹",
                "Working · 核对输入",
            ];
            if let Some(stage) = STAGES.iter().find(|&&stage| stage == raw_hint) {
                stage
            } else if raw_hint.contains("附件") || raw_hint.contains("微信") {
                "Working · 查找附件"
            } else if raw_hint.contains("原文")
                || raw_hint.contains("读取")
                || raw_hint.contains("文档")
            {
                "Working · 读取文档"
            } else if raw_hint.contains("格式") || raw_hint.contains("样式") {
                "Working · 核对格式"
            } else if raw_hint.contains("放大")
                || raw_hint.contains("等待")
                || raw_hint.contains("观察")
            {
                "Working · 核对画面"
            } else {
                "Working · 处理指令"
            }
        }
        PillStatusCode::Executing => {
            if raw_hint == "Done · 已回答" {
                "Done · 已回答"
            } else if raw_hint == "Done · 已核对站点" {
                "Done · 已核对站点"
            } else if raw_hint == "Done · 已标注" {
                "Done · 已标注"
            } else if raw_hint.starts_with("Done · 已保存") || raw_hint.contains("已保存修订稿")
            {
                "Done · 已保存修订稿"
            } else if raw_hint.starts_with("Done ·") {
                "Done · 已核验完成"
            } else if raw_hint.contains("打开应用") {
                "Working · 打开应用"
            } else if raw_hint.contains("查找附件") || raw_hint.contains("附件") {
                "Working · 查找附件"
            } else if raw_hint.contains("读取文档") {
                "Working · 读取文档"
            } else if raw_hint.contains("修改正文") || raw_hint.contains("修订") {
                "Working · 修改正文"
            } else if raw_hint.contains("核对格式") || raw_hint.contains("加粗") {
                "Working · 核对格式"
            } else if raw_hint.contains("保存修订稿") || raw_hint.contains("保存") {
                "Working · 保存修订稿"
            } else if raw_hint.contains("滚动")
                || raw_hint.contains("翻页")
                || raw_hint.contains("导航")
            {
                "Working · 页面导航"
            } else {
                "Working · 执行操作"
            }
        }
    }
}

/// A separate media indicator cannot clear a running task or replace an
/// in-progress IME composition. Never forward user text to this surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceRoute {
    ConnectingLive,
    LiveAudio,
    LiveScreen,
    ScreenPaused,
    LiveNoVideo,
    ConnectingTranscript,
    Transcription,
    LiveFallback,
    Reconnecting,
    Repeat,
}

pub fn set_voice_route(route: VoiceRoute) {
    use VoiceRoute::*;
    let caption = match route {
        ConnectingLive => "GPT-Live · 正在连接",
        LiveAudio => "GPT-Live · 语音",
        LiveScreen => "GPT-Live · 共享屏幕",
        ScreenPaused => "GPT-Live · 共享暂停",
        LiveNoVideo => "GPT-Live · 仅语音",
        ConnectingTranscript => "正在连接语音转写",
        Transcription => "实时转写 · 聆听中",
        LiveFallback => "Live 不可用 · 已转写",
        Reconnecting => "语音掉线 · 重连中",
        Repeat => "请重说刚才的指令",
    };
    if let Ok(text) = CString::new(caption) {
        unsafe { doudive_ui_set_voice_route(text.as_ptr(), route == LiveScreen) };
    }
}

pub fn set_status(code: PillStatusCode, text: &str) {
    let safe = sanitize_pill_status_text(code, text);
    if let Ok(c) = CString::new(safe) {
        unsafe { doudive_ui_set_status(code as i32, c.as_ptr()) };
    }
}

/// Atomic AppKit modifier flags for the currently registered D and
/// space keys. Safe to sample on an input event tap, no main-thread wait.
pub fn registered_shortcuts() -> u64 {
    unsafe { doudive_registered_shortcuts() }
}

pub fn set_waiting(hint: Option<&str>) {
    if let Ok(s) = std::ffi::CString::new(hint.unwrap_or_default()) {
        unsafe { doudive_ui_set_waiting(s.as_ptr()) }
    }
}

pub fn set_held(paused: bool) {
    unsafe { doudive_ui_set_held(paused) }
}

pub fn set_voice_mode(voice: bool) {
    unsafe { doudive_ui_set_voice_mode(voice) };
}

pub fn set_mode_label(label: &str) {
    if let Ok(c) = CString::new(label) {
        unsafe { doudive_ui_set_mode_label(c.as_ptr()) };
    }
}

pub fn set_model_label(model_id: &str) {
    if let Ok(c) = CString::new(model_id) {
        unsafe { doudive_ui_set_model_label(c.as_ptr()) };
    }
}

/// Only counts cross into AppKit. A partial transcript may be private speech.
pub fn set_voice_progress(characters: usize, ended: bool) {
    unsafe { doudive_ui_set_voice_progress(characters.min(4096) as u32, ended) };
}

/// Fixed, short-lived notices. Never put ASR, window or error text here.
#[repr(u32)]
pub enum VoiceStage {
    Joined = 1,
    Checking,
    Planning,
    Accepted,
    Missed,
    Superseded,
    Busy,
    Paused,
    Single,
    Incomplete,
    Unhandled,
}
pub fn voice_stage(stage: VoiceStage) {
    unsafe { doudive_ui_voice_stage(stage as u32) }
}

/// Live input feedback is independent of task state. Only a fixed phase
/// and a bounded character count can cross this boundary, never speech.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VoiceInput {
    Connecting,
    Reconnecting,
    Ready,
    Receiving,
    Recognized(usize),
    NoAudio,
    NoWords,
    AwaitingPause,
}

pub fn voice_input(input: VoiceInput) {
    let (phase, characters) = match input {
        VoiceInput::Ready => (0, 0),
        VoiceInput::Connecting => (1, 0),
        VoiceInput::Reconnecting => (2, 0),
        VoiceInput::Receiving => (3, 0),
        VoiceInput::Recognized(n) => (4, n.min(4096) as u32),
        VoiceInput::NoAudio => (5, 0),
        VoiceInput::NoWords => (6, 0),
        VoiceInput::AwaitingPause => (7, 0),
    };
    unsafe { doudive_ui_voice_input(phase, characters) }
}

pub fn set_waveform(bars: &[f32; 16]) {
    unsafe { doudive_ui_set_waveform(bars.as_ptr()) };
}

static MIRROR_LOGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_mirror_logs_to_stdout(enabled: bool) {
    MIRROR_LOGS.store(enabled, std::sync::atomic::Ordering::Release);
}

pub fn set_telemetry(line: &str) {
    if MIRROR_LOGS.load(std::sync::atomic::Ordering::Acquire) {
        println!("[TELEMETRY] {line}");
    }
    if let Ok(c) = CString::new(line) {
        unsafe { doudive_ui_set_telemetry(c.as_ptr()) };
    }
}

pub fn append_log(line: &str) {
    // The HUD can contain dictated text. Never persist it to a shared /tmp log.
    if MIRROR_LOGS.load(std::sync::atomic::Ordering::Acquire) {
        println!("[LOG] {line}");
    }
    if let Ok(c) = CString::new(line) {
        unsafe { doudive_ui_append_log(c.as_ptr()) };
    }
}

pub fn sync_settings_json(json: &str) {
    if let Ok(c) = CString::new(json) {
        unsafe { doudive_ui_sync_settings_json(c.as_ptr()) };
    }
}

pub fn set_permissions_ui(screen_ok: bool, ax_ok: bool, mic_ok: bool, monitor: bool) {
    unsafe { doudive_ui_set_permissions(screen_ok, ax_ok, mic_ok, monitor) };
}

pub fn show_answer(text: &str) {
    let clean = text.replace('\0', "");
    if let Ok(c) = CString::new(clean) {
        unsafe { doudive_ui_answer(c.as_ptr()) };
    }
}

/// Pushes a Rust-authoritative full `BriefSnapshot` JSON to the native AppKit persistent
/// in-place brief canvas (preserves scroll position, text selection, collapse state, and
/// rejects stale `session_gen` / `display_rev` updates).
pub fn present_brief_json(snapshot_json: &str) {
    let clean = snapshot_json.replace('\0', "");
    if let Ok(c) = CString::new(clean) {
        unsafe { doudive_ui_present_brief(c.as_ptr()) };
    }
}

/// Atomically clears session UI state (`lastAnswer`, persistent brief, reopen entry, TTS)
/// and advances native `session_gen` so late callbacks from the old session cannot reopen it.
pub fn clear_session_ui(new_session_gen: u64) {
    unsafe { doudive_ui_clear_session(new_session_gen) };
}

pub fn show_confirm_banner(
    title: &str,
    detail: &str,
    risk_pct: f64,
    countdown_secs: i32,
    request_id: u64,
) {
    if let (Ok(t), Ok(d)) = (CString::new(title), CString::new(detail)) {
        unsafe {
            doudive_ui_show_confirm(t.as_ptr(), d.as_ptr(), risk_pct, countdown_secs, request_id)
        };
    }
}

pub fn hide_confirm_banner() {
    unsafe { doudive_ui_hide_confirm() };
}

pub fn overlay_move_cursor(lx: f64, ly: f64, visible: bool) {
    unsafe { doudive_overlay_move_cursor(lx, ly, visible) };
}

pub fn overlay_click_ripple(lx: f64, ly: f64) {
    unsafe { doudive_overlay_click_ripple(lx, ly) };
}

pub fn overlay_add_circle(lx: f64, ly: f64, radius: f64, label: &str) -> u64 {
    if let Ok(c) = CString::new(label) {
        unsafe { doudive_overlay_add_circle(lx, ly, radius, c.as_ptr()) }
    } else {
        0
    }
}

pub fn overlay_add_box(
    lx1: f64,
    ly1: f64,
    lx2: f64,
    ly2: f64,
    label: &str,
    dashed_dry_run: bool,
) -> u64 {
    if let Ok(c) = CString::new(label) {
        unsafe { doudive_overlay_add_box(lx1, ly1, lx2, ly2, c.as_ptr(), dashed_dry_run) }
    } else {
        0
    }
}

pub fn overlay_add_arrow(lx1: f64, ly1: f64, lx2: f64, ly2: f64, label: &str) -> u64 {
    if let Ok(c) = CString::new(label) {
        unsafe { doudive_overlay_add_arrow(lx1, ly1, lx2, ly2, c.as_ptr()) }
    } else {
        0
    }
}

/// Renders a Skydive-style callout (collision-avoiding Tips pill + optional 1-9 step badge +
/// contrast-outlined animated leader arrow + optional spotlight cutout) targeting logical rect
/// `[left, top, right, bottom]`.
pub fn overlay_add_callout(
    rect: [f64; 4],
    style: i32,
    step_number: u8,
    spotlight: bool,
    tip: &str,
) -> u64 {
    if let Ok(c) = CString::new(tip) {
        let [l, t, r, b] = rect;
        unsafe {
            doudive_overlay_add_callout(
                l,
                t,
                r,
                b,
                style,
                step_number as i32,
                spotlight,
                c.as_ptr(),
            )
        }
    } else {
        0
    }
}

pub fn overlay_add_spotlight(lx1: f64, ly1: f64, lx2: f64, ly2: f64, label: &str) -> u64 {
    if let Ok(c) = CString::new(label) {
        unsafe { doudive_overlay_add_spotlight(lx1, ly1, lx2, ly2, c.as_ptr()) }
    } else {
        0
    }
}

pub fn annotation_mounted(receipt: u64) -> bool {
    unsafe { doudive_annotation_mounted(receipt) }
}

pub fn brief_mounted(session_gen: u64, display_rev: u64) -> bool {
    unsafe { doudive_brief_mounted(session_gen, display_rev) }
}

pub fn visible_marker() -> u64 {
    unsafe { doudive_visible_marker() }
}
pub fn overlay_point(
    epoch: u64,
    rect: [f64; 4],
    style: i32,
    text: &str,
    obstacles: &[[f64; 4]],
    red_arrow: bool,
) {
    if let Ok(c) = CString::new(text) {
        let [l, t, r, b] = rect;
        unsafe {
            doudive_overlay_point(
                epoch,
                l,
                t,
                r,
                b,
                style,
                c.as_ptr(),
                obstacles.as_ptr().cast(),
                obstacles.len().min(192) as i32,
                red_arrow,
            )
        };
    }
}
#[cfg(feature = "desktop-check")]
pub fn guide_fixture(preview: Option<(&std::path::Path, &std::path::Path)>) -> Option<[f64; 13]> {
    extern "C" {
        fn doudive_guide_test(out: *mut f64, image: *const c_char, path: *const c_char) -> bool;
    }
    let (image, path) = if let Some((a, b)) = preview {
        (
            Some(CString::new(a.as_os_str().as_encoded_bytes()).ok()?),
            Some(CString::new(b.as_os_str().as_encoded_bytes()).ok()?),
        )
    } else {
        (None, None)
    };
    let mut state = [0.; 13];
    unsafe {
        doudive_guide_test(
            state.as_mut_ptr(),
            image.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            path.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
        )
    }
    .then_some(state)
}

pub fn overlay_tip(text: &str) {
    if let Ok(c) = CString::new(text) {
        unsafe { doudive_overlay_tip(c.as_ptr()) };
    }
}

pub fn overlay_add_note(lx: f64, ly: f64, text: &str) -> u64 {
    if let Ok(c) = CString::new(text) {
        unsafe { doudive_overlay_add_note(lx, ly, c.as_ptr()) }
    } else {
        0
    }
}

pub fn overlay_set_theme(bg_hex: &str, text_hex: &str, accent_hex: &str) {
    if let (Ok(bg), Ok(tx), Ok(ac)) = (
        CString::new(bg_hex),
        CString::new(text_hex),
        CString::new(accent_hex),
    ) {
        unsafe { doudive_overlay_set_theme(bg.as_ptr(), tx.as_ptr(), ac.as_ptr()) };
    }
}

pub fn overlay_flash_border() {
    unsafe { doudive_overlay_flash_border() };
}

pub fn overlay_clear() {
    unsafe { doudive_overlay_clear() };
}

pub fn skydive_canvas_apply_json(json_utf8: &str) -> u64 {
    if let Ok(c) = CString::new(json_utf8) {
        unsafe { doudive_skydive_canvas_apply_json(c.as_ptr()) }
    } else {
        0
    }
}

pub fn skydive_canvas_mounted(receipt: u64) -> bool {
    unsafe { doudive_skydive_canvas_mounted(receipt) }
}

pub fn skydive_canvas_retract(group_id: &str) {
    if let Ok(group) = CString::new(group_id) {
        unsafe { doudive_skydive_canvas_retract(group.as_ptr()) };
    }
}

pub fn skydive_canvas_clear() {
    unsafe { doudive_skydive_canvas_clear() };
}

#[cfg(feature = "desktop-check")]
pub fn fixture_confirmation_visible() -> bool {
    extern "C" {
        fn doudive_fixture_confirmation_visible() -> bool;
    }
    unsafe { doudive_fixture_confirmation_visible() }
}
#[cfg(feature = "desktop-check")]
pub fn fixture_command(command: Option<&str>) {
    extern "C" {
        fn doudive_fixture_command(text: *const c_char);
    }
    let text = command.and_then(|value| CString::new(value.replace('\0', "")).ok());
    unsafe { doudive_fixture_command(text.as_ref().map_or(std::ptr::null(), |s| s.as_ptr())) }
}

#[cfg(feature = "desktop-check")]
pub fn fixture_ms_since_return() -> f64 {
    extern "C" {
        fn doudive_fixture_ms_since_return() -> f64;
    }
    unsafe { doudive_fixture_ms_since_return() }
}

#[cfg(feature = "desktop-check")]
pub fn fixture_edit(phase: i32) -> bool {
    extern "C" {
        fn doudive_fixture_edit(phase: i32) -> bool;
    }
    unsafe { doudive_fixture_edit(phase) }
}

pub fn audio_play_cue(cue_kind: i32) {
    unsafe { doudive_audio_play_cue(cue_kind) };
}

pub fn ink_apply_json(json: &str) -> u64 {
    let Ok(c) = CString::new(json) else {
        return 0;
    };
    unsafe { doudive_ink_apply_json(c.as_ptr()) }
}

pub fn ink_clear() {
    unsafe { doudive_ink_clear() };
}

pub fn ink_set_interactive(enabled: bool) {
    unsafe { doudive_ink_set_interactive(enabled) };
}

pub fn canvas_window_apply_json(json: &str) -> Result<String, String> {
    let c = CString::new(json).map_err(|_| "invalid json".to_owned())?;
    let mut buf = [0u8; 512];
    let ok =
        unsafe { doudive_canvas_window_apply_json(c.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    let msg = unsafe {
        CStr::from_ptr(buf.as_ptr().cast())
            .to_string_lossy()
            .into_owned()
    };
    if ok {
        Ok(msg)
    } else {
        Err(if msg.is_empty() {
            "canvas command failed".into()
        } else {
            msg
        })
    }
}

pub fn camera_stage_apply_json(json: &str) -> Result<String, String> {
    let c = CString::new(json).map_err(|_| "invalid json".to_owned())?;
    let mut buf = [0u8; 512];
    let ok =
        unsafe { doudive_camera_stage_apply_json(c.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    let msg = unsafe {
        CStr::from_ptr(buf.as_ptr().cast())
            .to_string_lossy()
            .into_owned()
    };
    if ok {
        Ok(msg)
    } else {
        Err(if msg.is_empty() {
            "camera stage command failed".into()
        } else {
            msg
        })
    }
}

pub fn agent_cursor_point(lx: f64, ly: f64, angle_deg: f64, visible: bool) {
    unsafe { doudive_agent_cursor_point(lx, ly, angle_deg, visible) };
}

pub fn agent_cursor_hide() {
    unsafe { doudive_agent_cursor_hide() };
}

pub fn click_pill_show(
    lx: f64,
    ly: f64,
    title: &str,
    detail: &str,
    countdown_secs: i32,
    request_id: u64,
) {
    let t = CString::new(title).unwrap_or_default();
    let d = CString::new(detail).unwrap_or_default();
    unsafe { doudive_click_pill_show(lx, ly, t.as_ptr(), d.as_ptr(), countdown_secs, request_id) };
}

pub fn click_pill_hide() {
    unsafe { doudive_click_pill_hide() };
}

#[cfg(feature = "desktop-check")]
pub fn fixture_preview(dir: &std::path::Path, page: i32, dark: bool) -> bool {
    extern "C" {
        fn doudive_fixture_preview(dir: *const c_char, page: i32, dark: bool) -> bool;
    }
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    unsafe { doudive_fixture_preview(path.as_ptr(), page, dark) }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn rejects_unbounded_audio_and_partial_encodings() {
        for len in [0, 15999, doudive_config::MAX_REVIEW_SECONDS * 16_000 + 1] {
            assert!(encode_aac_16k_mono(&vec![7; len]).is_none());
        }
        let samples = vec![1i16; 16001];
        let mut out = [0xa5; 9];
        // SAFETY: both buffers are live for the call and the output cap is
        // deliberately smaller than the actual allocation.
        let n = unsafe {
            doudive_encode_aac(samples.as_ptr(), samples.len() as u32, out.as_mut_ptr(), 6)
        };
        assert_eq!(n, 0);
        assert_eq!(out, [0xa5; 9]);
    }

    #[test]
    fn validates_adts_framing_and_drains_partial_tail() {
        // Prime and flush must work across a non-aligned last packet.
        let pcm = (0..41_987)
            .map(|i| (10_000. * (0.1 * i as f32).sin()) as i16)
            .collect::<Vec<_>>();
        let Some(bytes) = encode_aac_16k_mono(&pcm) else {
            // The optional codec can be unavailable under the build sandbox.
            // hearing_edges --codec requires the encoder and fails in that case.
            return;
        };
        let mut tail = bytes.as_slice();
        let mut frames = 0;
        while !tail.is_empty() {
            assert!(tail.len() >= 7);
            assert_eq!(&tail[..3], &[0xff, 0xf1, 0x60]);
            assert_eq!(tail[3] & 0xfc, 0x40);
            assert_eq!(tail[6], 0xfc);
            let len = ((tail[3] as usize & 3) << 11)
                | ((tail[4] as usize) << 3)
                | (tail[5] >> 5) as usize;
            assert!((8..=tail.len()).contains(&len));
            tail = &tail[len..];
            frames += 1;
        }
        assert!((pcm.len().div_ceil(1024)..=pcm.len() / 1024 + 7).contains(&frames));
        assert!(bytes.len() < pcm.len());
    }

    #[test]
    fn streams_consecutive_20ms_opus_packets_via_audiotoolbox() {
        let Some(mut enc) = OpusStreamEncoder::new(24_000) else {
            return;
        };
        let mut produced = 0usize;
        for frame_idx in 0..10 {
            let pcm: Vec<f32> = (0..320)
                .map(|i| {
                    let t = (frame_idx * 320 + i) as f32 / 16_000.0;
                    (t * 2.0 * std::f32::consts::PI * 440.0).sin() * 0.25
                })
                .collect();
            if let Some(pkt) = enc.encode_16k_frame_20ms(&pcm) {
                assert!(!pkt.is_empty() && pkt.len() < 400);
                produced += 1;
            }
        }
        assert!(
            produced >= 8,
            "expected streaming Opus packets, got {produced}"
        );
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;

    #[test]
    fn bridge_debug_never_includes_credential_material() {
        let value = "synthetic-value-for-the-bridge";
        let key = SecretKey::new(value);
        for event in [
            BridgeEvent::SaveApiKey(key.clone()),
            BridgeEvent::SaveRealtimeKey(key.clone()),
            BridgeEvent::SaveOpenAiKey(key.clone()),
            BridgeEvent::SaveGeminiKey(key),
        ] {
            let rendered = format!("{event:?}");
            assert!(rendered.contains("[REDACTED]"));
            assert!(!rendered.contains(value));
        }
    }

    #[test]
    fn frame_callback_drops_frames_when_capture_gate_is_closed() {
        CAPTURING.store(false, Ordering::Release);
        // Must return immediately before touching the buffer or allocating.
        let dummy = [0u8; 4];
        cb_frame(dummy.as_ptr(), 1, 1, 4, 1, 0.0, 0.0, 1440.0, 900.0, 2.0);
        // No-op pass-through & avoid calls without UI initialized must not block.
        let _guard = PillPassThrough::acquire();
        drop(_guard);
        assert!(!PillPassThrough::avoid(100.0, 100.0));
    }
}

#[cfg(test)]
#[test]
fn progress_labels_are_distinct_and_never_echo_user_data() {
    use PillStatusCode::*;
    for label in [
        "Working · 等待模型响应",
        "Working · 等待连接",
        "Working · 核对画面",
        "Working · 核对输入",
        "Working · 核对计算结果",
        "Working · 核对文件夹",
        "Working · 等待视觉定位",
        "Working · 定位目标",
    ] {
        assert_eq!(sanitize_pill_status_text(Thinking, label), label);
        let injected = format!("{label} Alice，未命名2，x=120");
        let text = sanitize_pill_status_text(Thinking, &injected);
        for private in ["Alice", "未命名2", "120"] {
            assert!(!text.contains(private));
        }
    }
    for label in [
        "Done · 已回答",
        "Done · 已标注",
        "Done · 已核验完成",
        "Done · 已核对站点",
    ] {
        assert_eq!(sanitize_pill_status_text(Executing, label), label);
    }
}
