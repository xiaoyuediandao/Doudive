//! Stage 0 verification harness (`0A` baseline + `0B` GPT-Live-1.2 synthetic WebRTC + `0C` Terra `response.steer`).
//!
//! Safety guarantees:
//! - Never starts `ScreenCaptureKit` (`doudive_capture_start` is NOT called).
//! - Never opens any microphone (`doudive_audio_start` is NOT called).
//! - Never touches WeChat, Word windows, or user documents.
//! - Never prints or logs API keys or user transcripts.

use anyhow::{Context, Result};
use doudive_ark::openai_live_session::{
    connect_openai_live_webrtc, LiveDelegationMode, LiveSessionEvent, OpenAiLiveSessionConfig,
    DEFAULT_OPENAI_LIVE_MODEL,
};
use doudive_ark::openai_responses_ws::{OpenAiResponsesWs, SteerRequest};
use doudive_ark::responses::{InferenceOptions, MultimodalPart, ResponsesTurnRequest};
use doudive_ark::StreamEvent;
use doudive_bridge::{H264StreamEncoder, OpusStreamEncoder};
use doudive_config::{resolve_openai_api_key, ModelSpeed, OperatingMode, Settings};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

#[derive(Clone, Copy)]
struct BlindShape {
    label_en: &'static str,
    color_kw: &'static str,
    shape_kw: &'static str,
    bgra: [u8; 4], // B, G, R, A
    kind: u8,      // 0 = triangle, 1 = circle, 2 = square
}

const SHAPES: [BlindShape; 3] = [
    BlindShape {
        label_en: "bright green triangle",
        color_kw: "green",
        shape_kw: "triangle",
        bgra: [20, 210, 20, 255],
        kind: 0,
    },
    BlindShape {
        label_en: "bright red circle",
        color_kw: "red",
        shape_kw: "circle",
        bgra: [30, 30, 235, 255],
        kind: 1,
    },
    BlindShape {
        label_en: "bright blue square",
        color_kw: "blue",
        shape_kw: "square",
        bgra: [235, 70, 20, 255],
        kind: 2,
    },
];

/// Renders a synthetic dynamic 640x360 BGRA frame in memory (zero desktop screen capture).
fn render_synthetic_bgra(width: u32, height: u32, frame_idx: u32, shape: BlindShape) -> Vec<u8> {
    let mut buf = vec![248u8; (width * height * 4) as usize];
    let cx = (width as i32) / 2 + (((frame_idx % 20) as i32 - 10) * 3);
    let cy = (height as i32) / 2;
    let r = 105i32;

    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let inside = match shape.kind {
                0 => {
                    // Upright equilateral-like triangle centered at (cx, cy)
                    let top_y = cy - r;
                    let bot_y = cy + r;
                    if y >= top_y && y <= bot_y {
                        let half_w = ((y - top_y) * r) / (bot_y - top_y).max(1);
                        (x - cx).abs() <= half_w
                    } else {
                        false
                    }
                }
                1 => {
                    let dx = x - cx;
                    let dy = y - cy;
                    dx * dx + dy * dy <= r * r
                }
                _ => (x - cx).abs() <= r && (y - cy).abs() <= r,
            };
            // Also draw a moving progress ticker bar at bottom so inter-frame delta is non-zero.
            let ticker = y >= (height as i32 - 18) && x <= (((frame_idx * 18) % width) as i32);
            let idx = ((y as u32 * width + x as u32) * 4) as usize;
            if inside {
                buf[idx..idx + 4].copy_from_slice(&shape.bgra);
            } else if ticker {
                buf[idx..idx + 4].copy_from_slice(&[60, 60, 60, 255]);
            } else {
                buf[idx..idx + 4].copy_from_slice(&[250, 250, 250, 255]);
            }
        }
    }
    buf
}

/// Synthesizes 16 kHz mono float32 speech locally using macOS `/usr/bin/say` (zero microphone access).
fn synthesize_16k_speech_f32(prompt: &str) -> Result<Vec<f32>> {
    let tmp = std::env::temp_dir().join(format!("doudive_stage0_tts_{}.raw", std::process::id()));
    let status = std::process::Command::new("/usr/bin/say")
        .args([
            "-v",
            "Samantha",
            "-r",
            "175",
            "--data-format=LEF32@16000",
            "--file-format=WAVE",
            "-o",
        ])
        .arg(&tmp)
        .arg(prompt)
        .status()
        .context("invoke /usr/bin/say for synthetic audio")?;
    anyhow::ensure!(status.success(), "/usr/bin/say returned non-zero");
    let raw = fs::read(&tmp).context("read synthesized WAV")?;
    let _ = fs::remove_file(&tmp);
    // Strip standard WAV header (find "data" chunk).
    let mut data_offset = 44usize.min(raw.len());
    for i in 12..raw.len().saturating_sub(8) {
        if &raw[i..i + 4] == b"data" {
            data_offset = i + 8;
            break;
        }
    }
    let payload = &raw[data_offset..];
    let mut samples = Vec::with_capacity(payload.len() / 4);
    for &chunk in payload.as_chunks::<4>().0 {
        let s = f32::from_le_bytes(chunk);
        samples.push(if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        });
    }
    Ok(samples)
}

fn run_stage0a_baseline(settings: &Settings) -> serde_json::Value {
    // 1. Hardware VideoToolbox H.264 + AudioToolbox Opus local encoder verification.
    let t_enc = Instant::now();
    let mut h264 = H264StreamEncoder::new(640, 360, 600_000).expect("VideoToolbox H264 encoder");
    let f0 = render_synthetic_bgra(640, 360, 0, SHAPES[0]);
    let f1 = render_synthetic_bgra(640, 360, 5, SHAPES[0]);
    let (au0, kf0) = h264
        .encode_bgra(&f0, 640, 360, 640 * 4, true)
        .expect("encode IDR keyframe");
    let (au1, kf1) = h264
        .encode_bgra(&f1, 640, 360, 640 * 4, false)
        .expect("encode P-frame");
    let h264_two_frames_us = t_enc.elapsed().as_micros() as u64;

    let mut opus = OpusStreamEncoder::new(24_000).expect("AudioToolbox Opus encoder");
    let tone: Vec<f32> = (0..640).map(|i| ((i as f32 * 0.15).sin()) * 0.2).collect();
    let _ = opus.encode_16k_frame_20ms(&tone[..320]);
    let opus_pkt = opus.encode_16k_frame_20ms(&tone[320..640]);

    // 2. Read-only audit of the 2026-12-25 runtime.log incident baseline (no user text exposed).
    let log_path = dirs_home().join("Library/Logs/Doudive/runtime.log");
    let mut act_total = 0usize;
    let mut scroll_acts = 0usize;
    let mut step_cap_hits = 0usize;
    let mut bold_or_save_acts = 0usize;
    let mut stream_type_focus_warns = 0usize;
    if let Ok(raw) = fs::read_to_string(&log_path) {
        for line in raw.lines().skip(1680) {
            if line.contains("[ACT]") {
                act_total += 1;
                if line.contains("滚动") {
                    scroll_acts += 1;
                }
                if line.contains("cmd b") || line.contains("加粗") || line.contains("cmd s") {
                    bold_or_save_acts += 1;
                }
            }
            if line.contains("已达单轮") && line.contains("步上限") {
                step_cap_hits += 1;
            }
            if line.contains("流式输入失败: 输入时未能核实焦点") {
                stream_type_focus_warns += 1;
            }
        }
    }

    // 3. Production route selection audit.
    let selected_executor = if settings.live_backend == doudive_config::LiveBackendKind::OpenAi {
        if doudive_config::is_openai_realtime_model(&settings.openai_model) {
            "openai_realtime_goal"
        } else {
            "openai_flagship_loop"
        }
    } else {
        "other_backend"
    };

    json!({
        "selected_backend": format!("{:?}", settings.live_backend),
        "selected_executor": selected_executor,
        "configured_model": settings.openai_model,
        "configured_speed": format!("{:?}", settings.model_speed),
        "reasoning_effort_default": settings.model_speed.reasoning_effort(),
        "videotoolbox_h264": {
            "idr_keyframe": kf0,
            "idr_bytes": au0.len(),
            "pframe_is_keyframe": kf1,
            "pframe_bytes": au1.len(),
            "two_frame_encode_us": h264_two_frames_us,
        },
        "audiotoolbox_opus_ok": opus_pkt.as_ref().is_some_and(|p| !p.is_empty()),
        "incident_log_tail_from_1681": {
            "act_records": act_total,
            "scroll_records": scroll_acts,
            "step_limit_terminations": step_cap_hits,
            "bold_or_save_records": bold_or_save_acts,
            "stream_typing_unfocused_aborts": stream_type_focus_warns,
        }
    })
}

async fn run_stage0b_live_probe(
    api_key: &doudive_config::SecretKey,
    base_url: &str,
) -> serde_json::Value {
    let pick_idx = ((SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos()) as usize)
        % SHAPES.len();
    let target_shape = SHAPES[pick_idx];

    let mut opus = match OpusStreamEncoder::new(24_000) {
        Some(e) => e,
        None => return json!({ "status": "local_encoder_error", "detail": "Opus init failed" }),
    };
    let mut h264 = match H264StreamEncoder::new(640, 360, 700_000) {
        Some(e) => e,
        None => return json!({ "status": "local_encoder_error", "detail": "H264 init failed" }),
    };

    // Instructions do NOT reveal any color or shape! Pure blind video test + delegation check.
    let cfg = OpenAiLiveSessionConfig {
        model: DEFAULT_OPENAI_LIVE_MODEL.to_owned(),
        instructions:
            "You are receiving a live synthetic test canvas video and spoken test audio. \
            First state clearly in English the exact color and geometric shape shown in the center \
            of the video right now (one short sentence). If the user asks to inspect or edit a \
            document, trigger delegation."
                .to_owned(),
        delegation: LiveDelegationMode::Client,
        enable_video: true,
        speech_eagerness: Some("high".to_owned()),
    };

    let t0 = Instant::now();
    let mut session = match connect_openai_live_webrtc(api_key, base_url, &cfg, move |pcm320| {
        opus.encode_16k_frame_20ms(pcm320)
    })
    .await
    {
        Ok(s) => s,
        Err(err) => {
            return json!({
                "status": "handshake_failed",
                "elapsed_ms": t0.elapsed().as_millis() as u64,
                "error": format!("{err:#}"),
            });
        }
    };

    let diag = session.diagnostics.clone();
    let speech_pcm = synthesize_16k_speech_f32(
        "What color and shape is shown on the video screen right now? After answering, please also delegate opening the Word document.",
    )
    .unwrap_or_else(|_| vec![0.0f32; 16_000 * 2]);

    let mut session_started = false;
    let mut session_started_ms: Option<u64> = None;
    let mut input_transcript = String::new();
    let mut output_transcript = String::new();
    let mut delegations = Vec::new();
    let mut raw_event_types = Vec::new();
    let mut live_errors = Vec::new();

    // Wait for `session.started` first (per official Live protocol, do not transmit prompt audio
    // before `session.started`), then stream synthetic video + synthetic speech + 4.5s post-speech
    // observation window so `gpt-live-1.2` finishes hearing the utterance, decodes H.264, and replies.
    let mut frame_idx = 0u32;
    let mut audio_cursor = 0usize;
    let mut speech_finished_at: Option<Instant> = None;
    let silence_chunk = [0.0f32; 1600]; // 100 ms trailing silence
    let mut frame_timer = tokio::time::interval(Duration::from_millis(100));
    let hard_deadline = Instant::now() + Duration::from_secs(16);

    while Instant::now() < hard_deadline {
        if let Some(done_at) = speech_finished_at {
            if done_at.elapsed() >= Duration::from_millis(5200) {
                break;
            }
        }
        tokio::select! {
            biased;
            ev = session.events.recv() => {
                let Some(ev) = ev else { break; };
                match ev {
                    LiveSessionEvent::SessionStarted { .. } => {
                        session_started = true;
                        if session_started_ms.is_none() {
                            session_started_ms = Some(t0.elapsed().as_millis() as u64);
                        }
                    }
                    LiveSessionEvent::InputTranscriptDelta { delta, .. } => {
                        input_transcript.push_str(&delta);
                    }
                    LiveSessionEvent::InputTranscriptDone { transcript, .. } => {
                        if input_transcript.is_empty() && !transcript.is_empty() {
                            input_transcript.push_str(&transcript);
                        }
                    }
                    LiveSessionEvent::OutputTranscriptDelta { delta } => {
                        output_transcript.push_str(&delta);
                    }
                    LiveSessionEvent::DelegationCreated { delegation_id, target, offset_ms, .. } => {
                        let _ = session.send_thinking_append(
                            Some(&delegation_id),
                            "Stage 0B synthetic client received delegation.",
                        );
                        delegations.push(json!({
                            "delegation_id": delegation_id,
                            "target": target,
                            "offset_ms": offset_ms,
                        }));
                    }
                    LiveSessionEvent::RawEvent { event_type, payload } => {
                        for ptr in [
                            "/delta",
                            "/text",
                            "/transcript",
                            "/item/content/0/transcript",
                            "/item/content/0/text",
                        ] {
                            if let Some(txt) = payload.pointer(ptr).and_then(|v| v.as_str()) {
                                if event_type.contains("output") || event_type.contains("assistant") || event_type.contains("response") {
                                    output_transcript.push_str(txt);
                                    break;
                                }
                            }
                        }
                        if raw_event_types.len() < 32 && !raw_event_types.contains(&event_type) {
                            raw_event_types.push(event_type);
                        }
                    }
                    LiveSessionEvent::Error { code, message } => {
                        live_errors.push(format!("{code}: {message}"));
                    }
                    LiveSessionEvent::Closed { .. } => break,
                    LiveSessionEvent::DataChannelOpen => {}
                }
                let lower = output_transcript.to_ascii_lowercase();
                let recognized = lower.contains(target_shape.color_kw)
                    && lower.contains(target_shape.shape_kw);
                if recognized && !delegations.is_empty() {
                    break;
                }
            }
            _ = frame_timer.tick() => {
                if session_started {
                    let force_kf = frame_idx == 0
                        || session.needs_video_keyframe()
                        || frame_idx.is_multiple_of(12);
                    let bgra = render_synthetic_bgra(640, 360, frame_idx, target_shape);
                    if let Some((annex_b, is_kf)) = h264.encode_bgra(&bgra, 640, 360, 640 * 4, force_kf) {
                        session.push_video_annex_b(annex_b, is_kf);
                    }
                    frame_idx += 1;

                    // Give 300ms (3 frames) of IDR video lead-in before speech starts so the model
                    // already has the rendered canvas when hearing the question.
                    if frame_idx >= 3 {
                        if audio_cursor < speech_pcm.len() {
                            let end = (audio_cursor + 1600).min(speech_pcm.len());
                            session.push_audio_16k(&speech_pcm[audio_cursor..end]);
                            audio_cursor = end;
                        } else {
                            if speech_finished_at.is_none() {
                                speech_finished_at = Some(Instant::now());
                            }
                            session.push_audio_16k(&silence_chunk);
                        }
                    }
                }
            }
        }
    }

    let video_frames_sent = session.counters.video_frames_sent.load(Ordering::Relaxed);
    let video_bytes_sent = session.counters.video_bytes_sent.load(Ordering::Relaxed);
    let audio_packets_sent = session.counters.audio_packets_sent.load(Ordering::Relaxed);
    let udp_bytes_tx = session
        .counters
        .udp_bytes_transmitted
        .load(Ordering::Relaxed);
    let total_ms = t0.elapsed().as_millis() as u64;
    session.close();

    let lower_out = output_transcript.to_ascii_lowercase();
    let blind_color_hit = lower_out.contains(target_shape.color_kw);
    let blind_shape_hit = lower_out.contains(target_shape.shape_kw);

    let verdict = if !diag.video_negotiated {
        "handshake_ok_video_rejected"
    } else if !session_started {
        "media_pending_no_session_started"
    } else if video_bytes_sent == 0 {
        "media_pending_zero_video_bytes"
    } else if blind_color_hit && blind_shape_hit {
        "verified_live_video_and_perception"
    } else {
        "transport_verified_perception_inconclusive"
    };

    json!({
        "status": verdict,
        "http_status": diag.http_status,
        "session_id_present": diag.session_id.is_some(),
        "sdp_ms": diag.sdp_ms,
        "ice_ms": diag.ice_ms,
        "dc_open_ms": diag.dc_open_ms,
        "session_started": session_started,
        "session_started_ms": session_started_ms,
        "audio_negotiated": diag.audio_negotiated,
        "video_offered": diag.video_offered,
        "video_negotiated": diag.video_negotiated,
        "video_frames_sent": video_frames_sent,
        "video_bytes_sent": video_bytes_sent,
        "audio_packets_sent": audio_packets_sent,
        "udp_bytes_transmitted": udp_bytes_tx,
        "synthetic_blind_target": target_shape.label_en,
        "synthetic_input_transcript": input_transcript,
        "output_transcript": output_transcript,
        "blind_color_matched": blind_color_hit,
        "blind_shape_matched": blind_shape_hit,
        "delegations_received": delegations,
        "observed_event_types": raw_event_types,
        "errors": live_errors,
        "session_duration_ms": total_ms,
    })
}

async fn run_stage0c_terra_steer_probe(
    api_key: &doudive_config::SecretKey,
    base_url: &str,
    model: &str,
) -> serde_json::Value {
    let nonce = format!(
        "TERRA_STEER_{}",
        (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_micros())
            % 900_000
            + 100_000
    );

    let t0 = Instant::now();
    let mut ws = match OpenAiResponsesWs::connect(api_key, base_url).await {
        Ok(c) => c,
        Err(err) => {
            return json!({
                "status": "ws_connect_failed",
                "error": format!("{err:#}"),
            });
        }
    };
    let connect_rtt_ms = ws.connect_rtt_ms();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<StreamEvent>();
    let (steer_tx, steer_rx) = mpsc::unbounded_channel::<SteerRequest>();

    let req = ResponsesTurnRequest {
        model: model.to_owned(),
        mode: OperatingMode::Guide,
        // Use `Default` ("low" reasoning) so the active generation stays open long enough for an
        // in-flight `response.steer` packet across internet RTT without high token cost.
        speed: ModelSpeed::Default,
        custom_instructions: "Follow user instructions accurately.".to_owned(),
        context_tools: vec![],
        read_only: true,
        revision_only: false,
        review_viewport: false,
        allow_zoom: false,
        previous_response_id: None,
        enable_session_cache: true,
        tool_outputs: vec![],
        parts: vec![MultimodalPart::Text(
            "Write 18 numbered lines (1 through 18) describing planetary orbits in detail, \
             then conclude on line 19 with FINAL_TOKEN=ORIGINAL_ALPHA. Do not call any tools."
                .to_owned(),
        )],
        max_output_tokens: Some(450),
    };

    let nonce_for_steer = nonce.clone();
    let observer = tokio::spawn(async move {
        let mut created_ids = Vec::new();
        let mut steer_sent_at_ms: Option<u64> = None;
        let mut accepted_id: Option<String> = None;
        let mut steered_from: Option<String> = None;
        let mut failed_code: Option<String> = None;
        let mut pending_seen = false;
        let mut steer_dispatched = false;
        let obs_start = Instant::now();

        while let Some(ev) = ev_rx.recv().await {
            match ev {
                StreamEvent::ResponseCreated { response_id } => {
                    created_ids.push(response_id);
                    if !steer_dispatched {
                        steer_dispatched = true;
                        steer_sent_at_ms = Some(obs_start.elapsed().as_millis() as u64);
                        let _ = steer_tx.send(SteerRequest::text(format!(
                            "Stop writing the numbered list immediately. Output ONLY this exact token and nothing else: FINAL_TOKEN={nonce_for_steer}"
                        )));
                    }
                }
                StreamEvent::SteerAccepted { steer_id, .. } => {
                    accepted_id = Some(steer_id);
                }
                StreamEvent::ResponseSteered {
                    previous_response_id,
                } => {
                    steered_from = Some(previous_response_id);
                }
                StreamEvent::SteerPending { .. } => {
                    pending_seen = true;
                }
                StreamEvent::SteerFailed { code, .. } => {
                    failed_code = Some(code);
                }
                _ => {}
            }
        }
        (
            created_ids,
            steer_sent_at_ms,
            accepted_id,
            steered_from,
            pending_seen,
            failed_code,
        )
    });

    let opts = InferenceOptions {
        require_tool_call: false,
        ..Default::default()
    };
    let turn_res = ws
        .stream_turn_steerable(req, Some(ev_tx), opts, Some(steer_rx))
        .await;
    ws.close().await;

    let (created_ids, steer_sent_at_ms, accepted_id, steered_from, pending_seen, failed_code) =
        observer.await.unwrap_or_default();

    match turn_res {
        Ok(comp) => {
            let matched_nonce = comp.full_text.contains(&nonce);
            let saw_successor = created_ids.len() >= 2;
            let status = if matched_nonce && saw_successor {
                "verified_mid_turn_steer_and_successor"
            } else if accepted_id.is_some() && !matched_nonce {
                "accepted_only_race_completed_before_cut"
            } else if failed_code.is_some() {
                "steer_rejected_by_endpoint"
            } else {
                "completed_without_steer_cut"
            };
            json!({
                "status": status,
                "model": model,
                "connect_rtt_ms": connect_rtt_ms,
                "created_response_ids": created_ids,
                "steer_sent_at_ms": steer_sent_at_ms,
                "steer_accepted_id": accepted_id,
                "steered_interrupted_response_id": steered_from,
                "steer_pending_seen": pending_seen,
                "steer_failed_code": failed_code,
                "final_response_id": comp.response_id,
                "service_tier": comp.service_tier,
                "expected_nonce": nonce,
                "nonce_matched_in_output": matched_nonce,
                "final_output_preview": comp.full_text.chars().take(200).collect::<String>(),
                "usage": {
                    "input_tokens": comp.usage.input_tokens,
                    "output_tokens": comp.usage.output_tokens,
                    "reasoning_tokens": comp.usage.reasoning_tokens,
                    "total_tokens": comp.usage.total_tokens,
                },
                "ttft_ms": comp.ttft_ms,
                "total_ms": t0.elapsed().as_millis() as u64,
            })
        }
        Err(err) => json!({
            "status": "turn_error",
            "model": model,
            "created_response_ids": created_ids,
            "steer_accepted_id": accepted_id,
            "steer_failed_code": failed_code,
            "error": format!("{err:#}"),
            "total_ms": t0.elapsed().as_millis() as u64,
        }),
    }
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let only_0b = std::env::args().any(|a| a == "--only-0b");
    let only_0c = std::env::args().any(|a| a == "--only-0c");
    let settings = Settings::load();
    let (api_key, key_source) = resolve_openai_api_key(None);

    let stage0a = run_stage0a_baseline(&settings);
    let (stage0b, stage0c) = if api_key.is_empty() {
        (
            json!({ "status": "skipped_missing_openai_key" }),
            json!({ "status": "skipped_missing_openai_key" }),
        )
    } else if only_0b {
        let base_url = settings.openai_base_url.clone();
        (
            run_stage0b_live_probe(&api_key, &base_url).await,
            json!({ "status": "not_requested" }),
        )
    } else if only_0c {
        (
            json!({ "status": "not_requested" }),
            run_stage0c_terra_steer_probe(&api_key, &settings.openai_base_url, "gpt-6.1-terra")
                .await,
        )
    } else {
        let base_url = settings.openai_base_url.clone();
        let terra_model = if settings.openai_model.starts_with("gpt-6") {
            settings.openai_model.clone()
        } else {
            "gpt-6.1-terra".to_owned()
        };
        // Run 0B (GPT-Live-1.2 WebRTC synthetic media) and 0C (Terra response.steer) in parallel!
        tokio::join!(
            run_stage0b_live_probe(&api_key, &base_url),
            run_stage0c_terra_steer_probe(&api_key, &base_url, &terra_model),
        )
    };

    let report = json!({
        "timestamp_unix": SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        "key_source": key_source.label(),
        "openai_base_url": settings.openai_base_url,
        "stage_0a_baseline": stage0a,
        "stage_0b_live_webrtc_synthetic": stage0b,
        "stage_0c_terra_mid_turn_steer": stage0c,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
