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

fn spoken_fixture(dir: &Path, phrase: &str) -> Vec<f32> {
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
    for frame in pcm.chunks(320) {
        tick.tick().await;
        rt.handle_bridge_event(BridgeEvent::AudioPcm(frame.to_vec()));
    }
    let mut first_task = None;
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
