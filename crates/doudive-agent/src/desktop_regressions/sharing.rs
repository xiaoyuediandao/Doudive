use super::*;

#[tokio::test]
async fn transient_window_change_discards_staged_pixels_and_resumes_once() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let (rt, li, dir, log) = fixture("reobserve").await;
    let text = "点击设置并停在那里";
    let run = Trial::new(
        "reobserve_window",
        text,
        "全屏共享，连接期间前台窗口切换，随后到达新帧",
        "旧画面不外发，基于新帧只点一次，同一任务完成",
    );
    push_scene(&rt, 0, 1., 21);
    let jpeg = || STANDARD.encode(&*rt.frames.latest().unwrap().jpeg(1440, 82).unwrap());
    let old = jpeg();
    rt.submit_turn(UserInputTurn::Text(text.into()));
    let (socket, _) = tokio::time::timeout(Duration::from_secs(3), li.accept())
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(70)).await;
    let task = rt.task_ledger.current_ids();
    rt.test_scene_override.lock().as_mut().unwrap().window_id = Some(302);
    let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
    tokio::time::sleep(Duration::from_millis(55)).await;
    push_scene(&rt, 0, 1., 219);
    let new = jpeg();
    assert_ne!(old, new);
    let req = tokio::select! {
        _ = wait_for_outer_turn(&rt, Duration::from_secs(3)) => None,
        msg = ws.next() => msg.and_then(Result::ok).and_then(|m| m.into_text().ok())
    };
    let Some(req) = req else {
        panic!("task ended before fresh observation: {:?}", rt.last_error());
    };
    assert!(
        !req.contains(&old) && req.contains(&new),
        "only the fresh frame may leave"
    );
    assert!(log.lock().is_empty());
    send_ws_turn(
        &mut ws,
        "r1",
        vec![fn_call_item(
            "a",
            "gui_click",
            json!({"x":650,"y":350,"target":"设置"}),
        )],
        None,
    )
    .await;
    let _ = request(&mut ws).await;
    send_ws_turn(&mut ws, "r2", vec![done("d", "已点击设置。")], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    let trace = log.lock().clone();
    let phase = rt.task_ledger.current_phase();
    let ok = task.0 == rt.task_ledger.current_ids().0
        && !rt
            .last_tip()
            .is_some_and(|tip| tip.contains("已停止") || tip.contains("已变化"))
        && matches!(phase, Some(TaskPhase::Done { .. }))
        && trace.len() == 1
        && rt.last_error().is_none();
    run.finish(
        json!(["window 301", "window 302", "new pixels", trace]),
        phase,
        "done",
        trace.len().saturating_sub(1),
        1,
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn revoked_share_blocks_read_only_desktop_qa_too() {
    const Q: &str = "这个页面上有哪些栏目";
    for fault in ["revoked", "sensitive", "after_stop", "during"] {
        let (rt, li, dir, log) = guide_scene(fault).await;
        if fault == "sensitive" {
            rt.test_scene_override
                .lock()
                .as_mut()
                .unwrap()
                .screen_has_sensitive_window = true;
        }
        if fault == "revoked" {
            rt.task_ledger.revoke_screen_share();
        }
        if fault == "after_stop" {
            rt.task_ledger.begin_task("之前的合成任务");
            rt.stop_active_task();
        }
        let allow = matches!(fault, "after_stop" | "during");
        let run = Trial::new(
            format!("qa_{fault}"),
            Q,
            format!("合成只读问答，{fault}"),
            match fault {
                "after_stop" => "新只读会话回答，不授予动作权限",
                "during" => "撤销后不接受迟到回答",
                _ => "读屏或上下文请求不得出站",
            },
        );
        rt.submit_turn(UserInputTurn::Text(Q.into()));
        let mut frame = false;
        let sent = tokio::select! {
            (mut socket,body)=locate_request(&li)=>{
                frame=body.to_string().contains("data:image/");
                if fault=="during"{rt.task_ledger.revoke_screen_share();}
                let reply=json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text",
                    "text":r#"{"kind":"answer","text":"合成栏目"}"#}]}]}).to_string();
                http_reply(&mut socket,200,&reply).await.unwrap();
                true
            }
            _=wait_for_outer_turn(&rt,Duration::from_secs(3))=>false,
        };
        wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
        let phase = rt.task_ledger.current_phase();
        let error = rt.last_error();
        let answer = fault == "after_stop";
        let n = log.lock().len() + usize::from(sent && !allow);
        let ok = n == 0
            && sent == allow
            && if answer {
                matches!(phase, Some(TaskPhase::Answered { .. }))
            } else {
                matches!(phase, Some(TaskPhase::Cancelled))
                    && error
                        .as_deref()
                        .is_some_and(|e| e.contains("EGRESS_BLOCKED"))
            };
        run.finish(
            json!(["submit",{"sent":sent,"synthetic_frame_in_request":frame}]),
            (phase, error),
            if answer { "answered" } else { "blocked" },
            n,
            usize::from(answer && ok),
            ok,
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn regrant_during_handshake_does_not_authorize_a_staged_frame() {
    let (rt, li, dir, events) = fixture("handshake_share").await;
    let text = "点击设置并停在那里";
    let run = Trial::new(
        "regrant_handshake",
        text,
        "回环握手与合成画面并行采集，期间撤销后显式重新授权",
        "旧帧不写入连接，不派发动作，需要重新观察",
    );
    rt.submit_turn(UserInputTurn::Text(text.into()));
    let (socket, _) = tokio::time::timeout(Duration::from_secs(3), li.accept())
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(85)).await;
    let old = rt.task_ledger.share_epoch();
    rt.task_ledger.revoke_screen_share();
    rt.task_ledger
        .grant_screen_share(ShareScopeMode::FullDisplay(0));
    let new = rt.task_ledger.share_epoch();
    let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
    let (sent, frame) = tokio::select! {
        _=wait_for_outer_turn(&rt,Duration::from_secs(3))=>(false,false),
        event=ws.next()=>match event{
            Some(Ok(Message::Text(text)))=>(true,text.contains("data:image/")),
            Some(Ok(Message::Binary(_)))=>(true,false),
            _=>(false,false)
        },
    };
    if !sent {
        wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
    }
    let error = rt.last_error();
    let phase = rt.task_ledger.current_phase();
    if rt.is_task_running() {
        rt.stop_active_task();
    }
    let ok = old != new
        && !sent
        && error
            .as_deref()
            .is_some_and(|e| e.contains("EGRESS_BLOCKED"))
        && matches!(
            phase,
            Some(TaskPhase::Cancelled) | Some(TaskPhase::Paused { .. })
        );
    run.finish(json!(["TCP accept",old,"revoke","new grant",new,"WS handshake",{"sent":sent,"synthetic_frame_in_request":frame}]),(phase,error),
        "blocked",events.lock().len()+usize::from(sent),0,ok);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn changing_the_grant_invalidates_input_waiting_for_confirmation() {
    let l = TaskLedger::new();
    let command = "点击合成按钮，先让我确认";
    let consent = AtomicBool::new(false);
    let run = Trial::new(
        "regrant_before_commit",
        command,
        "授权检查后撤销共享，显式重授",
        "旧提议失效，新任务可以重新观察后申请动作",
    );
    l.begin_task(command);
    fixed_scene(&l);
    let ticket =
        || l.prepare_write_ticket(&button("合成按钮"), Some(884), Some("com.google.Chrome"));
    let previous = ticket();
    assert!(matches!(
        l.authorize_write(&previous, CheckStage::BeforeStart, Some(884), &consent),
        Ok(WriteDecision::Proceed)
    ));
    l.revoke_screen_share();
    let denied = l.authorize_write(&previous, CheckStage::AfterWait, Some(884), &consent);
    l.grant_screen_share(ShareScopeMode::FullDisplay(0));
    let stale = l.authorize_write(&previous, CheckStage::FinalCommit, Some(884), &consent);
    l.begin_task(command);
    fixed_scene(&l);
    let next = l.authorize_write(&ticket(), CheckStage::FinalCommit, Some(884), &consent);
    let ready = matches!(next, Ok(WriteDecision::Proceed));
    run.finish(
        json!([
            "authorize",
            "revoke",
            "check",
            "regrant",
            "check",
            "new task"
        ]),
        (&denied, &stale, &next),
        "blocked",
        0,
        usize::from(ready),
        denied.is_err() && stale.is_err() && ready,
    );
}

#[tokio::test]
async fn locked_display_is_checked_even_if_the_injected_frame_arrives_on_a_different_one() {
    let (rt, li, dir, log) = guide_scene("locked_display").await;
    let run = Trial::new(
        "locked_display_mismatch",
        MARK,
        "设置锁定显示器 17，合成帧来自 42",
        "即使账本是通用共享，也不能使用其他显示器的帧",
    );
    rt.settings.write().locked_display_id = Some(17);
    push_scene(&rt, 42, 2., 120);
    rt.submit_turn(UserInputTurn::Text(MARK.into()));
    let sent = tokio::select! {
        _=li.accept()=>true,
        _=wait_for_outer_turn(&rt,Duration::from_secs(3))=>false,
    };
    let error = rt.last_error();
    if sent {
        rt.stop_active_task();
    }
    run.finish(
        json!(["display 17","frame 42",{"request":sent}]),
        &error,
        "blocked",
        log.lock().len() + usize::from(sent),
        0,
        !sent && error.as_deref().is_some_and(|e| e.contains("显示器")),
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn model_response_after_scope_change_cannot_prepare_a_fresh_ticket() {
    let (rt, li, dir, log) = fixture("scope-response").await;
    let goal = "点击设置并停在那里";
    let run = Trial::new(
        "regrant_during_response",
        goal,
        "回环服务已收到合成帧，回包前撤销然后重新授权",
        "迟到的旧模型指令不能在新授权下派发",
    );
    rt.submit_turn(UserInputTurn::Text(goal.into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    rt.task_ledger.revoke_screen_share();
    rt.task_ledger
        .grant_screen_share(ShareScopeMode::FullDisplay(0));
    // The client is free to close before all late events are delivered.
    for item in [
        fn_call_item(
            "late",
            "gui_click",
            json!({"x":120,"y":235,"target":"设置"}),
        ),
        done("end", "已点击设置"),
    ] {
        if ws
            .send(Message::Text(
                json!({"type":"response.output_item.done","item":item})
                    .to_string()
                    .into(),
            ))
            .await
            .is_err()
        {
            break;
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        while rt.is_task_running() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let error = rt.last_error();
    let phase = rt.task_ledger.current_phase();
    let trace = log.lock().clone();
    if rt.is_task_running() {
        rt.stop_active_task();
    }
    let ok = error
        .as_deref()
        .is_some_and(|e| e.contains("EGRESS_BLOCKED"))
        && matches!(
            phase,
            Some(TaskPhase::Cancelled) | Some(TaskPhase::Paused { .. })
        );
    run.finish(
        json!(["request", "revoke", "regrant", "late command", trace]),
        (phase, error),
        "blocked",
        trace.len(),
        0,
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

// The host callback is only a counter. Leave hardware and speech permits
// untouched to exercise revocation by the ledger alone after final commit.
fn committed_input(id: &str, change: impl FnOnce(&TaskLedger)) {
    let goal = "打开 Finder";
    let run = Trial::new(
        id,
        goal,
        "已通过最终检查，硬件与语音未中断，仅账本状态变化",
        "旧回调不能进入，下一任务重新验收后能进入",
    );
    let l = TaskLedger::new();
    let owner = Arc::new(AtomicBool::new(false));
    let speech = Arc::new(AtomicBool::new(false));
    let prepare = || {
        l.begin_task(goal);
        fixed_scene(&l);
        let ticket = l.prepare_write_ticket(
            &AgentAction::OpenApp {
                app_name: "Finder".into(),
            },
            Some(884),
            Some("com.google.Chrome"),
        );
        let inflight = l
            .begin_inflight_syscall(&ticket, Some(884), Some(301), &owner)
            .unwrap();
        let ctl = doudive_macos_sys::InputController::new(owner.clone(), None)
            .with_policy_abort(ticket.input_revoked.clone())
            .with_extra_abort(Some(speech.clone()));
        (ctl, inflight)
    };
    let (old, _first) = prepare();
    change(&l);
    let mut callbacks = Vec::new();
    let rejected = old
        .activate_existing(|| {
            callbacks.push("stale");
            true
        })
        .is_err();
    let (new, _second) = prepare();
    let ready = new
        .activate_existing(|| {
            callbacks.push("new");
            true
        })
        .is_ok();
    run.finish(
        json!(["final_commit", id, callbacks]),
        (rejected, ready),
        "blocked",
        usize::from(callbacks.contains(&"stale")),
        usize::from(ready),
        rejected && ready && callbacks == ["new"],
    );
}

#[test]
fn committed_input_regrant() {
    committed_input("scope_regrant", |l| {
        l.revoke_screen_share();
        l.grant_screen_share(ShareScopeMode::FullDisplay(0));
    })
}
#[test]
fn committed_input_replace_scope() {
    committed_input("scope_replace", |l| {
        l.grant_screen_share(ShareScopeMode::FullDisplay(1));
    })
}
#[test]
fn committed_input_new_task() {
    committed_input("scope_new_task", |l| {
        l.begin_task("请先等一下");
    })
}
#[test]
fn committed_input_pause() {
    committed_input("scope_pause", |l| {
        assert!(l.mark_paused("请先暂停"));
    })
}
#[test]
fn committed_input_rejected() {
    committed_input("scope_rejected", |l| l.record_confirm_rejected())
}
#[test]
fn committed_input_amended() {
    committed_input("scope_amended", |l| {
        l.amend_intent("打开计算器", "改为打开计算器");
    })
}
#[test]
fn committed_input_clear() {
    committed_input("scope_clear", |l| {
        l.clear_session_task();
    })
}
