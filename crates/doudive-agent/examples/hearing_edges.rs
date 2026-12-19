//! Compare a generated utterance after our live VAD
//! with a bounded trim of near-digital leading/trailing silence. No mic input.
#[path = "../../../scripts/check/hearing_fixture.rs"]
mod samples;
use anyhow::{ensure, Context, Result};
use doudive_ark::{responses::ReviewAudio, ResponsesClient};
use doudive_audio::{encode_wav_16k_mono, AudioPipeline, VadEvent};
use doudive_config::{resolve_api_key, AUDIO_REVIEW_MODEL, DEFAULT_ARK_BASE_URL};
use samples::{compact, sample};
use std::{path::PathBuf, time::Instant};

/// Reduce excessive digital padding around a *completed* clip being
/// checked for missing words. Keep 80 ms before and 160 ms after signal.
/// Never trim a pause inside speech or a whole quiet utterance. No mutation
/// of the live stream, VAD or saved duration.
fn review_window(pcm: &[i16]) -> &[i16] {
    let audible = |v: &i16| v.unsigned_abs() > 32;
    let Some(first) = pcm.iter().position(audible) else {
        return pcm;
    };
    let last = pcm.iter().rposition(audible).unwrap_or(first);
    let front = first.saturating_sub(16_000 * 80 / 1000);
    let back = pcm.len().min(last + 1 + 16_000 * 160 / 1000);
    &pcm[front..back]
}

fn incoming(raw: &[u8], phase: usize, address: bool, clause: bool) -> Result<Vec<Vec<i16>>> {
    let start = raw
        .windows(4)
        .position(|s| s == b"data")
        .context("missing PCM")?
        + 8;
    let mut data = vec![0.; 16000 + phase];
    data.extend(
        raw[start..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| f32::from(i16::from_le_bytes(*v)) / 32768.),
    );
    data.resize(data.len() + 16000, 0.);
    let vad = AudioPipeline::realtime();
    vad.set_listening(true);
    let mut result = Vec::new();
    for c in data.as_chunks::<320>().0 {
        if let Some(VadEvent::SpeechEnded { pcm16, .. }) =
            vad.push_boundary(c, false, address, clause)
        {
            result.push(pcm16);
        }
    }
    Ok(result)
}
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().context("fixture directory")?);
    let flags = args.collect::<Vec<_>>();
    ensure!(
        flags.iter().all(|s| matches!(
            s.as_str(),
            "--variable" | "--segments" | "--unfinished" | "--codec"
        )),
        "unknown option"
    );
    let codec = flags.iter().any(|s| s == "--codec");
    let variable = flags.iter().any(|s| s == "--variable");
    let unfinished = flags.iter().any(|s| s == "--unfinished");
    let local = flags.iter().any(|s| s == "--segments");
    let client = if local {
        println!("sample,voice,rate,phase,mode,segments,first_ms");
        None
    } else {
        let (key, _) = resolve_api_key(None);
        ensure!(!key.is_empty(), "no Ark key");
        if codec {
            println!("sample,variant,voice,rate,phase,pcm_ms,bytes,encode_ms,time_ms,heard,exact");
        } else {
            println!("sample,variant,voice,rate,phase,pcm_ms,time_ms,heard,exact");
        }
        Some((
            ResponsesClient::new(DEFAULT_ARK_BASE_URL.to_owned(), key.clone())?,
            key,
        ))
    };
    let items = if variable {
        samples::VARIABLE.to_vec()
    } else {
        samples::UTTERANCES
            .iter()
            .chain(samples::HOLDOUT)
            .copied()
            .collect()
    };
    for (i, (voice, text)) in items.iter().enumerate() {
        let rate = if variable {
            ["176", "213", "235"][i % 3]
        } else {
            "195"
        };
        let raw = sample(&dir, i, voice, text, rate)?;
        let phase = (i * 89) % 320;
        let Some((client, key)) = client.as_ref() else {
            // No caption hints. Probe short intra-sentence pauses at
            // different alignments to the 20 ms capture packet.
            for p in [0, 80, 160, 240, 319] {
                for (mode, addr, clause) in [
                    ("idle", false, false),
                    ("busy", true, false),
                    ("unfinished", false, true),
                ] {
                    let v = incoming(&raw, p, addr, clause)?;
                    println!(
                        "{},{voice},{rate},{p},{mode},{},{}",
                        i + 1,
                        v.len(),
                        v.first().map_or(0, |s| s.len() / 16)
                    );
                }
            }
            continue;
        };
        let mut segments = incoming(&raw, phase, false, unfinished)?;
        if segments.len() != 1 {
            for name in ["recorded", if codec { "aac" } else { "bounded" }] {
                if codec {
                    println!(
                        "{},{name},{voice},{rate},{phase},0,0,0,0,false,false",
                        i + 1
                    );
                } else {
                    println!("{},{name},{voice},{rate},{phase},0,0,false,false", i + 1);
                }
            }
            continue;
        }
        let data = segments.remove(0);
        let compacted = review_window(&data);
        let process =
            |name: &str, pcm: &[i16]| (name.to_string(), pcm.len() / 16, encode_wav_16k_mono(pcm));
        let encode = Instant::now();
        let alt = if codec {
            let encoded = doudive_bridge::encode_aac_16k_mono(&data).context("no AAC encoder")?;
            ("aac".to_owned(), data.len() / 16, encoded)
        } else {
            process("bounded", compacted)
        };
        let cost = encode.elapsed().as_millis();
        let mut pair = [process("recorded", &data), alt];
        if i % 2 == 1 {
            pair.reverse();
        }
        let run = |idx: usize| {
            let (name, duration, bytes) = &pair[idx];
            async move {
                let start = Instant::now();
                let cold;
                let client = if codec {
                    cold = ResponsesClient::new(DEFAULT_ARK_BASE_URL.to_owned(), key.clone())
                        .expect("cold client");
                    &cold
                } else {
                    client
                };
                let audio = if name == "aac" {
                    ReviewAudio::Aac(bytes)
                } else {
                    ReviewAudio::Wav(bytes)
                };
                let result = client.verify_recording(AUDIO_REVIEW_MODEL, audio).await;
                let elapsed = start.elapsed().as_millis();
                let actual = result.map(|s| compact(&s)).unwrap_or_default();
                if codec {
                    let spent = if name == "aac" { cost } else { 0 };
                    println!(
                        "{},{name},{voice},{rate},{phase},{duration},{},{spent},{},{},{}",
                        i + 1,
                        bytes.len(),
                        elapsed + spent,
                        !actual.is_empty(),
                        actual == compact(text)
                    );
                    return;
                }
                println!(
                    "{},{name},{voice},{rate},{phase},{duration},{elapsed},{},{}",
                    i + 1,
                    !actual.is_empty(),
                    actual == compact(text)
                );
            }
        };
        tokio::join!(run(0), run(1));
    }
    Ok(())
}
