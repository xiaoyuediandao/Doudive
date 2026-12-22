use anyhow::{Context, Result};
use security_framework::passwords::{generic_password, set_generic_password, PasswordOptions};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

mod checkpoint;
mod preferences;
pub use checkpoint::Checkpoint;

pub const DEFAULT_ARK_BASE_URL: &str = "https://ark.cn-beijing.volces.com/api/v3";
pub const DEFAULT_SYSTEM_ONE_URL: &str = "https://ark.cn-beijing.volces.com/api/v1/systemone";
/// Schema version for `config.toml` one-time migrations.
pub const CURRENT_CONFIG_VERSION: u32 = 2;
/// Matches the maximum duration of a locally bounded realtime utterance.
pub const MAX_REVIEW_SECONDS: usize = 90;
/// Primary operational model for screenshot + accessibility observations.
pub const DEFAULT_ACTION_MODEL: &str = "deepseek-v4-1-flash-261214";
/// Audio-capable model for raw WAV / video turns and light navigation plans.
pub const DEFAULT_MODEL_ID: &str = "doubao-seed-2-0-mini-260428";
/// A separate blind read is requested only for an incomplete utterance.
pub const AUDIO_REVIEW_MODEL: &str = "doubao-seed-2-1-lite-ultra-vision-260920";
/// One independent visual replan when the default action model stalls.
pub const RECOVERY_MODEL: &str = "doubao-seed-evolving";
pub const SYSTEM_ONE_MODEL_ID: &str = "doubao-seed-2-1-lite-260915";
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
    /// Lowest latency. Retains high detail at a smaller capture width.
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
            // Empirically verified on Ark: detail="high" at 1440px is both faster and
            // dramatically more accurate on dense UIs than detail="low".
            Self::Fastest | Self::Default | Self::Deep => "high",
        }
    }

    pub fn jpeg_quality(self) -> u8 {
        match self {
            Self::Fastest => 76,
            Self::Default => 82,
            Self::Deep => 88,
        }
    }

    pub fn max_image_width(self) -> u32 {
        match self {
            Self::Fastest => 1280,
            Self::Default => 1600,
            Self::Deep => 1920,
        }
    }

    /// Crisp output token budget for desktop action turns.
    pub fn max_action_output_tokens(self) -> u32 {
        match self {
            Self::Fastest => 1280,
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
            Self::Fast => 18,
        }
    }

    /// Delay between consecutive batched actions in milliseconds.
    pub fn step_dwell_ms(self) -> u64 {
        match self {
            Self::Deliberate => 220,
            Self::Balanced => 90,
            Self::Fast => 5,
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
        preset(DEFAULT_ACTION_MODEL, "DeepSeek V4.1 Flash", false, 1024),
        preset(DEFAULT_MODEL_ID, "Seed 2.0 Mini", true, 256),
        preset("doubao-seed-2-2-turbo-261215", "Seed 2.2 Turbo", true, 1024),
        preset(RECOVERY_MODEL, "Seed Evolving", true, 1024),
        preset(SYSTEM_ONE_MODEL_ID, "Seed 2.1 Lite", true, 1024),
        preset(AUDIO_REVIEW_MODEL, "Seed 2.1 Lite Ultra Vision", true, 1024),
        preset("doubao-seed-2-1-pro-260915", "Seed 2.1 Pro", false, 1024),
        preset("coze-2-2-turbo-261215", "Coze 2.2 Turbo", true, 1024),
    ]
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
            operating_mode: OperatingMode::Live,
            model_speed: ModelSpeed::Fastest,
            action_speed: ActionSpeed::Fast,
            cursor_mode: CursorMode::System,
            focus_control: FocusControl::Automatic,
            capture_strategy: CaptureStrategy::ImageAndAudio,
            enable_system_one_probe: true,
            prefer_realtime: true,
            parallel_speech: false,
            require_wake_word: false,
            pause_on_other_mic: false,
            enable_ax_tree: true,
            enable_document_edits: true,
            adaptive_recovery: true,
            enable_session_cache: true,
            completion_tip: false,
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
        self.enable_session_cache = true;
        self.parallel_speech = false;
        self.pause_on_other_mic = false;
        self.config_version = CURRENT_CONFIG_VERSION;
        true
    }

    fn load_from_path(path: &Path) -> Self {
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(mut parsed) = toml::from_str::<Settings>(&raw) {
                if parsed.migrate_if_needed() {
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
        self.adaptive_recovery
            && self.operating_mode == OperatingMode::Live
            && self.base_url.trim_end_matches('/') == DEFAULT_ARK_BASE_URL
            && self.active_model == DEFAULT_ACTION_MODEL
            && self.model_speed == ModelSpeed::Fastest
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

fn read_keychain_secret(service: &str, account: &str) -> Option<SecretKey> {
    let query = PasswordOptions::new_generic_password(service, account);
    let bytes = Zeroizing::new(generic_password(query).ok()?);
    let key = std::str::from_utf8(&bytes).ok()?.trim();
    (!key.is_empty()).then(|| SecretKey::new(key))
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
        assert_eq!(s.model_for_audio_turn(), DEFAULT_MODEL_ID);
        s.base_url = "https://example.invalid".into();
        assert_eq!(s.model_for_audio_review(), DEFAULT_MODEL_ID);
        s.base_url = DEFAULT_ARK_BASE_URL.to_string();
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
        assert!(!s.active_model_supports_audio());
        assert_eq!(s.model_for_audio_turn(), DEFAULT_MODEL_ID);
        s.active_model = "doubao-seed-2-1-pro-260915".into();
        assert!(!s.active_model_supports_audio());
        assert_eq!(s.model_for_audio_turn(), DEFAULT_MODEL_ID);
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
        ] {
            assert!(supports_thinking_disabled(model), "{model}");
        }
        for model in [
            "doubao-seed-2-0-mini-260428",
            "doubao-seed-evolving",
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
}
