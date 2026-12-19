//! Independent, audio-only transcription for a disputed instruction.
//! The caller owns the turn and the decision about accepting evidence.
//! This layer has no desktop tools, target vocabulary or retry loop.
use super::*;

pub(super) async fn listen(
    client: &ResponsesClient,
    settings: &Settings,
    samples: Vec<i16>,
    current: impl Fn() -> bool,
) -> Result<String> {
    ensure!(
        !samples.is_empty() && samples.len() <= 21 * 16_000,
        "原声不可用"
    );
    ensure!(current(), "INTERRUPTED_BY_USER");
    let compact = client.accepts_compact_review(settings);
    #[cfg(feature = "desktop-check")]
    let start = Instant::now();
    let (wav, aac) = tokio::task::spawn_blocking(move || encode_review(samples, compact)).await?;
    // Audio encoding can outlive a turn. Check again before emitting any bytes.
    ensure!(current(), "INTERRUPTED_BY_USER");
    let answer = client
        .review_recording(settings, &wav, aac.as_deref())
        .await;
    #[cfg(feature = "desktop-check")]
    eprintln!(
        "AUDIO_REVIEW compact={} bytes={} elapsed_ms={} nonempty={}",
        aac.is_some(),
        aac.as_ref().unwrap_or(&wav).len(),
        start.elapsed().as_millis(),
        answer.as_ref().is_ok_and(|s| !s.trim().is_empty())
    );
    ensure!(current(), "INTERRUPTED_BY_USER");
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn turn_replaced_during_preparation_cannot_send() {
        use std::sync::atomic::AtomicUsize;
        let client = ResponsesClient::new("http://127.0.0.1:1", SecretKey::new("local")).unwrap();
        let calls = AtomicUsize::new(0);
        let result = listen(&client, &Settings::default(), vec![0; 50_000], || {
            calls.fetch_add(1, Ordering::Relaxed) == 0
        })
        .await;
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(result.unwrap_err().to_string(), "INTERRUPTED_BY_USER");
    }

    #[test]
    fn preserve_waveform_and_respect_format_and_duration() {
        let pcm = vec![120i16; 32_000];
        let (short, aac) = encode_review_ref(&pcm[..31_999], true);
        assert!(aac.is_none());
        assert_eq!(short, encode_wav_16k_mono(&pcm[..31_999]));
        let (wav, aac) = encode_review_ref(&pcm, false);
        assert_eq!(wav, encode_wav_16k_mono(&pcm));
        assert!(aac.is_none());
        let (fallback, encoded) = encode_review_ref(&pcm, true);
        assert_eq!(fallback, wav);
        #[cfg(target_os = "macos")]
        assert!(encoded.is_some_and(|v| !v.is_empty() && v.len() < wav.len()));
        #[cfg(not(target_os = "macos"))]
        let _ = encoded;
    }
}
