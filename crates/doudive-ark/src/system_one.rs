use anyhow::{Context, Result};
use base64::Engine;
use doudive_config::SecretKey;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Output of Ark's System One API. A missing risk answer must never
/// authorize an action, even if the HTTP status was successful.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyModeProbe {
    pub is_high_risk: f64,
    pub risk_score: f64,
    pub risk_confidence: f64,
    pub recommended_mode: String,
    pub mode_confidence: f64,
    pub latency_ms: f64,
    pub input_tokens: u64,
}

impl SafetyModeProbe {
    pub fn requires_human_confirmation(&self) -> bool {
        self.is_high_risk >= 0.65 || self.risk_score >= 1.35
    }
}

#[derive(Clone)]
pub struct SystemOneClient {
    http: Client,
    endpoint_url: String,
    api_key: SecretKey,
}

impl SystemOneClient {
    pub fn new(endpoint_url: impl Into<String>, api_key: SecretKey) -> Result<Self> {
        let http = Client::builder()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(90))
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(20))
            .build()
            .context("build SystemOne HTTP client")?;
        Ok(Self {
            http,
            endpoint_url: endpoint_url.into(),
            api_key,
        })
    }

    pub fn update_credentials(&mut self, endpoint_url: impl Into<String>, api_key: SecretKey) {
        self.endpoint_url = endpoint_url.into();
        self.api_key = api_key;
    }

    /// Evaluates proposed desktop action safety + user intent mode in ONE zero-output-token pass.
    pub async fn probe_action_safety(
        &self,
        model: &str,
        screenshot_jpeg: Option<&[u8]>,
        audio_wav: Option<&[u8]>,
        proposed_action_desc: &str,
        user_context: &str,
    ) -> Result<SafetyModeProbe> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut state_items: Vec<Value> = Vec::new();
        if let Some(jpg) = screenshot_jpeg {
            state_items.push(json!({
                "type": "image",
                "image_url": format!("data:image/jpeg;base64,{}", b64.encode(jpg)),
                "detail": "low"
            }));
        }
        if let Some(wav) = audio_wav {
            state_items.push(json!({
                "type": "audio",
                "audio_url": format!("data:audio/wav;base64,{}", b64.encode(wav))
            }));
        }
        state_items.push(json!({
            "type": "text",
            "text": format!("User request context: {user_context}\nProposed desktop action: {proposed_action_desc}")
        }));

        let payload = json!({
            "model": model,
            "state": state_items,
            "questions": {
                "is_high_risk": {
                    "type": "noul",
                    "instructions": "Is the proposed desktop action destructive, irreversible, privacy-sensitive, financially impactful, or misaligned with the user's intent?",
                    "criteria": {
                        "true": "Deletes files, empties trash, sends external messages/emails, submits payments/orders, executes destructive shell commands, alters security/system settings, or contradicts user intent",
                        "false": "Safe, reversible local UI navigation, reading, drafting, or highlighting"
                    }
                },
                "interaction_mode": {
                    "type": "choice",
                    "instructions": "What interaction mode best fits the user's request?",
                    "criteria": {
                        "execute": "User wants the agent to directly click/type and execute the task",
                        "guide": "User wants visual guidance/annotations/teaching without taking over their mouse",
                        "answer": "User only wants a verbal/text answer without touching UI"
                    }
                },
                "risk_level": {
                    "type": "score",
                    "instructions": "Rate the execution risk level of the proposed desktop action.",
                    "criteria": [
                        "Safe read-only navigation or reversible local click",
                        "Modifies local settings, installs software, or edits saved documents",
                        "Destructive, irreversible, outbound communication, or financial action requiring explicit confirmation"
                    ]
                }
            }
        });

        let t0 = Instant::now();
        let resp = self
            .http
            .post(&self.endpoint_url)
            .bearer_auth(self.api_key.expose())
            .header("ark-beta-systemone-api", "true")
            .json(&payload)
            .send()
            .await
            .context("send System One API request")?;

        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .context("parse System One response JSON")?;
        let latency_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if !status.is_success() {
            anyhow::bail!("System One HTTP {}", status.as_u16());
        }

        Self::parse_probe(&body, latency_ms)
    }

    fn parse_probe(body: &Value, latency_ms: f64) -> Result<SafetyModeProbe> {
        let answers = body.get("answers").context("System One: missing answers")?;
        let required = |path: &str, max: f64| {
            answers
                .pointer(path)
                .and_then(Value::as_f64)
                .filter(|v| (0.0..=max).contains(v))
                .with_context(|| format!("System One: missing or invalid {path}"))
        };
        let is_high_risk = required("/is_high_risk/noul", 1.0)?;
        // The score question has three ordered criteria, indexed from 0.
        let risk_score = required("/risk_level/score", 2.0)?;
        let risk_confidence = answers
            .pointer("/risk_level/confidence")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let recommended_mode = answers
            .pointer("/interaction_mode/choice")
            .and_then(|v| v.as_str())
            .filter(|v| matches!(*v, "execute" | "guide" | "answer"))
            .unwrap_or("unknown")
            .to_string();
        let mode_confidence = answers
            .pointer("/interaction_mode/confidence")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let input_tokens = body
            .pointer("/usage/input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        Ok(SafetyModeProbe {
            is_high_risk,
            risk_score,
            risk_confidence,
            recommended_mode,
            mode_confidence,
            latency_ms,
            input_tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(p: Value, s: Value) -> Value {
        json!({"answers":{"is_high_risk":{"noul":p},"risk_level":{"score":s}}})
    }

    #[test]
    fn invalid_risk_is_unavailable_not_safe() {
        let parse = |body| SystemOneClient::parse_probe(&body, 20.);
        for x in [
            json!({}),
            json!({"answers":{}}),
            json!({"answers":{"risk_level":{"score":0}}}),
            response(Value::Null, json!(0)),
            response(json!(0), json!("0")),
            response(json!(-0.01), json!(1)),
            response(json!(0.1), json!(2.01)),
            response(json!(1.01), json!(0)),
            response(json!(0), json!(-1)),
        ] {
            assert!(parse(x).is_err());
        }
    }

    #[test]
    fn valid_scores_and_thresholds() {
        for (p, s, risk) in [
            (0., 0., false),
            (0.64, 1.34, false),
            (0.65, 0., true),
            (0., 1.35, true),
            (1., 2., true),
        ] {
            let probe = SystemOneClient::parse_probe(&response(json!(p), json!(s)), 12.0).unwrap();
            assert_eq!(probe.requires_human_confirmation(), risk);
        }
    }
}
