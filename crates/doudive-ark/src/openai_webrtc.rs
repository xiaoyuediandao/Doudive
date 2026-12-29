//! Native Rust WebRTC client for OpenAI Realtime live transcription (`POST /v1/realtime/calls`).
//!
//! Uses `str0m` (Sans-IO ICE + DTLS + SRTP + SCTP DataChannel backed by native Apple Crypto)
//! with 20 ms 48 kHz Opus RTP uplink over UDP (~24 kbps vs ~512 kbps base64 PCM16 over TCP)
//! and JSON event streaming over the `oai-events` DataChannel.

use crate::openai_realtime::{
    parse_server_event, BoundedF32AudioQueue, OpenAiRealtimeEvent, OpenAiRealtimeSession,
    OutboundMsg, TRANSCRIBE_SIMPLIFIED_PROMPT,
};
use anyhow::{Context, Result};
use doudive_config::SecretKey;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};
use str0m::change::SdpAnswer;
use str0m::channel::ChannelId;
use str0m::config::DtlsCert;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tracing::debug;

/// 20 ms at 16 kHz mono = 320 samples; 20 ms at 48 kHz Opus RTP clock = 960 ticks.
const FRAME_SAMPLES_16K: usize = 320;
const OPUS_RTP_STEP_48K: u64 = 960;

/// Maximum time allowed for ICE/DTLS + `oai-events` DataChannel open after SDP answer.
const WEBRTC_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

/// Grace period for transient ICE `Disconnected` blips before tearing down & reconnecting.
const ICE_DISCONNECT_GRACE: Duration = Duration::from_millis(2500);

/// When UDP 3478 ICE handshakes time out (e.g. corporate firewall), skip WebRTC attempts briefly
/// so online WebSocket streaming connects immediately without paying a 6s timeout on every open.
const UDP_BLOCKED_COOLDOWN: Duration = Duration::from_secs(180);

/// An uplink pause longer than this (silence suppression during long quiet periods) advances the
/// RTP clock by the real wall-clock gap and marks the next packet as a new talkspurt, so the
/// server jitter buffer never sees resumed speech as seconds-late packets.
const RTP_IDLE_GAP: Duration = Duration::from_millis(250);

/// Consecutive UDP receive errors tolerated (e.g. transient `ENOBUFS`/`EHOSTUNREACH` during a
/// Wi-Fi roam) before the session is torn down; ICE consent still detects real path loss.
const MAX_CONSECUTIVE_RECV_ERRORS: u32 = 32;

/// Process-lifetime self-signed ephemeral DTLS certificate cached once so every WebRTC session
/// and instant reconnect starts in <1 ms instead of regenerating key material per call.
static SHARED_DTLS_CERT: OnceLock<DtlsCert> = OnceLock::new();

/// Pooled HTTP signaling client reusing keep-alive TLS connections to `/v1/realtime/calls`.
static SIGNALING_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

/// Negative cache recording when UDP 3478 timed out so UDP-blocked networks jump straight to WS.
static UDP_BLOCKED_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// Pre-generates the process-wide ephemeral DTLS certificate (call on a background blocking thread).
pub fn prewarm_dtls_cert() {
    let _ = shared_dtls_cert();
}

/// True when a recent UDP 3478 ICE timeout flagged the current network as UDP-restricted.
pub fn is_udp_temporarily_skipped() -> bool {
    UDP_BLOCKED_UNTIL
        .lock()
        .ok()
        .and_then(|g| *g)
        .is_some_and(|until| Instant::now() < until)
}

fn mark_udp_blocked() {
    if let Ok(mut g) = UDP_BLOCKED_UNTIL.lock() {
        *g = Some(Instant::now() + UDP_BLOCKED_COOLDOWN);
    }
}

fn clear_udp_blocked() {
    if let Ok(mut g) = UDP_BLOCKED_UNTIL.lock() {
        *g = None;
    }
}

pub(crate) fn shared_dtls_cert() -> Result<DtlsCert> {
    if let Some(c) = SHARED_DTLS_CERT.get() {
        return Ok(c.clone());
    }
    let provider = str0m::crypto::from_feature_flags();
    let cert = provider
        .dtls_provider
        .generate_certificate()
        .ok_or_else(|| anyhow::anyhow!("生成 WebRTC DTLS 证书失败"))?;
    let _ = SHARED_DTLS_CERT.set(cert.clone());
    Ok(cert)
}

pub(crate) fn signaling_http() -> Result<&'static reqwest::Client> {
    if let Some(c) = SIGNALING_HTTP.get() {
        return Ok(c);
    }
    let has_env_proxy = std::env::var_os("HTTPS_PROXY").is_some()
        || std::env::var_os("https_proxy").is_some()
        || std::env::var_os("ALL_PROXY").is_some()
        || std::env::var_os("all_proxy").is_some();
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .pool_idle_timeout(Duration::from_secs(60));
    if !has_env_proxy {
        // Avoid macOS dual-stack Fake-IP IPv6 stalls (cuts SDP signaling from ~6s to ~0.7s).
        builder = builder.local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    }
    let client = builder
        .build()
        .context("build WebRTC signaling HTTP client")?;
    let _ = SIGNALING_HTTP.set(client);
    Ok(SIGNALING_HTTP.get().expect("initialized signaling client"))
}

/// Builds the `/v1/realtime/calls` endpoint URL from an OpenAI base URL.
pub fn realtime_calls_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    format!("{trimmed}/realtime/calls")
}

/// Builds the GA `session` JSON object posted alongside the WebRTC SDP Offer for
/// continuous live transcription (`gpt-live-transcribe`, `near_field`, `turn_detection: null`).
pub fn build_webrtc_transcription_session_json(transcribe_model: &str) -> Value {
    let lower = transcribe_model.to_ascii_lowercase();
    let is_whisper = lower.contains("whisper");
    let is_manual_or_live = lower.contains("live-transcribe") || lower.contains("realtime-whisper");
    let turn_detection = if is_manual_or_live {
        Value::Null
    } else {
        json!({
            "type": "server_vad",
            "threshold": 0.58,
            "prefix_padding_ms": 200,
            "silence_duration_ms": 280
        })
    };
    let transcription = if is_whisper {
        json!({ "model": transcribe_model })
    } else {
        json!({
            "model": transcribe_model,
            "prompt": TRANSCRIBE_SIMPLIFIED_PROMPT
        })
    };
    json!({
        "type": "transcription",
        "audio": {
            "input": {
                "noise_reduction": {
                    "type": "near_field"
                },
                "transcription": transcription,
                "turn_detection": turn_detection
            }
        }
    })
}

/// Builds a standards-compliant `multipart/form-data` payload containing `sdp` and `session`.
fn build_multipart_sdp_body(boundary: &str, sdp_offer: &str, session_json: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(sdp_offer.len() + session_json.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"sdp\"\r\n\r\n\
             {sdp_offer}\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"session\"\r\n\r\n\
             {session_json}\r\n\
             --{boundary}--\r\n"
        )
        .as_bytes(),
    );
    body
}

/// Determines the host's primary outbound IPv4 address via kernel routing lookup (zero packets).
pub(crate) fn detect_local_ipv4() -> Result<IpAddr> {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").context("bind route probe socket")?;
    probe
        .connect("1.1.1.1:3478")
        .context("probe default IPv4 route")?;
    Ok(probe.local_addr()?.ip())
}

struct DriverState {
    started: Instant,
    ice_connected: bool,
    ice_disconnected_at: Option<Instant>,
    dc_open: bool,
    dc_id: Option<ChannelId>,
    ice_ms: u64,
    ready_tx: Option<oneshot::Sender<Result<u64>>>,
    close_reason: String,
    rtt_driver: Arc<AtomicU64>,
    ev_tx: mpsc::UnboundedSender<OpenAiRealtimeEvent>,
}

fn drain_rtc(
    rtc: &mut Rtc,
    st: &mut DriverState,
    transmits: &mut Vec<(SocketAddr, Vec<u8>)>,
) -> Option<Instant> {
    loop {
        match rtc.poll_output() {
            Ok(Output::Timeout(t)) => return Some(t),
            Ok(Output::Transmit(t)) => {
                transmits.push((t.destination, t.contents.to_vec()));
            }
            Ok(Output::Event(ev)) => match ev {
                Event::IceConnectionStateChange(state) => {
                    debug!(?state, "WebRTC ICE state changed");
                    match state {
                        IceConnectionState::Connected | IceConnectionState::Completed => {
                            if !st.ice_connected {
                                st.ice_ms = st.started.elapsed().as_millis() as u64;
                            }
                            st.ice_connected = true;
                            st.ice_disconnected_at = None;
                        }
                        IceConnectionState::Disconnected if st.ice_disconnected_at.is_none() => {
                            // Allow brief transient UDP jitter recovery before tearing down.
                            st.ice_disconnected_at = Some(Instant::now());
                        }
                        _ => {}
                    }
                }
                Event::ChannelOpen(cid, label) => {
                    debug!(label = %label, "WebRTC data channel opened");
                    st.dc_open = true;
                    st.dc_id = Some(cid);
                    let dc_ms = st.started.elapsed().as_millis() as u64;
                    let wire_rtt = dc_ms.saturating_sub(st.ice_ms).clamp(20, 600);
                    st.rtt_driver.store(wire_rtt, Ordering::Relaxed);
                    if let Some(tx) = st.ready_tx.take() {
                        let _ = tx.send(Ok(dc_ms));
                    }
                    let _ = st.ev_tx.send(OpenAiRealtimeEvent::SessionReady);
                }
                Event::ChannelData(data) => {
                    if let Ok(text) = std::str::from_utf8(&data.data) {
                        for parsed in parse_server_event(text) {
                            let _ = st.ev_tx.send(parsed);
                        }
                    }
                }
                Event::ChannelClose(_) => {
                    st.close_reason = "WebRTC oai-events 数据通道关闭".to_owned();
                    return None;
                }
                _ => {}
            },
            Err(err) => {
                st.close_reason = format!("WebRTC 协议错误: {err}");
                return None;
            }
        }
    }
}

/// RTP clock advance for one 20 ms frame written at `now`: after a real uplink pause the clock
/// jumps forward by the idle wall-clock time (minus the frame itself) and the packet starts a new
/// talkspurt. Returns `(extra_ticks_to_skip, start_of_talkspurt)`.
fn rtp_gap_skip(last_write: Option<Instant>, now: Instant) -> (u64, bool) {
    let Some(last) = last_write else {
        return (0, true);
    };
    let gap = now.saturating_duration_since(last);
    if gap < RTP_IDLE_GAP {
        return (0, false);
    }
    let ticks = gap.as_micros() as u64 * 48 / 1000;
    (
        (ticks / OPUS_RTP_STEP_48K).saturating_sub(1) * OPUS_RTP_STEP_48K,
        true,
    )
}

/// Writes one encoded 20 ms Opus packet with a gap-aware RTP timestamp.
fn write_opus_frame(
    rtc: &mut Rtc,
    mid: Mid,
    pt: Pt,
    rtp_samples: &mut u64,
    last_write: &mut Option<Instant>,
    opus: Vec<u8>,
) {
    let now = Instant::now();
    let (skip, talkspurt) = rtp_gap_skip(*last_write, now);
    *rtp_samples = rtp_samples.wrapping_add(skip);
    let media_time = MediaTime::new(*rtp_samples, Frequency::FORTY_EIGHT_KHZ);
    *rtp_samples = rtp_samples.wrapping_add(OPUS_RTP_STEP_48K);
    *last_write = Some(now);
    if let Some(writer) = rtc.writer(mid) {
        if let Err(err) = writer
            .start_of_talkspurt(talkspurt)
            .write(pt, now, media_time, opus)
        {
            debug!(error = %err, "WebRTC Opus write skipped");
        }
    }
}

/// Opens a native WebRTC (`str0m` UDP Opus + `oai-events` SCTP DataChannel) live transcription
/// session against OpenAI `/v1/realtime/calls`.
///
/// `encode_opus_20ms` encodes one 20 ms 16 kHz mono frame (`320` f32 samples) into a single
/// RFC 6716 Opus packet (backed by macOS native `AudioToolbox` `kAudioFormatOpus`).
pub async fn connect_transcription_webrtc(
    api_key: &SecretKey,
    base_url: &str,
    transcribe_model: &str,
    mut encode_opus_20ms: impl FnMut(&[f32]) -> Option<Vec<u8>> + Send + 'static,
) -> Result<OpenAiRealtimeSession> {
    let started = Instant::now();
    let local_ip = detect_local_ipv4()?;
    let socket = UdpSocket::bind("0.0.0.0:0")
        .await
        .context("bind WebRTC UDP socket")?;
    let bound_port = socket.local_addr()?.port();
    let local_cand_addr = SocketAddr::new(local_ip, bound_port);

    let dtls_cert = tokio::task::spawn_blocking(shared_dtls_cert)
        .await
        .context("join DTLS cert task")??;
    let mut rtc = Rtc::builder()
        .set_dtls_cert(dtls_cert)
        .clear_codecs()
        .enable_opus(true, false)
        .build(Instant::now());
    let local_cand = Candidate::host(local_cand_addr, "udp")
        .map_err(|e| anyhow::anyhow!("create local ICE host candidate: {e}"))?;
    rtc.add_local_candidate(local_cand);

    let mut changes = rtc.sdp_api();
    // OpenAI's WebRTC SDP server negotiates `a=inactive` if offered `a=sendonly`; offer
    // standard `Direction::SendRecv` so the server accepts our Opus RTP uplink as `a=sendrecv`.
    let audio_mid: Mid = changes.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None);
    let _oai_cid: ChannelId = changes.add_channel("oai-events".to_owned());
    let (offer, pending) = changes
        .apply()
        .ok_or_else(|| anyhow::anyhow!("str0m produced empty SDP offer"))?;

    let sdp_str = offer.to_sdp_string();
    let session_str = build_webrtc_transcription_session_json(transcribe_model).to_string();
    let boundary = format!("----doudiveWebRtc{}", uuid::Uuid::new_v4().simple());
    let multipart = build_multipart_sdp_body(&boundary, &sdp_str, &session_str);

    let url = realtime_calls_url(base_url);
    let http = signaling_http()?;
    let resp = http
        .post(&url)
        .bearer_auth(api_key.expose())
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(multipart)
        .send()
        .await
        .with_context(|| format!("POST {url} WebRTC SDP offer failed"))?;

    let status = resp.status();
    let answer_text = resp.text().await.unwrap_or_default();
    let sdp_ms = started.elapsed().as_millis() as u64;
    debug!(sdp_ms, %status, "WebRTC SDP signaling completed");
    if !status.is_success() {
        let preview: String = answer_text.chars().take(240).collect();
        anyhow::bail!("OpenAI WebRTC 握手失败 ({status}): {preview}");
    }

    let answer = SdpAnswer::from_sdp_string(&answer_text)
        .map_err(|e| anyhow::anyhow!("解析 OpenAI WebRTC SDP Answer 失败: {e}"))?;
    rtc.sdp_api()
        .accept_answer(pending, answer)
        .map_err(|e| anyhow::anyhow!("应用 OpenAI WebRTC SDP Answer 失败: {e}"))?;

    let opus_pt: Pt = rtc
        .writer(audio_mid)
        .and_then(|w| w.payload_params().next().map(|p| p.pt()))
        .ok_or_else(|| anyhow::anyhow!("WebRTC 未协商出 Opus 载荷类型"))?;

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<OutboundMsg>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<OpenAiRealtimeEvent>();
    let webrtc_audio = BoundedF32AudioQueue::new();
    let audio_reader = webrtc_audio.clone();
    let rtt_ms = Arc::new(AtomicU64::new(sdp_ms.min(600)));
    let rtt_driver = rtt_ms.clone();
    let alive = Arc::new(AtomicBool::new(true));
    let alive_driver = alive.clone();
    let (ready_tx, ready_rx) = oneshot::channel::<Result<u64>>();

    tokio::spawn(async move {
        let mut st = DriverState {
            started,
            ice_connected: false,
            ice_disconnected_at: None,
            dc_open: false,
            dc_id: None,
            ice_ms: 0,
            ready_tx: Some(ready_tx),
            close_reason: "WebRTC 会话已关闭".to_owned(),
            rtt_driver,
            ev_tx,
        };
        let mut udp_buf = vec![0u8; 2048];
        let mut pcm_buf: VecDeque<f32> = VecDeque::with_capacity(FRAME_SAMPLES_16K * 32);
        let mut rtp_samples: u64 = 0;
        let mut last_write: Option<Instant> = None;
        let mut recv_errors: u32 = 0;
        let mut transmits: Vec<(SocketAddr, Vec<u8>)> = Vec::with_capacity(8);

        let mut next_timeout = match drain_rtc(&mut rtc, &mut st, &mut transmits) {
            Some(t) => t,
            None => {
                if let Some(tx) = st.ready_tx.take() {
                    let _ = tx.send(Err(anyhow::anyhow!(st.close_reason.clone())));
                }
                alive_driver.store(false, Ordering::Release);
                return;
            }
        };
        for (dst, payload) in transmits.drain(..) {
            let _ = socket.send_to(&payload, dst).await;
        }

        // Smooth backlog drain interval (~10 ms = ~2x realtime catch-up without burst floods).
        let mut pace_tick = tokio::time::interval(Duration::from_millis(10));
        pace_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if !rtc.is_alive() {
                break;
            }
            if let Some(since) = st.ice_disconnected_at {
                if since.elapsed() >= ICE_DISCONNECT_GRACE {
                    st.close_reason = "WebRTC ICE 连接中断超时".to_owned();
                    break;
                }
            }
            let now = Instant::now();
            let sleep_dur = next_timeout
                .saturating_duration_since(now)
                .clamp(Duration::from_millis(1), Duration::from_millis(250));
            let ready_for_audio = st.ice_connected && st.dc_open;
            let has_buffered_frame = ready_for_audio && pcm_buf.len() >= FRAME_SAMPLES_16K;

            let mut mutated = false;
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(OutboundMsg::CommitAudio) => {
                            if let Some(cid) = st.dc_id {
                                if let Some(mut ch) = rtc.channel(cid) {
                                    let _ = ch.write(false, br#"{"type":"input_audio_buffer.commit"}"#);
                                    mutated = true;
                                }
                            }
                        }
                        Some(OutboundMsg::Close) | None => {
                            rtc.disconnect();
                            // Flush DTLS close_notify / SCTP shutdown datagrams before exit so
                            // OpenAI frees the server-side session immediately.
                            let _ = drain_rtc(&mut rtc, &mut st, &mut transmits);
                            for (dst, payload) in transmits.drain(..) {
                                let _ = socket.send_to(&payload, dst).await;
                            }
                            st.close_reason = "本地主动关闭 WebRTC".to_owned();
                            break;
                        }
                        _ => {}
                    }
                }
                recv_res = socket.recv_from(&mut udp_buf) => {
                    match recv_res {
                        Ok((n, src)) if n > 0 => {
                            recv_errors = 0;
                            if let Ok(contents) = udp_buf[..n].try_into() {
                                let input = Input::Receive(
                                    Instant::now(),
                                    Receive {
                                        proto: Protocol::Udp,
                                        source: src,
                                        destination: local_cand_addr,
                                        contents,
                                    },
                                );
                                if let Err(err) = rtc.handle_input(input) {
                                    st.close_reason = format!("WebRTC 接收包异常: {err}");
                                    break;
                                }
                                mutated = true;
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            // Transient errors (ENOBUFS, EHOSTUNREACH during roaming) are tolerated;
                            // ICE consent freshness still detects genuine path loss.
                            recv_errors += 1;
                            debug!(error = %err, recv_errors, "WebRTC UDP receive error");
                            if recv_errors >= MAX_CONSECUTIVE_RECV_ERRORS {
                                st.close_reason = format!("WebRTC UDP 接收失败: {err}");
                                break;
                            }
                        }
                    }
                }
                _ = audio_reader.wait_for_audio(), if ready_for_audio && pcm_buf.len() < FRAME_SAMPLES_16K * 4 => {
                    audio_reader.drain_into(&mut pcm_buf, FRAME_SAMPLES_16K * 220);
                    if pcm_buf.len() >= FRAME_SAMPLES_16K {
                        let mut frame = [0.0f32; FRAME_SAMPLES_16K];
                        for slot in &mut frame {
                            *slot = pcm_buf.pop_front().unwrap_or(0.0);
                        }
                        if let Some(opus_bytes) = encode_opus_20ms(&frame) {
                            write_opus_frame(
                                &mut rtc,
                                audio_mid,
                                opus_pt,
                                &mut rtp_samples,
                                &mut last_write,
                                opus_bytes,
                            );
                            mutated = true;
                        }
                    }
                }
                _ = pace_tick.tick(), if has_buffered_frame => {
                    audio_reader.drain_into(&mut pcm_buf, FRAME_SAMPLES_16K * 220);
                    let mut frame = [0.0f32; FRAME_SAMPLES_16K];
                    for slot in &mut frame {
                        *slot = pcm_buf.pop_front().unwrap_or(0.0);
                    }
                    if let Some(opus_bytes) = encode_opus_20ms(&frame) {
                        write_opus_frame(
                            &mut rtc,
                            audio_mid,
                            opus_pt,
                            &mut rtp_samples,
                            &mut last_write,
                            opus_bytes,
                        );
                        mutated = true;
                    }
                }
                _ = tokio::time::sleep(sleep_dur) => {
                    if let Err(err) = rtc.handle_input(Input::Timeout(Instant::now())) {
                        st.close_reason = format!("WebRTC 定时器异常: {err}");
                        break;
                    }
                    mutated = true;
                }
            }

            if mutated {
                match drain_rtc(&mut rtc, &mut st, &mut transmits) {
                    Some(t) => next_timeout = t,
                    None => break,
                }
                for (dst, payload) in transmits.drain(..) {
                    let _ = socket.send_to(&payload, dst).await;
                }
            }
        }

        if let Some(tx) = st.ready_tx.take() {
            let _ = tx.send(Err(anyhow::anyhow!(st.close_reason.clone())));
        }
        alive_driver.store(false, Ordering::Release);
        let _ = st.ev_tx.send(OpenAiRealtimeEvent::Closed(st.close_reason));
    });

    match tokio::time::timeout(WEBRTC_CONNECT_TIMEOUT, ready_rx).await {
        Ok(Ok(Ok(_ms))) => {
            clear_udp_blocked();
            Ok(OpenAiRealtimeSession::from_webrtc(
                cmd_tx,
                webrtc_audio,
                rtt_ms,
                ev_rx,
                alive,
            ))
        }
        Ok(Ok(Err(err))) => {
            let _ = cmd_tx.send(OutboundMsg::Close);
            Err(err)
        }
        Ok(Err(_)) => {
            let _ = cmd_tx.send(OutboundMsg::Close);
            anyhow::bail!("WebRTC 握手任务意外终止")
        }
        Err(_) => {
            mark_udp_blocked();
            let _ = cmd_tx.send(OutboundMsg::Close);
            anyhow::bail!(
                "WebRTC ICE/DTLS 握手超时（{}s），网络可能拦截 UDP 3478",
                WEBRTC_CONNECT_TIMEOUT.as_secs()
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webrtc_session_json_uses_live_transcribe_near_field_and_simplified_prompt() {
        let s = build_webrtc_transcription_session_json("gpt-live-transcribe");
        assert_eq!(s["type"], "transcription");
        assert_eq!(s["audio"]["input"]["noise_reduction"]["type"], "near_field");
        assert_eq!(
            s["audio"]["input"]["transcription"]["model"],
            "gpt-live-transcribe"
        );
        assert!(s["audio"]["input"]["transcription"]["prompt"]
            .as_str()
            .unwrap()
            .contains("简体中文"));
        assert!(s["audio"]["input"]["turn_detection"].is_null());
    }

    #[test]
    fn multipart_sdp_body_contains_both_fields() {
        let body = build_multipart_sdp_body("bnd123", "v=0\r\n", "{\"type\":\"transcription\"}");
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("--bnd123\r\nContent-Disposition: form-data; name=\"sdp\""));
        assert!(text.contains("--bnd123\r\nContent-Disposition: form-data; name=\"session\""));
        assert!(text.ends_with("--bnd123--\r\n"));
    }

    #[test]
    fn rtp_clock_jumps_across_idle_gaps_and_marks_talkspurts() {
        let t0 = Instant::now();
        // First packet of a session always starts a talkspurt without skipping.
        assert_eq!(rtp_gap_skip(None, t0), (0, true));
        // Normal 20 ms cadence and 10 ms paced catch-up keep a contiguous clock.
        assert_eq!(
            rtp_gap_skip(Some(t0), t0 + Duration::from_millis(20)),
            (0, false)
        );
        assert_eq!(
            rtp_gap_skip(Some(t0), t0 + Duration::from_millis(10)),
            (0, false)
        );
        // A 2 s pause skips 99 frames (100 frames of wall time minus the frame being written).
        let (skip, talkspurt) = rtp_gap_skip(Some(t0), t0 + Duration::from_secs(2));
        assert!(talkspurt);
        assert_eq!(skip, 99 * OPUS_RTP_STEP_48K);
        assert_eq!(skip % OPUS_RTP_STEP_48K, 0);
    }

    #[test]
    fn realtime_calls_url_normalizes_trailing_slash() {
        assert_eq!(
            realtime_calls_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/realtime/calls"
        );
    }

    #[tokio::test]
    #[ignore = "live network probe requiring local OpenAI API key in Keychain"]
    async fn live_webrtc_handshake_opens_oai_events_channel() {
        let out = std::process::Command::new("security")
            .args([
                "find-generic-password",
                "-s",
                "com.doudive.macos.openai",
                "-a",
                "openai_api_key",
                "-w",
            ])
            .output()
            .expect("security lookup");
        let key = SecretKey::new(String::from_utf8(out.stdout).unwrap().trim());
        assert!(!key.is_empty(), "missing OpenAI key in Keychain");

        prewarm_dtls_cert();
        let t0 = Instant::now();
        let mut session = connect_transcription_webrtc(
            &key,
            "https://api.openai.com/v1",
            "gpt-live-transcribe",
            |_| None,
        )
        .await
        .expect("WebRTC connect failed");
        let elapsed = t0.elapsed().as_millis();
        assert!(session.transport.is_webrtc());
        assert!(session.is_alive());
        let first_ev = tokio::time::timeout(Duration::from_secs(3), session.events.recv())
            .await
            .expect("timed out waiting for first WebRTC event");
        eprintln!(
            "WEBRTC_LIVE_OK elapsed_ms={elapsed} rtt_ms={} first_event={first_ev:?}",
            session.transport.rtt_ms()
        );
        session.transport.close();
    }
}
