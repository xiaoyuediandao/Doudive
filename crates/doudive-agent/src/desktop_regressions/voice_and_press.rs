//! Synthetic UI and loopback transports only. Never send a real event.
use super::*;
use crate::native_action::SteeringCapture;
use crate::orchestrator::NativeAudioPacket;

fn packet() -> NativeAudioPacket {
    NativeAudioPacket {
        wav: doudive_audio::encode_wav_16k_mono(&[0; 3200]),
        duration_ms: 200,
        onset: Instant::now() - Duration::from_millis(200),
        speech_end: Instant::now(),
        hold: false,
        urgent_interrupt: false,
        transcript: None,
        steering: None,
        prepared: None,
    }
}

async fn start(rt: &Arc<DoudiveRuntime>, li: &TcpListener) -> Socket {
    {
        let mut s = rt.settings.write();
        s.openai_model = "gpt-6.3-astra".into();
        s.enable_system_one_probe = false;
    }
    rt.frames
        .push_bgra(160, 100, 640, Default::default(), vec![60; 160 * 100 * 4]);
    rt.deliver_native_audio(&AtomicBool::new(true), packet(), None, None);
    let mut ws = accept(li).await;
    let _ = request(&mut ws).await;
    assert!(
        rt.task_ledger.accepts_voice_navigation(),
        "{:?}",
        rt.task_ledger.current_phase()
    );
    ws
}

#[tokio::test]
async fn browser_correction_precedes_cloud_reply_and_its_echo_never_scrolls_twice() {
    for cached in [false, true] {
        let (rt, li, dir, log) = fixture(&format!("voice-active-scroll-{cached}")).await;
        rt.settings.write().enable_session_cache = cached;
        let _old = start(&rt, &li).await;
        let settings = rt.settings.read().clone();
        let capture = SteeringCapture::start(&rt, &settings).unwrap();
        capture.wait_ready().await;
        assert!(log.lock().is_empty());
        let mut clip = packet();
        clip.steering = Some(capture.finish(&rt, "往下翻一页").unwrap());
        rt.deliver_native_audio(&AtomicBool::new(true), clip, None, None);
        let mut ws = accept(&li).await;
        let req = request(&mut ws).await.to_string();
        assert!(req.contains("[本机导航回执]") && req.contains("data:audio/wav;base64,"));
        assert!(!rt.task_ledger.is_send_authorized());
        assert_eq!(log.lock().len(), 1);
        let echo = fn_call_item(
            "echo",
            "gui_scroll",
            json!({"x":400,"y":360,"direction":"down","amount":780}),
        );
        send_ws_turn(&mut ws, "receipt", vec![echo], None).await;
        let next = request(&mut ws).await.to_string();
        assert!(next.contains("[本机导航回执]"));
        if cached {
            assert!(next.contains("Already dispatched locally"));
        }
        assert_eq!(log.lock().len(), 1);
        rt.stop_active_task();
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn active_navigation_never_uses_a_replaced_window_or_a_revoked_grant() {
    for scenario in ["window", "share", "typing", "hold", "stop", "takeover"] {
        let (rt, li, dir, log) = fixture(&format!("voice-active-{scenario}")).await;
        let _old = start(&rt, &li).await;
        let settings = rt.settings.read().clone();
        let capture = SteeringCapture::start(&rt, &settings).unwrap();
        capture.wait_ready().await;
        let mut clip = packet();
        clip.steering = Some(capture.finish(&rt, "往下翻一页").unwrap());
        match scenario {
            "window" => rt.test_scene_override.lock().as_mut().unwrap().window_id = Some(302),
            "share" => {
                rt.task_ledger.revoke_screen_share();
            }
            "typing" => {
                let mut ax = chrome();
                let mut field = navigation_control("e9", "评论", 411);
                field.role = "AXTextField".into();
                field.focused = true;
                ax.elements.push(field);
                *rt.test_ax_override.lock() = Some(Arc::new(ax));
            }
            "hold" => clip.hold = true,
            "stop" => {
                // On this current-thread executor the old task cannot
                // consume the queued correction until we yield.
                rt.deliver_native_audio(&AtomicBool::new(true), clip, None, None);
                rt.stop_active_task();
                tokio::task::yield_now().await;
                assert!(rt.task_ledger.is_hard_stopped());
                assert!(rt.agent_audio_inbox.lock().is_none());
                assert!(log.lock().is_empty());
                let _ = fs::remove_dir_all(dir);
                continue;
            }
            "takeover" => rt
                .interrupt
                .record_human_takeover(doudive_macos_sys::InterruptReason::HumanKeyPress),
            _ => unreachable!(),
        }
        rt.deliver_native_audio(&AtomicBool::new(true), clip, None, None);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(log.lock().is_empty(), "{scenario}");
        rt.stop_active_task();
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn active_click_cannot_be_repeated_by_a_shifted_id_only_echo() {
    let (rt, li, dir, log) = fixture("active-click-echo").await;
    let mut ax = chrome();
    ax.elements.push(navigation_control("e6", "设置", 410));
    *rt.test_ax_override.lock() = Some(Arc::new(ax));
    let _old = start(&rt, &li).await;
    let settings = rt.settings.read().clone();
    let capture = SteeringCapture::start(&rt, &settings).unwrap();
    capture.wait_ready().await;
    let mut clip = packet();
    clip.steering = Some(capture.finish(&rt, "点一下设置").unwrap());
    rt.deliver_native_audio(&AtomicBool::new(true), clip, None, None);
    let mut ws = accept(&li).await;
    assert!(request(&mut ws)
        .await
        .to_string()
        .contains("[本机导航回执]"));
    assert_eq!(log.lock().len(), 1);
    let echo = fn_call_item("echo", "gui_click", json!({"x":389,"y":350,"target":"e6"}));
    send_ws_turn(&mut ws, "echoed", vec![echo], None).await;
    let _ = request(&mut ws).await;
    assert_eq!(log.lock().len(), 1);
    assert!(!rt.task_ledger.is_send_authorized());
    rt.stop_active_task();
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn final_navigation_requires_an_explicit_single_safe_command() {
    let (rt, li, dir, log) = fixture("voice-active-limits").await;
    let _old = start(&rt, &li).await;
    let mut settings = rt.settings.read().clone();
    for text in [
        "不要向下滚动",
        "先别发送",
        "粘贴",
        "点击支付",
        "点一下这个",
        "向下滚动然后提交",
        "点设置吗？",
        "往下翻译一下",
    ] {
        let capture = SteeringCapture::start(&rt, &settings).unwrap();
        capture.wait_ready().await;
        assert!(capture.finish(&rt, text).is_none(), "{text}");
    }
    settings.require_wake_word = true;
    assert!(SteeringCapture::start(&rt, &settings).is_none());
    settings.require_wake_word = false;
    settings.enable_ax_tree = false;
    assert!(SteeringCapture::start(&rt, &settings).is_none());
    assert!(log.lock().is_empty());
    rt.stop_active_task();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn precise_presses_do_not_retarget_contradictory_or_ambiguous_controls() {
    use crate::live_runner::resolve_press;
    let mut ax = chrome();
    let button = |id: &str, title: &str, x: i32| {
        let mut b = navigation_control(id, title, x);
        b.x1 = x - 9;
        b.x2 = x + 9;
        b.y1 = 88;
        b.y2 = 106;
        b.cy = 97;
        b
    };
    ax.elements = vec![button("e1", "删除", 858), button("e2", "设置", 885)];
    for bad in ["e1 设置", "e3 设置", "e1 空白区域"] {
        assert!(resolve_press(860., 97., bad, Some(&ax)).is_err(), "{bad}");
    }
    for direction in [-1, 1] {
        for offset in 0..30 {
            let x = 885. + (direction * offset) as f64;
            let hit = resolve_press(x, 97., "e2 设置", Some(&ax)).unwrap();
            assert_eq!(hit.point, (885., 97.));
            assert_eq!(hit.control.unwrap().id, "e2");
        }
    }
    ax.elements.remove(1);
    assert_eq!(
        resolve_press(872., 97., "设置", Some(&ax)).unwrap().point,
        (872., 97.)
    );
    assert!(resolve_press(860., 97., "设置", Some(&ax)).is_err());
    ax.elements[0].title = "设置".into();
    ax.elements.push(button("e2", "设置", 886));
    assert!(resolve_press(872., 97., "设置", Some(&ax)).is_err());
    assert_eq!(
        resolve_press(872., 97., "设置 (e2)", Some(&ax))
            .unwrap()
            .point,
        (886., 97.)
    );
    ax.elements[1].occluded = true;
    assert!(resolve_press(872., 97., "e2 设置", Some(&ax)).is_err());
    ax.elements[1].enabled = false;
    ax.elements[1].occluded = false;
    assert!(resolve_press(872., 97., "e2 设置", Some(&ax)).is_err());
    assert!(resolve_press(300., 97., "e1 设置", Some(&ax)).is_err());
    assert!(resolve_press(860., 97., "e1 设置", None).is_err());
    assert!(resolve_press(f64::NAN, 97., "", None).is_err());
    let mut track = button("e3", "缩放", 500);
    track.role = "AXSlider".into();
    (track.x1, track.x2) = (250, 750);
    ax.elements = vec![track];
    assert_eq!(
        resolve_press(616., 103., "e3 缩放", Some(&ax))
            .unwrap()
            .point,
        (616., 97.)
    );
    ax.elements[0].role = "AXTextField".into();
    assert_eq!(
        resolve_press(616., 99., "e3", Some(&ax)).unwrap().point,
        (616., 99.)
    );
    ax.elements[0].cx = 101;
    assert!(resolve_press(616., 99., "e3", Some(&ax)).is_err());
}

#[tokio::test]
async fn a_partial_double_click_pauses_without_replaying_the_pair_or_tail() {
    let (rt, li, dir, _) = fixture("partial-double").await;
    let sent = Arc::new(Mutex::new(Vec::new()));
    let out = sent.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        out.lock().push(action.clone());
        Err(doudive_macos_sys::input::PartialDoubleClick.into())
    }));
    rt.frames
        .push_bgra(160, 100, 640, Default::default(), vec![60; 160 * 100 * 4]);
    rt.submit_turn(UserInputTurn::Text("双击目录".into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    let args = json!({"x":410,"y":350,"target":"目录"});
    send_ws_turn(
        &mut ws,
        "partial",
        vec![
            fn_call_item("first", "gui_double_click", args.clone()),
            fn_call_item("tail", "gui_click", args),
            done("end", ""),
        ],
        None,
    )
    .await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(matches!(
        sent.lock().as_slice(),
        [AgentAction::DoubleClick { .. }]
    ));
    assert!(rt.task_ledger.is_paused());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires installed Mandarin dictation and DOUDIVE_TEST_LOCAL_VOICE=1"]
async fn device_navigation_while_model_is_silent() {
    use super::super::live_provider_acceptance::{speech_end_ms, spoken_fixture};
    use crate::openai_live_runner::OpenAiEarsHandle;
    use doudive_bridge::BridgeEvent;
    assert_eq!(
        std::env::var("DOUDIVE_TEST_LOCAL_VOICE").as_deref(),
        Ok("1")
    );
    doudive_bridge::set_mirror_logs_to_stdout(true);
    let (rt, li, dir, log) = fixture("device-voice-navigation").await;
    let mut pcm = spoken_fixture(&dir, "往下翻一页。");
    let end = speech_end_ms(&pcm);
    pcm.extend([0.; 16000]);
    let _old = start(&rt, &li).await;
    let settings = rt.settings.read().clone();
    let key = rt.openai_key.read().0.clone();
    rt.attach_synthetic_ears(OpenAiEarsHandle::start(rt.clone(), key, settings));
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    let began = Instant::now();
    let mut first = None;
    for frame in pcm.chunks(160) {
        tick.tick().await;
        rt.handle_bridge_event(BridgeEvent::AudioPcm(frame.to_vec()));
        if !log.lock().is_empty() {
            first.get_or_insert(began.elapsed().as_millis());
        }
    }
    println!(
        "NATIVE active navigation end_ms={end} observed_ms={first:?} events={}",
        log.lock().len()
    );
    assert!(first.is_some_and(|ms| ms >= end && ms < end + 800));
    assert_eq!(log.lock().len(), 1);
    assert!(!rt.task_ledger.is_send_authorized());
    rt.stop_active_task();
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn conflicting_fast_click_reobserves_without_executing_the_rest_of_the_batch() {
    for recover in [true, false] {
        let (rt, li, dir, log) = fixture(&format!("press-retry-{recover}")).await;
        let mut ax = chrome();
        ax.elements.extend([
            navigation_control("e1", "帮助", 328),
            navigation_control("e2", "设置", 410),
        ]);
        *rt.test_ax_override.lock() = Some(Arc::new(ax));
        rt.frames
            .push_bgra(160, 100, 640, Default::default(), vec![60; 160 * 100 * 4]);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let out = calls.clone();
        *rt.test_action_intercept.lock() = Some(Arc::new(move |a| {
            out.lock().push(a.clone());
            Ok("acknowledged".into())
        }));
        rt.submit_turn(UserInputTurn::Text("点击设置".into()));
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        let click = |id: &str, t: &str, x: u32| {
            fn_call_item(id, "gui_click", json!({"x":x,"y":350,"target":t}))
        };
        send_ws_turn(
            &mut ws,
            "first",
            vec![
                click("bad", "e1 设置", 330),
                click("stale", "e1 帮助", 330),
                done("stale_done", ""),
            ],
            None,
        )
        .await;
        let next = request(&mut ws).await.to_string();
        assert!(next.contains("NOT CLICKED"));
        assert!(calls.lock().is_empty());
        let retry = if recover {
            click("correct", "e2 设置", 371)
        } else {
            click("bad_again", "e1 设置", 332)
        };
        send_ws_turn(&mut ws, "second", vec![retry, done("end", "")], None).await;
        wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
        if recover {
            assert!(
                matches!(calls.lock().as_slice(), [AgentAction::Click{x,y,..}] if (*x,*y)==(410.,350.))
            );
            assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
        } else {
            assert!(rt.task_ledger.is_paused());
            assert!(calls.lock().is_empty());
        }
        assert!(log.lock().is_empty());
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn confirmation_cannot_authorize_a_control_replaced_at_the_same_point() {
    let (rt, li, dir, log) = fixture("press-replaced").await;
    rt.frames
        .push_bgra(160, 100, 640, Default::default(), vec![60; 160 * 100 * 4]);
    let mut ax = chrome();
    ax.elements.push(navigation_control("e7", "设置", 410));
    *rt.test_ax_override.lock() = Some(Arc::new(ax));
    let weak = Arc::downgrade(&rt);
    *rt.test_confirm_override.lock() = Some(Arc::new(move |_, _, _| {
        let mut replaced = chrome();
        replaced
            .elements
            .push(navigation_control("e8", "付款", 410));
        *weak.upgrade().unwrap().test_ax_override.lock() = Some(Arc::new(replaced));
        Box::pin(async { Ok(()) })
    }));
    rt.submit_turn(UserInputTurn::Text("点击设置".into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    send_ws_turn(
        &mut ws,
        "replaced",
        vec![
            fn_call_item(
                "click",
                "gui_click",
                json!({"x":410,"y":350,"target":"e7 设置"}),
            ),
            done("end", ""),
        ],
        None,
    )
    .await;
    let retry = request(&mut ws).await.to_string();
    assert!(retry.contains("NOT CLICKED"));
    assert!(log.lock().is_empty());
    rt.stop_active_task();
    let _ = fs::remove_dir_all(dir);
}
