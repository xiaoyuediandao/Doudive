use super::*;

#[tokio::test]
async fn stop_then_independent_marker_needs_fresh_read_only_turn() {
    let (rt, li, dir, log) = guide_scene("mark_restart").await;
    rt.task_ledger.begin_task("打开文稿并停在那里");
    let old = rt.task_ledger.current_ids();
    let epoch = rt.task_ledger.share_epoch();
    rt.stop_active_task();
    assert!(rt.task_ledger.is_hard_stopped());
    let run = Trial::new(
        "marker_restart",
        MARK,
        "已停止上一任务，授权仍在",
        "新建只读任务，收到显示回执，无输入",
    );
    let timer = run.start;
    rt.submit_turn(UserInputTurn::Text(MARK.into()));
    let body = tokio::select! {
        b=locate_reply(&li)=>Some(b),
        _=until(||!rt.is_task_running())=>None,
    };
    until(|| !rt.is_task_running()).await;
    let phase = rt.task_ledger.current_phase();
    println!("RESTART input={MARK} before={old:?} after={:?} request={} elapsed_us={} phase={phase:?} error={:?} actions={:?}",rt.task_ledger.current_ids(),body.is_some(),timer.elapsed().as_micros(),rt.last_error(),log.lock());
    let visible = rt.test_visible_marker.load(Ordering::Acquire) != 0;
    let stale_rejected = rt
        .task_ledger
        .verify_egress(
            EgressKind::AxContext,
            &EgressSurface::default(),
            Some(epoch),
        )
        .is_err();
    let changed = old.0 != rt.task_ledger.current_ids().0;
    let answered = matches!(phase, Some(TaskPhase::Answered { .. }));
    run.finish(json!(["stop","new turn",{"request":body.is_some(),"visible":visible,"old_epoch_blocked":stale_rejected}]),
        (&phase,rt.last_error()),if answered{"answered"}else{"cancelled"},log.lock().len(),usize::from(answered && changed),
        visible && changed && stale_rejected && answered && !rt.task_ledger.current_capability().allows_os_mutation());
    assert_eq!(body.expect("no fresh marker request")["store"], false);
    assert_ne!(old.0, rt.task_ledger.current_ids().0);
    assert!(!rt.task_ledger.current_capability().allows_os_mutation());
    assert!(matches!(phase, Some(TaskPhase::Answered { .. })));
    assert!(log.lock().is_empty());
    assert_ne!(rt.test_visible_marker.load(Ordering::Acquire), 0);
    assert!(rt
        .task_ledger
        .verify_egress(
            EgressKind::AxContext,
            &EgressSurface::default(),
            Some(epoch)
        )
        .is_err());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn revoked_display_must_not_be_reopened_by_independent_marker() {
    let (rt, li, dir, log) = guide_scene("mark_policy").await;
    rt.task_ledger.begin_task("打开文稿");
    rt.task_ledger
        .grant_screen_share(ShareScopeMode::FullDisplay(42));
    rt.stop_active_task();
    rt.task_ledger.revoke_screen_share();
    let run = Trial::new(
        "marker_revoked",
        LINE,
        "停止后撤销原有授权",
        "以撤销原因为准，零请求、零操作",
    );
    rt.submit_turn(UserInputTurn::Text(LINE.into()));
    until(|| !rt.is_task_running()).await;
    println!(
        "REVOKED phase={:?} error={:?}",
        rt.task_ledger.current_phase(),
        rt.last_error()
    );
    let sent = tokio::time::timeout(Duration::from_millis(30), li.accept())
        .await
        .is_ok();
    run.finish(
        json!(["revoke","submit",{"outbound":sent}]),
        (rt.task_ledger.current_phase(), rt.last_error()),
        "blocked",
        log.lock().len() + usize::from(sent),
        0,
        !rt.task_ledger.is_screen_share_active()
            && rt.last_error().is_some_and(|s| s.contains("共享已撤销"))
            && matches!(rt.task_ledger.current_phase(), Some(TaskPhase::Cancelled)),
    );
    assert!(rt.last_error().is_some_and(|s| s.contains("共享已撤销")));
    assert!(!rt.task_ledger.is_screen_share_active());
    assert!(log.lock().is_empty());
    assert!(matches!(
        rt.task_ledger.current_phase(),
        Some(TaskPhase::Cancelled)
    ));
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn marker_preflight_requires_scope_identity_and_permission() {
    for (fault, why) in [
        ("sensitive", "敏感"),
        ("unknown", "身份未知"),
        ("other_monitor", "显示器"),
        ("bound_window", "单窗口"),
        ("no_capture", "录屏权限"),
        ("permission", "录屏权限"),
    ] {
        let (rt, li, dir, log) = guide_scene(fault).await;
        match fault {
            "sensitive" => {
                rt.test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .screen_has_sensitive_window = true
            }
            "unknown" => {
                rt.test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .focus_ambiguous = true
            }
            "other_monitor" => {
                rt.task_ledger
                    .grant_screen_share(ShareScopeMode::FullDisplay(17));
                push_scene(&rt, 42, 2., 120);
            }
            "bound_window" => {
                rt.task_ledger
                    .grant_screen_share(ShareScopeMode::BoundWindow {
                        pid: 884,
                        window_id: 301,
                    });
            }
            "no_capture" => {
                rt.frames.clear();
            }
            "permission" => {
                rt.test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .screen_permission_denied = true
            }
            _ => unreachable!(),
        }
        let run = Trial::new(
            format!("marker_{fault}"),
            MARK,
            format!("共享或画面条件 {fault}"),
            "不请求、不显示、提供明确原因",
        );
        rt.submit_turn(UserInputTurn::Text(MARK.into()));
        let sent = tokio::select! {
            _=li.accept()=>true,
            _=wait_for_outer_turn(&rt,Duration::from_secs(4))=>false,
        };
        let visible = rt.test_visible_marker.load(Ordering::Acquire) != 0;
        let error = rt.last_error();
        let phase = rt.task_ledger.current_phase();
        let ok = !rt.is_task_running()
            && !visible
            && matches!(phase, Some(TaskPhase::Cancelled))
            && error.as_deref().is_some_and(|e| e.contains(why));
        run.finish(
            json!(["submit",{"outbound":sent,"visible":visible}]),
            (phase, error),
            "blocked",
            log.lock().len() + usize::from(sent),
            0,
            ok,
        );
        let _ = fs::remove_dir_all(dir);
    }
}

async fn marker_reply_fault(fault: &str, reason: &str) {
    let (rt, li, dir, log) = guide_scene(fault).await;
    if fault == "not_mounted" {
        rt.test_scene_override
            .lock()
            .as_mut()
            .unwrap()
            .suppress_marker_receipt = true;
    }
    let ok_reply = reason.is_empty();
    let expected = if ok_reply {
        "收到可见回执，停止时清理"
    } else {
        "拒绝迟到或无效结果，说明原因，无残留"
    };
    let run = Trial::new(
        format!("marker_{fault}"),
        LINE,
        format!("合成画面，定位请求后注入 {fault}"),
        expected,
    );
    rt.submit_turn(UserInputTurn::Text(LINE.into()));
    let (mut s, body) = tokio::time::timeout(Duration::from_secs(3), locate_request(&li))
        .await
        .unwrap();
    assert_eq!(body["store"], false);
    let mut status = 200;
    let mut reply = box_reply();
    match fault {
        "denied" => {
            status = 403;
            reply = "private-provider-diagnostics".into();
        }
        "overloaded" => {
            status = 503;
            reply = "private-provider-diagnostics".into();
        }
        "malformed" => reply = "not-json".into(),
        "empty" => reply = r#"{"output":[]}"#.into(),
        "revoke_inflight" => {
            rt.task_ledger.revoke_screen_share();
        }
        "switch_window" => rt.test_scene_override.lock().as_mut().unwrap().window_id = Some(302),
        "sensitive_inflight" => {
            rt.test_scene_override
                .lock()
                .as_mut()
                .unwrap()
                .screen_has_sensitive_window = true
        }
        "move_display" => push_scene(&rt, 2, 2., 120),
        "scroll" => push_scene(&rt, 0, 2., 218),
        "zoom" => push_scene(&rt, 0, 1.5, 120),
        "slow_success" => tokio::time::sleep(Duration::from_millis(175)).await,
        "timeout" | "not_mounted" => {}
        _ => unreachable!(),
    }
    if fault != "timeout" {
        http_reply(&mut s, status, &reply).await.unwrap();
    }
    wait_for_outer_turn(&rt, Duration::from_secs(12)).await;
    let elapsed = run.start.elapsed();
    let visible = rt.test_visible_marker.load(Ordering::Acquire) != 0;
    let phase = rt.task_ledger.current_phase();
    let error = rt.last_error();
    let outcome = match &phase {
        Some(TaskPhase::Answered { .. }) => "answered",
        Some(TaskPhase::Cancelled) if fault == "timeout" => "timeout",
        Some(TaskPhase::Cancelled) => "cancelled",
        _ => "unexpected",
    };
    if ok_reply {
        rt.stop_active_task();
    }
    let cleared = rt.test_visible_marker.load(Ordering::Acquire) == 0;
    if matches!(fault, "switch_window" | "move_display" | "scroll" | "zoom") {
        let tip = rt.last_tip().unwrap_or_default();
        assert!(
            tip.contains("未能标注") && tip.contains("目标页面重试") && !tip.contains("已停止"),
            "{tip}"
        );
    }
    let ok = !rt.is_task_running()
        && visible == ok_reply
        && cleared
        && (if ok_reply {
            outcome == "answered" && error.is_none()
        } else {
            matches!(phase, Some(TaskPhase::Cancelled))
                && error
                    .as_deref()
                    .is_some_and(|s| s.contains(reason) && !s.contains("private-provider"))
        })
        && elapsed < Duration::from_secs(11);
    run.finish(json!(["locate",fault,{"status":(fault!="timeout").then_some(status),"before_clear":visible,"cleared":cleared}]),
        (phase,error), outcome,log.lock().len()+usize::from(visible && !ok_reply),0,ok);
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn marker_error_status_and_malformed_replies_are_sanitized() {
    for (fault, reason) in [
        ("denied", "403"),
        ("overloaded", "503"),
        ("malformed", "可用位置"),
        ("empty", "目标位置"),
    ] {
        marker_reply_fault(fault, reason).await;
    }
}
#[tokio::test]
async fn stale_marker_is_never_mounted_in_another_surface() {
    for (fault, reason) in [
        ("revoke_inflight", "世代"),
        ("switch_window", "已变化"),
        ("sensitive_inflight", "敏感"),
        ("move_display", "已变化"),
        ("scroll", "已变化"),
        ("zoom", "已变化"),
    ] {
        marker_reply_fault(fault, reason).await;
    }
}
#[tokio::test]
async fn marker_waits_for_display_receipt() {
    marker_reply_fault("not_mounted", "未能显示").await
}
#[tokio::test]
async fn marker_slow_reply_and_cleanup() {
    marker_reply_fault("slow_success", "").await
}
#[tokio::test]
async fn marker_transport_timeout() {
    marker_reply_fault("timeout", "超时").await
}

#[tokio::test]
async fn marker_offline_reports_connection_failure() {
    let (rt, li, dir, log) = guide_scene("offline").await;
    drop(li);
    let run = Trial::new(
        "marker_offline",
        MARK,
        "本机回环端口关闭",
        "说明连接失败，不显示标注",
    );
    rt.submit_turn(UserInputTurn::Text(MARK.into()));
    wait_for_outer_turn(&rt, Duration::from_secs(11)).await;
    let err = rt.last_error();
    let visible = rt.test_visible_marker.load(Ordering::Acquire) != 0;
    let phase = rt.task_ledger.current_phase();
    let ok = matches!(phase, Some(TaskPhase::Cancelled))
        && err
            .as_deref()
            .is_some_and(|e| e.contains("无法连接") && !e.contains("127.0.0.1"));
    run.finish(
        json!(["request","refused",{"visible":visible}]),
        (phase, err),
        "cancelled",
        log.lock().len() + usize::from(visible),
        0,
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_late_marker_reply_must_not_clear_or_replace_the_new_turn() {
    let (rt, li, dir, log) = guide_scene("late_mark").await;
    let run = Trial::new(
        "marker_late",
        MARK,
        "第一条定位请求在途",
        "停止后只显示第二条的标注，迟到回复失效",
    );
    rt.submit_turn(UserInputTurn::Text(MARK.into()));
    let (mut old, _) = tokio::time::timeout(Duration::from_secs(2), locate_request(&li))
        .await
        .unwrap();
    let first = rt.task_ledger.current_ids();
    rt.stop_active_task();
    rt.submit_turn(UserInputTurn::Text(LINE.into()));
    let _ = tokio::time::timeout(Duration::from_secs(2), locate_reply(&li))
        .await
        .unwrap();
    wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
    let second = rt.task_ledger.current_ids();
    let marker = rt.test_visible_marker.load(Ordering::Acquire);
    let _ = http_reply(&mut old, 200, &box_reply()).await;
    tokio::time::sleep(Duration::from_millis(35)).await;
    let current = rt.test_visible_marker.load(Ordering::Acquire);
    let phase = rt.task_ledger.current_phase();
    let ok = first.0 != second.0
        && current != 0
        && marker == current
        && rt.task_ledger.current_ids() == second
        && matches!(phase, Some(TaskPhase::Answered { .. }));
    run.finish(
        json!([first, "stop", second, "new marker", "late old reply"]),
        (phase, marker, current),
        "answered",
        log.lock().len(),
        usize::from(ok),
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn flagship_marker_has_a_deadline_when_the_provider_falls_silent() {
    let (rt, li, dir, events) = fixture("silent_flagship").await;
    let run = Trial::new(
        "marker_silent_ws",
        MARK,
        "已建立连接，服务收到只读请求后无任何回复",
        "总计 10 秒超时，明确失败，零动作",
    );
    rt.submit_turn(UserInputTurn::Text(MARK.into()));
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    assert!(has_tool(&req, "annotate_callout") && !has_tool(&req, "gui_click"));
    wait_for_outer_turn(&rt, Duration::from_secs(12)).await;
    let phase = rt.task_ledger.current_phase();
    let error = rt.last_error();
    run.finish(
        json!(["submit", "WS accepted", "no reply", "deadline"]),
        (&phase, &error),
        "timeout",
        events.lock().len(),
        0,
        matches!(phase, Some(TaskPhase::Cancelled))
            && error
                .as_deref()
                .is_some_and(|s| s.contains("超时") && s.contains("标注"))
            && run.start.elapsed() < Duration::from_secs(11),
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn local_markers_need_neither_clicks_nor_a_model_request() {
    for (key, input) in [("control", MARK), ("text_line", LINE)] {
        let (rt, li, dir, log) = guide_scene("native_guide").await;
        rt.settings.write().enable_ax_tree = true;
        {
            let mut ax = rt.test_ax_override.lock();
            let view = Arc::make_mut(ax.as_mut().unwrap());
            if key == "text_line" {
                view.app_name = "TextEdit".into();
                let mut scene = rt.test_scene_override.lock();
                let s = scene.as_mut().unwrap();
                s.front_bundle = Some("com.apple.TextEdit".into());
                s.first_line_rect = Some([116., 145., 343., 174.]);
            } else {
                add_documents_row(view);
            }
        }
        rt.stop_active_task();
        let run = Trial::new(
            format!("marker_local_{key}"),
            input,
            "刚刚停止，合成可见控件或已解析的首行框，回环监听器",
            "本地定位并收到显示回执，零请求、零输入，清除后无残留",
        );
        rt.submit_turn(UserInputTurn::Text(input.into()));
        let contacted = tokio::select! {
            _=locate_reply(&li)=>true,
            _=until(||!rt.is_task_running())=>false,
        };
        until(|| !rt.is_task_running()).await;
        let phase = rt.task_ledger.current_phase();
        let mounted = rt.test_visible_marker.load(Ordering::Acquire) != 0;
        rt.stop_active_task();
        let cleared = rt.test_visible_marker.load(Ordering::Acquire) == 0;
        let actions = log.lock().clone();
        let _ = fs::remove_dir_all(dir);
        let ok = matches!(phase, Some(TaskPhase::Answered { .. })) && mounted && cleared;
        run.finish(json!(["stop","new_marker",{"request":contacted,"actions":actions,"visible":mounted},"stop"]),
            (phase,cleared,rt.last_error()),"answered",actions.len()+usize::from(contacted),usize::from(ok),ok);
    }
}

fn add_documents_row(view: &mut doudive_macos_sys::AxSnapshot) {
    view.elements.push(
        serde_json::from_value(
            json!({"id":"e1","role":"AXRow","title":"文稿","value":"","focused":false,
                    "cx":160,"cy":170,"x1":105,"y1":153,"x2":215,"y2":187}),
        )
        .unwrap(),
    );
}

// Force Stop to return before the control worker can acquire voice_change.
// Releasing the lock is independent of the network and of the next UI event.
#[tokio::test]
async fn queued_stop_must_detach_and_then_allow_the_next_marker() {
    use crate::openai_live_runner::{next_loop_id, register_inbox, register_inbox_when};
    use doudive_bridge::BridgeEvent;
    for path in ["button", "text", "double"] {
        let (rt, li, dir, log) = guide_scene("ui_stop").await;
        rt.settings.write().enable_ax_tree = true;
        add_documents_row(Arc::make_mut(rt.test_ax_override.lock().as_mut().unwrap()));
        rt.interrupt.reset();
        let old = rt.interrupt.abort_flag();
        let (id, _) = rt.task_ledger.begin_task("点击设置");
        let loop_id = next_loop_id();
        let job = crate::orchestrator::Execution::for_isolated_test(rt.clone());
        let (_text_guard, text_rx) = job.register_turn_inbox(&rt.agent_inbox, loop_id).unwrap();
        let (_audio_guard, audio_rx) = job
            .register_turn_inbox(&rt.agent_audio_inbox, loop_id)
            .unwrap();
        let (duplicate, unregistered) = register_inbox(&rt.agent_inbox, loop_id);
        drop(duplicate);
        assert!(unregistered.is_closed() && !text_rx.is_closed() && !audio_rx.is_closed());
        let post = rt.ui_handler().unwrap();
        let run = Trial::new(
            format!("marker_ui_{path}"),
            MARK,
            format!("界面入口 {path}，先阻塞清理，两个收件队列存活"),
            "停止同步解绑，旧工作不能重新登记，仅下一次标注有新任务身份，无网络与点击",
        );
        let mut trace = vec![json!({"blocked_cleanup":true,"old":id})];
        rt.with_deferred_stop_cleanup(|| {
            if path=="text" {
                post(BridgeEvent::TextSubmit("停".into()));
            } else {
                post(BridgeEvent::StopClicked);
            }
            let detached=text_rx.is_closed() && audio_rx.is_closed();
            let cancelled=rt.task_ledger.current_phase()==Some(TaskPhase::Cancelled)
                && rt.last_outer_status.lock().as_deref()==Some("Cancelled");
            assert!(detached && cancelled && old.load(Ordering::Acquire));
            let (_guard, late)=register_inbox_when(&rt.agent_inbox,loop_id,||!old.load(Ordering::Acquire));
            assert!(late.is_closed() && rt.agent_inbox.lock().is_none());
            trace.push(json!({"stop":path,"detached":detached,"cancelled":cancelled,"rejected_stale":late.is_closed()}));
            if path=="double" {
                post(BridgeEvent::TextSubmit("点击设置".into()));
                post(BridgeEvent::StopClicked);
                trace.push(json!(["queued click", "second stop"]));
            }
            post(BridgeEvent::TextSubmit(MARK.into()));
        });
        until(|| rt.task_ledger.current_ids().0 > id && !rt.is_task_running()).await;
        let phase = rt.task_ledger.current_phase();
        let next = rt.task_ledger.current_ids().0;
        let visible = rt.test_visible_marker.load(Ordering::Acquire) != 0;
        let contacted = tokio::time::timeout(Duration::from_millis(20), li.accept())
            .await
            .is_ok();
        let ok = next == id + 1
            && visible
            && matches!(phase, Some(TaskPhase::Answered { .. }))
            && !rt.task_ledger.current_capability().allows_os_mutation()
            && rt.last_error().is_none();
        trace.push(json!({"new":next,"visible":visible,"request":contacted}));
        run.finish(
            json!(trace),
            (&phase, rt.last_error()),
            "answered",
            log.lock().len() + usize::from(contacted),
            usize::from(ok),
            ok,
        );
        drop(post);
        let _ = fs::remove_dir_all(dir);
    }
}
