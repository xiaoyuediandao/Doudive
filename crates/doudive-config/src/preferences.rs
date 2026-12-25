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
    "enable_openai_live_video",
    "enable_openai_priority_tier",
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
        assert_eq!(switches.len(), 14);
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
