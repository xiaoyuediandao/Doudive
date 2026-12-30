#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>

#ifdef __OBJC__
#import <CoreGraphics/CoreGraphics.h>
// Keep this tag in sync with doudive_macos_sys::input::DOUDIVE_EVENT_MAGIC.
// An action dispatched just before a prompt cannot approve the prompt.
static inline bool DDIsAgentInput(CGEventRef event) {
    return event && CGEventGetIntegerValueField(event, kCGEventSourceUserData) == INT64_C(0x444F554449564501);
}
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    void (*on_frame_bgra)(
        const uint8_t *bgra,
        uint32_t width,
        uint32_t height,
        uint32_t bytes_per_row,
        uint32_t display_id,
        double origin_x,
        double origin_y,
        double logical_w,
        double logical_h,
        double scale_factor
    );
    void (*on_frame_unchanged)(void);
    void (*on_audio_pcm)(const float *samples, uint32_t count);
    void (*on_clip_ready)(const uint8_t *mp4_bytes, uint32_t len);
    void (*on_brief_action)(const char *action_json);
    void (*on_text_submit)(const char *text);
    void (*on_editor_focus)(bool editing);
    void (*on_stop_clicked)(void);
    void (*on_toggle_voice)(bool voice_active);
    void (*on_cycle_mode)(void);
    void (*on_clear_memory)(void);
    void (*on_clear_annotations)(void);
    void (*on_test_connection)(void);
    void (*on_confirm_decision)(uint64_t request_id, bool approved);
    void (*on_settings_json)(const char *json_utf8);
    void (*on_memory_json)(const char *json_utf8);
    void (*on_save_api_key)(const char *api_key_utf8);
    void (*on_save_realtime_key)(const char *api_key_utf8);
    void (*on_save_openai_key)(const char *api_key_utf8);
    void (*on_save_gemini_key)(const char *api_key_utf8);
    void (*on_open_permission)(int32_t kind); // 0=Screen, 1=Accessibility, 2=Mic, 3=Input Monitoring
    void (*on_refresh_permissions)(void);
    void (*on_capture_stopped)(void);
    void (*on_voice_report)(bool include_media);
    void (*on_ui_ready)(void);
    void (*on_canvas_feedback)(const char *feedback_utf8);
} DoudiveCallbacks;

// Global bridge registration & Cocoa runloop
void doudive_bridge_init(DoudiveCallbacks callbacks);
void doudive_app_run(void);
void doudive_app_quit(void);
void doudive_request_stop(void);

// ScreenCaptureKit + VideoToolbox H.264+AAC micro-clip
bool doudive_capture_start(uint32_t display_id);
void doudive_capture_stop(void);
void doudive_capture_interaction(bool entering);
bool doudive_clip_start(void);
void doudive_clip_stop(void);

// Raw AVAudioEngine 16kHz PCM capture (ZERO local ASR)
int32_t doudive_other_mic_inputs(uint32_t *active, uint32_t capacity);
typedef struct {
    int32_t driver, sink_rate, sink_channels, sink_status, queue_status;
    int32_t device_kind, device_rate, device_alive, device_mute, device_gain, device_changed;
    uint32_t callbacks, input_frames, dropped, conversion_errors;
    uint32_t macos_major, macos_minor, macos_patch;
} DDMicStats;
void doudive_mic_stats_enable(bool enable);
void doudive_mic_stats(DDMicStats *stats);
void doudive_ui_voice_report(bool active, bool media);
void doudive_ui_voice_meter(int32_t db, uint32_t samples, uint32_t seconds_left);
void doudive_ui_export_voice_report(const uint8_t *bytes, size_t length, const char *log_path, bool media);
// Allocate a local idle graph only. No authorization request, I/O, cue or callbacks.
bool doudive_audio_prepare_idle(void);
bool doudive_audio_start(void);
void doudive_audio_stop(void);
// In-memory, completed mono 16 kHz recording. Zero indicates no usable clip.
uint32_t doudive_encode_aac(const int16_t *samples, uint32_t count,
                            uint8_t *output, uint32_t capacity);
// Streaming 20ms Opus encoder backed by macOS AudioToolbox for WebRTC UDP voice uplink
// (zero external libopus dependency). Input: 320 mono float samples at 16 kHz per call;
// AudioConverter resamples internally to Opus' 48 kHz.
void *doudive_opus_enc_create(uint32_t bitrate_bps);
uint32_t doudive_opus_enc_encode(void *encoder, const float *pcm16k_320,
                                 uint8_t *output, uint32_t capacity);
void doudive_opus_enc_destroy(void *encoder);

// Real-time low-latency H.264 Annex-B encoder backed by macOS VideoToolbox (Baseline, zero B-frames)
// for WebRTC video uplink (`gpt-live-1.2`). Automatically prepends SPS/PPS on IDR keyframes and
// scales incoming BGRA frames into the session dimensions when needed.
void *doudive_h264_enc_create(uint32_t width, uint32_t height, uint32_t bitrate_bps);
uint32_t doudive_h264_enc_encode_bgra(void *encoder,
                                      const uint8_t *bgra,
                                      uint32_t src_width,
                                      uint32_t src_height,
                                      uint32_t src_bytes_per_row,
                                      bool force_keyframe,
                                      uint8_t *output,
                                      uint32_t capacity,
                                      bool *out_is_keyframe);
void doudive_h264_enc_destroy(void *encoder);
int32_t doudive_mic_permission_status(void); // 0=notDetermined, 1=denied, 2=authorized
void doudive_mic_request_permission(void);
bool doudive_tts_play_bytes(const uint8_t *bytes, size_t len);
void doudive_tts_stop(void);
void doudive_audio_play_cue(int32_t cue_kind);

// Internal hook for audio -> MP4 muxer (called from doudive_audio.m)
void doudive_capture_append_audio_pcm16(const int16_t *samples, uint32_t count);

// Frontmost app bundle ID & PID/Name via NSWorkspace
bool doudive_resume_browser(const char *bundle);
bool doudive_return_to_native(int32_t pid, int32_t from);
int32_t doudive_running_native_pid(const char *name);
bool doudive_system_app_name(const char *name, char *buf, size_t buf_len);
bool doudive_app_mentions(const char *goal, char *buf, size_t buf_len);
bool doudive_native_container(int32_t pid, const char *location);
bool doudive_frontmost_bundle_id(char *buf, size_t buf_len);
bool doudive_frontmost_app_info(int32_t *out_pid, char *name_buf, size_t name_len);
bool doudive_running_apps_summary(char *buf, size_t buf_len);
bool doudive_open_or_activate_app(const char *query, int32_t *out_pid, char *out_name, size_t out_name_len);
bool doudive_suggest_similar_apps(const char *query, char *buf, size_t buf_len);
bool doudive_activate_window_at(double lx, double ly, bool *out_switched, char *bundle_buf, size_t bundle_len);
bool doudive_frontmost_window_rect(double *out_x, double *out_y, double *out_w, double *out_h);
uint32_t doudive_frontmost_window_id(void);
bool doudive_screen_has_sensitive_window(void);
bool doudive_mouse_location(double *out_lx, double *out_ly);
bool doudive_clipboard_stage_paste(const char *text);
bool doudive_clipboard_stage_paste_ttl(const char *text, double restore_delay_secs);
int64_t doudive_clipboard_state(int32_t *out_kind);
bool doudive_trigger_menu_cmd(int32_t pid, char cmd_char);
void *doudive_ime_select_ascii(void);
void doudive_ime_restore(void *prev_source);
bool doudive_period_sub_guard_begin(void);
void doudive_period_sub_guard_end(bool prev_enabled);
void doudive_ui_return_keyboard_to_target(void);
bool doudive_app_prefers_keystrokes(int32_t pid);

// Pill Bar UI updates (thread-safe; dispatches to main queue)
void doudive_ui_toggle_pill(void);
bool doudive_pill_avoid(double x, double y);
void doudive_pill_pass_through(bool enabled);
void doudive_ui_set_waiting(const char *message);
void doudive_ui_set_held(bool paused);
void doudive_ui_set_task_caption(const char *caption);
void doudive_ui_set_voice_route(const char *route, bool sharing);
void doudive_ui_set_status(int32_t state_code, const char *status_text);
void doudive_ui_set_voice_progress(uint32_t characters, bool ended);
void doudive_ui_voice_stage(uint32_t stage);
uint64_t doudive_registered_shortcuts(void);
void doudive_ui_mic_ready(void);
void doudive_ui_set_voice_mode(bool voice_mode);
void doudive_ui_voice_input(uint32_t phase, uint32_t characters);
void doudive_ui_set_mode_label(const char *mode_short_label);
void doudive_ui_set_model_label(const char *model_id);
void doudive_ui_set_waveform(const float *bars16);
void doudive_ui_set_telemetry(const char *telemetry_line);
void doudive_ui_append_log(const char *line);
void doudive_ui_answer(const char *text);
void doudive_ui_present_brief(const char *snapshot_json);
void doudive_ui_dismiss_stale_answer_for_canvas(void);
void doudive_ui_clear_session(uint64_t new_session_gen);
void doudive_ui_sync_settings_json(const char *settings_json);
void doudive_ui_set_permissions(bool screen_ok, bool ax_ok, bool mic_ok, bool monitor);
void doudive_ui_show_confirm(const char *title, const char *detail, double risk_pct, int32_t countdown_secs, uint64_t request_id);
void doudive_ui_hide_confirm(void);

// 120fps Transparent Click-Through Overlay Engine
void doudive_overlay_init(void);
void doudive_overlay_move_cursor(double logical_x, double logical_y, bool visible);
void doudive_overlay_click_ripple(double logical_x, double logical_y);
uint64_t doudive_overlay_add_circle(double lx, double ly, double radius, const char *label);
uint64_t doudive_overlay_add_box(double lx1, double ly1, double lx2, double ly2, const char *label, bool dashed_dry_run);
uint64_t doudive_overlay_add_arrow(double lx1, double ly1, double lx2, double ly2, const char *label);
uint64_t doudive_overlay_add_callout(double lx1, double ly1, double lx2, double ly2, int32_t style, int32_t step_number, bool spotlight, const char *tip);
uint64_t doudive_overlay_add_spotlight(double lx1, double ly1, double lx2, double ly2, const char *label);
bool doudive_callout_avoid_rect(double rect[4]);
bool doudive_annotation_mounted(uint64_t receipt);
bool doudive_brief_mounted(uint64_t session_gen, uint64_t display_rev);
uint64_t doudive_visible_marker(void);
void doudive_overlay_point(uint64_t epoch,double left,double top,double right,double bottom,int32_t style,const char *text,const double *rects,int32_t count,bool redArrow);
void doudive_guide_clear(void);
void doudive_overlay_tip(const char *text);
uint64_t doudive_overlay_add_note(double lx, double ly, const char *text);
void doudive_overlay_set_theme(const char *bg_hex, const char *text_hex, const char *accent_hex);
void doudive_overlay_flash_border(void);
void doudive_overlay_clear(void);
uint64_t doudive_skydive_canvas_apply_json(const char *json_utf8);
bool doudive_skydive_canvas_mounted(uint64_t receipt);
void doudive_skydive_canvas_retract(const char *group_id);
void doudive_skydive_canvas_clear(void);
void doudive_skydive_canvas_clear_text_overlays(void);
void doudive_skydive_canvas_set_passthrough(bool enabled);

// Skydive Physical Ink Engine, Floating Whiteboards, Camera Tutoring Stage,
// 120Hz Expressive Agent Cursor, and In-Place ClickPausePill
uint64_t doudive_ink_apply_json(const char *json_utf8);
void doudive_ink_clear(void);
void doudive_ink_set_interactive(bool enabled);
bool doudive_canvas_window_apply_json(const char *json_utf8, char *out_buf, size_t out_len);
bool doudive_camera_stage_apply_json(const char *json_utf8, char *out_buf, size_t out_len);
void doudive_agent_cursor_move(double lx, double ly, bool visible);
void doudive_agent_cursor_point(double lx, double ly, double angle_deg, bool visible);
void doudive_agent_cursor_ripple(double lx, double ly);
void doudive_agent_cursor_hide(void);
void doudive_click_pill_show(double lx, double ly, const char *title, const char *detail, int32_t countdown_secs, uint64_t request_id);
void doudive_click_pill_hide(void);

// Internal shared access to callbacks
DoudiveCallbacks doudive_get_callbacks(void);

#ifdef __cplusplus
}
#endif
