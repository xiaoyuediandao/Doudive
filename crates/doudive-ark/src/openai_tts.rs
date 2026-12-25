//! Online OpenAI TTS client (`/v1/audio/speech`) for optional spoken voice replies.
//!
//! Keeps synthesis lightweight and non-blocking: strips Markdown markup, clips long replies to
//! crisp spoken prose, prefers `gpt-4o-mini-tts` (natural conversational Chinese/English), and
//! falls back cleanly to `tts-1` if a custom compatible endpoint does not expose `gpt-4o-mini-tts`.

use anyhow::{Context, Result};
use doudive_config::SecretKey;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::OnceLock;
use std::time::Duration;

const PRIMARY_TTS_MODEL: &str = "gpt-4o-mini-tts";
const FALLBACK_TTS_MODEL: &str = "tts-1";
const DEFAULT_VOICE: &str = "coral";
const MAX_SPOKEN_CHARS: usize = 240;

fn tts_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let has_env_proxy = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()));
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10));
    if !has_env_proxy {
        builder = builder.local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    }
    let built = builder.build().context("build OpenAI TTS HTTP client")?;
    let _ = CLIENT.set(built);
    Ok(CLIENT.get().expect("initialized"))
}

/// Strips Markdown formatting symbols and inline `[[sf:...]]` SF Symbol tokens for clean speech.
pub fn clean_text_for_speech(raw: &str) -> String {
    // Strip inline `[[sf:symbol.name]]` icons before line parsing.
    let mut cleaned = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("[[sf:") {
        cleaned.push_str(&rest[..start]);
        let after = &rest[start + 5..];
        if let Some(end) = after.find("]]") {
            rest = &after[end + 2..];
        } else {
            rest = after;
            break;
        }
    }
    cleaned.push_str(rest);

    let mut out = String::with_capacity(cleaned.len().min(MAX_SPOKEN_CHARS * 4));
    for line in cleaned.lines() {
        let mut s = line.trim();
        if s.is_empty() {
            continue;
        }
        // Strip heading and bullet prefixes.
        s = s.trim_start_matches('#').trim_start();
        if let Some(rest) = s
            .strip_prefix("- ")
            .or_else(|| s.strip_prefix("* "))
            .or_else(|| s.strip_prefix("• "))
        {
            s = rest.trim_start();
        }
        if s.is_empty() {
            continue;
        }
        if !out.is_empty() && !out.ends_with(['。', '！', '？', '.', '!', '?', '；', ';']) {
            out.push('。');
        }
        for ch in s.chars() {
            if matches!(ch, '*' | '`' | '~') {
                continue;
            }
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if trimmed.chars().count() <= MAX_SPOKEN_CHARS {
        return trimmed.to_owned();
    }
    let clipped: String = trimmed.chars().take(MAX_SPOKEN_CHARS).collect();
    // Prefer ending cleanly at the last sentence boundary in the latter half.
    if let Some(idx) = clipped.rfind(['。', '！', '？', '.', '!', '?']) {
        if clipped[..idx].chars().count() >= MAX_SPOKEN_CHARS / 2 {
            let end = idx
                + clipped[idx..]
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .unwrap_or(1);
            return clipped[..end].to_owned();
        }
    }
    clipped
}

async fn request_tts_mp3(
    client: &reqwest::Client,
    url: &str,
    api_key: &SecretKey,
    model: &str,
    text: &str,
    with_instructions: bool,
) -> Result<Vec<u8>> {
    let body = if with_instructions {
        serde_json::json!({
            "model": model,
            "voice": DEFAULT_VOICE,
            "input": text,
            "response_format": "mp3",
            "instructions": "你是桌面助手 Doudive，请用自然、亲切、利落的口语播报，语速适中略轻快。"
        })
    } else {
        serde_json::json!({
            "model": model,
            "voice": "alloy",
            "input": text,
            "response_format": "mp3"
        })
    };
    let resp = client
        .post(url)
        .bearer_auth(api_key.expose())
        .json(&body)
        .send()
        .await
        .context("send OpenAI TTS request")?;
    let status = resp.status();
    if !status.is_success() {
        let msg = resp.text().await.unwrap_or_default();
        let preview: String = msg.chars().take(160).collect();
        anyhow::bail!("HTTP {status}: {preview}");
    }
    let bytes = resp.bytes().await.context("read OpenAI TTS audio bytes")?;
    anyhow::ensure!(bytes.len() > 256, "empty OpenAI TTS audio payload");
    Ok(bytes.to_vec())
}

/// Synthesizes concise MP3 speech bytes via OpenAI `/v1/audio/speech`.
pub async fn synthesize_speech_mp3(
    api_key: &SecretKey,
    base_url: &str,
    raw_text: &str,
) -> Result<Vec<u8>> {
    anyhow::ensure!(!api_key.is_empty(), "OpenAI API key missing for TTS");
    let spoken = clean_text_for_speech(raw_text);
    anyhow::ensure!(!spoken.is_empty(), "empty text for TTS");
    let url = format!("{}/audio/speech", base_url.trim_end_matches('/'));
    let client = tts_http_client()?;
    match request_tts_mp3(client, &url, api_key, PRIMARY_TTS_MODEL, &spoken, true).await {
        Ok(bytes) => Ok(bytes),
        Err(primary_err) => {
            request_tts_mp3(client, &url, api_key, FALLBACK_TTS_MODEL, &spoken, false)
                .await
                .with_context(|| format!("primary TTS failed ({primary_err}); fallback failed"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_markdown_and_clips_cleanly_at_sentence_boundary() {
        let raw = "## 结论\n- [[sf:checkmark.circle.fill]] **设置入口** 在左上角 `偏好设置`\n- 点击后开启开关即可。";
        assert_eq!(
            clean_text_for_speech(raw),
            "结论。设置入口 在左上角 偏好设置。点击后开启开关即可。"
        );

        let long = format!(
            "{}这是最后一句超出限制的补充说明用来测试截断行为。",
            "这是一段用于测试语音播报截断长度的自然中文句子。".repeat(12)
        );
        let cleaned = clean_text_for_speech(&long);
        assert!(cleaned.chars().count() <= MAX_SPOKEN_CHARS);
        assert!(cleaned.ends_with('。'));
    }
}
