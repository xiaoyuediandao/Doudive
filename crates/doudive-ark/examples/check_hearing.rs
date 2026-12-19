//! Compare the one-shot raw-audio verifier on identical synthetic commands.
//! No microphone, desktop capture or playback. The model receives only a WAV.
//! Run via scripts/check/hearing.sh. stdout contains timings, never source clips.
use anyhow::{ensure, Result};
use doudive_ark::ResponsesClient;
use doudive_config::{builtin_model_presets, resolve_api_key, DEFAULT_ARK_BASE_URL};
use futures_util::{stream, StreamExt};
use std::path::PathBuf;

use std::time::Instant;

#[path = "../../../scripts/check/hearing_fixture.rs"]
mod samples;
use samples::{compact, sample, HOLDOUT, UTTERANCES, VARIABLE};
#[tokio::main]
async fn main() -> Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).expect("empty directory"));
    let (key, _) = resolve_api_key(None);
    ensure!(!key.is_empty(), "missing ARK key");
    let client = ResponsesClient::new(DEFAULT_ARK_BASE_URL.to_owned(), key)?;
    let filter = std::env::var("MODELS").unwrap_or_default();
    let models: Vec<_> = builtin_model_presets()
        .into_iter()
        .filter(|p| {
            p.supports_audio && (filter.is_empty() || filter.split(',').any(|m| m.trim() == p.id))
        })
        .map(|p| p.id)
        .collect();
    ensure!(!models.is_empty(), "no known audio model selected");
    println!("sample,voice,model,time_ms,transcribed,exact,ending,correct_length");
    let arg = std::env::args().nth(2);
    let phrases = match arg.as_deref() {
        Some("--variable") => VARIABLE,
        None => UTTERANCES,
        Some("--holdout") => HOLDOUT,
        _ => anyhow::bail!("unknown evaluation set"),
    };
    for (n, (voice, text)) in phrases.iter().enumerate() {
        let rate = if arg.as_deref() == Some("--variable") {
            ["176", "213", "235"][n % 3]
        } else {
            "195"
        };
        let wav = sample(&dir, n, voice, text, rate)?;
        let mut jobs = stream::iter(models.iter().map(|id| {
            let client = &client;
            let wav = &wav;
            async move {
                let start = Instant::now();
                let result = client.verify_audio_prefix(id, wav).await;
                (id, start.elapsed().as_millis(), result)
            }
        }))
        .buffer_unordered(4);
        let expected = compact(text);
        let suffix = expected.chars().rev().take(4).collect::<String>();
        while let Some((id, elapsed, reply)) = jobs.next().await {
            let actual = reply.map(|s| compact(&s)).unwrap_or_default();
            let ending = actual.chars().rev().take(4).eq(suffix.chars());
            println!(
                "{},{voice},{id},{elapsed},{},{},{},{}",
                n + 1,
                !actual.is_empty(),
                expected == actual,
                ending,
                actual.chars().count() == expected.chars().count()
            );
        }
    }
    Ok(())
}
