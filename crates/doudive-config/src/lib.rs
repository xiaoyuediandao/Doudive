use anyhow::{Context, Result};
#[cfg(target_os = "macos")]
use security_framework::passwords::{generic_password, set_generic_password, PasswordOptions};
use serde::{Deserialize, Serialize};
#[cfg(not(target_os = "macos"))]
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use zeroize::Zeroizing;

static CONFIG_DIR_OVERRIDE: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

#[cfg(not(target_os = "macos"))]
static MEMORY_SECRETS: OnceLock<std::sync::Mutex<HashMap<(String, String), SecretKey>>> =
    OnceLock::new();

/// Override the default configuration directory (used on Android / PICO OS 6 where
/// app-private storage lives under `Context.filesDir`).
pub fn set_config_dir_override(dir: PathBuf) {
    let lock = CONFIG_DIR_OVERRIDE.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = Some(dir);
    }
}

mod checkpoint;
pub mod memory;
mod preferences;
pub use checkpoint::Checkpoint;
pub use memory::{
    validate_memory_content, MemoryEntry, MemorySource, MemoryStore, MAX_MEMORIES, MAX_MEMORY_CHARS,
};

pub const DEFAULT_ARK_BASE_URL: &str = "https://ark.cn-beijing.volces.com/api/v3";
pub const DEFAULT_SYSTEM_ONE_URL: &str = "https://ark.cn-beijing.volces.com/api/v1/systemone";
/// Schema version for `config.toml` one-time migrations.
pub const CURRENT_CONFIG_VERSION: u32 = 7;
/// Matches the maximum duration of a locally bounded realtime utterance.
pub const MAX_REVIEW_SECONDS: usize = 90;
/// Primary operational model (`Seed 2.2 Turbo`): verified sub-pixel visual grounding (0.3–0.6 norm
/// error), strong multi-step planning & compound actions, native single-hop audio, and zero-thinking speed.
pub const DEFAULT_ACTION_MODEL: &str = "doubao-seed-2-2-turbo-261215";
/// Audio-capable backup model for non-audio action models and clipped-speech fallback.
pub const DEFAULT_MODEL_ID: &str = "doubao-seed-2-0-mini-260428";
/// A separate blind read is requested only for an incomplete utterance.
pub const AUDIO_REVIEW_MODEL: &str = "doubao-seed-2-2-turbo-261215";
/// One independent visual replan when the default action model stalls.
pub const RECOVERY_MODEL: &str = "doubao-seed-evolving";
pub const SYSTEM_ONE_MODEL_ID: &str = "doubao-seed-2-1-lite-260915";
/// Default model for the native full-duplex Gemini Live WebSocket backend.
pub const DEFAULT_GEMINI_LIVE_MODEL: &str = "gemini-4-live";
pub const GEMINI_API_KEY_ENV: &str = "GEMINI_API_KEY";
const GEMINI_KEYCHAIN_SERVICE: &str = "com.doudive.macos.gemini";
const GEMINI_KEYCHAIN_ACCOUNT: &str = "gemini_api_key";
/// OpenAI defaults: full-duplex Realtime (`gpt-realtime-2.1`) + Responses API (`gpt-6.1-terra`).
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-realtime-2.1";
pub const DEFAULT_OPENAI_TRANSCRIBE_MODEL: &str = "gpt-4o-mini-transcribe";
pub const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";
const OPENAI_KEYCHAIN_SERVICE: &str = "com.doudive.macos.openai";
const OPENAI_KEYCHAIN_ACCOUNT: &str = "openai_api_key";
const REALTIME_SERVICE: &str = "com.doudive.macos.realtime";
const REALTIME_ACCOUNT: &str = "realtime_api_key";
pub const REALTIME_KEY_ENV: &str = "DOUDIVE_REALTIME_API_KEY";
const KEYCHAIN_SERVICE: &str = "com.doudive.macos.ark";
const KEYCHAIN_ACCOUNT: &str = "ark_api_key";

/// Secret wrapper that never prints the underlying API key in Debug or Display.
#[derive(Clone, Default)]
pub struct SecretKey(Zeroizing<String>);

impl SecretKey {
    pub fn new(raw: impl Into<String>) -> Self {
        let raw = Zeroizing::new(raw.into());
        if raw.trim().len() == raw.len() {
            Self(raw)
        } else {
            Self(Zeroizing::new(raw.trim().to_owned()))
        }
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Safe masked representation for UI display (e.g. `f9a6...ef0a`).
    pub fn masked(&self) -> String {
        let s = self.0.trim();
        if s.len() <= 8 || !s.is_ascii() {
            return if s.is_empty() {
                "(未配置)".to_string()
            } else {
                "****".to_string()
            };
        }
        format!("{}...{}", &s[..4], &s[s.len() - 4..])
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.masked())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OperatingMode {
    /// Full autonomous desktop execution (mouse, keyboard, AX).
    #[default]
    Live,
    /// Visual tutorial mode: draws annotations/highlights without driving cursor.
    Guide,
    /// Non-intrusive Accessibility-first mode: avoids hijacking the physical cursor.
    Background,
    /// Preview mode: renders target crosshairs & paths on overlay without injecting OS events.
    DryRun,
}

impl OperatingMode {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Live => "Live",
            Self::Guide => "Guide",
            Self::Background => "Bg",
            Self::DryRun => "Dry",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Live => "Live 自主执行",
            Self::Guide => "Guide 标注教学",
            Self::Background => "Background 无侵扰",
            Self::DryRun => "Dry-Run 轨迹预演",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Live => Self::Guide,
            Self::Guide => Self::Background,
            Self::Background => Self::DryRun,
            Self::DryRun => Self::Live,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelSpeed {
    /// Lowest latency with high-precision visual grounding (`minimal` thinking + crisp `1600px / q86 / high`).
    #[default]
    Fastest,
    /// minimal/low reasoning + high detail vision
    Default,
    /// medium reasoning + high detail vision for complex multi-step workflows
    Deep,
}

impl ModelSpeed {
    pub fn reasoning_effort(self) -> &'static str {
        match self {
            Self::Fastest => "minimal",
            Self::Default => "low",
            Self::Deep => "medium",
        }
    }

    pub fn image_detail(self) -> &'static str {
        match self {
            // High detail across all speed tiers prevents Ark/VLM server-side upscaling blur
            // and preserves sub-icon click precision even on lightweight fast models (`seed-lite`).
            Self::Fastest | Self::Default | Self::Deep => "high",
        }
    }

    pub fn jpeg_quality(self) -> u8 {
        match self {
            Self::Fastest => 86,
            Self::Default => 86,
            Self::Deep => 88,
        }
    }

    pub fn max_image_width(self) -> u32 {
        match self {
            Self::Fastest => 1600,
            Self::Default => 1920,
            Self::Deep => 2560,
        }
    }

    /// Crisp output token budget for desktop action turns.
    pub fn max_action_output_tokens(self) -> u32 {
        match self {
            Self::Fastest => 1024,
            Self::Default => 2400,
            Self::Deep => 6144,
        }
    }
}

/// Volcengine Ark models verified to support `thinking: {"type": "disabled"}`.
pub fn supports_thinking_disabled(model: &str) -> bool {
    model.starts_with("deepseek-v4-1-flash")
        || model.starts_with("doubao-seed-2-2-turbo")
        || model.starts_with("coze-2-2-turbo")
        || model.starts_with("doubao-seed-2-1-lite-ultra-vision")
        || model.starts_with("doubao-seed-evolving")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionSpeed {
    Deliberate,
    Balanced,
    #[default]
    Fast,
}

impl ActionSpeed {
    /// Cursor travel duration in milliseconds.
    pub fn cursor_travel_ms(self) -> u64 {
        match self {
            Self::Deliberate => 340,
            Self::Balanced => 160,
            Self::Fast => 12,
        }
    }

    /// Delay between consecutive batched actions in milliseconds.
    pub fn step_dwell_ms(self) -> u64 {
        match self {
            Self::Deliberate => 220,
            Self::Balanced => 90,
            Self::Fast => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CursorMode {
    #[default]
    System,
    Secondary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FocusControl {
    #[default]
    Automatic,
    KeepInDoudive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureStrategy {
    /// Record short H.264+AAC MP4 clip (video + audio track together) during voice utterance.
    AutoVideoAudio,
    /// Send latest JPEG screen frame + raw 16kHz WAV audio together.
    #[default]
    ImageAndAudio,
    /// Visual frames only (text interaction).
    ImageOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LiveBackendKind {
    /// Volcengine Ark (temporal keyframe video stream + KV-cached reactive loop) + Seed-Realtime voice.
    #[default]
    Volcengine,
    /// OpenAI Responses API (GPT-6.1 Terra / Sol / Astra or compatible endpoint).
    #[serde(rename = "openai")]
    OpenAi,
    /// Native full-duplex bidirectional video + audio WebSocket (Gemini Live API v1beta).
    GeminiLive,
}

impl LiveBackendKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Volcengine => "Volcengine Ark (视频帧流响应式)",
            Self::OpenAi => "OpenAI",
            Self::GeminiLive => "Gemini Live (全双工实时视频流)",
        }
    }
}

/// Returns true when the configured OpenAI model uses the native full-duplex
/// WebSocket Realtime API (`wss://.../realtime`) instead of HTTP Responses API.
pub fn is_openai_realtime_model(model: &str) -> bool {
    model.trim().to_ascii_lowercase().contains("realtime")
}

/// Returns true when the configured OpenAI Responses model natively accepts
/// `input_audio` (`audio_url: data:audio/wav;base64,...`) alongside `input_image`
/// in a single Responses API hop (empirically verified on `gpt-6.3-astra`).
pub fn is_openai_native_audio_model(model: &str) -> bool {
    model
        .trim()
        .to_ascii_lowercase()
        .starts_with("gpt-6.3-astra")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AstraCostMode {
    /// Eco / 极简省钱版: audio turns on `gpt-6.3-astra` Standard (no Fast, effort=low)
    /// with seamless handoff to `gpt-6.2-sol` Standard ($2/$10) on Steps 2..N & typed turns.
    #[default]
    Eco,
    /// Full / 满血旗舰版: full `gpt-6.3-astra` Fast (`priority`) or Standard end-to-end with
    /// adaptive effort and cross-turn 6.3 WS conversation chains.
    Full,
}

impl AstraCostMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Eco => "极简省钱版 (6.3 Std + 6.2-Sol 接力)",
            Self::Full => "满血旗舰版 (全程 6.3 Astra)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PillAnchor {
    Left,
    #[default]
    Center,
    Right,
}

/// "auto" resolves in AppKit so appearance changes also update existing annotations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayTheme {
    pub bg_hex: String,
    pub text_hex: String,
    pub accent_hex: String,
}

impl Default for OverlayTheme {
    fn default() -> Self {
        Self {
            bg_hex: "auto".into(),
            text_hex: "auto".into(),
            accent_hex: "auto".into(),
        }
    }
}

impl OverlayTheme {
    /// Earlier builds always persisted the whole light preset. Only migrate
    /// that exact preset. Keep even a single customized channel intact.
    pub fn colors(&self) -> (&str, &str, &str) {
        let colors = (
            self.bg_hex.as_str(),
            self.text_hex.as_str(),
            self.accent_hex.as_str(),
        );
        match colors {
            ("#FFFFFFF6", "#111827FF", "#3B82F6FF") => ("auto", "auto", "auto"),
            _ => colors,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: String,
    pub label: String,
    pub supports_audio: bool,
    pub supports_video: bool,
    pub supports_gui: bool,
    pub supports_system_one: bool,
    pub context_k: u32,
    pub badge: String,
}

pub fn builtin_model_presets() -> Vec<ModelPreset> {
    // The picker, doctor and audio router share this list. Only mark direct
    // audio after checking billed audio tokens and a correct multimodal call.
    let preset = |id: &str, label: &str, audio: bool, context_k| ModelPreset {
        id: id.into(),
        label: label.into(),
        supports_audio: audio,
        supports_video: true,
        supports_gui: true,
        supports_system_one: id == SYSTEM_ONE_MODEL_ID,
        context_k,
        badge: if audio {
            "音频 · 视频 · 文字"
        } else {
            "视频 · 文字"
        }
        .into(),
    };
    vec![
        preset(
            DEFAULT_ACTION_MODEL,
            "Seed 2.2 Turbo (智能+极速默认 · 亚像素)",
            true,
            1024,
        ),
        preset(
            "doubao-seed-2-1-lite-ultra-vision-260920",
            "Seed 2.1 Lite Ultra Vision (极速轻量 · 1.2s)",
            true,
            1024,
        ),
        preset(
            "coze-2-2-turbo-261215",
            "Coze 2.2 Turbo (亚像素高精度 · 1.9s)",
            true,
            1024,
        ),
        preset(
            "deepseek-v4-1-flash-261214",
            "DeepSeek V4.1 Flash",
            false,
            1024,
        ),
        preset("doubao-seed-2-0-mini-260428", "Seed 2.0 Mini", true, 256),
        preset(RECOVERY_MODEL, "Seed Evolving", true, 1024),
        preset(SYSTEM_ONE_MODEL_ID, "Seed 2.1 Lite", true, 1024),
        preset("doubao-seed-2-1-pro-260915", "Seed 2.1 Pro", false, 1024),
    ]
}

pub fn builtin_openai_model_presets() -> Vec<ModelPreset> {
    let preset =
        |id: &str, label: &str, audio: bool, video: bool, context_k, badge: &str| ModelPreset {
            id: id.into(),
            label: label.into(),
            supports_audio: audio,
            supports_video: video,
            supports_gui: true,
            supports_system_one: false,
            context_k,
            badge: badge.into(),
        };
    vec![preset(
        "gpt-6.3-astra",
        "GPT-6.3 Astra (原声单跳 · 旗舰)",
        true,
        false,
        1050,
        "原声直听 · 屏幕大字 · 玻璃浮板",
    )]
}

pub fn builtin_gemini_model_presets() -> Vec<ModelPreset> {
    vec![ModelPreset {
        id: DEFAULT_GEMINI_LIVE_MODEL.into(),
        label: "Gemini 4 Live".into(),
        supports_audio: true,
        supports_video: true,
        supports_gui: true,
        supports_system_one: false,
        context_k: 128,
        badge: "全双工视频 · 音频".into(),
    }]
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(default)]
    pub config_version: u32,
    pub base_url: String,
    pub system_one_url: String,
    pub active_model: String,
    pub audio_fallback_model: String,
    pub system_one_model: String,
    pub live_backend: LiveBackendKind,
    pub openai_base_url: String,
    pub openai_model: String,
    pub gemini_live_model: String,
    pub operating_mode: OperatingMode,
    pub model_speed: ModelSpeed,
    pub action_speed: ActionSpeed,
    pub cursor_mode: CursorMode,
    pub focus_control: FocusControl,
    pub capture_strategy: CaptureStrategy,
    pub enable_system_one_probe: bool,
    pub prefer_realtime: bool,
    /// A second, duration-billed service. Existing installations must opt in.
    pub parallel_speech: bool,
    pub require_wake_word: bool,
    pub pause_on_other_mic: bool,
    pub enable_ax_tree: bool,
    pub enable_document_edits: bool,
    pub adaptive_recovery: bool,
    pub enable_session_cache: bool,
    pub completion_tip: bool,
    pub enable_voice_reply: bool,
    pub enable_auto_memory: bool,
    pub enable_openai_steer: bool,
    /// Opt in to GPT-Live audio independently of continuous display sharing.
    /// Earlier profiles only stored `enable_openai_live_video`.
    pub enable_openai_live: bool,
    pub enable_openai_live_video: bool,
    pub enable_openai_priority_tier: bool,
    /// Independent Fast/Priority tier toggle for the A/B branch (defaults to `true`
    /// so both Route A Astra and Route B Terra run in Fast mode out of the box
    /// without mutating legacy `enable_openai_priority_tier` in shared config).
    #[serde(default = "default_true")]
    pub ab_fast_tier: bool,
    /// Parallel voice reply toggle (defaults to `false` so Doudive stays quiet like native
    /// Skydive and presents clean on-screen typography unless the user opts in to speech).
    #[serde(default)]
    pub ab_voice_reply: bool,
    /// Cost/performance profile for GPT-6.3 Astra (`eco` = 6.3 Standard first-hop + Terra
    /// Standard handoff; `full` = end-to-end 6.3 Fast). Defaults to `eco` to protect balance.
    #[serde(default)]
    pub astra_cost_mode: AstraCostMode,
    /// Opt-in Volcengine Ark Fast service tier (`service_tier: "fast"`). Requires a user-supplied
    /// Fast-enabled Ark inference endpoint (`ark_fast_endpoint`, e.g. `ep-...`).
    #[serde(default)]
    pub ark_fast_tier: bool,
    /// User-configured Volcengine Ark Fast inference endpoint ID (`ep-...`).
    #[serde(default)]
    pub ark_fast_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_openai_steer_pref: Option<bool>,
    pub custom_instructions: String,
    pub overlay_theme: OverlayTheme,
    pub locked_display_id: Option<u32>,
    pub pill_anchor: PillAnchor,
    pub max_steps_per_turn: usize,
    pub confirm_countdown_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            base_url: DEFAULT_ARK_BASE_URL.to_string(),
            system_one_url: DEFAULT_SYSTEM_ONE_URL.to_string(),
            active_model: DEFAULT_ACTION_MODEL.to_string(),
            audio_fallback_model: DEFAULT_MODEL_ID.to_string(),
            system_one_model: SYSTEM_ONE_MODEL_ID.to_string(),
            live_backend: LiveBackendKind::Volcengine,
            openai_base_url: DEFAULT_OPENAI_BASE_URL.to_string(),
            openai_model: DEFAULT_OPENAI_MODEL.to_string(),
            gemini_live_model: DEFAULT_GEMINI_LIVE_MODEL.to_string(),
            operating_mode: OperatingMode::Live,
            model_speed: ModelSpeed::Fastest,
            action_speed: ActionSpeed::Fast,
            cursor_mode: CursorMode::System,
            focus_control: FocusControl::Automatic,
            capture_strategy: CaptureStrategy::ImageAndAudio,
            enable_system_one_probe: false,
            prefer_realtime: true,
            parallel_speech: false,
            require_wake_word: false,
            pause_on_other_mic: false,
            enable_ax_tree: true,
            enable_document_edits: true,
            adaptive_recovery: true,
            enable_session_cache: true,
            completion_tip: false,
            enable_voice_reply: false,
            enable_auto_memory: true,
            enable_openai_steer: false,
            enable_openai_live: false,
            enable_openai_live_video: false,
            enable_openai_priority_tier: false,
            ab_fast_tier: true,
            ab_voice_reply: false,
            astra_cost_mode: AstraCostMode::Eco,
            ark_fast_tier: false,
            ark_fast_endpoint: String::new(),
            legacy_openai_steer_pref: None,
            custom_instructions: "在目标应用内完成操作，保留结果供检查。只在我提问时简短回答。"
                .to_string(),
            overlay_theme: OverlayTheme::default(),
            locked_display_id: None,
            pill_anchor: PillAnchor::Center,
            max_steps_per_turn: 80,
            confirm_countdown_secs: 8,
        }
    }
}

impl Settings {
    pub fn config_dir() -> PathBuf {
        if let Some(lock) = CONFIG_DIR_OVERRIDE.get() {
            if let Ok(guard) = lock.read() {
                if let Some(dir) = guard.as_ref() {
                    return dir.clone();
                }
            }
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        home.join("Library")
            .join("Application Support")
            .join("Doudive")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    pub fn load() -> Self {
        Self::load_from_path(&Self::config_path())
    }

    pub fn save(&self) -> Result<()> {
        self.save_to_path(&Self::config_path())
    }

    /// Migrate legacy (`config_version < CURRENT_CONFIG_VERSION`) settings once
    /// without overwriting user choices persisted at `CURRENT_CONFIG_VERSION` or newer.
    pub fn migrate_if_needed(&mut self) -> bool {
        if self.config_version >= CURRENT_CONFIG_VERSION {
            return false;
        }
        if self.config_version < 2 {
            self.enable_session_cache = true;
            self.parallel_speech = false;
            self.pause_on_other_mic = false;
        }
        if self.config_version < 3 {
            if self.active_model == "deepseek-v4-1-flash-261214" {
                self.active_model = DEFAULT_ACTION_MODEL.to_string();
            }
            if self.audio_fallback_model == "doubao-seed-2-0-mini-260428" {
                self.audio_fallback_model = DEFAULT_MODEL_ID.to_string();
            }
            self.enable_system_one_probe = false;
        }
        if self.config_version < 4 {
            // Upgrade previous v3 default (Seed 2.2 Turbo, ~1.55-2.35s) to ultra-fast reactive default
            // (Seed 2.1 Lite Ultra Vision, ~0.9s) while preserving custom endpoints and other explicit choices.
            if self.active_model == "doubao-seed-2-2-turbo-261215"
                && self.base_url.trim_end_matches('/') == DEFAULT_ARK_BASE_URL
            {
                self.active_model = DEFAULT_ACTION_MODEL.to_string();
            }
            if self.audio_fallback_model == DEFAULT_ACTION_MODEL
                && self.base_url.trim_end_matches('/') == DEFAULT_ARK_BASE_URL
            {
                self.audio_fallback_model = DEFAULT_MODEL_ID.to_string();
            }
        }
        // Preserve explicit `gpt-6.1-terra` flagship selection when the user selected OpenAI;
        // only update untouched background default slots when OpenAI was not the active backend.
        if self.config_version < 5
            && self.live_backend != LiveBackendKind::OpenAi
            && self.openai_model == "gpt-6.1-terra"
        {
            self.openai_model = DEFAULT_OPENAI_MODEL.to_string();
        }
        // v5 implicitly defaulted `enable_openai_steer` to true without explicit user trial opt-in.
        // Preserve the raw v5 boolean in `legacy_openai_steer_pref` and gate effective default to false.
        if self.config_version < 6 && self.enable_openai_steer {
            self.legacy_openai_steer_pref = Some(true);
            self.enable_openai_steer = false;
        }
        if self.config_version < 7 {
            // Upgrade previous v6 Lite default to Seed 2.2 Turbo for higher planning IQ,
            // sub-pixel accuracy, and zero-thinking speed while preserving custom endpoints.
            if self.active_model == "doubao-seed-2-1-lite-ultra-vision-260920"
                && self.base_url.trim_end_matches('/') == DEFAULT_ARK_BASE_URL
            {
                self.active_model = DEFAULT_ACTION_MODEL.to_string();
            }
        }
        self.config_version = CURRENT_CONFIG_VERSION;
        true
    }

    /// A Live session and a Responses executor have different endpoints and
    /// tool contracts. Accept the Live ID in migrated profiles, but never
    /// submit it to Responses or infer permission to share a display.
    pub fn normalize_live_model(&mut self) -> bool {
        if self
            .openai_model
            .trim()
            .eq_ignore_ascii_case("gpt-live-1.2")
        {
            self.openai_model = "gpt-6.1-terra".into();
            self.enable_openai_live = true;
            return true;
        }
        false
    }

    pub fn use_openai_live(&self) -> bool {
        // Retired in the A/B branch: GPT-Live 1.2 cold handshakes & slow transcripts
        // are replaced by Route A (GPT-6.3 Astra native audio) and Route B (Whisper + Terra Fast).
        false
    }

    pub fn use_openai_native_audio(&self) -> bool {
        self.live_backend == LiveBackendKind::OpenAi
            && is_openai_native_audio_model(&self.openai_model)
    }

    /// Returns true when the Volcengine Ark backend is configured with an audio-capable
    /// Doubao Seed model (`doubao-seed-2-2-turbo-261215`, `doubao-seed-2-1-lite-ultra-vision`,
    /// `doubao-seed-evolving`, etc.) that accepts native `input_audio` WAV single-hop turns.
    pub fn use_volcengine_native_audio(&self) -> bool {
        self.live_backend == LiveBackendKind::Volcengine && self.active_model_supports_audio()
    }

    /// Returns true when either OpenAI (`gpt-6.3-astra`) or Volcengine Ark (`doubao-seed-*`)
    /// runs on the unified single-hop native-audio + Skydive visual typography engine.
    pub fn use_unified_native_audio(&self) -> bool {
        self.use_openai_native_audio() || self.use_volcengine_native_audio()
    }

    pub fn is_astra_eco_mode(&self) -> bool {
        self.use_openai_native_audio() && self.astra_cost_mode == AstraCostMode::Eco
    }

    pub fn effective_openai_priority_tier(&self) -> bool {
        if self.is_astra_eco_mode() {
            return false;
        }
        self.ab_fast_tier || self.enable_openai_priority_tier
    }

    pub fn effective_voice_reply(&self) -> bool {
        self.enable_voice_reply || self.ab_voice_reply
    }

    /// Returns true when Volcengine Ark Fast tier (`service_tier: "fast"`) is actively armed
    /// with a non-empty Fast endpoint ID (`ark_fast_endpoint` or an `ep-` active model).
    pub fn effective_ark_fast_tier(&self) -> bool {
        self.live_backend == LiveBackendKind::Volcengine
            && self.ark_fast_tier
            && (!self.ark_fast_endpoint.trim().is_empty()
                || self.active_model.trim().starts_with("ep-"))
    }

    fn load_from_path(path: &Path) -> Self {
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(mut parsed) = toml::from_str::<Settings>(&raw) {
                let migrated = parsed.migrate_if_needed();
                if parsed.normalize_live_model() || migrated {
                    let _ = parsed.save_to_path(path);
                }
                return parsed;
            }
        }
        Self::default()
    }

    fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("create config dir {:?}", dir))?;
        }
        let raw = toml::to_string_pretty(self)?;
        let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
        if fs::write(&tmp, &raw).is_ok() {
            if fs::rename(&tmp, path).is_ok() {
                return Ok(());
            }
            let _ = fs::remove_file(&tmp);
        }
        fs::write(path, raw)?;
        Ok(())
    }

    /// Keep explicit endpoint/model choices intact while allowing KV prefix caching.
    pub fn allows_recovery_model(&self) -> bool {
        self.live_backend == LiveBackendKind::Volcengine
            && self.adaptive_recovery
            && self.operating_mode == OperatingMode::Live
            && self.base_url.trim_end_matches('/') == DEFAULT_ARK_BASE_URL
            && (self.active_model == DEFAULT_ACTION_MODEL
                || self.active_model == "doubao-seed-2-1-lite-ultra-vision-260920")
            && self.model_speed == ModelSpeed::Fastest
    }

    /// Returns the active model ID for the currently selected backend provider.
    pub fn effective_action_model(&self) -> &str {
        match self.live_backend {
            LiveBackendKind::Volcengine => {
                let ep = self.ark_fast_endpoint.trim();
                if self.ark_fast_tier && !ep.is_empty() {
                    ep
                } else {
                    &self.active_model
                }
            }
            LiveBackendKind::OpenAi => &self.openai_model,
            LiveBackendKind::GeminiLive => &self.gemini_live_model,
        }
    }

    /// Returns the active HTTP/WS endpoint for the currently selected backend provider.
    pub fn effective_endpoint(&self) -> &str {
        match self.live_backend {
            LiveBackendKind::Volcengine => &self.base_url,
            LiveBackendKind::OpenAi => &self.openai_base_url,
            LiveBackendKind::GeminiLive => "wss://generativelanguage.googleapis.com",
        }
    }

    pub fn active_model_supports_audio(&self) -> bool {
        builtin_model_presets()
            .into_iter()
            .find(|p| p.id == self.active_model)
            .map(|p| p.supports_audio)
            .unwrap_or(true)
    }

    /// Recheck clipped speech (including supervision) from raw audio without
    /// prompt hints. Do not silently change a custom endpoint or model.
    pub fn model_for_audio_review(&self) -> &str {
        if self.base_url == DEFAULT_ARK_BASE_URL
            && self.active_model == DEFAULT_ACTION_MODEL
            && self.audio_fallback_model == DEFAULT_MODEL_ID
        {
            AUDIO_REVIEW_MODEL
        } else {
            self.model_for_audio_turn()
        }
    }

    /// Model ID to use for a request containing raw audio or audio-bearing video.
    pub fn model_for_audio_turn(&self) -> &str {
        if self.active_model_supports_audio() {
            &self.active_model
        } else {
            &self.audio_fallback_model
        }
    }

    /// Distinct backup audio model for clipped-speech review when the primary
    /// review model returns a transient availability error (403/404/429).
    pub fn audio_review_fallback(&self) -> Option<&str> {
        if self.base_url != DEFAULT_ARK_BASE_URL || self.active_model != DEFAULT_ACTION_MODEL {
            return None;
        }
        let primary = self.model_for_audio_review();
        if self.model_for_audio_turn() != primary {
            Some(self.model_for_audio_turn())
        } else if self.audio_fallback_model != primary && !self.audio_fallback_model.is_empty() {
            Some(&self.audio_fallback_model)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Keychain,
    EnvVar,
    DotEnvFile,
    Missing,
}

impl KeySource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Keychain => "macOS Keychain",
            Self::EnvVar => "环境变量",
            Self::DotEnvFile => "工作区 .env",
            Self::Missing => "未配置",
        }
    }
}

/// Resolve the Volcengine Ark API key cleanly without ever logging its plaintext.
/// Priority: macOS Keychain -> ARK_API_KEY env var -> local `.env` file.
pub fn resolve_api_key(workspace_hint: Option<&Path>) -> (SecretKey, KeySource) {
    resolve_key(
        KEYCHAIN_SERVICE,
        KEYCHAIN_ACCOUNT,
        "ARK_API_KEY",
        workspace_hint,
    )
}

/// Speech and Ark are independent services. Never send one credential to the other.
pub fn resolve_realtime_key() -> (SecretKey, KeySource) {
    resolve_key(REALTIME_SERVICE, REALTIME_ACCOUNT, REALTIME_KEY_ENV, None)
}

/// Optional Gemini Live API key for native full-duplex video + audio WebSocket streaming.
/// Priority: macOS Keychain -> GEMINI_API_KEY env var -> local `.env` file.
pub fn resolve_gemini_api_key(workspace_hint: Option<&Path>) -> (SecretKey, KeySource) {
    resolve_key(
        GEMINI_KEYCHAIN_SERVICE,
        GEMINI_KEYCHAIN_ACCOUNT,
        GEMINI_API_KEY_ENV,
        workspace_hint,
    )
}

/// Optional OpenAI API key for GPT-6.1 Terra / Responses API execution.
/// Priority: macOS Keychain -> OPENAI_API_KEY env var -> local `.env` file.
pub fn resolve_openai_api_key(workspace_hint: Option<&Path>) -> (SecretKey, KeySource) {
    resolve_key(
        OPENAI_KEYCHAIN_SERVICE,
        OPENAI_KEYCHAIN_ACCOUNT,
        OPENAI_API_KEY_ENV,
        workspace_hint,
    )
}

fn resolve_key(
    service: &str,
    account: &str,
    var: &str,
    workspace_hint: Option<&Path>,
) -> (SecretKey, KeySource) {
    if let Some(k) = read_keychain_secret(service, account) {
        if !k.is_empty() {
            return (k, KeySource::Keychain);
        }
    }

    if let Ok(env_val) = std::env::var(var) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            return (SecretKey::new(trimmed), KeySource::EnvVar);
        }
    }

    let mut candidates = Vec::new();
    if let Some(hint) = workspace_hint {
        candidates.push(hint.join(".env"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(".env"));
    }
    // Finder starts apps with a different cwd. Only look next to this bundle
    // (or in the project containing a debug/release build).
    if let Ok(exe) = std::env::current_exe() {
        for parent in exe.ancestors().skip(1).take(4) {
            if parent.extension().is_some_and(|ext| ext == "app") {
                if let Some(root) = parent.parent() {
                    candidates.push(root.join(".env"));
                }
                break;
            }
            if parent.join("Cargo.toml").is_file() {
                candidates.push(parent.join(".env"));
                break;
            }
        }
    }
    candidates.push(Settings::config_dir().join(".env"));

    for path in candidates {
        if let Some(val) = read_dotenv_key(&path, var) {
            if !val.is_empty() {
                return (SecretKey::new(val), KeySource::DotEnvFile);
            }
        }
    }

    (SecretKey::default(), KeySource::Missing)
}

pub fn save_keychain_api_key(api_key: &str) -> Result<()> {
    save_keychain_secret(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, api_key)
}

pub fn save_realtime_key(api_key: &str) -> Result<()> {
    save_keychain_secret(REALTIME_SERVICE, REALTIME_ACCOUNT, api_key)
}

pub fn save_gemini_api_key(api_key: &str) -> Result<()> {
    save_keychain_secret(GEMINI_KEYCHAIN_SERVICE, GEMINI_KEYCHAIN_ACCOUNT, api_key)
}

pub fn save_openai_api_key(api_key: &str) -> Result<()> {
    save_keychain_secret(OPENAI_KEYCHAIN_SERVICE, OPENAI_KEYCHAIN_ACCOUNT, api_key)
}

#[cfg(target_os = "macos")]
fn save_keychain_secret(service: &str, account: &str, api_key: &str) -> Result<()> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        anyhow::bail!("API key cannot be empty");
    }
    // Keep credentials in process. Use the same service/account pair as previous
    // versions so existing login keychain items can be updated in place.
    set_generic_password(service, account, trimmed.as_bytes())
        .context("macOS Keychain write failed")
}

#[cfg(not(target_os = "macos"))]
fn save_keychain_secret(service: &str, account: &str, api_key: &str) -> Result<()> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        anyhow::bail!("API key cannot be empty");
    }
    let store = MEMORY_SECRETS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut guard = store
        .lock()
        .map_err(|_| anyhow::anyhow!("secret store lock poisoned"))?;
    guard.insert(
        (service.to_owned(), account.to_owned()),
        SecretKey::new(trimmed),
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_keychain_secret(service: &str, account: &str) -> Option<SecretKey> {
    let query = PasswordOptions::new_generic_password(service, account);
    let bytes = Zeroizing::new(generic_password(query).ok()?);
    let key = std::str::from_utf8(&bytes).ok()?.trim();
    (!key.is_empty()).then(|| SecretKey::new(key))
}

#[cfg(not(target_os = "macos"))]
fn read_keychain_secret(service: &str, account: &str) -> Option<SecretKey> {
    let store = MEMORY_SECRETS.get()?;
    let guard = store.lock().ok()?;
    guard
        .get(&(service.to_owned(), account.to_owned()))
        .cloned()
}

/// Clear all in-memory runtime API keys on non-macOS targets (e.g., when a user removes a key).
#[cfg(not(target_os = "macos"))]
pub fn clear_runtime_secret(service_kind: &str) {
    let pair = match service_kind {
        "ark" => (KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT),
        "realtime" => (REALTIME_SERVICE, REALTIME_ACCOUNT),
        "openai" => (OPENAI_KEYCHAIN_SERVICE, OPENAI_KEYCHAIN_ACCOUNT),
        "gemini" => (GEMINI_KEYCHAIN_SERVICE, GEMINI_KEYCHAIN_ACCOUNT),
        _ => return,
    };
    if let Some(store) = MEMORY_SECRETS.get() {
        if let Ok(mut guard) = store.lock() {
            guard.remove(&(pair.0.to_owned(), pair.1.to_owned()));
        }
    }
}

pub fn read_dotenv_key(path: &Path, key_name: &str) -> Option<String> {
    let raw = Zeroizing::new(fs::read_to_string(path).ok()?);
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cleaned = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        if let Some((k, v)) = cleaned.split_once('=') {
            if k.trim() == key_name {
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paid_parallel_speech_requires_opt_in_and_survives_reopening_settings() {
        let mut old: Settings = toml::from_str("prefer_realtime = true\n").unwrap();
        assert!(!old.parallel_speech);
        old.parallel_speech = true;
        let saved = toml::to_string(&old).unwrap();
        let loaded: Settings = toml::from_str(&saved).unwrap();
        assert!(loaded.prefer_realtime && loaded.parallel_speech);
    }

    #[test]
    fn overlay_defaults_follow_the_app_without_clobbering_custom_colors() {
        let automatic = ("auto", "auto", "auto");
        assert_eq!(Settings::default().overlay_theme.colors(), automatic);
        let mut saved = toml::from_str::<Settings>(
            r##"[overlay_theme]
bg_hex = "#FFFFFFF6"
text_hex = "#111827FF"
accent_hex = "#3B82F6FF""##,
        )
        .unwrap();
        assert_eq!(saved.overlay_theme.colors(), automatic);
        saved.overlay_theme.accent_hex = "#225566".into();
        let config = toml::to_string(&saved).unwrap();
        let restored: Settings = toml::from_str(&config).unwrap();
        assert_eq!(
            restored.overlay_theme.colors(),
            ("#FFFFFFF6", "#111827FF", "#225566")
        );
    }

    #[test]
    fn rejects_blank_secrets_before_touching_the_keychain() {
        assert!(save_keychain_secret("unused", "unused", " \r\n").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "uses a disposable item in the current macOS login keychain"]
    fn isolated_keychain_round_trip() {
        use security_framework::passwords::delete_generic_password;
        let service = format!("com.doudive.test.{}", uuid::Uuid::new_v4());
        const ACCOUNT: &str = "temporary";
        struct Item<'a>(&'a str);
        impl Drop for Item<'_> {
            fn drop(&mut self) {
                let _ = delete_generic_password(self.0, ACCOUNT);
            }
        }
        let item = Item(&service);
        for value in ["first test value", "updated test value"] {
            save_keychain_secret(&service, ACCOUNT, &format!(" {value}\n")).unwrap();
            let key = read_keychain_secret(&service, ACCOUNT).unwrap();
            assert!(key.expose() == value);
            assert!(read_keychain_secret(&service, "different").is_none());
        }
        drop(item);
        assert!(read_keychain_secret(&service, ACCOUNT).is_none());
    }

    #[test]
    fn secret_key_redacts_debug_and_masks_display() {
        let secret = SecretKey::new("abcd1234-xxxx-yyyy-9876");
        assert_eq!(format!("{:?}", secret), "[REDACTED]");
        assert_eq!(format!("{}", secret), "abcd...9876");
        assert!(!format!("{:?}", secret).contains("1234"));
    }

    #[test]
    fn clipped_audio_verification_preserves_user_routing() {
        let mut s = Settings::default();
        assert_eq!(s.model_for_audio_review(), AUDIO_REVIEW_MODEL);
        assert_eq!(s.model_for_audio_turn(), DEFAULT_ACTION_MODEL);
        s.base_url = "https://example.invalid".into();
        assert_eq!(s.model_for_audio_review(), DEFAULT_ACTION_MODEL);
        s.base_url = DEFAULT_ARK_BASE_URL.to_string();
        s.active_model = "deepseek-v4-1-flash-261214".into();
        s.audio_fallback_model = "ep-test".into();
        assert_eq!(s.model_for_audio_review(), "ep-test");
        s.active_model = DEFAULT_MODEL_ID.to_string();
        assert_eq!(s.model_for_audio_review(), DEFAULT_MODEL_ID);
    }

    #[test]
    fn picker_and_input_router_agree() {
        let presets = builtin_model_presets();
        let mut names = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        for p in &presets {
            assert!(names.insert(&p.label) && ids.insert(&p.id));
            let s = Settings {
                active_model: p.id.clone(),
                ..Settings::default()
            };
            assert_eq!(
                s.model_for_audio_turn(),
                if p.supports_audio {
                    &p.id
                } else {
                    &s.audio_fallback_model
                }
            );
            assert_eq!(s.model_for_audio_turn() == s.active_model, p.supports_audio);
        }
        assert_eq!(presets[0].id, DEFAULT_ACTION_MODEL);
    }

    #[test]
    fn model_audio_fallback_routes_non_audio_models() {
        let mut s = Settings::default();
        assert_eq!(s.active_model, DEFAULT_ACTION_MODEL);
        assert!(s.active_model_supports_audio());
        assert_eq!(s.model_for_audio_turn(), DEFAULT_ACTION_MODEL);
        s.active_model = "deepseek-v4-1-flash-261214".into();
        assert!(!s.active_model_supports_audio());
        assert_eq!(s.model_for_audio_turn(), DEFAULT_MODEL_ID);
        s.active_model = "doubao-seed-2-1-pro-260915".into();
        assert!(!s.active_model_supports_audio());
        assert_eq!(s.model_for_audio_turn(), DEFAULT_MODEL_ID);
    }

    #[test]
    fn fastest_speed_uses_high_precision_capture_and_disables_system_one_probe() {
        assert_eq!(ModelSpeed::Fastest.max_image_width(), 1600);
        assert_eq!(ModelSpeed::Fastest.jpeg_quality(), 86);
        assert_eq!(ModelSpeed::Fastest.image_detail(), "high");
        assert_eq!(ModelSpeed::Default.max_image_width(), 1920);
        assert_eq!(ModelSpeed::Default.image_detail(), "high");
        assert_eq!(ModelSpeed::Deep.max_image_width(), 2560);
        assert_eq!(ModelSpeed::Deep.image_detail(), "high");
        assert!(!Settings::default().enable_system_one_probe);
    }

    #[test]
    fn operating_mode_cycles_all_four_modes() {
        let m = OperatingMode::Live;
        assert_eq!(m.next(), OperatingMode::Guide);
        assert_eq!(m.next().next(), OperatingMode::Background);
        assert_eq!(m.next().next().next(), OperatingMode::DryRun);
        assert_eq!(m.next().next().next().next(), OperatingMode::Live);
    }

    #[test]
    fn defaults_enable_session_cache_without_blocking_recovery_or_other_mic() {
        let mut s = Settings::default();
        assert!(s.enable_session_cache);
        assert!(!s.pause_on_other_mic);
        assert!(s.allows_recovery_model());
        s.enable_session_cache = false;
        assert!(s.allows_recovery_model());
        s.adaptive_recovery = false;
        assert!(!s.allows_recovery_model());
    }

    #[test]
    fn thinking_disabled_support_matches_verified_ark_models() {
        for model in [
            "deepseek-v4-1-flash-261214",
            "doubao-seed-2-2-turbo-261215",
            "coze-2-2-turbo-261215",
            "doubao-seed-2-1-lite-ultra-vision-260920",
            "doubao-seed-evolving",
        ] {
            assert!(supports_thinking_disabled(model), "{model}");
        }
        for model in [
            "doubao-seed-2-0-mini-260428",
            "doubao-seed-2-1-pro-260915",
            "ep-custom",
        ] {
            assert!(!supports_thinking_disabled(model), "{model}");
        }
        assert!(ModelSpeed::Fastest.max_action_output_tokens() <= 1536);
    }

    #[test]
    fn legacy_v0_and_v1_configs_migrate_once_and_preserve_user_fields() {
        let dir = std::env::temp_dir().join(format!("doudive-cfg-mig-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(dir.clone());

        // Legacy v0 config (no config_version key) with stale defaults + custom user choices.
        let v0_path = dir.join("v0_config.toml");
        fs::write(
            &v0_path,
            r#"
base_url = "https://custom.ark.example/api/v3"
active_model = "doubao-seed-2-2-turbo-261215"
model_speed = "deep"
action_speed = "deliberate"
enable_session_cache = false
parallel_speech = true
pause_on_other_mic = true
custom_instructions = "保留英文术语"
pill_anchor = "right"
locked_display_id = 42
max_steps_per_turn = 55
"#,
        )
        .unwrap();

        let migrated = Settings::load_from_path(&v0_path);
        assert_eq!(migrated.config_version, CURRENT_CONFIG_VERSION);
        assert!(migrated.enable_session_cache);
        assert!(!migrated.parallel_speech);
        assert!(!migrated.pause_on_other_mic);
        assert_eq!(migrated.base_url, "https://custom.ark.example/api/v3");
        assert_eq!(migrated.active_model, "doubao-seed-2-2-turbo-261215");
        assert_eq!(migrated.model_speed, ModelSpeed::Deep);
        assert_eq!(migrated.action_speed, ActionSpeed::Deliberate);
        assert_eq!(migrated.custom_instructions, "保留英文术语");
        assert_eq!(migrated.pill_anchor, PillAnchor::Right);
        assert_eq!(migrated.locked_display_id, Some(42));
        assert_eq!(migrated.max_steps_per_turn, 55);

        // Persisted file now carries config_version = CURRENT_CONFIG_VERSION.
        let persisted: Settings = toml::from_str(&fs::read_to_string(&v0_path).unwrap()).unwrap();
        assert_eq!(persisted.config_version, CURRENT_CONFIG_VERSION);
        assert!(persisted.enable_session_cache);
        assert!(!persisted.parallel_speech);
        assert!(!persisted.pause_on_other_mic);

        // Legacy v1 config also migrates to v2 while preserving user choices.
        let v1_path = dir.join("v1_config.toml");
        fs::write(
            &v1_path,
            r#"
config_version = 1
active_model = "doubao-seed-2-1-pro-260915"
enable_session_cache = false
parallel_speech = true
pause_on_other_mic = true
"#,
        )
        .unwrap();

        let migrated_v1 = Settings::load_from_path(&v1_path);
        assert_eq!(migrated_v1.config_version, CURRENT_CONFIG_VERSION);
        assert!(migrated_v1.enable_session_cache);
        assert!(!migrated_v1.parallel_speech);
        assert!(!migrated_v1.pause_on_other_mic);
        assert_eq!(migrated_v1.active_model, "doubao-seed-2-1-pro-260915");
    }

    #[test]
    fn v2_config_preserves_explicit_user_overrides_on_reload() {
        let dir = std::env::temp_dir().join(format!("doudive-cfg-v2-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(dir.clone());

        let v2_path = dir.join("v2_config.toml");
        fs::write(
            &v2_path,
            format!(
                r#"
config_version = {CURRENT_CONFIG_VERSION}
active_model = "doubao-seed-2-2-turbo-261215"
enable_session_cache = false
parallel_speech = true
pause_on_other_mic = true
"#
            ),
        )
        .unwrap();

        let loaded = Settings::load_from_path(&v2_path);
        assert_eq!(loaded.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(loaded.active_model, "doubao-seed-2-2-turbo-261215");
        assert!(!loaded.enable_session_cache);
        assert!(loaded.parallel_speech);
        assert!(loaded.pause_on_other_mic);

        // Future config versions are never downgraded or overwritten.
        let future_path = dir.join("v3_config.toml");
        fs::write(
            &future_path,
            format!(
                r#"
config_version = {}
enable_session_cache = false
parallel_speech = true
pause_on_other_mic = true
"#,
                CURRENT_CONFIG_VERSION + 1
            ),
        )
        .unwrap();
        let future = Settings::load_from_path(&future_path);
        assert_eq!(future.config_version, CURRENT_CONFIG_VERSION + 1);
        assert!(!future.enable_session_cache);
        assert!(future.parallel_speech);
        assert!(future.pause_on_other_mic);
    }

    #[test]
    fn v2_to_v3_migration_upgrades_legacy_models_without_clobbering_custom_choices() {
        let dir = std::env::temp_dir().join(format!("doudive-cfg-v3-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(dir.clone());

        // Legacy v2 config with old Flash/Mini defaults and explicit v2 toggles.
        let legacy_v2 = dir.join("legacy_v2.toml");
        fs::write(
            &legacy_v2,
            r#"
config_version = 2
active_model = "deepseek-v4-1-flash-261214"
audio_fallback_model = "doubao-seed-2-0-mini-260428"
enable_system_one_probe = true
enable_session_cache = false
parallel_speech = true
"#,
        )
        .unwrap();
        let upgraded = Settings::load_from_path(&legacy_v2);
        assert_eq!(upgraded.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(upgraded.active_model, DEFAULT_ACTION_MODEL);
        assert_eq!(upgraded.audio_fallback_model, DEFAULT_MODEL_ID);
        assert!(!upgraded.enable_system_one_probe);
        // v2 user toggles must NOT be overwritten during v2 -> v4 migration.
        assert!(!upgraded.enable_session_cache);
        assert!(upgraded.parallel_speech);

        // Legacy v2 config with custom user models must preserve those models.
        let custom_v2 = dir.join("custom_v2.toml");
        fs::write(
            &custom_v2,
            r#"
config_version = 2
active_model = "ep-custom-action"
audio_fallback_model = "ep-custom-audio"
enable_system_one_probe = true
"#,
        )
        .unwrap();
        let kept = Settings::load_from_path(&custom_v2);
        assert_eq!(kept.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(kept.active_model, "ep-custom-action");
        assert_eq!(kept.audio_fallback_model, "ep-custom-audio");
        assert!(!kept.enable_system_one_probe);

        // Legacy v3 config with previous Seed 2.2 Turbo default migrates to fast reactive default.
        let legacy_v3 = dir.join("legacy_v3.toml");
        fs::write(
            &legacy_v3,
            r#"
config_version = 3
active_model = "doubao-seed-2-2-turbo-261215"
"#,
        )
        .unwrap();
        let migrated_v3 = Settings::load_from_path(&legacy_v3);
        assert_eq!(migrated_v3.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(migrated_v3.active_model, DEFAULT_ACTION_MODEL);
        assert_eq!(migrated_v3.live_backend, LiveBackendKind::Volcengine);
        assert_eq!(migrated_v3.gemini_live_model, DEFAULT_GEMINI_LIVE_MODEL);
        assert_eq!(migrated_v3.openai_model, DEFAULT_OPENAI_MODEL);

        // Legacy v4 config where user explicitly selected OpenAI + gpt-6.1-terra MUST preserve
        // their flagship Terra model choice rather than silently switching to Realtime!
        let legacy_v4 = dir.join("legacy_v4.toml");
        fs::write(
            &legacy_v4,
            r#"
config_version = 4
live_backend = "openai"
openai_model = "gpt-6.1-terra"
"#,
        )
        .unwrap();
        let migrated_v4 = Settings::load_from_path(&legacy_v4);
        assert_eq!(migrated_v4.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(migrated_v4.openai_model, "gpt-6.1-terra");
        assert!(!is_openai_realtime_model(&migrated_v4.openai_model));

        // Experimental switch lifecycle: fresh install, missing keys, legacy v5 true, legacy v5 false,
        // explicit enable + restart, explicit disable + restart, and unrelated UI edit + restart.
        let fresh = Settings::default();
        assert!(!fresh.enable_openai_steer);
        assert!(!fresh.enable_openai_live_video);
        assert!(!fresh.enable_openai_priority_tier);

        let missing_keys = dir.join("missing_exp.toml");
        fs::write(
            &missing_keys,
            "config_version = 6\nlive_backend = \"openai\"\n",
        )
        .unwrap();
        let loaded_missing = Settings::load_from_path(&missing_keys);
        assert!(!loaded_missing.enable_openai_steer);
        assert!(!loaded_missing.enable_openai_live_video);

        let legacy_v5_true = dir.join("legacy_v5_true.toml");
        fs::write(
            &legacy_v5_true,
            "config_version = 5\nenable_openai_steer = true\n",
        )
        .unwrap();
        let migrated_v5_true = Settings::load_from_path(&legacy_v5_true);
        assert_eq!(migrated_v5_true.config_version, CURRENT_CONFIG_VERSION);
        assert!(!migrated_v5_true.enable_openai_steer);
        assert_eq!(migrated_v5_true.legacy_openai_steer_pref, Some(true));

        let legacy_v6_lite = dir.join("legacy_v6_lite.toml");
        fs::write(
            &legacy_v6_lite,
            "config_version = 6\nactive_model = \"doubao-seed-2-1-lite-ultra-vision-260920\"\n",
        )
        .unwrap();
        let migrated_v6 = Settings::load_from_path(&legacy_v6_lite);
        assert_eq!(migrated_v6.config_version, CURRENT_CONFIG_VERSION);
        assert_eq!(migrated_v6.active_model, DEFAULT_ACTION_MODEL);

        let legacy_v5_false = dir.join("legacy_v5_false.toml");
        fs::write(
            &legacy_v5_false,
            "config_version = 5\nenable_openai_steer = false\n",
        )
        .unwrap();
        let migrated_v5_false = Settings::load_from_path(&legacy_v5_false);
        assert!(!migrated_v5_false.enable_openai_steer);
        assert_eq!(migrated_v5_false.legacy_openai_steer_pref, None);

        let explicit_trial = dir.join("explicit_trial.toml");
        let enabled = migrated_v5_true
            .with_ui_patch(r#"{"enable_openai_steer":true,"enable_openai_live_video":true}"#)
            .unwrap();
        enabled.save_to_path(&explicit_trial).unwrap();
        let reloaded_enabled = Settings::load_from_path(&explicit_trial);
        assert!(reloaded_enabled.enable_openai_steer);
        assert!(reloaded_enabled.enable_openai_live_video);

        // Saving an unrelated option preserves explicit experimental flags across restart.
        let after_unrelated = reloaded_enabled
            .with_ui_patch(r#"{"completion_tip":true}"#)
            .unwrap();
        after_unrelated.save_to_path(&explicit_trial).unwrap();
        let reloaded_after_unrelated = Settings::load_from_path(&explicit_trial);
        assert!(reloaded_after_unrelated.enable_openai_steer);
        assert!(reloaded_after_unrelated.enable_openai_live_video);
        assert!(reloaded_after_unrelated.completion_tip);

        // Explicit disable persists across restart.
        let disabled = reloaded_after_unrelated
            .with_ui_patch(r#"{"enable_openai_steer":false,"enable_openai_live_video":false}"#)
            .unwrap();
        disabled.save_to_path(&explicit_trial).unwrap();
        let reloaded_disabled = Settings::load_from_path(&explicit_trial);
        assert!(!reloaded_disabled.enable_openai_steer);
        assert!(!reloaded_disabled.enable_openai_live_video);
    }
}
