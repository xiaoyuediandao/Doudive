//! Billed provider check. An isolated FrameHub contains a synthetic two-button
//! scene. Test builds disable ScreenCaptureKit and AX reads, and intercept all
//! desktop actions. No microphone, user files, memory or real windows.
use super::*;
use crate::openai_live_runner::OpenAiEarsHandle;
use crate::orchestrator::TestSceneOverride;
use doudive_bridge::{BridgeEvent, VoiceRoute};
use doudive_config::{resolve_openai_api_key, ModelSpeed, DEFAULT_OPENAI_BASE_URL};
use doudive_vision::DisplayGeometry;
use std::time::Instant;

pub(super) fn spoken_fixture(dir: &Path, phrase: &str) -> Vec<f32> {
    let path = dir.join("synthetic.wav");
    let status = std::process::Command::new("/usr/bin/say")
        .args([
            "-v",
            "Tingting",
            "-r",
            "200",
            "--file-format=WAVE",
            "--data-format=LEF32@16000",
            "-o",
        ])
        .arg(&path)
        .arg(phrase)
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = fs::read(path).unwrap();
    let start = bytes.windows(4).position(|s| s == b"data").unwrap() + 8;
    bytes[start..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b).clamp(-1.0, 1.0))
        .collect()
}

pub(super) fn speech_end_ms(pcm: &[f32]) -> u128 {
    pcm.chunks(160)
        .enumerate()
        .filter(|(_, chunk)| {
            chunk.iter().map(|x| x * x).sum::<f32>() > 0.011_f32.powi(2) * chunk.len() as f32
        })
        .map(|(n, _)| (n as u128 + 1) * 10)
        .next_back()
        .unwrap()
}

/// Replay the actual microphone callback cadence through both native providers.
/// Neither a cloud call nor a real app launch is needed for a verified sequence.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires installed Mandarin SpeechTranscriber and DOUDIVE_TEST_LOCAL_VOICE=1"]
async fn device_native_audio_first_action() {
    use doudive_config::LiveBackendKind::{OpenAi, Volcengine};
    assert_eq!(
        std::env::var("DOUDIVE_TEST_LOCAL_VOICE").as_deref(),
        Ok("1")
    );
    doudive_bridge::set_mirror_logs_to_stdout(true);
    let dir = temp_test_dir("native-voice");
    let sequence = spoken_fixture(&dir, "先打开计算器然后帮我打开系统设置");
    let continuous = spoken_fixture(&dir, "打开计算器帮我算一下三百二十一乘以三百二十三");
    let short = spoken_fixture(&dir, "打开计算器。");
    let mut veto = spoken_fixture(&dir, "不要");
    veto.resize(speech_end_ms(&veto) as usize * 16 + 16 * 260, 0.);
    veto.extend_from_slice(&short);
    let mut pauses = Vec::new();
    for phrase in ["请你", "帮我", "先别发送"] {
        pauses.extend(spoken_fixture(&dir, phrase));
        pauses.resize(speech_end_ms(&pauses) as usize * 16 + 16 * 210, 0.);
    }
    for (backend, example, mut pcm) in [
        (Volcengine, "sequence", sequence.clone()),
        (OpenAi, "sequence", sequence),
        (Volcengine, "short", short),
        (Volcengine, "continuous", continuous),
        (Volcengine, "veto", veto),
        (Volcengine, "pauses", pauses),
    ] {
        let end = speech_end_ms(&pcm);
        pcm.extend([0.; 16000]);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let rt = DoudiveRuntime::for_isolated_test(
            tokio::runtime::Handle::current(),
            &url,
            dir.join("empty.json"),
        );
        let settings = {
            let mut s = rt.settings.write();
            s.live_backend = backend;
            s.base_url = url;
            s.active_model = "doubao-seed-2-1-lite-ultra-vision-260920".into();
            s.openai_model = "gpt-6.3-astra".into();
            s.enable_session_cache = false;
            s.enable_auto_memory = false;
            s.clone()
        };
        assert!(settings.use_unified_native_audio());
        *rt.test_scene_override.lock() = Some(TestSceneOverride {
            front_pid: Some(26),
            front_bundle: Some("desktop.Fixture".into()),
            ..Default::default()
        });
        let calls = Arc::new(Mutex::new(Vec::new()));
        let out = calls.clone();
        let weak = Arc::downgrade(&rt);
        let start = Instant::now();
        *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
            let AgentAction::OpenApp { app_name } = action else {
                anyhow::bail!("unexpected action")
            };
            let id = doudive_macos_sys::input::known_bundle_id(app_name).unwrap();
            out.lock()
                .push((start.elapsed().as_millis(), app_name.clone()));
            *weak.upgrade().unwrap().test_scene_override.lock() = Some(TestSceneOverride {
                front_pid: Some(101),
                front_bundle: Some(id.into()),
                ..Default::default()
            });
            Ok("activated synthetic app".into())
        }));
        let (wav_tx, mut received) = tokio::sync::mpsc::unbounded_channel();
        let forwarded = matches!(example, "veto" | "pauses" | "continuous");
        if forwarded {
            *rt.agent_audio_inbox.lock() = Some((101, wav_tx));
        }
        let key = rt.openai_key.read().0.clone();
        rt.attach_synthetic_ears(OpenAiEarsHandle::start(rt.clone(), key, settings));
        let mut first_task = None;
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        for frame in pcm.chunks(160) {
            tick.tick().await;
            rt.handle_bridge_event(BridgeEvent::AudioPcm(frame.to_vec()));
            if rt.task_ledger.current_ids().0 > 0 {
                first_task.get_or_insert(start.elapsed().as_millis());
            }
        }
        let entries = calls.lock().clone();
        println!(
            "NATIVE {backend:?} {example} end_ms={end} first_task_ms={first_task:?} dispatch={entries:?}"
        );
        match example {
            "veto" | "pauses" | "continuous" => {
                // A gap can finalize the local word 不要. Resuming must
                // never promote the remaining 打开计算器 into an action.
                if example == "continuous" {
                    assert!(
                        matches!(entries.as_slice(), [(at, name)] if *at < end && name == "计算器")
                    );
                } else {
                    assert!(entries.is_empty() && first_task.is_none());
                }
                let packet = received
                    .try_recv()
                    .expect("preserve the complete original command");
                assert!(received.try_recv().is_err());
                if example == "pauses" {
                    assert!(packet.hold, "two breaths must not hide a late send veto");
                }
                let ms = packet.duration_ms;
                let expected: Vec<_> = pcm[..ms as usize * 16]
                    .iter()
                    .map(|s| (s * 32767.) as i16)
                    .collect();
                assert!(ms as u128 > end);
                assert!(packet.wav == doudive_audio::encode_wav_16k_mono(&expected));
            }
            "short" => assert!(
                matches!(entries.as_slice(), [(at, name)] if *at >= end && *at < end + 460 && name == "计算器")
            ),
            _ => assert!(matches!(entries.as_slice(), [(at, first), (second, next)]
                if *at < end && first == "计算器" && *second > end && *second < end + 460 && next == "系统设置")),
        }
        if !forwarded {
            assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
        rt.stop_active_task();
    }
    let _ = fs::remove_dir_all(dir);
}

/// Optional installed-asset check. No network connection, microphone or
/// desktop writes. A delayed transcript must acknowledge, never replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires installed Mandarin SpeechTranscriber and DOUDIVE_TEST_LOCAL_VOICE=1"]
async fn device_before_handshake_then_live_ack() {
    use crate::openai_live_runner::{run_live_video_session_for_test, LiveUserCmd};
    use doudive_ark::openai_live_session::{LiveSessionEvent, OpenAiLiveSession};
    assert_eq!(
        std::env::var("DOUDIVE_TEST_LOCAL_VOICE").as_deref(),
        Ok("1")
    );
    let dir = temp_test_dir("device-echo");
    let phrase = "打开计算器";
    let pcm = spoken_fixture(&dir, "打开计算器。");
    let end = speech_end_ms(&pcm);
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        dir.join("empty.json"),
    );
    let start = Instant::now();
    let calls = Arc::new(Mutex::new(vec![]));
    let out = calls.clone();
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(26),
        front_bundle: Some("desktop.Fixture".into()),
        ..Default::default()
    });
    let weak = Arc::downgrade(&rt);
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        anyhow::ensure!(
            matches!(action,AgentAction::OpenApp{app_name} if app_name=="计算器"),
            "unexpected action"
        );
        out.lock().push(start.elapsed().as_millis());
        *weak.upgrade().unwrap().test_scene_override.lock() = Some(TestSceneOverride {
            front_pid: Some(101),
            front_bundle: Some("com.apple.calculator".into()),
            ..Default::default()
        });
        Ok("activated calculator".to_owned())
    }));
    let (session, peer) = OpenAiLiveSession::new_synthetic(false);
    let slot = Mutex::new(Some(session));
    *rt.test_live_session_factory.lock() = Some(Arc::new(move || Ok(slot.lock().take().unwrap())));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let me = rt.clone();
    let settings = rt.settings.read().clone();
    let job = tokio::spawn(async move {
        run_live_video_session_for_test(
            &me,
            &settings,
            &mut rx,
            &Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await
    });
    let mut pulse = tokio::time::interval(Duration::from_millis(10));
    for index in 0..(pcm.len() / 160 + 90) {
        pulse.tick().await;
        let mut frame = vec![0.; 160];
        if let Some(full) = pcm.get(index * 160..index * 160 + 160) {
            frame.copy_from_slice(full);
        }
        tx.send(LiveUserCmd::Audio(frame)).unwrap();
    }
    let first = rt.task_ledger.current_ids().0;
    println!(
        "LOCAL_EAR end_ms={end} actions={:?} phase={:?}",
        calls.lock(),
        rt.task_ledger.current_phase()
    );
    assert_eq!(
        calls.lock().len(),
        1,
        "the local launch must beat the handshake"
    );
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    peer.event_tx
        .send(LiveSessionEvent::SessionStarted {
            session_id: None,
            at: Instant::now(),
        })
        .unwrap();
    for (idx, word) in ["打开", "计算器", "。"].into_iter().enumerate() {
        peer.event_tx
            .send(LiveSessionEvent::InputTranscriptDelta {
                event_id: format!("e{idx}"),
                delta: word.into(),
                start_ms: idx as u64 * 200,
                end_ms: idx as u64 * 200 + 200,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(
        rt.task_ledger.current_ids().0,
        first,
        "same command replayed by Live"
    );
    assert_eq!(calls.lock().len(), 1);
    assert!(rt.task_ledger.current_goal().contains(phrase));
    assert!(!rt.task_ledger.is_speech_frozen());
    tx.send(LiveUserCmd::Shutdown).unwrap();
    assert!(job.await.unwrap());
    let _ = fs::remove_dir_all(dir);
}

/// A multiple-clause utterance. The first receipt must precede the last
/// audible input packet, and neither step may be replayed by a late peer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires installed Mandarin SpeechTranscriber and DOUDIVE_TEST_LOCAL_VOICE=1"]
async fn device_sequential_before_speech_end() {
    use crate::openai_live_runner::{run_live_video_session_for_test, LiveUserCmd};
    use doudive_ark::openai_live_session::{LiveSessionEvent, OpenAiLiveSession};
    assert_eq!(
        std::env::var("DOUDIVE_TEST_LOCAL_VOICE").as_deref(),
        Ok("1")
    );
    doudive_bridge::set_mirror_logs_to_stdout(true);
    let dir = temp_test_dir("device-first-clause");
    let phrase = "先打开计算器然后帮我打开系统设置";
    let pcm = spoken_fixture(&dir, phrase);
    let end = speech_end_ms(&pcm);
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        dir.join("empty.json"),
    );
    let start = Instant::now();
    let calls = Arc::new(Mutex::new(vec![]));
    let out = calls.clone();
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(26),
        front_bundle: Some("desktop.Fixture".into()),
        ..Default::default()
    });
    let weak = Arc::downgrade(&rt);
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        let AgentAction::OpenApp { app_name } = action else {
            anyhow::bail!("not a launch");
        };
        let id = doudive_macos_sys::input::known_bundle_id(app_name).unwrap();
        out.lock()
            .push((start.elapsed().as_millis(), app_name.clone()));
        *weak.upgrade().unwrap().test_scene_override.lock() = Some(TestSceneOverride {
            front_pid: Some(101),
            front_bundle: Some(id.into()),
            ..Default::default()
        });
        Ok("activated synthetic app".to_owned())
    }));
    let (session, peer) = OpenAiLiveSession::new_synthetic(false);
    let slot = Mutex::new(Some(session));
    *rt.test_live_session_factory.lock() = Some(Arc::new(move || Ok(slot.lock().take().unwrap())));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let me = rt.clone();
    let settings = rt.settings.read().clone();
    let job = tokio::spawn(async move {
        run_live_video_session_for_test(
            &me,
            &settings,
            &mut rx,
            &Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await
    });
    let mut pulse = tokio::time::interval(Duration::from_millis(10));
    for idx in 0..pcm.len() / 160 + 100 {
        pulse.tick().await;
        let mut frame = vec![0.; 160];
        if let Some(block) = pcm.get(160 * idx..160 * idx + 160) {
            frame.copy_from_slice(block);
        }
        tx.send(LiveUserCmd::Audio(frame)).unwrap();
    }
    let before = rt.task_ledger.current_ids().0;
    println!(
        "LOCAL_SEQUENCE end_ms={end} dispatch={:?} phase={:?} goal={}",
        calls.lock(),
        rt.task_ledger.current_phase(),
        rt.task_ledger.current_goal()
    );
    assert_eq!(calls.lock().len(), 2);
    for (n, word) in ["先打开", "计算器，", "然后", "帮我", "打开系统设置。"]
        .into_iter()
        .enumerate()
    {
        peer.event_tx
            .send(LiveSessionEvent::InputTranscriptDelta {
                event_id: format!("p{n}"),
                delta: word.to_owned(),
                start_ms: n as u64 * 400,
                end_ms: n as u64 * 400 + 400,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    let entries = calls.lock().clone();
    assert!(
        matches!(entries.as_slice(),[(at,first),(second,next)] if *at<end &&
        first=="计算器" && *second>end && next=="系统设置")
    );
    assert_eq!(rt.task_ledger.current_ids().0, before);
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    tx.send(LiveUserCmd::Shutdown).unwrap();
    assert!(job.await.unwrap());
    let _ = fs::remove_dir_all(dir);
}

fn test_pixels() -> Vec<u8> {
    let mut pixels = vec![255; 960 * 540 * 4];
    for row in &mut pixels.as_chunks_mut::<{ 960 * 4 }>().0[200..340] {
        for p in row[130 * 4..270 * 4].as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[32, 46, 210, 255]);
        }
        for p in row[640 * 4..780 * 4].as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[230, 85, 30, 255]);
        }
    }
    pixels
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "billed synthetic provider check; explicit DOUDIVE_PROVIDER_CHECK=1 required"]
async fn live_voice_to_terra_marker() {
    assert_eq!(std::env::var("DOUDIVE_PROVIDER_CHECK").as_deref(), Ok("1"));
    let dir = temp_test_dir("provider-marker");
    let speech = spoken_fixture(&dir, "请用箭头指出蓝色方块的位置。");
    let warm_speech = spoken_fixture(&dir, "请用箭头指出红色方块的位置。");
    let pause_speech = spoken_fixture(&dir, "暂停任务。");
    let (key, source) = resolve_openai_api_key(None);
    assert!(!key.is_empty(), "OpenAI credentials unavailable");
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        DEFAULT_OPENAI_BASE_URL,
        dir.join("empty.json"),
    );
    *rt.openai_key.write() = (key.clone(), source);
    *rt.ark.write() =
        doudive_ark::ResponsesClient::new(DEFAULT_OPENAI_BASE_URL, key.clone()).unwrap();
    let settings = {
        let mut s = rt.settings.write();
        s.enable_openai_live = true;
        s.enable_openai_live_video = true;
        s.enable_openai_steer = true;
        s.model_speed = ModelSpeed::Fastest;
        s.enable_ax_tree = false;
        s.enable_document_edits = false;
        s.enable_auto_memory = false;
        s.enable_voice_reply = false;
        s.custom_instructions.clear();
        s.max_steps_per_turn = 5;
        s.clone()
    };
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(884),
        front_bundle: Some("demo.Canvas".into()),
        window_sig: 501,
        window_id: Some(301),
        ..Default::default()
    });
    let received = Arc::new(Mutex::new(Vec::new()));
    let recorded = received.clone();
    let start = Instant::now();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        recorded.lock().push((start.elapsed(), action.clone()));
        if action.is_mutating_os_action() {
            anyhow::bail!("No desktop writes in provider check")
        }
        Ok("Marker on synthetic canvas".into())
    }));
    let pixels = test_pixels();
    let hub = rt.frames.clone();
    let pump = tokio::spawn(async move {
        loop {
            hub.push_bgra(
                960,
                540,
                960 * 4,
                DisplayGeometry::default(),
                pixels.clone(),
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    rt.attach_synthetic_ears(OpenAiEarsHandle::start(rt.clone(), key, settings));
    let mut pcm = vec![0.0; 3200];
    pcm.extend_from_slice(&speech);
    let speech_end = pcm.len();
    pcm.resize(pcm.len() + 32000, 0.0);
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut first_task = None;
    for frame in pcm.chunks(320) {
        tick.tick().await;
        rt.handle_bridge_event(BridgeEvent::AudioPcm(frame.to_vec()));
        if first_task.is_none() && rt.task_ledger.current_ids().0 > 0 {
            first_task = Some(start.elapsed());
        }
    }
    let mut first_rev = 0;
    let mut last_goal = String::new();
    while start.elapsed() < Duration::from_secs(40) {
        let goal = rt.task_ledger.current_goal();
        if !goal.is_empty() && last_goal != goal {
            first_task.get_or_insert_with(|| start.elapsed());
            first_rev += 1;
            println!(
                "CLOUD synthetic task {}ms {:?}",
                start.elapsed().as_millis(),
                goal
            );
            last_goal = goal;
        }
        if rt.task_ledger.is_verified_done_or_answered().is_some() && !rt.is_task_running() {
            break;
        }
        if rt.task_ledger.is_awaiting_answer() || rt.task_ledger.is_paused() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let phase = rt.task_ledger.current_phase();
    let cold_total = start.elapsed().as_millis();
    let cold_ok = rt.task_ledger.is_verified_done_or_answered().is_some();
    let previous_id = rt.task_ledger.current_ids().0;
    let warm_start = Instant::now();
    let warm_duration = warm_speech.len() / 16;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut warm_task = None;
    let mut index = 0;
    while warm_start.elapsed() < Duration::from_secs(16) {
        tick.tick().await;
        let samples = if index < warm_speech.len() {
            warm_speech[index..(index + 320).min(warm_speech.len())].to_vec()
        } else {
            vec![0.0; 320]
        };
        index += 320;
        rt.handle_bridge_event(BridgeEvent::AudioPcm(samples));
        if rt.task_ledger.current_ids().0 != previous_id {
            warm_task.get_or_insert_with(|| warm_start.elapsed().as_millis());
            if !rt.is_task_running() {
                break;
            }
        }
    }
    let warm_ok = rt.task_ledger.is_verified_done_or_answered().is_some()
        && rt.task_ledger.current_goal().contains("红色");
    println!(
        "CLOUD warm speech_ms={warm_duration} task_ms={warm_task:?} done_ms={} ok={warm_ok}",
        warm_start.elapsed().as_millis()
    );
    let warm_end = Instant::now();
    // Keep the model busy while the user talks. Only the two colored shapes
    // and the generated utterance cross the provider boundary.
    rt.handle_bridge_event(BridgeEvent::TextSubmit("只看画面，对比两个色块，用原位简报分十节详细解释两者的相对位置与色彩差别，每节至少一百字。".into()));
    tokio::time::timeout(Duration::from_secs(2), async {
        while rt.agent_inbox.lock().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("synthetic task must start");
    let mut first_voice = None;
    let mut freeze = None;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut index = 0;
    while warm_end.elapsed() < Duration::from_secs(8) && !rt.task_ledger.is_paused() {
        tick.tick().await;
        let samples = if index < pause_speech.len() {
            pause_speech[index..(index + 320).min(pause_speech.len())].to_vec()
        } else {
            vec![0.0; 320]
        };
        if samples.iter().map(|s| s * s).sum::<f32>() > 0.04 {
            first_voice.get_or_insert_with(Instant::now);
        }
        rt.handle_bridge_event(BridgeEvent::AudioPcm(samples));
        index += 320;
        if freeze.is_none() && first_voice.is_some() {
            let _ = tokio::time::timeout(Duration::from_millis(8), async {
                while !rt.task_ledger.is_speech_frozen() {
                    tokio::task::yield_now().await;
                }
                freeze = first_voice.map(|t| t.elapsed().as_micros());
            })
            .await;
        }
    }
    let paused = rt.task_ledger.is_paused();
    println!(
        "CLOUD interrupt frozen_us={freeze:?} paused={paused} elapsed_ms={} phase={:?}",
        warm_end.elapsed().as_millis(),
        rt.task_ledger.current_phase()
    );
    let routes = rt.test_voice_routes.lock().clone();
    let media = rt
        .test_live_counters
        .lock()
        .clone()
        .expect("Live did not report session.started");
    let frames = media.video_frames_sent.load(Ordering::Acquire);
    rt.handle_bridge_event(BridgeEvent::ToggleVoice(false));
    pump.abort();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let sent_after_mute = media.video_frames_sent.load(Ordering::Acquire) - frames;
    let _ = fs::remove_dir_all(dir);
    println!("CLOUD routes={:?} audio_packets={} frames={} after_mute={} speech_end_ms={} task_ms={:?} task_changes={first_rev} phase={phase:?} total_ms={}",
        routes.iter().map(|(t,r)|(t.duration_since(start).as_millis(),r)).collect::<Vec<_>>(),
        media.audio_packets_sent.load(Ordering::Acquire),frames,sent_after_mute,speech_end/16,first_task.map(|d|d.as_millis()),cold_total);
    let actions = received.lock();
    for (name, onset, tail) in [
        ("cold", start, speech_end_ms(&speech) + 200),
        ("warm", warm_start, speech_end_ms(&warm_speech)),
    ] {
        let first = actions.iter().find(|(at, _)| start + *at >= onset);
        if let Some((at, _)) = first {
            let dispatch = (start + *at).duration_since(onset).as_millis();
            println!(
                "CLOUD reaction {name} tail_ms={tail} dispatch_ms={dispatch} post_speech_ms={}",
                dispatch as i64 - tail as i64
            );
        }
    }
    for (delay, action) in actions.iter() {
        println!("CLOUD tool {}ms {action:?}", delay.as_millis());
    }
    assert!(routes.iter().any(|(_, r)| *r == VoiceRoute::LiveScreen));
    assert!(!routes.iter().any(|(_, r)| *r == VoiceRoute::LiveFallback));
    assert_eq!(
        first_rev, 1,
        "one spoken sentence should create one complete instruction"
    );
    assert!(last_goal.contains("蓝色") && last_goal.contains("箭头"));
    assert!(frames > 0);
    assert_eq!(sent_after_mute, 0);
    assert!(!actions.iter().any(|(_, a)| a.is_mutating_os_action()));
    assert!(actions
        .iter()
        .any(|(_, a)| matches!(a,AgentAction::AnnotateCallout{x,y,..}
        if (660.0..=820.0).contains(x) && (355.0..=645.0).contains(y))));
    assert!(cold_ok && warm_ok && warm_task.is_some());
    assert!(actions.iter().any(|(at, a)| start + *at >= warm_start
        && matches!(a,AgentAction::AnnotateCallout{x,y,..}
        if (130.0..=285.0).contains(x) && (355.0..=645.0).contains(y))));
    assert!(freeze.is_some_and(|us| us < 100_000) && paused);
    rt.stop_active_task();
}

/// A fictional article with a conflicting sidebar number. No identifiers,
/// local files, current app list, account or screen read is needed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "billed synthetic article check, requires DOUDIVE_PROVIDER_CHECK=1"]
async fn terra_article_no_handoff() {
    exercise_article(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "billed synthetic Live + article check; requires DOUDIVE_PROVIDER_CHECK=1"]
async fn live_spoken_article_with_source() {
    exercise_article(true).await;
}

async fn exercise_article(speak: bool) {
    assert_eq!(std::env::var("DOUDIVE_PROVIDER_CHECK").as_deref(), Ok("1"));
    doudive_bridge::set_mirror_logs_to_stdout(true);
    let dir = temp_test_dir("provider-article");
    let (key, source) = resolve_openai_api_key(None);
    assert!(!key.is_empty());
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        DEFAULT_OPENAI_BASE_URL,
        dir.join("empty.json"),
    );
    *rt.openai_key.write() = (key.clone(), source);
    *rt.ark.write() =
        doudive_ark::ResponsesClient::new(DEFAULT_OPENAI_BASE_URL, key.clone()).unwrap();
    {
        let mut s = rt.settings.write();
        s.enable_openai_live = speak;
        s.enable_openai_live_video = speak;
        s.enable_session_cache = true;
        s.enable_document_edits = false;
        s.enable_auto_memory = false;
        s.enable_ax_tree = true;
        s.enable_voice_reply = false;
        s.model_speed = ModelSpeed::Fastest;
        s.custom_instructions.clear();
        s.max_steps_per_turn = 3;
    }
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(884),
        front_bundle: Some("com.google.Chrome".into()),
        window_sig: 50,
        window_id: Some(11),
        ..Default::default()
    });
    let mut snap = super::interaction_regressions::chrome();
    let page = snap.web.as_mut().unwrap();
    page.origin = "https://help.fixture.invalid".into();
    page.title="Gift credits in the sample service.\nTrial cards last 5 days.\nRenewal and expiration. Credits included with a subscription expire 37 days after the grant and are lost immediately on unlinking the organization.".into();
    *rt.test_ax_override.lock() = Some(Arc::new(snap));
    *rt.test_action_intercept.lock() = Some(Arc::new(|_| anyhow::bail!("No writes in this test")));
    let hub = rt.frames.clone();
    let pump = tokio::spawn(async move {
        let pixels = test_pixels();
        loop {
            hub.push_bgra(
                960,
                540,
                960 * 4,
                DisplayGeometry::default(),
                pixels.clone(),
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let question = "订阅赠送的积分能一直保留吗？";
    let audio = speak.then(|| spoken_fixture(&dir, question));
    let start = Instant::now();
    if let Some(pcm) = audio {
        let settings = rt.settings.read().clone();
        rt.attach_synthetic_ears(OpenAiEarsHandle::start(rt.clone(), key, settings));
        let end = speech_end_ms(&pcm);
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        let (mut onset, mut first_source) = (None, None);
        for offset in (0..16_000 * 24).step_by(160) {
            tick.tick().await;
            let packet = if offset < pcm.len() {
                pcm[offset..(offset + 160).min(pcm.len())].to_vec()
            } else {
                vec![0.; 160]
            };
            rt.handle_bridge_event(BridgeEvent::AudioPcm(packet));
            let now = start.elapsed().as_millis();
            if rt.task_ledger.current_ids().0 != 0 {
                onset.get_or_insert(now);
            }
            if rt
                .brief_push_log
                .lock()
                .iter()
                .any(|p| p.ephemeral && p.sections.iter().any(|s| s.body.contains("37 days")))
            {
                first_source.get_or_insert(now);
            }
            if onset.is_some() && !rt.is_task_running() {
                break;
            }
        }
        println!("CLOUD voice article end_ms={end} task_ms={onset:?} source_ms={first_source:?} post_speech_source_ms={:?} post_speech_answer_ms={}",first_source.map(|s|s.saturating_sub(end)),start.elapsed().as_millis().saturating_sub(end));
        rt.handle_bridge_event(BridgeEvent::ToggleVoice(false));
        assert!(first_source.is_some(), "no relevant verbatim first source");
        assert_eq!(rt.task_ledger.current_ids().0, 1, "duplicate response");
    } else {
        rt.handle_bridge_event(BridgeEvent::TextSubmit(question.into()));
        wait_for_outer_turn(&rt, Duration::from_secs(24)).await;
    }
    pump.abort();
    let log = rt.brief_push_log.lock();
    println!(
        "CLOUD article elapsed_ms={} phase={:?} panels={}",
        start.elapsed().as_millis(),
        rt.task_ledger.current_phase(),
        log.len()
    );
    let answer = log.last().expect("missing article panel");
    let visible = format!("{} {:?}", answer.title, answer.sections);
    println!("CLOUD answer {visible}");
    assert!(
        answer.pending_question.is_none()
            && rt.task_ledger.is_verified_done_or_answered().is_some()
    );
    assert!(visible.contains("37") && !crate::page_read::handoff(&visible));
    let _ = fs::remove_dir_all(dir);
}
