use super::*;

#[test]
fn separated_voice_clauses_survive_reconnect_and_do_not_replay_on_warm_turns() {
    let mut voice = VoiceContext::default();
    let mut memory = crate::working_memory::TaskWorkingMemory::new("原声语音指令（1600ms）");
    let goals = [
        "打开京东",
        "搜索茅台飞天",
        "这一页和下一页的品名、价格、销售情况、店铺写到 Excel，别下单",
        "给我整理好",
    ];
    for (i, g) in goals.iter().enumerate() {
        voice.push(doudive_audio::encode_wav_16k_mono(&[i as i16; 80]));
        memory.record_spoken_goal(g);
        if i == 1 {
            voice.acknowledge();
        }
    }
    let replay = |ctx: &VoiceContext, warm| {
        let mut parts = vec![];
        assert!(ctx.attach(&mut parts, warm));
        parts
            .into_iter()
            .map(|part| match part {
                MultimodalPart::AudioWav { bytes } => bytes[44],
                _ => panic!("expected only audio"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(replay(&voice, false), vec![0, 1, 2, 3]);
    assert_eq!(replay(&voice, true), vec![2, 3]);
    voice.acknowledge();
    assert!(!voice.attach(&mut vec![], true));
    voice.push(doudive_audio::encode_wav_16k_mono(&[4; 80]));
    assert_eq!(replay(&voice, true), vec![4]);
    let handoff = memory.render_for_prompt(true);
    for goal in goals {
        assert!(handoff.contains(goal));
    }
    for i in 5..10 {
        voice.push(doudive_audio::encode_wav_16k_mono(&[i; 80]));
    }
    assert_eq!(replay(&voice, false), vec![0, 5, 6, 7, 8, 9]);
    voice.push(doudive_audio::encode_wav_16k_mono(&vec![10; 46 * 16_000]));
    assert_eq!(replay(&voice, false), vec![0, 10]);
}

fn put_test_frame(hub: &FrameHub, value: u8) {
    hub.push_bgra(
        160,
        100,
        640,
        Default::default(),
        vec![value; 160 * 100 * 4],
    );
}

#[tokio::test]
async fn input_connects_once_before_submission_without_sending_a_turn() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let key = SecretKey::new("fixture");
    let pending =
        WarmResponsesWs::opening(&tokio::runtime::Handle::current(), key.clone(), url.clone());
    assert!(pending.fresh(&url));
    assert!(!pending.fresh("https://different.invalid/v1"));
    let (stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    // Join the in-flight handshake, before the test server sends 101.
    let (socket, ws) = tokio::join!(tokio_tungstenite::accept_async(stream), pending.claim(&key));
    let mut server = socket.unwrap();
    use tokio::io::AsyncReadExt;
    let mut byte = [0u8; 1];
    let mut ready = WarmResponsesWs::ready(url.clone(), ws.unwrap());
    assert!(
        tokio::time::timeout(Duration::from_millis(30), server.get_mut().read(&mut byte))
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
    ready.last_used -= WARM_SESSION_TTL;
    assert!(!ready.fresh(&url));
}

#[tokio::test]
async fn discarding_a_pending_input_cancels_its_handshake() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let pending = WarmResponsesWs::opening(
        &tokio::runtime::Handle::current(),
        SecretKey::new("fixture"),
        url,
    );
    let (mut stream, _) = listener.accept().await.unwrap();
    drop(pending);
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert!(!bytes.windows(15).any(|w| w == b"response.create"));
}

#[test]
fn interrupted_streamed_input_never_claims_nothing_was_typed() {
    assert_eq!(stale_tool_message(false), SKIP_USER_SPOKE);
    let reply = stale_tool_message(true);
    assert!(reply.contains("prefix") && reply.contains("without pressing Return"));
    assert!(!reply.contains("Not executed"));
}

#[test]
fn first_tool_yields_to_corrections_including_during_settle() {
    let (tx, mut inbox) = mpsc::unbounded_channel();
    let (wav_tx, mut audio) = mpsc::unbounded_channel();
    wav_tx.send(voice_packet(1)).unwrap();
    assert!(newer_input(&inbox, &audio, &[]));
    audio.try_recv().unwrap();
    let mut updates = Vec::new();
    assert!(!newer_input(&inbox, &audio, &updates));
    tx.send("等一下，选第二个".to_owned()).unwrap();
    assert!(newer_input(&inbox, &audio, &updates));
    assert!(!drain_flagship_updates(&mut inbox, &mut updates, |_| {}));
    assert!(newer_input(&inbox, &audio, &updates));
    assert_eq!(updates, ["等一下，选第二个"]);
    updates.clear();
    assert!(!newer_input(&inbox, &audio, &updates));
    tx.send("先不要提交".to_owned()).unwrap();
    assert!(newer_input(&inbox, &audio, &updates));
}

#[test]
fn late_clauses_join_the_current_request_once_and_keep_confirmation() {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let mut updates = vec!["a".repeat(300)];
    tx.send("补充要求".into()).unwrap();
    tx.send("请在每次操作前让我确认".into()).unwrap();
    let mut seen = Vec::new();
    assert!(drain_flagship_updates(&mut rx, &mut updates, |m| seen.push(m.to_owned())));
    assert_eq!(seen, ["补充要求", "请在每次操作前让我确认"]);
    assert_eq!(&updates[1..], seen.as_slice());
    updates.clear();
    assert!(!drain_flagship_updates(&mut rx, &mut updates, |_| panic!()));
}

#[test]
fn loading_is_opt_in_and_never_shortens_an_ordinary_wait() {
    let mut inv = doudive_ark::ToolInvocation {
        call_id: "one".into(),
        name: "gui_wait".into(),
        arguments_raw: r#"{"ms":1200,"until_stable":true}"#.into(),
        action: AgentAction::Wait { ms: 1200 },
    };
    assert_eq!(loading_wait_ms(&inv, OperatingMode::Live, true), Some(1200));
    assert_eq!(loading_wait_ms(&inv, OperatingMode::Live, false), None);
    assert_eq!(loading_wait_ms(&inv, OperatingMode::DryRun, true), None);
    assert_eq!(loading_wait_ms(&inv, OperatingMode::Guide, true), None);
    for args in [
        r#"{"ms":1200}"#,
        r#"{"ms":1200,"until_stable":false}"#,
        r#"{"ms":1200,"until_stable":"true"}"#,
        r#"{"ms":500,"until_stable":true}"#,
        "invalid",
    ] {
        inv.arguments_raw = args.into();
        assert_eq!(loading_wait_ms(&inv, OperatingMode::Live, true), None);
    }
    assert_eq!(
        action_history_label(&AgentAction::Wait { ms: 5000 }),
        "等待 3000ms"
    );
}

#[tokio::test]
async fn settled_open_only_applies_to_same_desktop_pixels() {
    let hub = FrameHub::new();
    put_test_frame(&hub, 0);
    let before = hub.latest().unwrap().luma_sig.clone();
    put_test_frame(&hub, 64);
    assert!(settled_open_frame(&hub, &before).is_none());
    tokio::time::sleep(Duration::from_millis(75)).await;
    let seq = settled_open_frame(&hub, &before);
    assert!(seq.is_some());
    assert!(settled_open_frame(&hub, &hub.latest().unwrap().luma_sig).is_none());
    assert!(!reuse_open_settle(&hub, None, false));
    assert!(!reuse_open_settle(&hub, seq, true));
    assert!(reuse_open_settle(&hub, seq, false));
    hub.confirm_unchanged();
    assert!(reuse_open_settle(&hub, seq, false));
    put_test_frame(&hub, 120);
    assert!(!reuse_open_settle(&hub, seq, false));
    hub.clear();
    assert!(!reuse_open_settle(&hub, seq, false));
}

#[tokio::test]
async fn loading_refresh_requires_a_stable_transition() {
    let hub = FrameHub::new();
    let abort = AtomicBool::new(false);
    put_test_frame(&hub, 0);
    let before = hub.latest().unwrap().luma_sig.clone();
    put_test_frame(&hub, 255);
    let (elapsed, ()) = tokio::join!(observe_loading(&hub, &before, false, 1500, &abort), async {
        tokio::time::sleep(Duration::from_millis(65)).await;
        put_test_frame(&hub, 96);
    });
    assert!((220..1500).contains(&elapsed), "observed {elapsed}ms");
    let mirrored = observe_loading(&hub, &before, true, 1500, &abort).await;
    assert!((220..1500).contains(&mirrored));
}

#[tokio::test]
async fn a_caret_is_not_a_page_transition() {
    let hub = FrameHub::new();
    let abort = AtomicBool::new(false);
    put_test_frame(&hub, 0);
    let before = hub.latest().unwrap().luma_sig.clone();
    let mut blink = vec![0; 160 * 100 * 4];
    blink[..8 * 4].fill(255);
    hub.push_bgra(160, 100, 640, Default::default(), blink);
    let (g, t) = luma_change_metrics(&before, &hub.latest().unwrap().luma_sig);
    assert!(is_significant_change(g, t) && g < MIN_TRANSITION_RATIO);
    assert!(observe_loading(&hub, &before, false, 240, &abort).await >= 240);
    assert_eq!(settled_open_frame(&hub, &before), None);
}

#[tokio::test]
async fn loading_keeps_deadline_when_unchanged_or_capture_lost() {
    let hub = FrameHub::new();
    let abort = AtomicBool::new(false);
    put_test_frame(&hub, 0);
    let before = hub.latest().unwrap().luma_sig.clone();
    assert!(observe_loading(&hub, &before, false, 230, &abort).await >= 230);
    put_test_frame(&hub, 255);
    let (elapsed, ()) = tokio::join!(observe_loading(&hub, &before, false, 240, &abort), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        hub.clear();
    });
    assert!(elapsed >= 240);
}

#[tokio::test]
async fn observe_loading_exits_promptly_on_abort() {
    let hub = FrameHub::new();
    put_test_frame(&hub, 0);
    let before = hub.latest().unwrap().luma_sig.clone();
    let abort = Arc::new(AtomicBool::new(false));
    let trip = Arc::clone(&abort);
    let (elapsed, ()) = tokio::join!(
        observe_loading(&hub, &before, false, 2000, &abort),
        async move {
            tokio::time::sleep(Duration::from_millis(35)).await;
            trip.store(true, Ordering::Release);
        }
    );
    assert!(
        elapsed < 250,
        "observe_loading took {elapsed}ms after abort"
    );
}

#[test]
fn waveform_from_samples_bounds_and_scales_cleanly() {
    assert_eq!(waveform_from_samples(&[]), [0.0; 16]);
    let loud = vec![1.0f32; 320];
    let bars = waveform_from_samples(&loud);
    assert!(bars.iter().all(|&b| (b - 1.0).abs() < 1e-6));
}

#[test]
fn prompts_enforce_tool_execution_and_continuous_completion() {
    let rt_prompt = build_openai_realtime_prompt(OperatingMode::Live, "");
    assert!(rt_prompt.contains("行动优先"));
    assert!(rt_prompt.contains("AX_TREE"));
    assert!(rt_prompt.contains("gui_zoom"));

    let flag_prompt = build_flagship_custom_instructions("保持简洁");
    assert!(flag_prompt.contains("桌面执行器核心原则"));
    assert!(flag_prompt.contains("持续自主推进"));
    assert!(!flag_prompt.contains("submit=true"));
    assert!(flag_prompt.contains("until_stable=true"));
    assert!(flag_prompt.contains("用户刚刚说"));
    assert!(flag_prompt.contains("保持简洁"));
    assert!(flag_prompt.contains("Doudive"));
    assert!(flag_prompt.contains("严禁透露任何底层模型名称"));
    assert!(flag_prompt.contains("annotate_callout"));
    assert!(flag_prompt.contains("多阶段学习与跨应用交付"));
    assert!(rt_prompt.contains("Doudive"));
    assert!(rt_prompt.contains("用户鼠标位置"));

    let astra_prompt = build_astra_custom_instructions("", false);
    assert!(astra_prompt.contains("多阶段深度学习与跨应用交付"));
    assert!(astra_prompt.contains("record_intent(notes="));
    assert!(astra_prompt.contains("严禁空手反问"));
}

#[test]
fn mouse_context_formats_coordinates_and_smallest_hovered_control() {
    let geom = doudive_vision::DisplayGeometry {
        display_id: 1,
        origin_x: 0.0,
        origin_y: 0.0,
        logical_width: 1000.0,
        logical_height: 1000.0,
        scale_factor: 2.0,
    };
    let snap = AxSnapshot {
        incomplete: false,
        app_name: "Test".into(),
        app_pid: 42,
        elements: vec![
            doudive_macos_sys::ReadableElement {
                id: "e1".into(),
                role: "AXGroup".into(),
                title: "面板".into(),
                value: String::new(),
                focused: false,
                enabled: true,
                occluded: false,
                checked: None,
                cx: 200,
                cy: 200,
                x1: 50,
                y1: 50,
                x2: 400,
                y2: 400,
            },
            doudive_macos_sys::ReadableElement {
                id: "e2".into(),
                role: "AXButton".into(),
                title: "导出 PDF".into(),
                value: String::new(),
                focused: false,
                enabled: true,
                occluded: false,
                checked: None,
                cx: 200,
                cy: 200,
                x1: 160,
                y1: 180,
                x2: 240,
                y2: 220,
            },
        ],
        web: None,
        document: None,
        elapsed_ms: 1.0,
    };
    let hit = format_mouse_context(geom, Some((200.0, 200.0)), Some(&snap)).unwrap();
    assert!(hit.contains("(200,200)"));
    assert!(hit.contains("e2 AXButton 「导出 PDF」"));

    let miss = format_mouse_context(geom, Some((900.0, 900.0)), Some(&snap)).unwrap();
    assert_eq!(miss, "[用户鼠标位置: (900,900)]");
    assert!(format_mouse_context(geom, Some((-10.0, 50.0)), Some(&snap)).is_none());

    assert_eq!(format_step_tip(Some(1), "点这里"), "① 点这里");
    assert_eq!(format_step_tip(Some(2), "② 已带编号"), "② 已带编号");
    assert_eq!(format_step_tip(None, "搜索入口"), "搜索入口");
}

#[test]
fn a_one_character_stub_waits_but_a_stop_does_not() {
    let mut buf = "打。".to_owned();
    assert_eq!(take_clause(&mut buf), None);
    assert_eq!(buf, "打。");
    buf.push_str("开日历。");
    assert_eq!(take_clause(&mut buf).as_deref(), Some("打。开日历"));
    let mut stop = "停！".to_owned();
    assert!(is_streaming_stop(&take_clause(&mut stop).unwrap()));
    let mut question = "停止？".to_owned();
    assert!(!is_streaming_stop(&take_clause(&mut question).unwrap()));
}

#[test]
fn clipped_speech_never_becomes_an_instruction_after_a_long_outage() {
    let mut a = OpeningAudio::default();
    a.push(&vec![0.4; OPENING_VOICE_SAMPLES]);
    assert_eq!(a.drain().0.unwrap().len(), OPENING_VOICE_SAMPLES);
    a.push(&[0.4; 320]);
    for _ in 0..OPENING_VOICE_SAMPLES / 320 {
        a.push(&[0.2; 320]);
    }
    assert!(a.drain().0.is_none());
    a.push(&[0.5; 320]);
    assert_eq!(a.drain().0.unwrap(), [0.5; 320]);
}

#[tokio::test]
async fn stopping_during_reconnect_always_wins_over_buffered_audio() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send(LiveUserCmd::Audio(vec![0.2; 320])).unwrap();
    tx.send(LiveUserCmd::Shutdown).unwrap();
    let mut a = OpeningAudio::default();
    assert!(!sleep_while_buffering(Duration::from_secs(1), &mut rx, &mut a).await);
}

#[test]
fn clauses_flush_at_punctuation_and_keep_the_tail() {
    let mut buf = String::from("打开浏览器，找到");
    assert_eq!(take_clause(&mut buf).as_deref(), Some("打开浏览器"));
    assert_eq!(buf, "找到");
    assert_eq!(take_clause(&mut buf), None);
    buf.push_str("2048的游戏界面。然后");
    assert_eq!(take_clause(&mut buf).as_deref(), Some("找到2048的游戏界面"));
    assert_eq!(buf, "然后");
    let mut only_punct = String::from("，");
    assert_eq!(take_clause(&mut only_punct), None);
    assert!(only_punct.is_empty());

    // Tiny comma stubs stay buffered instead of launching empty turns.
    let mut stub = String::from("帮我，");
    assert_eq!(take_clause(&mut stub), None);
    stub.push_str("打开日历，");
    assert_eq!(take_clause(&mut stub).as_deref(), Some("帮我，打开日历"));

    // Explicit 1-char terminal command still flushes.
    let mut stop = String::from("停。");
    assert_eq!(take_clause(&mut stop).as_deref(), Some("停"));
}

#[test]
fn voice_watchdog_ignores_silence_short_clicks_and_acknowledged_audio() {
    let mut gate = NearFieldGate::new();
    let waiting = Instant::now();
    gate.process(&[0.0; 320]);
    gate.process(&[0.13; 320]);
    assert!(gate.no_words_deadline(waiting).is_none());
    for _ in 0..25 {
        gate.process(&[0.17; 320]);
    }
    let connected = Instant::now() + Duration::from_secs(8);
    assert_eq!(
        gate.no_words_deadline(connected),
        Some(connected + Duration::from_secs(6))
    );
    gate.acknowledge();
    assert!(gate.no_words_deadline(connected).is_none());
}

#[test]
fn near_field_gate_zeroes_quiet_ambient_and_passes_speech_with_preroll() {
    let mut gate = NearFieldGate::new();
    let ambient = vec![0.002f32; 320];
    let out_quiet = gate.process(&ambient);
    assert!(out_quiet.iter().all(|&s| s == 0.0));

    let loud = vec![0.08f32; 320];
    let out_speech = gate.process(&loud);
    // Includes buffered pre-roll + the speech frame itself.
    assert_eq!(out_speech.len(), 640);
    assert!(out_speech[320..].iter().all(|&s| (s - 0.08).abs() < 1e-6));

    // Hangover keeps trailing quiet pause intact.
    let out_pause = gate.process(&ambient);
    assert_eq!(out_pause, ambient);
}

#[test]
fn stationary_noise_can_neither_pin_the_endpoint_nor_hide_the_next_voice() {
    let mut gate = NearFieldGate::new();
    for _ in 0..55 {
        gate.process(&[0.0158; 160]);
    }
    assert!(!gate.loud);
    gate.process(&[0.08; 160]);
    assert!(gate.loud);
    gate.process(&[0.016; 160]);
    assert!(!gate.loud);
    let mut quiet = NearFieldGate::new();
    for _ in 0..52 {
        quiet.process(&[0.0006; 160]);
    }
    assert!(!quiet.take_speech_onset());
    quiet.process(&[0.006; 160]);
    assert!(quiet.take_speech_onset());
    quiet.process(&[0.00145; 160]);
    assert!(quiet.loud);
    quiet.process(&[0.0008; 160]);
    assert!(!quiet.loud);
    let mut speech = NearFieldGate::new();
    for n in 0..60 {
        speech.process(&[if n % 2 == 0 { 0.021 } else { 0.012 }; 160]);
        assert!(speech.loud);
    }
}

#[test]
fn preconnect_filter_preserves_speech_after_long_leading_silence() {
    let mut audio = OpeningAudio::default();
    audio.push(&vec![0.001; 16_000 * 18]);
    assert!(audio.samples.is_empty());
    audio.push(&vec![0.06; 8_000]);
    audio.push(&vec![0.001; 16_000 * 6]);
    let (opening, mut gate, _) = audio.drain();
    let opening = opening.unwrap();
    assert_eq!(opening.iter().filter(|s| **s > 0.04).count(), 8_000);
    assert!(opening.len() < 16_000 * 3);
    assert!(
        !gate.take_speech_onset(),
        "an opening word must not re-freeze a later task"
    );
    assert!(opening.chunks(OPENING_CHUNK).count() < 25);
}

#[test]
fn gate_pauses_uplink_after_silence_tail_and_resumes_with_preroll() {
    let mut gate = NearFieldGate::new();
    let speech = vec![0.06f32; 160];
    let quiet = vec![0.001f32; 160];
    assert_eq!(gate.process(&speech).len(), 160);
    assert!(gate.should_transmit());
    // Hangover (950ms) + silence tail (650ms) keep streaming so trailing words finalize.
    let mut streamed_ms = 0;
    while gate.should_transmit() {
        gate.process(&quiet);
        streamed_ms += 10;
        assert!(streamed_ms <= 2_000, "uplink never paused");
    }
    assert!(
        (1_550..=1_700).contains(&streamed_ms),
        "tail was {streamed_ms}ms"
    );
    // Long silence keeps the uplink paused.
    for _ in 0..300 {
        gate.process(&quiet);
        assert!(!gate.should_transmit());
    }
    // Speech resumes the uplink immediately and releases the 320ms pre-roll first.
    let resumed = gate.process(&speech);
    assert!(gate.should_transmit());
    assert_eq!(resumed.len(), GATE_PREROLL_SAMPLES + speech.len());
}

#[test]
fn several_clauses_in_one_delta_flush_together() {
    let mut buf = String::from("打开浏览器，进入2048，开");
    assert_eq!(
        take_clause(&mut buf).as_deref(),
        Some("打开浏览器，进入2048")
    );
    assert_eq!(buf, "开");
}

#[test]
fn same_screen_repeat_ignores_names_and_small_coordinate_drift() {
    let mut history = ClickHistory::default();
    let view = LiveSnapshot {
        geometry: Default::default(),
        seq: 5,
        luma_sig: vec![42; 160 * 100],
        jpeg: Arc::new(Vec::new()),
        ax_text: None,
        ax_snap: None,
        focus_crop: None,
        is_zero_ax_visual: false,
    };
    let mut labels = VecDeque::new();
    for (i, name) in ["应用选项", "筛选菜单", "更多选项", "应用列表选项"]
        .iter()
        .enumerate()
    {
        let action = AgentAction::Click {
            x: if i % 2 == 0 { 689. } else { 690. },
            y: 304.,
            target: name.to_string(),
        };
        labels.push_back(action_oscillation_key(&action));
        assert!(!is_action_oscillating(&labels));
        let visit = ClickHistory::visit(&action, Some(12), Some(&view)).unwrap();
        assert_eq!(history.needs_confirmation(&visit), i >= 2);
        history.record(Some(visit));
        assert_eq!(history.revisited(), i >= 1);
    }
    let click = AgentAction::Click {
        x: 689.,
        y: 304.,
        target: "菜单".into(),
    };
    let moved = LiveSnapshot {
        luma_sig: vec![210; 160 * 100],
        ..view.clone()
    };
    for (pid, v) in [(12, &moved), (13, &view)] {
        let v = ClickHistory::visit(&click, Some(pid), Some(v)).unwrap();
        assert!(!history.needs_confirmation(&v));
    }
    let key = AgentAction::KeyHold {
        keys: "w".into(),
        hold_ms: 150,
        description: "移动".into(),
    };
    assert!(ClickHistory::visit(&key, Some(12), Some(&view)).is_none());
    history.record(None);
    assert!(!history.revisited());
    assert!(
        !history.needs_confirmation(&ClickHistory::visit(&click, Some(12), Some(&view)).unwrap())
    );
}

#[test]
fn returning_to_the_same_menu_needs_consent_on_third_visit() {
    let mut history = ClickHistory::default();
    for i in 0..4 {
        for (x, y, luma) in [(689., 304., 0), (665., 382., 80)] {
            let v = ClickVisit {
                pid: 42,
                x,
                y,
                luma: vec![luma; 160 * 100],
            };
            assert_eq!(history.needs_confirmation(&v), i >= 2);
            history.record(Some(v));
        }
    }
    assert_eq!(history.0.len(), 6);
}

#[test]
fn adaptive_speed_and_oscillation_guard_behave_cleanly() {
    // Normal desktop and first-pass zero-AX canvas/browser keep Fastest (effort "none" on Terra)
    assert_eq!(
        effective_flagship_speed(ModelSpeed::Fastest, false, false, false, false),
        ModelSpeed::Fastest
    );
    assert_eq!(
        effective_flagship_speed(ModelSpeed::Fastest, true, false, false, false),
        ModelSpeed::Fastest
    );
    assert_eq!(
        effective_flagship_speed(ModelSpeed::Fastest, false, true, false, false),
        ModelSpeed::Fastest
    );
    // Manual zoom crop or oscillation recovery upgrades to Default ("low")
    assert_eq!(
        effective_flagship_speed(ModelSpeed::Fastest, false, false, true, false),
        ModelSpeed::Default
    );
    assert_eq!(
        effective_flagship_speed(ModelSpeed::Fastest, false, false, false, true),
        ModelSpeed::Default
    );
    // Deep mode is never downgraded
    assert_eq!(
        effective_flagship_speed(ModelSpeed::Deep, true, true, true, true),
        ModelSpeed::Deep
    );

    // GPT-6.3 Astra (`AstraUtteranceGate`) VAD + TTS echo guard + natural 450ms/320ms endpointing:
    let quiet = vec![0.004f32; 320];
    let click_impulse = vec![0.04f32; 320]; // single 20ms click (<60ms debounce)
    let speech = vec![0.04f32; 320];
    let tts_echo = vec![0.020f32; 320]; // moderate speaker bleed (<0.032 TTS guard)
    let loud_barge_in = vec![0.06f32; 320];

    let mut astra_gate = AstraUtteranceGate::new();
    for _ in 0..10 {
        assert!(
            astra_gate.push(&quiet, false, false).is_empty(),
            "ambient hum must not trigger Astra VAD"
        );
    }
    assert!(
        astra_gate.push(&click_impulse, false, false).is_empty(),
        "20ms impulse must not trigger Astra VAD"
    );
    assert!(astra_gate.push(&quiet, false, false).is_empty());
    // Speaker TTS bleed while `tts_playing=true` must NOT trigger false self-echo turns:
    for _ in 0..10 {
        assert!(
            astra_gate.push(&tts_echo, false, true).is_empty(),
            "moderate TTS speaker bleed must not trigger false Astra onset"
        );
    }
    // Deliberate near-field human barge-in during TTS playback (240ms >= 220ms active onset) MUST still win:
    let mut saw_barge_in = false;
    for _ in 0..12 {
        for ev in astra_gate.push(&loud_barge_in, true, true) {
            if matches!(ev, AstraGateEvent::SpeechOnset) {
                saw_barge_in = true;
            }
        }
    }
    assert!(saw_barge_in, "loud near-field barge-in must interrupt TTS");
    // Finalize barge-in after 400ms silence while task is active:
    let mut saw_active_end = false;
    for _ in 0..22 {
        for ev in astra_gate.push(&quiet, true, false) {
            if matches!(ev, AstraGateEvent::Utterance { .. }) {
                saw_active_end = true;
            }
        }
    }
    assert!(
        saw_active_end,
        "active barge-in must finalize cleanly after silence"
    );
    // Reset cleanly & test natural 460ms idle endpointing (360ms pause must NOT chop sentence!):
    let mut astra_gate = AstraUtteranceGate::new();
    for _ in 0..10 {
        let _ = astra_gate.push(&quiet, false, false);
    }
    let mut saw_onset = false;
    let mut saw_utterance = false;
    for _ in 0..12 {
        for ev in astra_gate.push(&speech, false, false) {
            if matches!(ev, AstraGateEvent::SpeechOnset) {
                saw_onset = true;
            }
        }
    }
    assert!(saw_onset, "240ms speech must trigger Astra onset");
    // 360ms mid-sentence pause (18 x 20ms) while idle must NOT finalize prematurely!
    for _ in 0..18 {
        assert!(
            astra_gate.push(&quiet, false, false).is_empty(),
            "360ms natural mid-sentence pause while idle must not chop sentence"
        );
    }
    // Continuing past 460ms silence (additional 12 x 20ms = 600ms total) finalizes cleanly:
    for _ in 0..12 {
        for ev in astra_gate.push(&quiet, false, false) {
            if let AstraGateEvent::Utterance {
                pcm16, duration_ms, ..
            } = ev
            {
                assert!(duration_ms >= 200);
                assert!(!pcm16.is_empty());
                saw_utterance = true;
            }
        }
    }
    assert!(
        saw_utterance,
        "450ms silence must finalize idle Astra WAV utterance"
    );
    let _ = saw_active_end;

    let mut whisper_gate = WhisperUtteranceGate::new();
    for _ in 0..10 {
        assert!(
            whisper_gate.push(&quiet).is_empty(),
            "ambient hum must not trigger Whisper VAD"
        );
    }
    let mut w_onset = false;
    let mut w_commit = false;
    for _ in 0..10 {
        for ev in whisper_gate.push(&speech) {
            if matches!(ev, WhisperGateEvent::SpeechOnset(_)) {
                w_onset = true;
            }
        }
    }
    assert!(w_onset, "200ms speech must trigger Whisper onset");
    for _ in 0..12 {
        for ev in whisper_gate.push(&quiet) {
            if matches!(ev, WhisperGateEvent::Commit { .. }) {
                w_commit = true;
            }
        }
    }
    assert!(
        w_commit,
        "200ms silence must trigger Whisper explicit commit"
    );

    let mut hist = VecDeque::new();
    hist.push_back("click:搜索:14,6".to_owned());
    assert!(!is_action_oscillating(&hist));
    hist.push_back("click:取消:15,6".to_owned());
    assert!(!is_action_oscillating(&hist));
    hist.push_back("click:搜索:14,6".to_owned());
    assert!(!is_action_oscillating(&hist));
    hist.push_back("click:取消:15,6".to_owned());
    assert!(is_action_oscillating(&hist));

    let mut dup = VecDeque::new();
    dup.push_back("fill:搜索框:11,6".to_owned());
    dup.push_back("fill:搜索框:11,6".to_owned());
    assert!(is_action_oscillating(&dup));
}

#[test]
fn action_history_and_oscillation_keys_never_leak_form_plaintext() {
    let secret = "DEMO-FIELD-12345-SECRET-VALUE";
    let fill = AgentAction::Fill {
        x: 240.0,
        y: 360.0,
        target: "收件邮箱".into(),
        content: secret.into(),
        replace: true,
    };
    let label = action_history_label(&fill);
    assert!(!label.contains("DEMO"), "label leaked plaintext: {label}");
    assert!(!label.contains("12345"), "label leaked plaintext: {label}");
    assert!(label.contains("填写"));
    assert!(label.contains("收件邮箱"));
    assert!(label.contains(&format!("{} 字", secret.chars().count())));

    let typed_a = AgentAction::TypeText {
        content: secret.into(),
        submit: true,
    };
    let typed_b = AgentAction::TypeText {
        content: "OTHER-SECRET-99999".into(),
        submit: true,
    };
    let type_label = action_history_label(&typed_a);
    assert!(!type_label.contains("DEMO"));
    let osc_a = action_oscillation_key(&typed_a);
    let osc_b = action_oscillation_key(&typed_b);
    assert!(!osc_a.contains("DEMO"));
    assert_eq!(osc_a, action_oscillation_key(&typed_a));
    assert_ne!(osc_a, osc_b);
}

#[test]
fn realtime_tools_schema_hides_gui_form_when_ax_disabled() {
    let with_ax = realtime_tools_schema(OperatingMode::Live, true, true);
    let without_ax = realtime_tools_schema(OperatingMode::Live, false, false);
    assert!(with_ax.iter().any(|t| t["name"] == "gui_form"));
    assert!(with_ax.iter().any(|t| t["name"] == "gui_memory"));
    assert!(!without_ax.iter().any(|t| t["name"] == "gui_form"));
    assert!(!without_ax.iter().any(|t| t["name"] == "gui_memory"));
}

#[tokio::test]
async fn openai_realtime_spawn_tool_execution_enforces_confirm_gate_before_input() {
    let frames = FrameHub::new();
    frames.push_bgra(
        16,
        16,
        64,
        doudive_vision::DisplayGeometry::default(),
        vec![0u8; 16 * 64],
    );
    let live_ax = Arc::new(AxEngine::new());
    let (done_tx, mut done_rx) = mpsc::unbounded_channel();

    // Simulate "每步先问我" + user rejection on a Click call.
    let confirm_called = Arc::new(AtomicBool::new(false));
    let called_ref = Arc::clone(&confirm_called);
    let deny_gate = LiveConfirmGate::with_mock(
        true,
        Arc::new(move |_q, _d, _abort| {
            called_ref.store(true, Ordering::SeqCst);
            Box::pin(async {
                Err(
                    crate::orchestrator::continuity::Attention("未获确认，这一步没有执行".into())
                        .into(),
                )
            })
        }),
    );
    let env = ToolExecEnv {
        frames,
        live_ax,
        speed: ActionSpeed::Fast,
        mode: OperatingMode::Live,
        enable_ax: false,
        rtt_ms: 40,
        view: None,
        queued: false,
        confirm: deny_gate,
        memories: None,
    };
    let call = LiveToolCall {
        id: "rt-1".into(),
        name: "gui_click".into(),
        arguments_raw: "{}".into(),
        action: AgentAction::Click {
            x: 500.0,
            y: 500.0,
            target: "确认按钮".into(),
        },
    };
    let running = spawn_tool_execution(1, call, env, done_tx, Arc::new(AtomicBool::new(false)));
    let completion = tokio::time::timeout(Duration::from_secs(2), done_rx.recv())
        .await
        .expect("completion within timeout")
        .expect("completion item");
    let _ = running.handle.await;
    assert!(confirm_called.load(Ordering::SeqCst));
    assert_eq!(completion.call_id, "rt-1");
    assert!(
        completion.confirm_denied.is_some(),
        "denied confirmation must short-circuit before posting OS input"
    );
}

#[test]
fn merge_goal_tail_preserves_newest_user_corrections() {
    let short = merge_goal_tail("打开微信", "给张三发消息", 280);
    assert_eq!(short, "打开微信；给张三发消息");

    // Long history past limit drops oldest clauses first and keeps newest correction intact.
    let mut goal = "最早的旧指令需要执行很长一段内容".to_owned();
    for i in 0..10 {
        goal = merge_goal_tail(&goal, &format!("中间步骤补充说明编号{i}"), 60);
    }
    goal = merge_goal_tail(&goal, "算了改成打开备忘录", 60);
    assert!(goal.chars().count() <= 60);
    assert!(
        goal.ends_with("算了改成打开备忘录"),
        "newest correction must survive truncation: {goal}"
    );
    assert!(!goal.contains("最早的旧指令"));

    // Single overlong update preserves its trailing characters.
    let huge = "旧；".to_owned() + &"前".repeat(40) + "最新重点";
    let kept = merge_goal_tail("更旧", &huge, 10);
    assert_eq!(kept.chars().count(), 10);
    assert!(kept.ends_with("最新重点"));
}

#[test]
fn adaptive_clause_idle_flush_balances_cold_start_and_active_interrupts() {
    assert_eq!(
        clause_idle_flush_delay(false, "帮我打开"),
        CLAUSE_IDLE_FLUSH_IDLE
    );
    assert_eq!(
        clause_idle_flush_delay(true, "不对"),
        CLAUSE_IDLE_FLUSH_ACTIVE
    );
    assert_eq!(
        clause_idle_flush_delay(false, "停"),
        CLAUSE_IDLE_FLUSH_ACTIVE
    );

    // Idle cold-start drops 1-char ambient slips, keeps >=2-char commands and standalone stop.
    assert!(!should_flush_idle_clause("嗯", false));
    assert!(!should_flush_idle_clause("。。。", false));
    assert!(should_flush_idle_clause("停", false));
    assert!(should_flush_idle_clause("打开微信", false));

    // Active task accepts even 1-char steering commands promptly.
    assert!(should_flush_idle_clause("左", true));
    assert!(should_flush_idle_clause("停", true));
}

#[test]
fn real_scene_signature_consistency_chat_switch_and_missing_ax_fail_closed() {
    use crate::task_ledger::{CheckStage, FocusedInputKind, TaskLedger};
    use doudive_macos_sys::ReadableElement;

    let make_chat_ax = |chat_title: &str| AxSnapshot {
        incomplete: false,
        app_name: "WeChat".into(),
        app_pid: 188,
        elements: vec![
            ReadableElement {
                id: "e1".into(),
                role: "AXStaticText".into(),
                title: chat_title.into(),
                value: String::new(),
                focused: false,
                enabled: true,
                occluded: false,
                checked: Some(true),
                cx: 220,
                cy: 60,
                x1: 180,
                y1: 40,
                x2: 260,
                y2: 80,
            },
            ReadableElement {
                id: "e2".into(),
                role: "AXTextArea".into(),
                title: "消息输入".into(),
                value: String::new(),
                focused: true,
                enabled: true,
                occluded: false,
                checked: None,
                cx: 400,
                cy: 880,
                x1: 200,
                y1: 840,
                x2: 600,
                y2: 920,
            },
        ],
        web: None,
        document: None,
        elapsed_ms: 1.0,
    };

    let pid = Some(188);
    let bundle = Some("com.tencent.xinWeChat");
    let abort = AtomicBool::new(false);
    let chat_a = make_chat_ax("张三");
    let chat_b = make_chat_ax("李四");

    let ledger = TaskLedger::new();
    ledger.begin_task("把方案发给张三");
    let base_sig = compute_base_window_signature(pid, bundle);
    let sig_a = compute_ax_struct_signature(Some(&chat_a));
    let sig_b = compute_ax_struct_signature(Some(&chat_b));
    assert!(sig_a.is_some() && sig_b.is_some() && sig_a != sig_b);
    assert_eq!(
        classify_focused_input(Some(&chat_a)),
        FocusedInputKind::MessageBox
    );

    // 1) Same chat (Chat A -> Chat A): passes cleanly!
    ledger.observe_scene_detailed(pid, bundle, base_sig, sig_a);
    let send_act = AgentAction::TypeText {
        content: "发给你".into(),
        submit: true,
    };
    let ticket = ledger.prepare_write_ticket_with_context(
        &send_act,
        pid,
        bundle,
        classify_focused_input(Some(&chat_a)),
    );
    assert!(ticket.is_send_action);
    ledger.observe_scene_detailed(
        pid,
        bundle,
        base_sig,
        compute_ax_struct_signature(Some(&chat_a)),
    );
    assert!(ledger
        .authorize_write(&ticket, CheckStage::BeforeCommit, pid, &abort)
        .is_ok());

    // 2) Missing AX before commit on outbound send (`Some -> None`): fails closed (`SCENE_UNVERIFIED`)!
    ledger.observe_scene_detailed(pid, bundle, base_sig, None);
    let err_missing = ledger
        .authorize_write(&ticket, CheckStage::BeforeCommit, pid, &abort)
        .unwrap_err()
        .to_string();
    assert!(
        err_missing.contains("SCENE_UNVERIFIED"),
        "missing recipient AX identity on send must fail closed: {err_missing}"
    );

    // 3) Same PID switched to Chat B (`sig_a -> sig_b`): blocked (`SCENE_CHANGED`)!
    ledger.observe_scene_detailed(pid, bundle, base_sig, sig_a);
    let ticket2 = ledger.prepare_write_ticket_with_context(
        &send_act,
        pid,
        bundle,
        FocusedInputKind::MessageBox,
    );
    ledger.observe_scene_detailed(pid, bundle, base_sig, sig_b);
    let err_switched = ledger
        .authorize_write(&ticket2, CheckStage::BeforeCommit, pid, &abort)
        .unwrap_err()
        .to_string();
    assert!(
        err_switched.contains("SCENE_CHANGED"),
        "same-PID chat switch must bump scene_rev and block send: {err_switched}"
    );
}

#[tokio::test]
async fn realtime_tools_and_driver_enforce_readonly_inspect_and_send_veto() {
    use crate::task_ledger::TurnCapability;

    // 1) Schema parity across TurnCapability modes:
    let ro_tools = realtime_tools_schema_for_capability(
        OperatingMode::Live,
        TurnCapability::ReadOnlyPage,
        true,
        true,
    );
    let ro_names: Vec<&str> = ro_tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(
        ro_names.contains(&"present_brief")
            && ro_names.contains(&"ask_user")
            && ro_names.contains(&"done")
    );
    assert!(
        !ro_names.contains(&"gui_click")
            && !ro_names.contains(&"gui_type")
            && !ro_names.contains(&"gui_word_doc")
    );

    let insp_tools = realtime_tools_schema_for_capability(
        OperatingMode::Live,
        TurnCapability::InspectOnly,
        true,
        true,
    );
    let insp_names: Vec<&str> = insp_tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(
        insp_names.contains(&"present_brief")
            && insp_names.contains(&"ask_user")
            && insp_names.contains(&"done")
    );
    assert!(insp_names.contains(&"gui_open_app") && insp_names.contains(&"gui_scroll"));
    assert!(
        !insp_names.contains(&"gui_click")
            && !insp_names.contains(&"gui_type")
            && !insp_names.contains(&"gui_hotkey")
            && !insp_names.contains(&"gui_form")
            && !insp_names.contains(&"gui_word_doc"),
        "InspectOnly Realtime schema must omit all mutating click/type/edit tools: {insp_names:?}"
    );

    // 2) Runtime dispatch parity inside `spawn_tool_execution`:
    let dir = std::env::temp_dir().join(format!(
        "doudive_rt_parity_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        dir.join("m.json"),
    );
    let dispatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let d_ref = Arc::clone(&dispatches);
    *rt.test_action_intercept.lock() = Some(Arc::new(move |_| {
        d_ref.fetch_add(1, Ordering::SeqCst);
        Ok("dispatched".into())
    }));

    // Case A: ReadOnlyPage rejects `gui_click` locally (0 dispatches)!
    rt.task_ledger.begin_task("不要打开微信，只看当前页");
    assert_eq!(
        rt.task_ledger.current_capability(),
        TurnCapability::ReadOnlyPage
    );
    let (done_tx, mut done_rx) = mpsc::unbounded_channel();
    let _h1 = spawn_tool_execution(
        1,
        LiveToolCall {
            id: "rt_c1".into(),
            name: "gui_click".into(),
            arguments_raw: r#"{"x":500,"y":500,"target":"按钮"}"#.into(),
            action: AgentAction::Click {
                x: 500.0,
                y: 500.0,
                target: "按钮".into(),
            },
        },
        ToolExecEnv {
            frames: rt.frames.clone(),
            live_ax: rt.live_ax.clone(),
            speed: ActionSpeed::Fast,
            mode: OperatingMode::Live,
            enable_ax: true,
            rtt_ms: 20,
            view: None,
            queued: false,
            confirm: LiveConfirmGate::default(),
            memories: Some((Arc::clone(&rt), false)),
        },
        done_tx.clone(),
        Arc::new(AtomicBool::new(false)),
    );
    let c1 = tokio::time::timeout(Duration::from_secs(3), done_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        c1.output.contains("ERROR:"),
        "ReadOnlyPage must block click: {}",
        c1.output
    );
    assert_eq!(dispatches.load(Ordering::SeqCst), 0);

    // Case B: ExecuteAuthorized with send veto rejects `gui_click("发送")` (0 dispatches)!
    rt.task_ledger.begin_task("先别发，给我看看方案");
    assert!(!rt.task_ledger.is_send_authorized());
    let _h2 = spawn_tool_execution(
        2,
        LiveToolCall {
            id: "rt_c2".into(),
            name: "gui_click".into(),
            arguments_raw: r#"{"x":900,"y":920,"target":"发送"}"#.into(),
            action: AgentAction::Click {
                x: 900.0,
                y: 920.0,
                target: "发送".into(),
            },
        },
        ToolExecEnv {
            frames: rt.frames.clone(),
            live_ax: rt.live_ax.clone(),
            speed: ActionSpeed::Fast,
            mode: OperatingMode::Live,
            enable_ax: true,
            rtt_ms: 20,
            view: None,
            queued: false,
            confirm: LiveConfirmGate::default(),
            memories: Some((Arc::clone(&rt), false)),
        },
        done_tx,
        Arc::new(AtomicBool::new(false)),
    );
    let c2 = tokio::time::timeout(Duration::from_secs(3), done_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        c2.output.contains("SEND_BLOCKED"),
        "Realtime driver must enforce send veto: {}",
        c2.output
    );
    assert_eq!(dispatches.load(Ordering::SeqCst), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "live WebRTC audio transcription probe using /tmp/doudive_webrtc_probe.wav"]
async fn live_webrtc_transcribes_real_speech_audio() {
    let wav = std::fs::read("/tmp/doudive_webrtc_probe.wav").expect("read wav");
    // Find "data" chunk in RIFF/WAVE LEF32@16000
    let pos = wav
        .windows(4)
        .position(|w| w == b"data")
        .expect("data chunk");
    let data_len = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().unwrap()) as usize;
    let pcm_bytes = &wav[pos + 8..pos + 8 + data_len.min(wav.len() - pos - 8)];
    let samples: Vec<f32> = pcm_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    eprintln!("WAV_SAMPLES={}", samples.len());

    let key =
        SecretKey::new(std::env::var("OPENAI_API_KEY").expect("set OPENAI_API_KEY for live probe"));
    assert!(!key.is_empty());
    let mut opus = bridge::OpusStreamEncoder::new(24_000).expect("opus encoder");
    let mut session = openai_webrtc::connect_transcription_webrtc(
        &key,
        "https://api.openai.com/v1",
        DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
        move |frame| opus.encode_16k_frame_20ms(frame),
    )
    .await
    .expect("webrtc connect");
    eprintln!("CONNECTED webrtc={}", session.transport.is_webrtc());

    // Stream at real-time 20ms pace + 1.5s trailing silence
    let mut full = samples;
    full.extend(std::iter::repeat_n(0.0f32, 16_000 * 2));
    let tx = session.transport.clone();
    let feeder = tokio::spawn(async move {
        for chunk in full.chunks(320) {
            let _ = tx.send_audio_f32_16k(chunk);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    let mut transcripts = String::new();
    let deadline = Instant::now() + Duration::from_secs(7);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(400), session.events.recv()).await {
            Ok(Some(ev)) => {
                eprintln!("EV={ev:?}");
                if let OpenAiRealtimeEvent::InputTranscript { text, .. } = ev {
                    transcripts.push_str(&text);
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let _ = feeder.await;
    session.transport.close();
    eprintln!("FINAL_TRANSCRIPT={transcripts:?}");
    assert!(!transcripts.trim().is_empty(), "got empty transcript!");
}

#[tokio::test]
async fn warm_responses_ws_retains_and_clears_multiturn_chain_safely() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let key = SecretKey::new("fixture");
    let connect_fut = OpenAiResponsesWs::connect(&key, &url);
    let accept_fut = async {
        let (stream, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_async(stream).await.unwrap()
    };
    let (ws_res, _server) = tokio::join!(connect_fut, accept_fut);
    let ws = ws_res.unwrap();

    let outputs = vec![("call_1".to_owned(), "Done.".to_owned())];
    let warm = WarmResponsesWs::ready_with_chain(
        url.clone(),
        "gpt-6.3-astra".to_owned(),
        ws,
        Some("resp_turn_1".to_owned()),
        outputs.clone(),
        3_500,
    );
    // Matching model under token cap inherits the full cross-turn chain:
    let (ws_back, id, outs, toks) = warm.claim_with_chain(&key, "gpt-6.3-astra").await.unwrap();
    assert_eq!(id.as_deref(), Some("resp_turn_1"));
    assert_eq!(outs, outputs);
    assert_eq!(toks, 3_500);

    // Clearing chain keeps the warm socket alive but resets conversation history:
    let mut warm2 = WarmResponsesWs::ready_with_chain(
        url.clone(),
        "gpt-6.3-astra".to_owned(),
        ws_back,
        Some("resp_turn_2".to_owned()),
        outputs,
        4_200,
    );
    warm2.clear_chain();
    let (_ws_back2, id2, outs2, toks2) =
        warm2.claim_with_chain(&key, "gpt-6.3-astra").await.unwrap();
    assert!(id2.is_none());
    assert!(outs2.is_empty());
    assert_eq!(toks2, 0);
}

#[tokio::test]
async fn astra_multiturn_ws_chain_and_screen_draw_loopback_e2e() {
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio_tungstenite::tungstenite::Message;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let key = SecretKey::new("sk-local-loopback");

    // Local mock OpenAI Responses WebSocket server validating wire protocol across 2 chained turns:
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

        // Turn 1: expect model=gpt-6.3-astra, service_tier=priority, input_audio, screen_draw in tools.
        let msg1 = ws.next().await.unwrap().unwrap();
        let req1: Value = serde_json::from_str(msg1.to_text().unwrap()).unwrap();
        assert_eq!(req1["model"], "gpt-6.3-astra");
        assert_eq!(req1["service_tier"], "priority");
        assert!(req1.get("previous_response_id").is_none());
        let has_screen_draw = req1["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "screen_draw");
        assert!(
            has_screen_draw,
            "screen_draw schema must be advertised to Astra"
        );
        let req1_str = req1.to_string();
        assert!(
            req1_str.contains("input_audio"),
            "Turn 1 must carry native input_audio"
        );

        for frame in [
            json!({"type":"response.created","response":{"id":"resp_astra_t1","service_tier":"priority"}}),
            json!({"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_t1_click","name":"gui_click","arguments":"{\"x\":420,\"y\":310,\"target\":\"New Game\"}"}}),
            json!({"type":"response.completed","response":{"id":"resp_astra_t1","service_tier":"priority","usage":{"input_tokens":1200,"output_tokens":45,"input_tokens_details":{"cached_tokens":0}}}}),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        // Turn 2 on SAME socket: must carry `previous_response_id = "resp_astra_t1"` AND
        // matching `function_call_output` for `call_t1_click`!
        let msg2 = ws.next().await.unwrap().unwrap();
        let req2: Value = serde_json::from_str(msg2.to_text().unwrap()).unwrap();
        assert_eq!(req2["previous_response_id"], "resp_astra_t1");
        let inputs2 = req2["input"].as_array().unwrap();
        let has_call_out = inputs2.iter().any(|item| {
            item["type"] == "function_call_output" && item["call_id"] == "call_t1_click"
        });
        assert!(
            has_call_out,
            "Turn 2 MUST include function_call_output for Turn 1 call_id: {inputs2:?}"
        );

        let draw_args = json!({
            "clear": true,
            "spoken": "已经帮你标好了新游戏按钮的位置。",
            "elements": [
                {"id": "card_1", "kind": "platter", "title": "2048 快捷指引", "body": "点击 **New Game** [[sf:arrow.clockwise]] 即可重新开局", "tint": "blue"},
                {"id": "arc_1", "kind": "arc", "to_x": 420.0, "to_y": 310.0}
            ]
        })
        .to_string();
        for frame in [
            json!({"type":"response.created","response":{"id":"resp_astra_t2","service_tier":"priority"}}),
            json!({"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_t2_draw","name":"screen_draw","arguments":draw_args}}),
            json!({"type":"response.completed","response":{"id":"resp_astra_t2","service_tier":"priority","usage":{"input_tokens":1450,"output_tokens":72,"input_tokens_details":{"cached_tokens":1100}}}}),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
    });

    let settings = Settings {
        live_backend: doudive_config::LiveBackendKind::OpenAi,
        openai_model: "gpt-6.3-astra".into(),
        openai_base_url: url.clone(),
        model_speed: ModelSpeed::Fastest,
        astra_cost_mode: doudive_config::AstraCostMode::Full,
        ab_fast_tier: true,
        ab_voice_reply: true,
        ..Default::default()
    };

    let ws = OpenAiResponsesWs::connect(&key, &url).await.unwrap();
    let opts = build_flagship_inference_options(
        &settings,
        crate::task_ledger::TurnCapability::ExecuteAuthorized,
        None,
    );
    let mut ws = ws;
    let wav = doudive_audio::encode_wav_16k_mono(&[0i16; 1600]);
    let req1 = ResponsesTurnRequest {
        model: settings.openai_model.clone(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", false),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: None,
        enable_session_cache: true,
        tool_outputs: vec![],
        parts: vec![
            MultimodalPart::AudioWav { bytes: wav },
            MultimodalPart::Text("[原声语音指令] 开始新游戏".into()),
        ],
        max_output_tokens: Some(512),
    };
    let comp1 = ws
        .stream_turn_steerable(req1, None, opts, None)
        .await
        .unwrap();
    assert_eq!(comp1.response_id.as_deref(), Some("resp_astra_t1"));
    assert_eq!(comp1.service_tier.as_deref(), Some("priority"));

    // Persist socket + chain into WarmResponsesWs and reclaim on Turn 2:
    let chain_out = build_chain_outputs(&comp1.tool_calls, Vec::new());
    let warm = WarmResponsesWs::ready_with_chain(
        url.clone(),
        settings.openai_model.clone(),
        ws,
        comp1.response_id.clone(),
        chain_out,
        comp1.usage.input_tokens,
    );
    let (mut ws2, inherited_id, inherited_outputs, inherited_toks) = warm
        .claim_with_chain(&key, &settings.openai_model)
        .await
        .unwrap();
    assert_eq!(inherited_id.as_deref(), Some("resp_astra_t1"));
    assert_eq!(inherited_toks, 1200);

    let req2 = ResponsesTurnRequest {
        model: settings.openai_model.clone(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", false),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: inherited_id,
        enable_session_cache: true,
        tool_outputs: inherited_outputs,
        parts: vec![MultimodalPart::Text(
            "[新一轮用户指令] 指一下刚点的地方".into(),
        )],
        max_output_tokens: Some(512),
    };
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let comp2 = ws2
        .stream_turn_steerable(req2, Some(tx2), opts, None)
        .await
        .unwrap();
    assert_eq!(comp2.usage.cached_tokens, 1100);
    let mut draw_outcome = None;
    while let Ok(ev) = rx2.try_recv() {
        if let StreamEvent::ToolCallReady(inv) = ev {
            if let AgentAction::ScreenDraw { payload_json } = inv.action {
                let hub = FrameHub::new();
                put_test_frame(&hub, 220);
                draw_outcome = Some(
                    crate::skydive_canvas::apply_screen_draw(&hub, &payload_json, None, None)
                        .unwrap(),
                );
            }
        }
    }
    let out = draw_outcome.expect("Turn 2 must deliver and resolve screen_draw");
    assert_eq!(out.rendered_count, 2);
    assert_eq!(
        out.spoken.as_deref(),
        Some("已经帮你标好了新游戏按钮的位置。")
    );
    server.await.unwrap();
}

#[test]
fn eco_intent_extraction_and_cost_estimation_match_pricing_tiers() {
    assert_eq!(
        extract_eco_handoff_intent("[意图] 打开Safari进2048点New Game，别碰重置分数\n好的")
            .as_deref(),
        Some("打开Safari进2048点New Game，别碰重置分数")
    );
    assert_eq!(
        strip_eco_intent_lines("[意图] 打开设置\n已经帮你打开系统设置。"),
        "已经帮你打开系统设置。"
    );
    assert_eq!(extract_eco_handoff_intent("没有意图前缀"), None);

    let usage = doudive_ark::types::TokenUsage {
        input_tokens: 6_699,
        cached_tokens: 0,
        output_tokens: 34,
        total_tokens: 6_733,
        reasoning_tokens: 0,
        audio_tokens: 0,
    };
    // 6.3 Fast: 6699*16 + 34*80 = 109,904 micro-USD (~$0.110)
    assert_eq!(
        estimate_openai_step_micro_usd("gpt-6.3-astra", Some("fast"), true, &usage),
        109_904
    );
    // 6.3 Standard: exact 50% of Fast (~$0.055)
    assert_eq!(
        estimate_openai_step_micro_usd("gpt-6.3-astra", Some("default"), false, &usage),
        54_952
    );
    // 6.2 Sol Standard ($2/$10): 1/4th of 6.3 Std, 1/8th of 6.3 Fast (~$0.0137)
    assert_eq!(
        estimate_openai_step_micro_usd("gpt-6.2-sol", Some("default"), false, &usage),
        13_738
    );
    // 6.1 Terra Standard: 1/16th of 6.3 Fast (~$0.0069)
    assert_eq!(
        estimate_openai_step_micro_usd("gpt-6.1-terra", Some("default"), false, &usage),
        6_869
    );
    // Eco mode locks 6.3-astra to `low` (returns None even when oscillating), while Full escalates selectively!
    let s_eco = Settings {
        live_backend: doudive_config::LiveBackendKind::OpenAi,
        openai_model: "gpt-6.3-astra".into(),
        astra_cost_mode: doudive_config::AstraCostMode::Eco,
        ..Default::default()
    };
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_eco,
            "gpt-6.3-astra",
            "改Word文档",
            true,
            true,
            true,
            1,
            None
        ),
        None
    );
    // Eco 2.0 follow-up `gpt-6.2-sol` runs at default `low` normally and escalates to `medium` only when oscillating:
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_eco,
            "gpt-6.2-sol",
            "查文档",
            false,
            false,
            false,
            3,
            None
        ),
        None
    );
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_eco,
            "gpt-6.2-sol",
            "查文档",
            true,
            false,
            false,
            3,
            None
        ),
        Some("medium")
    );
    // Legacy Terra escalates to `low` on stall/oscillation:
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_eco,
            "gpt-6.1-terra",
            "查文档",
            true,
            false,
            false,
            12,
            None
        ),
        Some("low")
    );
    let mut s_full = s_eco.clone();
    s_full.astra_cost_mode = doudive_config::AstraCostMode::Full;
    // Full mode: Step 1 complex Word goal or active Word context -> `medium`
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "改Word文档",
            false,
            false,
            false,
            1,
            None
        ),
        Some("medium")
    );
    // Full mode: Step 3 non-Word routine step on a goal mentioning "Word" -> stays snappy `low`!
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "改Word文档",
            false,
            false,
            false,
            3,
            None
        ),
        None
    );
    // Full mode: Step 3 when Word is actually frontmost or bound -> `medium`
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "改Word文档",
            false,
            false,
            true,
            3,
            None
        ),
        Some("medium")
    );
    // Full mode: Oscillation escalates to `medium`, then cools down for 2 steps before escalating again
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "打开微信",
            true,
            false,
            false,
            4,
            None
        ),
        Some("medium")
    );
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "打开微信",
            true,
            false,
            false,
            5,
            Some(4)
        ),
        None
    );
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "打开微信",
            true,
            false,
            false,
            6,
            Some(4)
        ),
        None
    );
    assert_eq!(
        adaptive_flagship_reasoning_effort(
            &s_full,
            "gpt-6.3-astra",
            "打开微信",
            true,
            false,
            false,
            7,
            Some(4)
        ),
        Some("medium")
    );
    // Doubao-Seed-Evolving & 2.2-turbo official RMB pricing check (¥3/¥0.15/¥45/¥15):
    let ark_usage = doudive_ark::types::TokenUsage {
        input_tokens: 2_047,
        cached_tokens: 0,
        output_tokens: 35,
        total_tokens: 2_082,
        reasoning_tokens: 0,
        audio_tokens: 34,
    };
    // (2013*3 + 34*45 + 35*15) = 6039 + 1530 + 525 = 8094 micro-CNY (~¥0.0081)
    assert_eq!(
        estimate_volcengine_step_micro_cny(
            "doubao-seed-2-2-turbo-261215",
            "",
            None,
            false,
            &ark_usage
        ),
        8_094
    );
    assert_eq!(
        estimate_volcengine_step_micro_cny("doubao-seed-evolving", "", None, false, &ark_usage),
        8_094
    );
    // Doubao-Seed-2.1-lite official RMB pricing check (¥0.80/¥0.16/¥12/¥2.70):
    // (2013*0.8 + 34*12 + 35*2.7) = 1610.4 + 408 + 94.5 = 2112.9 -> 2113 micro-CNY (~¥0.0021)
    assert_eq!(
        estimate_volcengine_step_micro_cny(
            "doubao-seed-2-1-lite-ultra-vision-260920",
            "",
            None,
            false,
            &ark_usage
        ),
        2_113
    );
    // Fast tier on custom Lite EP (`service_tier="fast"`) doubles the base Lite rate (~¥0.0042).
    assert_eq!(
        estimate_volcengine_step_micro_cny(
            "ep-20261226093058-jwlqk",
            "doubao-seed-2-1-lite-ultra-vision-260920",
            Some("fast"),
            true,
            &ark_usage
        ),
        4_226
    );
}

#[test]
fn astra_utterance_gate_rejects_active_task_clicks_and_protects_natural_idle_breaths() {
    let mut gate = AstraUtteranceGate::new();
    let quiet = vec![0.002f32; 16_000];
    assert!(gate.push(&quiet, false, false).is_empty());

    // 1) During an active task, a 180ms non-speech ambient/click burst at RMS 0.032 MUST NOT interrupt!
    let click_burst = vec![0.032f32; 16_000 * 180 / 1000];
    let silence_600ms = vec![0.002f32; 16_000 * 600 / 1000];
    assert!(gate.push(&click_burst, true, false).is_empty());
    assert!(gate.push(&silence_600ms, true, false).is_empty());

    // 2) Deliberate barge-in during an active task (360ms at RMS 0.065) DOES fire quickly!
    let real_barge_in = vec![0.065f32; 16_000 * 360 / 1000];
    let evs1 = gate.push(&real_barge_in, true, false);
    assert!(evs1
        .iter()
        .any(|e| matches!(e, AstraGateEvent::SpeechOnset)));
    let evs2 = gate.push(&silence_600ms, true, false);
    assert!(evs2
        .iter()
        .any(|e| matches!(e, AstraGateEvent::Utterance { .. })));

    // 3) When idle, a 360ms natural breath MUST NOT chop the sentence, and commits cleanly after 520ms!
    let short_cmd = vec![0.045f32; 16_000 * 600 / 1000];
    let breath_360ms = vec![0.002f32; 16_000 * 360 / 1000];
    let tail_240ms = vec![0.002f32; 16_000 * 240 / 1000];
    let _ = gate.push(&short_cmd, false, false);
    assert!(
        gate.push(&breath_360ms, false, false).is_empty(),
        "360ms natural breath must not chop an idle sentence in half"
    );
    let idle_evs = gate.push(&tail_240ms, false, false);
    assert!(
        idle_evs
            .iter()
            .any(|e| matches!(e, AstraGateEvent::Utterance { .. })),
        "idle command should commit cleanly after 460ms+ silence"
    );
}

#[test]
fn chain_token_tracking_and_open_app_failure_recovery_prevent_amnesia_and_deadlock() {
    // 1) Chain context tracking must NOT sum cumulative `input_tokens` across steps!
    let mut ctx_tokens = 0u64;
    for step in 1..=10u64 {
        let reported_total_context = 4_000 + step * 1_600; // 5.6k -> 20.0k
        ctx_tokens = next_chain_context_tokens(ctx_tokens, reported_total_context);
        assert!(
            ctx_tokens <= FLAGSHIP_MAX_CHAIN_INPUT_TOKENS,
            "10-step session ({ctx_tokens} tok) must stay unbroken under {FLAGSHIP_MAX_CHAIN_INPUT_TOKENS}"
        );
    }
    assert_eq!(ctx_tokens, 20_000);
    // Zero/missing usage keeps previous context watermark intact.
    assert_eq!(next_chain_context_tokens(20_000, 0), 20_000);

    // 2) `diagnose_uninstalled_app` finds Safari installed and flags nonexistent apps clearly.
    assert!(diagnose_uninstalled_app("Safari").is_none());
    let missing = diagnose_uninstalled_app("NonExistentTestAppXYZ999")
        .expect("missing app must return diagnostic hint");
    assert!(missing.contains("未安装"));

    // 3) `clear_open_app_failures` unblocks `done()` after audio pivot while keeping word locks.
    let ledger = crate::task_ledger::TaskLedger::new();
    let _ = ledger.begin_task_with_mode("打开飞书", OperatingMode::Live);
    let open_act = AgentAction::OpenApp {
        app_name: "Lark".into(),
    };
    let t_open = ledger.prepare_write_ticket(&open_act, None, None);
    ledger.record_write_outcome(&t_open, "打开应用 Lark", Err("app not found"));
    // Even after opening WeChat successfully, the stale `open_app:lark` failure blocks done():
    let wechat_act = AgentAction::OpenApp {
        app_name: "WeChat".into(),
    };
    let t_wechat = ledger.prepare_write_ticket(&wechat_act, None, None);
    ledger.record_write_outcome(&t_wechat, "打开应用 WeChat", Ok("Opened WeChat"));
    assert!(ledger.check_done_evidence().is_err());

    ledger.clear_open_app_failures();
    assert!(
        ledger.check_done_evidence().is_ok(),
        "clearing stale open_app:* failure must unblock done() after pivoting to WeChat"
    );
}

#[test]
fn ark_sliding_compaction_oscillation_cooldown_and_zombie_type_lock_recovery() {
    // 1) Backend-specific chain budgets: Ark audio-free chains keep 36k in-task continuity
    //    (14k cross-turn), while OpenAI persistent WS keeps 20k cross-turn / 32k in-task.
    assert_eq!(max_chain_input_tokens_for_backend(true), 36_000);
    assert_eq!(max_chain_input_tokens_for_backend(false), 32_000);
    let warm_ok = ArkWarmChain {
        base_url: doudive_config::DEFAULT_ARK_BASE_URL.into(),
        model: "ep-test".into(),
        response_id: "resp_1".into(),
        pending_outputs: vec![],
        input_tokens: 13_999,
        last_used: Instant::now(),
    };
    assert!(warm_ok.fresh(doudive_config::DEFAULT_ARK_BASE_URL, "ep-test"));
    let warm_bloated = ArkWarmChain {
        input_tokens: 14_000,
        ..warm_ok
    };
    assert!(
        !warm_bloated.fresh(doudive_config::DEFAULT_ARK_BASE_URL, "ep-test"),
        "ArkWarmChain >= 14k tokens must reset cleanly at task boundary"
    );

    // 2) Normal scrolling is never tracked as oscillation; hotkeys tolerate forward progress.
    assert!(!should_track_oscillation_action(&AgentAction::Scroll {
        direction: "down".into(),
        amount: 800,
        x: 500.0,
        y: 500.0,
    }));
    assert!(is_progress_tolerant_repeat_action(&AgentAction::Hotkey {
        keys: "cmd+w".into(),
        description: "close tab".into(),
    }));

    // 3) `should_volc_escalate_evolving` requires step >= 3, 4-step cooldown, max 2/task.
    let url = doudive_config::DEFAULT_ARK_BASE_URL;
    assert!(!should_volc_escalate_evolving(
        true, true, true, 2, "ep-fast", url, None, 0
    ));
    assert!(should_volc_escalate_evolving(
        true, true, true, 3, "ep-fast", url, None, 0
    ));
    // Cooldown blocks consecutive steps (4, 5, 6) after escalating at step 3!
    assert!(!should_volc_escalate_evolving(
        true,
        true,
        true,
        4,
        "ep-fast",
        url,
        Some(3),
        1
    ));
    assert!(!should_volc_escalate_evolving(
        true,
        true,
        true,
        6,
        "ep-fast",
        url,
        Some(3),
        1
    ));
    assert!(should_volc_escalate_evolving(
        true,
        true,
        true,
        7,
        "ep-fast",
        url,
        Some(3),
        1
    ));
    // Per-task cap (2) stops endless ping-pong.
    assert!(!should_volc_escalate_evolving(
        true,
        true,
        true,
        12,
        "ep-fast",
        url,
        Some(7),
        2
    ));

    // 4) `KeySequence` recovery clears same-PID `type:{pid}` failure lock immediately.
    let ledger = crate::task_ledger::TaskLedger::new();
    let _ = ledger.begin_task_with_mode("输入支付密码并确认", OperatingMode::Live);
    let type_act = AgentAction::TypeText {
        content: "123456".into(),
        submit: false,
    };
    let t_type = ledger.prepare_write_ticket(&type_act, Some(4044), None);
    ledger.record_write_outcome(
        &t_type,
        "输入「6 字」",
        Err("文字已发出，未能核实完整输入，未重发或回车。请核对后继续"),
    );
    assert!(ledger.check_done_evidence().is_err());
    let keyseq_act = AgentAction::KeySequence {
        keys: vec!["1".into(), "0".into(), "2".into(), "5".into()],
        interval_ms: 45,
        description: "输入密码".into(),
    };
    let t_ks = ledger.prepare_write_ticket(&keyseq_act, Some(4044), None);
    ledger.record_write_outcome(&t_ks, "连续按键 1→0→2→5", Ok("Sent key sequence"));
    assert!(
        ledger.check_done_evidence().is_ok(),
        "KeySequence recovery on same PID must clear type:{{pid}} failure lock"
    );

    // 5) Audio pivot clears stale transient UI locks (`type:*`) while preserving `word_edit:*`.
    let ledger2 = crate::task_ledger::TaskLedger::new();
    let _ = ledger2.begin_task_with_mode("付款然后看电池", OperatingMode::Live);
    let t_type2 = ledger2.prepare_write_ticket(&type_act, Some(4044), None);
    ledger2.record_write_outcome(
        &t_type2,
        "输入「6 字」",
        Err("文字已发出，未能核实完整输入，未重发或回车。请核对后继续"),
    );
    let t_click_ok = ledger2.prepare_write_ticket(
        &AgentAction::Click {
            x: 480.0,
            y: 600.0,
            target: "确认付款".into(),
        },
        Some(4044),
        None,
    );
    ledger2.record_write_outcome(&t_click_ok, "点击 确认付款", Ok("Clicked"));
    // Even before audio pivot, transitioning the page/AX tree after a subsequent verified click
    // clears the uncertain `PostedText` readback lock!
    ledger2.observe_scene_identity(&crate::task_ledger::SceneIdentity {
        front_pid: Some(4044),
        front_bundle: Some("com.google.Chrome".into()),
        window_id: Some(10),
        window_sig: 100,
        ax_struct_sig: Some(1),
        recipient_sig: None,
        web_messaging: false,
        focus_ambiguous: false,
        focused_editable_value: None,
    });
    ledger2.observe_scene_identity(&crate::task_ledger::SceneIdentity {
        front_pid: Some(4044),
        front_bundle: Some("com.google.Chrome".into()),
        window_id: Some(10),
        window_sig: 100,
        ax_struct_sig: Some(2),
        recipient_sig: None,
        web_messaging: false,
        focus_ambiguous: false,
        focused_editable_value: None,
    });
    assert!(
        ledger2.check_done_evidence().is_ok(),
        "verified click + AX page transition must clear stale PostedText uncertainty"
    );

    // Hard failure on type:* is NOT cleared by AX change alone, ONLY by audio pivot or same-family recovery.
    let t_hard = ledger2.prepare_write_ticket(&type_act, Some(4044), None);
    ledger2.record_write_outcome(&t_hard, "输入失败", Err("AX focus denied"));
    let word_act = AgentAction::WordDocEdit {
        target: "doc1".into(),
        edits_json: "[]".into(),
    };
    let t_word = ledger2.prepare_write_ticket(&word_act, Some(5000), None);
    ledger2.record_write_outcome(&t_word, "改写 Word", Err("write error"));
    ledger2.clear_transient_ui_failures_for_audio_pivot();
    let err_msg = ledger2
        .check_done_evidence()
        .expect_err("word_edit:* lock must survive audio pivot");
    assert!(err_msg.contains("word_edit:doc1"), "got: {err_msg}");

    // 6) Volcengine Ark single-image grounding encodes crisp 2560p/q88 on Step 1, zero-AX,
    //    zoom, and oscillation recovery, and steps down to 1:1 logical 1440p/q82 (detail="high")
    //    on routine AX-backed Step 2+ continuations to cut TTFT and KV vision token bloat.
    let (p_s1, d_s1) = volcengine_vision_profile_and_detail(
        ModelSpeed::Fastest,
        1,
        false,
        false,
        false,
        false,
        false,
        false,
    );
    assert_eq!((p_s1.max_width, p_s1.quality, d_s1), (2560, 88, "high"));
    let (p_click, d_click) = volcengine_vision_profile_and_detail(
        ModelSpeed::Fastest,
        2,
        false,
        false,
        false,
        false,
        false,
        false,
    );
    assert_eq!(
        (p_click.max_width, p_click.quality, d_click),
        (1440, 82, "high")
    );
    let (p_cont, d_cont) = volcengine_vision_profile_and_detail(
        ModelSpeed::Fastest,
        2,
        false,
        false,
        false,
        false,
        false,
        true,
    );
    assert_eq!(
        (p_cont.max_width, p_cont.quality, d_cont),
        (1440, 82, "high")
    );
    let (p_osc, d_osc) = volcengine_vision_profile_and_detail(
        ModelSpeed::Fastest,
        2,
        false,
        false,
        true,
        false,
        false,
        false,
    );
    assert_eq!((p_osc.max_width, p_osc.quality, d_osc), (2560, 88, "xhigh"));
    let (p_mirror, d_mirror) = volcengine_vision_profile_and_detail(
        ModelSpeed::Fastest,
        2,
        true,
        false,
        false,
        false,
        false,
        true,
    );
    assert_eq!(
        (p_mirror.max_width, p_mirror.quality, d_mirror),
        (2560, 88, "xhigh")
    );
    assert!(
        diagnose_uninstalled_app("iPhone镜像").is_none()
            || !std::path::Path::new("/System/Applications/iPhone Mirroring.app").exists(),
        "installed iPhone Mirroring must never be misdiagnosed as uninstalled"
    );
}

#[tokio::test]
#[ignore = "live Volcengine Ark Doubao-Seed-Evolving & 2.1-Lite multi-turn + screen_draw E2E"]
async fn live_volc_doubao_2_2_turbo_multiturn_e2e() {
    let key = std::env::var("ARK_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(SecretKey::new)
        .unwrap_or_else(|| doudive_config::resolve_api_key(None).0);
    assert!(!key.is_empty(), "Volcengine ARK_API_KEY missing");
    let wav_path = std::env::var("DOUDIVE_AB_WAV").expect("set DOUDIVE_AB_WAV for live bench");
    let jpg_path = std::env::var("DOUDIVE_AB_JPG").expect("set DOUDIVE_AB_JPG for live bench");
    let wav_bytes = std::fs::read(&wav_path).expect("read test wav");
    let jpg_bytes = std::fs::read(&jpg_path).expect("read test jpg");

    let settings = Settings {
        live_backend: doudive_config::LiveBackendKind::Volcengine,
        active_model: "doubao-seed-evolving".into(),
        model_speed: ModelSpeed::Fastest,
        ..Default::default()
    };
    assert!(settings.use_volcengine_native_audio());
    assert!(settings.use_unified_native_audio());
    assert!(!settings.effective_voice_reply());

    let client = doudive_ark::ResponsesClient::new(&settings.base_url, key).unwrap();
    let opts = build_flagship_inference_options(
        &settings,
        crate::task_ledger::TurnCapability::ExecuteAuthorized,
        None,
    );
    assert!(opts.skydive_compact_tools);
    // Turn 1: raw 16kHz WAV + desktop JPEG (detail="low") over Volcengine Ark HTTP/2 Responses API
    let req1 = ResponsesTurnRequest {
        model: settings.active_model.clone(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", false),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: None,
        enable_session_cache: true,
        tool_outputs: vec![],
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg_bytes.clone(),
                detail: "low".into(),
            },
            MultimodalPart::AudioWav { bytes: wav_bytes },
            MultimodalPart::Text("[原声语音指令] 请听取用户原声并立刻调用工具执行第一步。".into()),
        ],
        max_output_tokens: Some(512),
    };
    let t1 = Instant::now();
    let comp1 = client
        .stream_with_options(req1, None, opts)
        .await
        .expect("Doubao Turn 1 failed");
    let cny1 = estimate_volcengine_step_micro_cny(
        &settings.active_model,
        &settings.active_model,
        comp1.service_tier.as_deref(),
        false,
        &comp1.usage,
    ) as f64
        / 1e6;
    eprintln!(
        "[LIVE-DOUBAO] TURN_1 model={} ttft={:.0}ms total={}ms id={:?} in={} audio={} out={} cny=¥{cny1:.4} calls={:?}",
        settings.active_model,
        comp1.ttft_ms,
        t1.elapsed().as_millis(),
        comp1.response_id,
        comp1.usage.input_tokens,
        comp1.usage.audio_tokens,
        comp1.usage.output_tokens,
        comp1.tool_calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()
    );
    assert!(
        !comp1.tool_calls.is_empty(),
        "Doubao Turn 1 must emit a tool call"
    );
    assert!(
        comp1.response_id.is_some(),
        "Doubao Turn 1 must return response_id"
    );

    // Turn 2: cross-turn `previous_response_id` + `screen_draw` bare open-space label!
    let chain_out = build_chain_outputs(&comp1.tool_calls, Vec::new());
    let req2 = ResponsesTurnRequest {
        model: settings.active_model.clone(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", false),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: comp1.response_id.clone(),
        enable_session_cache: true,
        tool_outputs: chain_out,
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg_bytes,
                detail: "high".into(),
            },
            MultimodalPart::Text(
                "[新一轮用户指令] 结合刚才我语音说的意图与禁忌，用 screen_draw 的裸字 label（style=title2）在留白处简洁列出2行结论，并用 arc 指一下 New Game。".into(),
            ),
        ],
        max_output_tokens: Some(640),
    };
    let t2 = Instant::now();
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let comp2 = client
        .stream_with_options(req2, Some(tx2), opts)
        .await
        .expect("Doubao Turn 2 chained turn failed");
    let cny2 = estimate_volcengine_step_micro_cny(
        &settings.active_model,
        &settings.active_model,
        comp2.service_tier.as_deref(),
        false,
        &comp2.usage,
    ) as f64
        / 1e6;
    let mut saw_draw = false;
    while let Ok(ev) = rx2.try_recv() {
        if let StreamEvent::ToolCallReady(inv) = ev {
            if let AgentAction::ScreenDraw { payload_json } = inv.action {
                let hub = FrameHub::new();
                put_test_frame(&hub, 35);
                let out = crate::skydive_canvas::apply_screen_draw(&hub, &payload_json, None, None)
                    .expect("Doubao screen_draw must parse & resolve");
                eprintln!(
                    "[LIVE-DOUBAO] TURN_2 screen_draw elements={} summary={:?}",
                    out.rendered_count, out.memory_summary
                );
                assert!(out.rendered_count >= 1);
                saw_draw = true;
            }
        }
    }
    eprintln!(
        "[LIVE-DOUBAO] TURN_2 model={} ttft={:.0}ms total={}ms in={} cached={} out={} cny=¥{cny2:.4}",
        settings.active_model,
        comp2.ttft_ms,
        t2.elapsed().as_millis(),
        comp2.usage.input_tokens,
        comp2.usage.cached_tokens,
        comp2.usage.output_tokens
    );
    assert!(saw_draw, "Doubao Turn 2 must invoke screen_draw");
}

#[tokio::test]
#[ignore = "live OpenAI Eco handoff (6.3 Std -> Terra Std) vs Full E2E"]
async fn live_astra_eco_handoff_e2e() {
    let key = std::env::var("OPENAI_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(SecretKey::new)
        .unwrap_or_else(|| resolve_openai_api_key(None).0);
    assert!(!key.is_empty(), "OpenAI key missing");
    let wav_path = std::env::var("DOUDIVE_AB_WAV").expect("set DOUDIVE_AB_WAV for live bench");
    let jpg_path = std::env::var("DOUDIVE_AB_JPG").expect("set DOUDIVE_AB_JPG for live bench");
    let wav_bytes = std::fs::read(&wav_path).expect("read test wav");
    let jpg_bytes = std::fs::read(&jpg_path).expect("read test jpg");

    let settings = Settings {
        live_backend: doudive_config::LiveBackendKind::OpenAi,
        openai_model: "gpt-6.3-astra".into(),
        model_speed: ModelSpeed::Fastest,
        astra_cost_mode: doudive_config::AstraCostMode::Eco,
        ..Default::default()
    };
    assert!(settings.is_astra_eco_mode());
    assert!(!settings.effective_openai_priority_tier());

    let mut ws = OpenAiResponsesWs::connect(&key, &settings.openai_base_url)
        .await
        .expect("connect WS");
    let opts = build_flagship_inference_options(
        &settings,
        crate::task_ledger::TurnCapability::ExecuteAuthorized,
        None,
    );
    // Step 1: 6.3 Astra Standard (no Fast) with native audio -> parallel `record_intent` + first tool!
    let req1 = ResponsesTurnRequest {
        model: "gpt-6.3-astra".into(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", true),
        context_tools: vec![doudive_ark::tools::record_intent_tool_schema()],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: None,
        enable_session_cache: true,
        tool_outputs: vec![],
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg_bytes.clone(),
                detail: "high".into(),
            },
            MultimodalPart::AudioWav { bytes: wav_bytes },
            MultimodalPart::Text("[原声语音指令] 请直接听取用户语音，先并行调用 record_intent 记录完整目标与约束，并同时执行第一步操作。".into()),
        ],
        max_output_tokens: Some(512),
    };
    let t1 = Instant::now();
    let comp1 = ws
        .stream_turn_steerable(req1, None, opts, None)
        .await
        .expect("Eco Step 1 failed");
    let s1_usd = estimate_openai_step_micro_usd(
        "gpt-6.3-astra",
        comp1.service_tier.as_deref(),
        false,
        &comp1.usage,
    ) as f64
        / 1e6;
    let extracted_intent = comp1
        .tool_calls
        .iter()
        .find_map(|tc| match &tc.action {
            AgentAction::RecordIntent { intent, .. } if !intent.trim().is_empty() => {
                Some(intent.trim().to_owned())
            }
            _ => None,
        })
        .or_else(|| extract_eco_handoff_intent(&comp1.full_text));
    eprintln!(
        "[LIVE-ECO] STEP1 model=gpt-6.3-astra tier={:?} ttft={:.0}ms total={}ms in={} out={} usd=${s1_usd:.4} extracted_intent={extracted_intent:?} calls={:?}",
        comp1.service_tier,
        comp1.ttft_ms,
        t1.elapsed().as_millis(),
        comp1.usage.input_tokens,
        comp1.usage.output_tokens,
        comp1.tool_calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()
    );
    let intent =
        extracted_intent.expect("Eco Step 1 MUST extract real spoken intent via record_intent");
    assert!(
        !comp1.tool_calls.is_empty(),
        "Eco Step 1 must emit tool calls"
    );

    // Step 2: Seamless handoff on SAME WS to `gpt-6.1-terra` Standard ($1/$5)!
    let req2 = ResponsesTurnRequest {
        model: ECO_FOLLOWUP_MODEL.into(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", true),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: None,
        enable_session_cache: true,
        tool_outputs: vec![],
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg_bytes,
                detail: "high".into(),
            },
            MultimodalPart::Text(format!(
                "用户指令（当前目标）：{intent}\n[本任务最近已执行步骤] 打开应用 Safari\n请继续用 screen_draw 标出下一步位置并简短口头说明。"
            )),
        ],
        max_output_tokens: Some(512),
    };
    let t2 = Instant::now();
    let comp2 = ws
        .stream_turn_steerable(req2, None, opts, None)
        .await
        .expect("Eco Step 2 Terra handoff failed");
    let s2_usd = estimate_openai_step_micro_usd(
        ECO_FOLLOWUP_MODEL,
        comp2.service_tier.as_deref(),
        false,
        &comp2.usage,
    ) as f64
        / 1e6;
    eprintln!(
        "[LIVE-ECO] STEP2 model={ECO_FOLLOWUP_MODEL} tier={:?} ttft={:.0}ms total={}ms in={} out={} usd=${s2_usd:.4} calls={:?}",
        comp2.service_tier,
        comp2.ttft_ms,
        t2.elapsed().as_millis(),
        comp2.usage.input_tokens,
        comp2.usage.output_tokens,
        comp2.tool_calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()
    );
    assert!(
        !comp2.tool_calls.is_empty(),
        "Eco Step 2 Terra handoff must emit a tool call"
    );
}

#[tokio::test]
#[ignore = "live OpenAI GPT-6.3 Astra multi-turn + screen_draw E2E (requires Keychain or OPENAI_API_KEY)"]
async fn live_astra_multiturn_and_screen_draw_e2e() {
    let key = std::env::var("OPENAI_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(SecretKey::new)
        .unwrap_or_else(|| resolve_openai_api_key(None).0);
    assert!(!key.is_empty(), "OpenAI key missing");
    let wav_path = std::env::var("DOUDIVE_AB_WAV").expect("set DOUDIVE_AB_WAV for live bench");
    let jpg_path = std::env::var("DOUDIVE_AB_JPG").expect("set DOUDIVE_AB_JPG for live bench");
    let wav_bytes = std::fs::read(&wav_path).expect("read test wav");
    let jpg_bytes = std::fs::read(&jpg_path).expect("read test jpg");

    let settings = Settings {
        live_backend: doudive_config::LiveBackendKind::OpenAi,
        openai_model: "gpt-6.3-astra".into(),
        model_speed: ModelSpeed::Fastest,
        astra_cost_mode: doudive_config::AstraCostMode::Full,
        ab_fast_tier: true,
        ab_voice_reply: true,
        ..Default::default()
    };
    assert!(settings.use_openai_native_audio());
    assert!(settings.effective_openai_priority_tier());
    assert!(settings.effective_voice_reply());

    // === TURN 1: Raw 16kHz WAV + desktop screenshot over persistent Responses WS ===
    let mut ws = OpenAiResponsesWs::connect(&key, &settings.openai_base_url)
        .await
        .expect("connect warm Responses WS for Astra");
    let opts = build_flagship_inference_options(
        &settings,
        crate::task_ledger::TurnCapability::ExecuteAuthorized,
        None,
    );
    let req1 = ResponsesTurnRequest {
        model: settings.openai_model.clone(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", false),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: None,
        enable_session_cache: true,
        tool_outputs: vec![],
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg_bytes.clone(),
                detail: "high".into(),
            },
            MultimodalPart::AudioWav {
                bytes: wav_bytes.clone(),
            },
            MultimodalPart::Text(
                "[原声语音指令] 请直接听取本轮附带的用户语音，结合当前桌面截图立即执行对应操作（严格遵守其中的否定词如「先别点/不要发」）；若语音是提问或指路优先使用 screen_draw。".into(),
            ),
        ],
        max_output_tokens: Some(640),
    };
    let t1 = Instant::now();
    let (ev_tx1, mut ev_rx1) = mpsc::unbounded_channel();
    let comp1 = ws
        .stream_turn_steerable(req1, Some(ev_tx1), opts, None)
        .await
        .expect("Astra Turn 1 failed");
    let t1_ms = t1.elapsed().as_millis();
    let mut t1_tools = Vec::new();
    while let Ok(ev) = ev_rx1.try_recv() {
        if let StreamEvent::ToolCallReady(inv) = ev {
            t1_tools.push(format!("{}:{:?}", inv.name, inv.action));
        }
    }
    eprintln!(
        "[LIVE-ASTRA] TURN_1 tier={:?} resp_id={:?} ttft_ms={:.0} total_ms={t1_ms} in_tok={} cached_tok={} out_tok={} tools={t1_tools:?}",
        comp1.service_tier,
        comp1.response_id,
        comp1.ttft_ms,
        comp1.usage.input_tokens,
        comp1.usage.cached_tokens,
        comp1.usage.output_tokens
    );
    assert!(
        !t1_tools.is_empty(),
        "Astra Turn 1 must emit a tool call, got text={:?}",
        comp1.full_text
    );
    assert!(
        comp1.response_id.is_some(),
        "Astra Turn 1 must return response_id for multi-turn chaining"
    );

    // === TURN 2: Cross-turn follow-up on the SAME persistent WS via `previous_response_id` ===
    let chain_outputs = build_chain_outputs(&comp1.tool_calls, Vec::new());
    let req2 = ResponsesTurnRequest {
        model: settings.openai_model.clone(),
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: build_astra_custom_instructions("", false),
        context_tools: vec![],
        read_only: false,
        revision_only: false,
        review_viewport: false,
        allow_zoom: true,
        previous_response_id: comp1.response_id.clone(),
        enable_session_cache: true,
        tool_outputs: chain_outputs,
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg_bytes,
                detail: "high".into(),
            },
            MultimodalPart::Text(
                "[新一轮用户指令] 结合我刚才语音里提到的内容，用 screen_draw 在屏幕留白处画一张液态玻璃浮板或大字说明刚才的意图，并用弧线指一下画面上关键按钮，同时在 spoken 里用一句自然口语回应我。".into(),
            ),
        ],
        max_output_tokens: Some(768),
    };
    let t2 = Instant::now();
    let (ev_tx2, mut ev_rx2) = mpsc::unbounded_channel();
    let comp2 = ws
        .stream_turn_steerable(req2, Some(ev_tx2), opts, None)
        .await
        .expect("Astra Turn 2 multi-turn chain failed");
    let t2_ms = t2.elapsed().as_millis();
    let mut saw_screen_draw = false;
    let mut t2_tools = Vec::new();
    while let Ok(ev) = ev_rx2.try_recv() {
        if let StreamEvent::ToolCallReady(inv) = ev {
            t2_tools.push(inv.name.clone());
            if let AgentAction::ScreenDraw { payload_json } = &inv.action {
                saw_screen_draw = true;
                let hub = FrameHub::new();
                put_test_frame(&hub, 230);
                let out = crate::skydive_canvas::apply_screen_draw(&hub, payload_json, None, None)
                    .expect("screen_draw payload from Astra must parse & resolve cleanly");
                eprintln!(
                    "[LIVE-ASTRA] TURN_2 screen_draw elements={} spoken={:?} summary={:?}",
                    out.rendered_count, out.spoken, out.memory_summary
                );
                assert!(
                    out.rendered_count >= 1,
                    "screen_draw must render >=1 element"
                );
                assert!(
                    out.spoken.as_deref().is_some_and(|s| !s.is_empty()),
                    "screen_draw should include parallel spoken voice summary"
                );
            }
        }
    }
    eprintln!(
        "[LIVE-ASTRA] TURN_2(chained_ws) tier={:?} ttft_ms={:.0} total_ms={t2_ms} in_tok={} cached_tok={} out_tok={} tools={t2_tools:?}",
        comp2.service_tier,
        comp2.ttft_ms,
        comp2.usage.input_tokens,
        comp2.usage.cached_tokens,
        comp2.usage.output_tokens
    );
    assert!(
        saw_screen_draw,
        "Astra Turn 2 must emit screen_draw tool call, got tools={t2_tools:?} text={:?}",
        comp2.full_text
    );
}

#[test]
fn openai_adaptive_vision_detail_preserves_ocr_and_cuts_same_page_tokens() {
    // Step 1 always stays `high` (fresh user request may ask to read small text).
    assert_eq!(
        openai_vision_detail(false, 1, false, false, false, false, false, true),
        "high"
    );
    assert_eq!(
        openai_vision_detail(true, 1, false, false, false, false, false, true),
        "high"
    );
    // Zero-AX screens (iPhone Mirroring / canvas / games), zoom, oscillation, read-only,
    // and newly navigated/scrolled views ALWAYS stay `high` so OCR & precision never drop.
    assert_eq!(
        openai_vision_detail(true, 3, true, false, false, false, false, true),
        "high"
    );
    assert_eq!(
        openai_vision_detail(true, 3, false, true, false, false, false, true),
        "high"
    );
    assert_eq!(
        openai_vision_detail(true, 3, false, false, true, false, false, true),
        "high"
    );
    assert_eq!(
        openai_vision_detail(true, 3, false, false, false, true, false, true),
        "high"
    );
    assert_eq!(
        openai_vision_detail(true, 3, false, false, false, false, true, true),
        "high"
    );
    // Same-page AX-backed continuation (`Wait` / `TypeText` / `KeySequence` / `Hotkey`):
    // BOTH Full and Eco drop to fast `low` (-78% vision tokens, -250..400ms TTFT).
    assert_eq!(
        openai_vision_detail(false, 2, false, false, false, false, false, true),
        "low"
    );
    assert_eq!(
        openai_vision_detail(true, 2, false, false, false, false, false, true),
        "low"
    );
    // Same-page AX-backed `Click` without view change: BOTH Full and Eco stay `high`
    // (clicks may reveal dropdowns/modals/dense controls that need sharp grounding).
    assert_eq!(
        openai_vision_detail(false, 2, false, false, false, false, false, false),
        "high"
    );
    assert_eq!(
        openai_vision_detail(true, 2, false, false, false, false, false, false),
        "high"
    );
}

#[test]
fn eco_two_stage_deadlock_rescue_and_chain_limits_behave_safely() {
    // Stage 1: before `6.2-sol` has tried `medium`, do NOT rescue with `6.3-astra`.
    assert!(!should_eco_rescue_astra(
        false, true, true, false, true, true, false, 4, None, 0
    ));
    // Stage 2: once `6.2-sol (medium)` already ran and task is STILL oscillating -> rescue!
    assert!(should_eco_rescue_astra(
        false, true, true, false, true, true, true, 5, None, 0
    ));
    // Never rescue on Volcengine, non-Eco Full mode, incoming audio, missing handoff, or step < 3.
    assert!(!should_eco_rescue_astra(
        true, true, true, false, true, true, true, 5, None, 0
    ));
    assert!(!should_eco_rescue_astra(
        false, false, true, false, true, true, true, 5, None, 0
    ));
    assert!(!should_eco_rescue_astra(
        false, true, true, true, true, true, true, 5, None, 0
    ));
    assert!(!should_eco_rescue_astra(
        false, true, true, false, false, true, true, 5, None, 0
    ));
    assert!(!should_eco_rescue_astra(
        false, true, true, false, true, true, true, 2, None, 0
    ));
    // Hard cap: max 1 rescue per task & 5-step cooldown.
    assert!(!should_eco_rescue_astra(
        false,
        true,
        true,
        false,
        true,
        true,
        true,
        12,
        Some(5),
        1
    ));
    assert!(!should_eco_rescue_astra(
        false,
        true,
        true,
        false,
        true,
        true,
        true,
        10,
        Some(5),
        0
    ));
    assert!(should_eco_rescue_astra(
        false,
        true,
        true,
        false,
        true,
        true,
        true,
        11,
        Some(5),
        0
    ));
    // Healthy OpenAI context bounds prevent $0.17+ cache eviction spikes while holding 15+ steps.
    assert_eq!(CROSS_TURN_MAX_CHAIN_INPUT_TOKENS, 20_000);
    assert_eq!(FLAGSHIP_MAX_CHAIN_INPUT_TOKENS, 32_000);
    assert_eq!(max_chain_input_tokens_for_backend(false), 32_000);
    assert_eq!(max_chain_input_tokens_for_backend(true), 36_000);
}

#[test]
fn settle_profile_grades_cleanly_by_action_and_surface() {
    // In-place typing/keys on desktop AX window: super fast 16/32/100ms
    assert_eq!(
        settle_profile_for_step(false, false, false, false),
        (16, 32, 100)
    );
    // Desktop click / submit: 24/50/220ms
    assert_eq!(
        settle_profile_for_step(false, false, false, true),
        (24, 50, 220)
    );
    // App / URL / Menu navigation: 60/90/450ms
    assert_eq!(
        settle_profile_for_step(false, false, true, false),
        (60, 90, 450)
    );
    // Zero-AX / Canvas window: 60/110/560ms (or 80/130/650ms on navigation)
    assert_eq!(
        settle_profile_for_step(false, true, false, true),
        (60, 110, 560)
    );
    assert_eq!(
        settle_profile_for_step(false, true, true, false),
        (80, 130, 650)
    );
    // iPhone Mirroring always gets 120/160/850ms AWDL/Wi-Fi settle window
    assert_eq!(
        settle_profile_for_step(true, true, false, true),
        (120, 160, 850)
    );
}

#[test]
fn screen_receipt_summarizes_ax_transitions_filters_clocks_and_handles_zero_ax() {
    let mk_el = |id: &str, role: &str, title: &str, value: &str, checked: Option<bool>| {
        doudive_macos_sys::ReadableElement {
            id: id.into(),
            role: role.into(),
            title: title.into(),
            value: value.into(),
            cx: 400,
            cy: 400,
            x1: 360,
            y1: 380,
            x2: 440,
            y2: 420,
            focused: false,
            checked,
            enabled: true,
            occluded: false,
        }
    };
    let prev = doudive_macos_sys::AxSnapshot {
        incomplete: false,
        app_name: "微信".into(),
        app_pid: 100,
        web: None,
        document: None,
        elapsed_ms: 8.0,
        elements: vec![
            mk_el("e1", "AXStaticText", "14:19", "", None),
            mk_el("e2", "AXStaticText", "下午你什么时候过来？", "", None),
            mk_el("e3", "AXButton", "发送", "", None),
            mk_el("e4", "AXCheckBox", "静音", "", Some(false)),
        ],
    };
    let curr = doudive_macos_sys::AxSnapshot {
        incomplete: false,
        app_name: "微信".into(),
        app_pid: 100,
        web: None,
        document: None,
        elapsed_ms: 8.0,
        elements: vec![
            mk_el("e1", "AXStaticText", "14:21", "", None), // volatile clock tick -> filtered
            mk_el("e2", "AXStaticText", "下午你什么时候过来？", "", None),
            mk_el("e3", "AXButton", "发送", "", None),
            mk_el("e4", "AXCheckBox", "静音", "", Some(true)),
            mk_el("e5", "AXStaticText", "嗯，我估计要 4 点钟左右吧", "", None),
        ],
    };
    let receipt = build_screen_receipt(Some(&prev), Some(&curr), &[], &[]).unwrap();
    assert!(receipt.contains("[上步画面变更回执]"), "got={receipt}");
    assert!(
        receipt.contains("嗯，我估计要 4 点钟左右吧"),
        "got={receipt}"
    );
    assert!(receipt.contains("静音 已选"), "got={receipt}");
    assert!(
        !receipt.contains("14:21"),
        "clock tick must be filtered: {receipt}"
    );

    // Zero-AX fallback: luma change in lower-left reports region; identical luma warns no change
    let base_sig = vec![40u8; 160 * 100];
    let mut reply_sig = base_sig.clone();
    for y in 74..80 {
        for x in 10..38 {
            reply_sig[y * 160 + x] = 230;
        }
    }
    let z_changed = build_screen_receipt(None, None, &base_sig, &reply_sig).unwrap();
    assert!(z_changed.contains("画面左下方内容变化"), "got={z_changed}");
    let z_same = build_screen_receipt(None, None, &base_sig, &base_sig).unwrap();
    assert!(z_same.contains("无明显变化"), "got={z_same}");
}

#[tokio::test]
async fn watch_screen_ignores_clock_coalesces_replies_and_yields_to_voice() {
    let hub = FrameHub::new();
    type BgraMutator = Box<dyn FnMut(&mut [u8])>;
    let make_bgra = |mut mutate: BgraMutator| {
        let mut bgra = vec![40u8; 160 * 100 * 4];
        mutate(&mut bgra);
        bgra
    };
    let push_frame = |hub: &FrameHub, bgra: Vec<u8>| {
        hub.push_bgra(
            160,
            100,
            160 * 4,
            doudive_vision::DisplayGeometry::default(),
            bgra,
        );
    };
    push_frame(&hub, make_bgra(Box::new(|_| {})));
    let base = hub.latest().unwrap();
    let baseline_sig = base.luma_sig.clone();
    let start_seq = base.seq;

    let token = AtomicBool::new(false);
    let (_chg_tx, mut chg_rx) = tokio::sync::watch::channel(());
    let (_a_tx, mut a_rx) = mpsc::unbounded_channel();
    let (_t_tx, mut t_rx) = mpsc::unbounded_channel();
    let (mut a_open, mut t_open) = (true, true);

    // Case 1: Menu-bar clock tick is ignored -> chat reply triggers -> 2nd burst line coalesces
    let hub_clone = hub.clone();
    let producer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        // Menu bar clock tick in top 4 rows -> must NOT trigger!
        let mut clock = vec![40u8; 160 * 100 * 4];
        for y in 0..4 {
            for x in 120..160 {
                let p = (y * 160 + x) * 4;
                clock[p..p + 3].fill(240);
            }
        }
        hub_clone.push_bgra(
            160,
            100,
            160 * 4,
            doudive_vision::DisplayGeometry::default(),
            clock,
        );

        tokio::time::sleep(Duration::from_millis(25)).await;
        // Real incoming reply in lower-left -> triggers!
        let mut reply = vec![40u8; 160 * 100 * 4];
        for y in 74..80 {
            for x in 10..42 {
                let p = (y * 160 + x) * 4;
                reply[p..p + 3].fill(235);
            }
        }
        hub_clone.push_bgra(
            160,
            100,
            160 * 4,
            doudive_vision::DisplayGeometry::default(),
            reply,
        );
    });

    let out = watch_screen_until_change(
        &hub,
        &token,
        &mut chg_rx,
        || false,
        &mut a_rx,
        &mut a_open,
        &mut t_rx,
        &mut t_open,
        &baseline_sig,
        start_seq,
        5,
        60,
    )
    .await;
    producer.await.unwrap();
    match out {
        WatchScreenOutcome::Triggered {
            region,
            coalesced_ms,
            ..
        } => {
            assert_eq!(region, "画面左下方内容变化");
            assert!(coalesced_ms >= 50, "coalesced_ms={coalesced_ms}");
        }
        other => panic!("expected Triggered, got {other:?}"),
    }

    // Case 2: Incoming voice audio immediately interrupts watcher
    let (a_tx2, mut a_rx2) = mpsc::unbounded_channel();
    let (_t_tx2, mut t_rx2) = mpsc::unbounded_channel();
    let (mut a_open2, mut t_open2) = (true, true);
    let latest = hub.latest().unwrap();
    a_tx2.send(voice_packet(1)).unwrap();
    let out2 = watch_screen_until_change(
        &hub,
        &token,
        &mut chg_rx,
        || false,
        &mut a_rx2,
        &mut a_open2,
        &mut t_rx2,
        &mut t_open2,
        &latest.luma_sig,
        latest.seq,
        30,
        300,
    )
    .await;
    assert!(matches!(
        out2,
        WatchScreenOutcome::VoiceInterrupt(NativeAudioPacket {
            duration_ms: 600,
            ..
        })
    ));
}

#[test]
fn menu_click_and_watch_screen_parse_cleanly() {
    let menu = doudive_ark::types::parse_tool_call("gui_menu_click", r#"{"path":"显示 > 主屏幕"}"#)
        .unwrap();
    assert!(matches!(menu, AgentAction::MenuClick { ref path } if path == "显示 > 主屏幕"));
    assert!(menu.is_mutating_os_action());

    let watch = doudive_ark::types::parse_tool_call(
        "gui_watch_screen",
        r#"{"timeout_sec":9999,"settle_ms":50,"reason":"等谢虎回复"}"#,
    )
    .unwrap();
    assert_eq!(
        watch,
        AgentAction::WatchScreen {
            timeout_sec: 600,
            settle_ms: 300,
            reason: "等谢虎回复".into(),
        }
    );
    assert!(!watch.is_mutating_os_action());
}

fn voice_packet(n: u8) -> NativeAudioPacket {
    NativeAudioPacket {
        wav: vec![n],
        duration_ms: 600,
        onset: Instant::now(),
        steering: None,
        prepared: None,
        speech_end: Instant::now(),
        hold: false,
        urgent_interrupt: false,
        transcript: None,
    }
}

#[tokio::test]
async fn audio_fifo_is_owned_before_startup_and_released_without_a_timer() {
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        "http://127.0.0.1:1/v1",
        Default::default(),
    );
    rt.settings.write().openai_model = "gpt-6.3-astra".into();
    let source = AtomicBool::new(true);
    // No yield: the worker has not polled once. All five continuations
    // must already belong to it, even before the model can start.
    rt.deliver_native_audio(&source, voice_packet(0), None, None);
    let (id, tx) = rt.agent_audio_inbox.lock().clone().unwrap();
    for n in 1..=5 {
        rt.deliver_native_audio(&source, voice_packet(n), None, None);
        assert_eq!(rt.agent_audio_inbox.lock().as_ref().unwrap().0, id);
    }
    let (replacement, _) = register_inbox(&rt.agent_audio_inbox, next_loop_id());
    let (stale, late_rx) = register_inbox(&rt.agent_audio_inbox, id);
    assert!(
        late_rx.is_closed(),
        "stale worker reacquired the microphone"
    );
    drop(stale);
    rt.stop_active_task();
    tokio::task::yield_now().await;
    assert!(tx.is_closed());
    assert_eq!(
        rt.agent_audio_inbox.lock().as_ref().unwrap().0,
        replacement.id
    );
    drop(replacement);
    assert!(rt.agent_audio_inbox.lock().is_none());
}

#[test]
fn a_spoken_veto_is_restrictive_and_cannot_leak_to_the_next_task() {
    let ledger = crate::task_ledger::TaskLedger::new();
    let start = || {
        ledger.begin_task_with_mode("原声语音指令（600ms）", OperatingMode::Live);
        ledger.apply_native_audio_send_policy(false);
        assert!(ledger.is_send_authorized());
    };
    start();
    let old = ledger.freeze_for_speech();
    let ids = ledger.current_ids();
    ledger.veto_spoken_send(old);
    assert_eq!(ids, ledger.current_ids());
    assert!(!ledger.is_send_authorized());
    ledger.release_speech_freeze(old);
    ledger.apply_native_audio_send_policy(false);
    assert!(!ledger.is_send_authorized());
    start();
    let next = ledger.freeze_for_speech();
    ledger.veto_spoken_send(old);
    ledger.release_speech_freeze(next);
    assert!(ledger.is_send_authorized());
}

#[test]
fn failed_audio_enqueue_preserves_the_ticket_and_a_veto_revokes_it() {
    let ledger = crate::task_ledger::TaskLedger::new();
    ledger.begin_task_with_mode("原声语音指令（2100ms）", OperatingMode::Live);
    ledger.apply_native_audio_send_policy(false);
    let ids = ledger.current_ids();
    assert!(ledger.is_send_authorized());
    assert!(ledger.publish_audio(true, || Err(())).is_err());
    assert_eq!(ledger.current_ids(), ids);
    assert!(ledger.is_send_authorized());
    let freeze = ledger.freeze_for_speech();
    ledger.publish_audio(true, || Ok::<_, ()>(())).unwrap();
    ledger.release_speech_freeze(freeze);
    ledger.apply_native_audio_send_policy(false);
    assert_eq!(ledger.current_ids().1, ids.1 + 1);
    assert!(!ledger.is_send_authorized());
}

#[tokio::test]
async fn baseline_four_hardening_guards_hold() {
    // 1) `gui_watch_screen` rejects truncated JSON `{` while preserving valid `{}` / empty defaults.
    assert!(doudive_ark::types::parse_tool_call("gui_watch_screen", "{").is_err());
    assert!(doudive_ark::types::parse_tool_call("gui_watch_screen", "[]").is_err());
    assert!(doudive_ark::types::parse_tool_call("gui_watch_screen", "{}").is_ok());
    assert!(doudive_ark::types::parse_tool_call("gui_watch_screen", "").is_ok());

    // 2) `send_hold_vetoed` persists across subsequent native-audio follow-ups, and
    //    `cmd return`, `⌘return`, `KeyHold("return")`, and `MenuClick("Message > Send")`
    //    are ALL classified as outbound send actions.
    let ledger = crate::task_ledger::TaskLedger::new();
    ledger.begin_task_with_mode("原声语音指令（2100ms）", OperatingMode::Live);
    ledger.apply_native_audio_send_policy(false);
    ledger.sync_extracted_intent("写一段草稿，先别发送", false);
    // Subsequent native-audio follow-up must NOT silently re-enable send grant!
    ledger.apply_native_audio_send_policy(false);
    let token = Arc::new(AtomicBool::new(false));
    for act in [
        AgentAction::Hotkey {
            keys: "cmd return".into(),
            description: String::new(),
        },
        AgentAction::Hotkey {
            keys: "⌘return".into(),
            description: String::new(),
        },
        AgentAction::KeyHold {
            keys: "return".into(),
            hold_ms: 200,
            description: String::new(),
        },
        AgentAction::MenuClick {
            path: "Message > Send".into(),
        },
    ] {
        let ticket = ledger.prepare_write_ticket_with_context(
            &act,
            Some(1234),
            Some("com.apple.mail"),
            crate::task_ledger::FocusedInputKind::MessageBox,
        );
        let res = ledger.authorize_write(
            &ticket,
            crate::task_ledger::CheckStage::BeforeCommit,
            Some(1234),
            &token,
        );
        assert!(
            res.is_err(),
            "send-hold veto MUST block {act:?} even after follow-up apply_native_audio_send_policy"
        );
    }

    // 3) Watching from the observed snapshot `snap.seq` immediately wakes on a message that
    //    already arrived during inference (before watch started).
    let hub = FrameHub::new();
    let bg = vec![240u8; 160 * 100 * 4];
    hub.push_bgra(
        160,
        100,
        160 * 4,
        doudive_vision::DisplayGeometry::default(),
        bg,
    );
    let snap_frame = hub.latest().unwrap();
    let mut msg_frame = vec![240u8; 160 * 100 * 4];
    for y in 65..92 {
        for x in 10..75 {
            let idx = (y * 160 + x) * 4;
            msg_frame[idx] = 40;
            msg_frame[idx + 1] = 40;
            msg_frame[idx + 2] = 40;
        }
    }
    hub.push_bgra(
        160,
        100,
        160 * 4,
        doudive_vision::DisplayGeometry::default(),
        msg_frame,
    );
    let (_chg_tx, mut chg_rx) = tokio::sync::watch::channel(());
    let (_a_tx, mut a_rx) = mpsc::unbounded_channel();
    let (_t_tx, mut t_rx) = mpsc::unbounded_channel();
    let (mut a_open, mut t_open) = (true, true);
    let out = watch_screen_until_change(
        &hub,
        &token,
        &mut chg_rx,
        || false,
        &mut a_rx,
        &mut a_open,
        &mut t_rx,
        &mut t_open,
        &snap_frame.luma_sig,
        snap_frame.seq,
        5,
        50,
    )
    .await;
    assert!(
        matches!(out, WatchScreenOutcome::Triggered { .. }),
        "message arriving during inference must trigger immediately when anchored at snap.seq, got {out:?}"
    );
}

#[test]
fn active_barge_in_cooldown_always_emits_paired_speech_discarded_event() {
    let mut gate = AstraUtteranceGate::new();
    let voiced_chunk: Vec<f32> = (0..160)
        .map(|i| 0.18 * (2.0 * std::f32::consts::PI * 220.0 * (i as f32) / 16_000.0).sin())
        .collect();
    let silent_chunk = vec![0.0_f32; 160];

    let run_burst = |gate: &mut AstraUtteranceGate| -> (usize, usize, usize) {
        let (mut starts, mut accepted, mut discarded) = (0, 0, 0);
        for _ in 0..40 {
            for ev in gate.push(&voiced_chunk, true, false) {
                match ev {
                    AstraGateEvent::SpeechOnset => starts += 1,
                    AstraGateEvent::Utterance { .. } => accepted += 1,
                    AstraGateEvent::SpeechDiscarded => discarded += 1,
                }
            }
        }
        for _ in 0..60 {
            for ev in gate.push(&silent_chunk, true, false) {
                match ev {
                    AstraGateEvent::SpeechOnset => starts += 1,
                    AstraGateEvent::Utterance { .. } => accepted += 1,
                    AstraGateEvent::SpeechDiscarded => discarded += 1,
                }
            }
        }
        (starts, accepted, discarded)
    };

    let (s1, a1, d1) = run_burst(&mut gate);
    assert_eq!((s1, a1, d1), (1, 1, 0), "first active utterance accepted");

    // Second burst immediately inside ACTIVE_BARGE_IN_COOLDOWN (1.5s) MUST still pair its
    // SpeechOnset with SpeechDiscarded instead of silently dropping without a terminal event.
    let (s2, a2, d2) = run_burst(&mut gate);
    assert_eq!(s2, 1, "second burst onset observed");
    assert_eq!(a2, 0, "second burst suppressed by cooldown");
    assert_eq!(d2, 1, "cooldown suppression must emit SpeechDiscarded");
}

#[test]
fn oscillation_detector_strips_ephemeral_ax_ids_and_catches_navigation_loops() {
    let mut keys = VecDeque::new();
    let clicks = [
        AgentAction::Click {
            x: 273.0,
            y: 740.0,
            target: "Doubao-Seed-Realtime-1.0".into(),
        },
        AgentAction::Click {
            x: 24.0,
            y: 182.0,
            target: "e2509 返回模型广场".into(),
        },
        AgentAction::Click {
            x: 572.0,
            y: 530.0,
            target: "Doubao-流式语音识别".into(),
        },
        AgentAction::Click {
            x: 24.0,
            y: 182.0,
            target: "e2785 返回模型广场".into(),
        },
    ];
    for action in &clicks {
        keys.push_back(action_oscillation_key(action));
        assert!(!is_action_oscillating(&keys));
    }
    // Same back button with different ephemeral AX IDs MUST produce identical oscillation keys.
    assert_eq!(keys[1], keys[3]);
    assert!(keys[1].contains("返回模型广场"));
    assert!(!keys[1].contains("e2509"));

    // Revisiting `Doubao-Seed-Realtime-1.0` after intermediate `返回模型广场` repeated triggers
    // oscillation recovery immediately instead of looping 23 steps.
    keys.push_back(action_oscillation_key(&clicks[0]));
    assert!(
        is_action_oscillating(&keys),
        "scroll-interleaved card -> back -> card2 -> back -> card loop must trigger recovery"
    );
}

#[test]
fn voice_context_captured_clips_are_not_reattached_on_compaction_or_rebase() {
    let mut vc = VoiceContext::default();
    vc.push(vec![1, 2, 3, 4]);
    let mut parts = Vec::new();
    // Before record_intent captures the goal, cold rebase still attaches clip 1.
    assert!(vc.attach(&mut parts, false));
    assert_eq!(parts.len(), 1);

    // Once record_intent persists the text goal into TaskWorkingMemory, cold rebase /
    // compaction attaches ZERO raw WAV clips so Ark implicit KV caching stays hot.
    vc.acknowledge();
    vc.mark_captured();
    assert!(vc.all_captured());
    parts.clear();
    assert!(!vc.attach(&mut parts, false));
    assert!(parts.is_empty());

    // A brand-new mid-task voice clip MUST still attach until it is captured too.
    vc.push(vec![5, 6, 7, 8]);
    assert!(!vc.all_captured());
    assert!(vc.attach(&mut parts, false));
    assert_eq!(parts.len(), 1);
}

#[test]
fn whisper_rejects_short_noise_and_streams_the_next_onset_without_waiting_for_silence() {
    let mut gate = WhisperUtteranceGate::new();
    // macOS delivers 10ms callbacks. A 150ms burst may wake the UI but must not
    // leave uncommitted PCM on the server.
    for frame in 1..=15 {
        let events = gate.push(&[0.3; 160]);
        if frame == 6 {
            assert!(matches!(events.as_slice(), [WhisperGateEvent::Listening]));
        } else {
            assert!(events.is_empty());
        }
    }
    assert!(gate.push(&[0.0; 3200]).is_empty());
    let events = gate.push(&[-0.2; 2560]);
    assert!(matches!(
        events.as_slice(),
        [WhisperGateEvent::Listening, WhisperGateEvent::SpeechOnset(pcm)]
            if pcm.as_slice() == [-0.2; 2560]
    ));
    assert!(matches!(
        gate.push(&[-0.1; 160]).as_slice(),
        [WhisperGateEvent::Audio(pcm)] if pcm.as_slice() == [-0.1; 160]
    ));
}

#[test]
fn whisper_opening_replay_preserves_pcm_and_turns_across_callback_sizes() {
    let first = [vec![0.; 1600], vec![0.2; 3200], vec![0.; 3200]].concat();
    let second = [vec![-0.1; 4800], vec![0.; 3200]].concat();
    let opening = [first.as_slice(), second.as_slice()].concat();
    for size in [160, 320, opening.len()] {
        let mut gate = WhisperUtteranceGate::new();
        let mut turns = Vec::new();
        let mut pcm = Vec::new();
        for callback in opening.chunks(size) {
            for event in gate.push(callback) {
                match event {
                    WhisperGateEvent::Listening => {}
                    WhisperGateEvent::SpeechOnset(audio) | WhisperGateEvent::Audio(audio) => {
                        pcm.extend(audio);
                    }
                    WhisperGateEvent::Commit { .. } => turns.push(std::mem::take(&mut pcm)),
                }
            }
        }
        assert!(pcm.is_empty());
        assert_eq!(turns.len(), 2);
        assert!(turns[0] == first && turns[1] == second);
    }
}

#[test]
fn slow_handoff_plan_extraction_and_ui_stripping_work_for_multiline_and_piped_notes() {
    let multiline = "已切换到筛选面板。\nRemaining: 选最低价并导出\nSubgoal: 打开价格排序\nNext: 点击排序下拉\nFinish only when: 列表按价格升序且导出成功";
    let plan = extract_slow_handoff_plan(multiline).expect("should extract 4-line checklist");
    assert!(plan.contains("Remaining: 选最低价并导出"));
    assert!(plan.contains("Finish only when: 列表按价格升序且导出成功"));
    assert_eq!(strip_eco_intent_lines(multiline), "已切换到筛选面板。");

    let piped = "Remaining: 填写第2页 | Subgoal: 切到下一页 | Next: 点击下一页 | Finish only when: 第2页保存";
    let plan2 = extract_slow_handoff_plan(piped).expect("should extract piped checklist");
    assert!(plan2.contains("Subgoal: 切到下一页"));

    // Plain narrative or single matching line must not be misclassified as a structured handoff plan.
    assert!(extract_slow_handoff_plan("已经点击了返回按钮").is_none());
    assert!(extract_slow_handoff_plan("Next: 点击确认").is_none());
}

#[test]
fn step_max_output_tokens_keeps_fast_lean_and_bumps_escalation_or_truncation() {
    assert_eq!(
        step_max_output_tokens(ModelSpeed::Fastest, false, None, false),
        1536
    );
    assert_eq!(
        step_max_output_tokens(ModelSpeed::Default, false, Some("low"), false),
        1536
    );
    assert_eq!(
        step_max_output_tokens(ModelSpeed::Default, true, None, false),
        3072
    );
    assert_eq!(
        step_max_output_tokens(ModelSpeed::Default, false, Some("medium"), false),
        3072
    );
    assert_eq!(
        step_max_output_tokens(ModelSpeed::Deep, false, None, false),
        3072
    );
    assert_eq!(
        step_max_output_tokens(ModelSpeed::Fastest, false, None, true),
        4096
    );
}

#[test]
fn prior_frame_attaches_only_on_broken_chain_visual_transitions_within_same_share_epoch() {
    let prev_jpg = b"frame_a";
    let curr_jpg = b"frame_b";
    let prev_luma = [10u8; 16];
    let curr_luma = [20u8; 16];

    // Broken-chain rebase on step > 1 with same share epoch and actual visual change -> attach.
    assert!(should_attach_prior_frame(
        true, 2, false, false, 7, 7, &prev_luma, &curr_luma, prev_jpg, curr_jpg
    ));
    // Hot unbroken chain -> never attach (preserve single-image KV cache).
    assert!(!should_attach_prior_frame(
        false, 2, false, false, 7, 7, &prev_luma, &curr_luma, prev_jpg, curr_jpg
    ));
    // Step 1, document-only, manual zoom, or share epoch changed -> never attach.
    assert!(!should_attach_prior_frame(
        true, 1, false, false, 7, 7, &prev_luma, &curr_luma, prev_jpg, curr_jpg
    ));
    assert!(!should_attach_prior_frame(
        true, 2, true, false, 7, 7, &prev_luma, &curr_luma, prev_jpg, curr_jpg
    ));
    assert!(!should_attach_prior_frame(
        true, 2, false, true, 7, 7, &prev_luma, &curr_luma, prev_jpg, curr_jpg
    ));
    assert!(!should_attach_prior_frame(
        true, 2, false, false, 7, 8, &prev_luma, &curr_luma, prev_jpg, curr_jpg
    ));
    // Identical screen -> skip duplicate image tokens.
    assert!(!should_attach_prior_frame(
        true, 2, false, false, 7, 7, &prev_luma, &prev_luma, prev_jpg, curr_jpg
    ));
    assert!(!should_attach_prior_frame(
        true, 2, false, false, 7, 7, &prev_luma, &curr_luma, prev_jpg, prev_jpg
    ));
}

#[test]
fn narrow_zero_ax_finish_verification_never_slows_normal_desktop_or_smooth_tasks() {
    let ark = doudive_config::DEFAULT_ARK_BASE_URL;
    // Struggling multi-step zero-AX task on fast Volcengine model -> verify once.
    assert!(should_verify_zero_ax_finish(
        true,
        true,
        false,
        3,
        true,
        true,
        false,
        false,
        true,
        false,
        false,
        "doubao-seed-2-2-turbo-261215",
        ark
    ));
    // Struggling multi-step zero-AX task on Eco 6.2-sol -> verify once.
    assert!(should_verify_zero_ax_finish(
        true,
        true,
        false,
        4,
        true,
        true,
        false,
        false,
        false,
        true,
        true,
        ECO_FOLLOWUP_MODEL,
        doudive_config::DEFAULT_OPENAI_BASE_URL
    ));
    // Normal AX-backed Mac desktop app -> NEVER trigger extra turn.
    assert!(!should_verify_zero_ax_finish(
        true,
        false,
        false,
        5,
        true,
        true,
        false,
        false,
        true,
        false,
        false,
        "doubao-seed-2-2-turbo-261215",
        ark
    ));
    // Smooth task with zero prior failures/escalations -> NEVER trigger extra turn.
    assert!(!should_verify_zero_ax_finish(
        true,
        true,
        false,
        5,
        false,
        true,
        false,
        false,
        true,
        false,
        false,
        "doubao-seed-2-2-turbo-261215",
        ark
    ));
    // Already verified once, already on strong Evolving model, or custom/mock URL -> NEVER trigger.
    assert!(!should_verify_zero_ax_finish(
        true,
        true,
        true,
        5,
        true,
        true,
        false,
        false,
        true,
        false,
        false,
        "doubao-seed-2-2-turbo-261215",
        ark
    ));
    assert!(!should_verify_zero_ax_finish(
        true,
        true,
        false,
        5,
        true,
        true,
        false,
        false,
        true,
        false,
        false,
        doudive_config::RECOVERY_MODEL,
        ark
    ));
    assert!(!should_verify_zero_ax_finish(
        true,
        true,
        false,
        5,
        true,
        true,
        false,
        false,
        true,
        false,
        false,
        "doubao-seed-2-2-turbo-261215",
        "http://127.0.0.1:9999/v1"
    ));
}

#[test]
fn screen_draw_duplicate_guard_and_followup_helpers_behave_cleanly() {
    assert!(is_clear_canvas_payload(r#"{"action":"clear"}"#));
    assert!(is_clear_canvas_payload(r#"{"clear":true,"elements":[]}"#));
    assert!(!is_clear_canvas_payload(
        r#"{"clear":true,"elements":[{"kind":"circle","x":200,"y":300}]}"#
    ));
    assert!(!is_clear_canvas_payload(
        r#"{"elements":[{"kind":"rect","x":200,"y":300}]}"#
    ));

    assert!(!goal_requests_os_followup(
        "把页面上有模型上新的模型都圈出来",
        ""
    ));
    assert!(goal_requests_os_followup(
        "把页面上有模型上新的模型都圈出来，再往下翻页看看",
        ""
    ));
    assert!(goal_requests_os_followup(
        "原声语音指令（1800ms）",
        "圈出模型上新并点击第一个打开"
    ));

    let view_a = (Some(100), Some(200), Some("ark|模型广场".to_owned()));
    let view_b = (Some(100), Some(201), Some("ark|模型广场".to_owned()));
    let sig_a = vec![100u8; 1600];
    let sig_changed = vec![220u8; 1600];
    let drawn = LastScreenDrawView {
        view_identity: view_a.clone(),
        luma_sig: sig_a.clone(),
        rendered_count: 3,
    };
    assert!(drawn.matches(&view_a, &sig_a));
    assert!(!drawn.matches(&view_b, &sig_a));
    assert!(!drawn.matches(&view_a, &sig_changed));
}
