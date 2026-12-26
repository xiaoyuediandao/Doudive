use super::Settings;
use anyhow::{ensure, Result};
use serde_json::{Map, Value};

// Only the fields editable in the AppKit panel. Persisted fields such as
// endpoints, caches and limits must never be set by a UI message.
const EDITABLE: &[&str] = &[
    "active_model",
    "live_backend",
    "openai_model",
    "openai_base_url",
    "gemini_live_model",
    "operating_mode",
    "model_speed",
    "action_speed",
    "cursor_mode",
    "capture_strategy",
    "custom_instructions",
    "adaptive_recovery",
    "completion_tip",
    "enable_voice_reply",
    "enable_system_one_probe",
    "enable_ax_tree",
    "enable_document_edits",
    "prefer_realtime",
    "parallel_speech",
    "require_wake_word",
    "pause_on_other_mic",
    "enable_auto_memory",
    "enable_openai_steer",
    "enable_openai_live",
    "enable_openai_live_video",
    "enable_openai_priority_tier",
    "ab_fast_tier",
    "ab_voice_reply",
    "astra_cost_mode",
    "ark_fast_tier",
    "ark_fast_endpoint",
];

impl Settings {
    /// Validate the entire edit against the same types that will be reloaded
    /// from disk. Do not silently drop a field or apply part of a malformed edit.
    pub fn with_ui_patch(&self, raw: &str) -> Result<Self> {
        let edit: Map<String, Value> = serde_json::from_str(raw)?;
        ensure!(!edit.is_empty(), "empty settings edit");
        let mut merged = serde_json::to_value(self)?;
        for (field, value) in edit {
            ensure!(EDITABLE.contains(&field.as_str()), "unknown setting");
            merged[field] = value;
        }
        let mut next: Self = serde_json::from_value(merged)?;
        next.active_model = next.active_model.trim().to_owned();
        next.ark_fast_endpoint = next.ark_fast_endpoint.trim().to_owned();
        next.openai_model = next.openai_model.trim().to_owned();
        next.gemini_live_model = next.gemini_live_model.trim().to_owned();
        next.openai_base_url = next.openai_base_url.trim().trim_end_matches('/').to_owned();
        if next.openai_base_url.is_empty() {
            next.openai_base_url = super::DEFAULT_OPENAI_BASE_URL.to_owned();
        }
        ensure!(
            next.openai_base_url.starts_with("https://")
                || next.openai_base_url.starts_with("http://127.0.0.1")
                || next.openai_base_url.starts_with("http://localhost"),
            "invalid openai_base_url"
        );
        ensure!(!next.active_model.is_empty(), "empty model");
        ensure!(!next.openai_model.is_empty(), "empty openai model");
        next.normalize_live_model();
        ensure!(
            !next
                .openai_model
                .to_ascii_lowercase()
                .starts_with("gpt-live"),
            "Live model is not a Responses executor"
        );
        ensure!(!next.gemini_live_model.is_empty(), "empty gemini model");
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_edits_survive_toml_and_keep_other_settings() {
        let mut settings = Settings {
            enable_session_cache: true,
            max_steps_per_turn: 37,
            ..Settings::default()
        };
        let initial = serde_json::to_value(&settings).unwrap();
        let switches: Vec<_> = EDITABLE
            .iter()
            .copied()
            .filter(|field| initial[*field].is_boolean())
            .collect();
        assert_eq!(switches.len(), 18);
        for field in switches {
            let before = initial[field].as_bool().unwrap();
            for value in [!before, before] {
                let patch = serde_json::json!({(field): value});
                let edited = settings.with_ui_patch(&patch.to_string()).unwrap();
                settings = toml::from_str(&toml::to_string_pretty(&edited).unwrap()).unwrap();
                let mut expected = initial.clone();
                expected[field] = Value::Bool(value);
                assert_eq!(serde_json::to_value(&settings).unwrap(), expected);
            }
        }
    }

    #[test]
    fn live_is_a_separate_explicit_channel_never_a_responses_model() {
        let settings = Settings::default()
            .with_ui_patch(r#"{"live_backend":"openai","openai_model":"gpt-6.1-terra"}"#)
            .unwrap();
        assert!(!settings.use_openai_live());
        assert!(!settings.use_openai_native_audio());
        assert!(settings.effective_openai_priority_tier());
        let astra = settings
            .with_ui_patch(r#"{"openai_model":"gpt-6.3-astra"}"#)
            .unwrap();
        assert_eq!(astra.effective_action_model(), "gpt-6.3-astra");
        assert!(astra.use_openai_native_audio());
        assert!(!astra.use_openai_live());
        // Default `astra_cost_mode` is `eco`, which forces Fast/Priority OFF to save 75-85%.
        // Voice reply defaults to OFF (`false`) to stay calm and unobtrusive like native Skydive.
        assert!(astra.is_astra_eco_mode());
        assert!(!astra.effective_openai_priority_tier());
        assert!(!astra.effective_voice_reply());
        let astra_full = astra
            .with_ui_patch(r#"{"astra_cost_mode":"full","ab_voice_reply":true}"#)
            .unwrap();
        assert!(!astra_full.is_astra_eco_mode());
        assert!(astra_full.effective_openai_priority_tier());
        assert!(astra_full.effective_voice_reply());
        let astra_std = astra_full
            .with_ui_patch(r#"{"ab_fast_tier":false,"ab_voice_reply":false}"#)
            .unwrap();
        assert!(!astra_std.effective_openai_priority_tier());
        assert!(!astra_std.effective_voice_reply());
        let doubao = Settings::default()
            .with_ui_patch(
                r#"{"live_backend":"volcengine","active_model":"doubao-seed-2-2-turbo-261215"}"#,
            )
            .unwrap();
        assert!(doubao.use_volcengine_native_audio());
        assert!(doubao.use_unified_native_audio());
        assert!(!doubao.effective_voice_reply());
        assert!(!doubao.effective_ark_fast_tier());
        // Ark Fast requires a non-empty EP; turning it on without an EP stays safely disabled.
        let fast_no_ep = doubao
            .with_ui_patch(r#"{"ark_fast_tier":true,"ark_fast_endpoint":""}"#)
            .unwrap();
        assert!(!fast_no_ep.effective_ark_fast_tier());
        assert_eq!(
            fast_no_ep.effective_action_model(),
            "doubao-seed-2-2-turbo-261215"
        );
        // Once an EP is provided, effective_action_model routes directly to the EP with Fast tier.
        let fast_with_ep = fast_no_ep
            .with_ui_patch(r#"{"ark_fast_endpoint":"ep-20261226093058-jwlqk"}"#)
            .unwrap();
        assert!(fast_with_ep.effective_ark_fast_tier());
        assert_eq!(
            fast_with_ep.effective_action_model(),
            "ep-20261226093058-jwlqk"
        );
        // Turning Fast off cleanly restores the base model while keeping the saved EP intact.
        let fast_off = fast_with_ep
            .with_ui_patch(r#"{"ark_fast_tier":false}"#)
            .unwrap();
        assert!(!fast_off.effective_ark_fast_tier());
        assert_eq!(fast_off.ark_fast_endpoint, "ep-20261226093058-jwlqk");
        assert_eq!(
            fast_off.effective_action_model(),
            "doubao-seed-2-2-turbo-261215"
        );
        let live = settings
            .with_ui_patch(r#"{"openai_model":"gpt-live-1.2"}"#)
            .unwrap();
        assert_eq!(live.effective_action_model(), "gpt-6.1-terra");
        // A/B branch permanently retires gpt-live-1.2 in favor of Astra / Whisper+Terra.
        assert!(!live.use_openai_live());
        assert!(!live.enable_openai_live_video);
        assert!(!live.enable_openai_priority_tier);
        assert!(live
            .with_ui_patch(r#"{"openai_model":"gpt-live-transcribe"}"#)
            .is_err());
        let legacy = settings
            .with_ui_patch(r#"{"enable_openai_live_video":true}"#)
            .unwrap();
        assert!(!legacy.use_openai_live());
        assert!(!legacy.enable_openai_steer);
        assert!(!live
            .with_ui_patch(r#"{"live_backend":"volcengine"}"#)
            .unwrap()
            .use_openai_live());
    }

    #[test]
    fn reject_partial_invalid_or_untrusted_changes() {
        let s = Settings::default();
        for invalid in [
            r#"{"completion_tip":true,"enable_ax_tree":1}"#,
            r#"{"prefer_realtime":0}"#,
            r#"{"enable_document_edits":"true"}"#,
            r#"{"operating_mode":"other"}"#,
            r#"{"base_url":"https://invalid.example"}"#,
            r#"{"active_model":" "}"#,
            r#"{"enable_session_cache":false}"#,
            r#"{"pause_on_other_mic":null}"#,
            r#"{}"#,
        ] {
            assert!(s.with_ui_patch(invalid).is_err(), "{invalid}");
        }
    }
}
