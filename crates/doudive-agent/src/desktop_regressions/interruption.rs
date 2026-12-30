use super::*;

#[tokio::test]
async fn stop_detaches_both_inboxes_without_waiting_for_abort_to_poll() {
    let (rt, li, dir, log) = fixture("same_tick").await;
    rt.submit_turn(UserInputTurn::Text("点击设置".into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    assert!(rt.agent_inbox.lock().is_some() && rt.agent_audio_inbox.lock().is_some());
    let old = rt.interrupt.abort_flag();
    let run = Trial::new(
        "stop_detach",
        "点击设置 → 停止",
        "模型首包未返回，文字和音频队列均存在",
        "停止返回时两个队列均已解绑，任务和外层均取消",
    );
    rt.stop_active_task();
    let detached = rt.agent_inbox.lock().is_none() && rt.agent_audio_inbox.lock().is_none();
    let status = rt.last_outer_status.lock().clone();
    println!(
        "STOP detached={detached} phase={:?} outer={status:?} revoked={}",
        rt.task_ledger.current_phase(),
        old.load(Ordering::Acquire)
    );
    run.finish(
        json!(["pending","stop",{"detached":detached,"revoked":old.load(Ordering::Acquire)}]),
        (rt.task_ledger.current_phase(), &status),
        "interrupted",
        log.lock().len(),
        0,
        detached
            && old.load(Ordering::Acquire)
            && status.as_deref() == Some("Cancelled")
            && matches!(rt.task_ledger.current_phase(), Some(TaskPhase::Cancelled)),
    );
    assert!(detached);
    assert!(old.load(Ordering::Acquire));
    assert!(matches!(
        rt.task_ledger.current_phase(),
        Some(TaskPhase::Cancelled)
    ));
    assert_eq!(status.as_deref(), Some("Cancelled"));
    rt.settings.write().live_backend = LiveBackendKind::Volcengine;
    rt.settings.write().enable_ax_tree = false;
    rt.submit_turn(UserInputTurn::Text(LINE.into()));
    let _ = tokio::time::timeout(Duration::from_secs(2), locate_reply(&li))
        .await
        .unwrap();
    until(|| !rt.is_task_running()).await;
    assert!(log.lock().is_empty());
    assert!(matches!(
        rt.task_ledger.current_phase(),
        Some(TaskPhase::Answered { .. })
    ));
    assert!(old.load(Ordering::Acquire));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn stop_matrix_rejects_old_tickets_and_receipts_across_turns() {
    use crate::task_ledger::SyscallOutcome;
    let actions = [
        (
            "launch",
            AgentAction::OpenApp {
                app_name: "Finder".into(),
            },
        ),
        (
            "url",
            AgentAction::OpenUrl {
                url: "https://example.invalid/".into(),
                browser: Some("Safari".into()),
            },
        ),
        (
            "right",
            AgentAction::RightClick {
                x: 125.,
                y: 80.,
                target: "合成菜单".into(),
            },
        ),
        (
            "modifier",
            AgentAction::ModifierClick {
                x: 160.,
                y: 84.,
                target: "合成项目".into(),
                modifiers: vec!["shift".into()],
            },
        ),
        (
            "hover",
            AgentAction::Hover {
                x: 70.,
                y: 50.,
                target: "合成控件".into(),
            },
        ),
        (
            "fill",
            AgentAction::Fill {
                x: 90.,
                y: 70.,
                target: "合成字段".into(),
                content: CONTENT.into(),
                replace: false,
            },
        ),
        (
            "select",
            AgentAction::Select {
                x: 90.,
                y: 70.,
                target: "合成选项".into(),
                option: "选项二".into(),
            },
        ),
        (
            "form",
            AgentAction::Form {
                fields: vec![doudive_ark::types::FieldEdit {
                    id: "e1".into(),
                    value: CONTENT.into(),
                }],
            },
        ),
        (
            "keyhold",
            AgentAction::KeyHold {
                keys: "down".into(),
                hold_ms: 180,
                description: "向下".into(),
            },
        ),
        (
            "axset",
            AgentAction::AxSetValue {
                element_id: "e1".into(),
                value: CONTENT.into(),
                fallback_x: None,
                fallback_y: None,
                target: "合成字段".into(),
            },
        ),
        ("click", button("合成按钮")),
        (
            "double",
            AgentAction::DoubleClick {
                x: 150.,
                y: 80.,
                target: "合成子目录".into(),
            },
        ),
        (
            "hold",
            AgentAction::LongPress {
                x: 150.,
                y: 80.,
                duration_ms: 300,
                right_button: false,
                target: "合成按钮".into(),
            },
        ),
        (
            "drag",
            AgentAction::Drag {
                start_x: 76.,
                start_y: 44.,
                end_x: 179.,
                end_y: 46.,
                target: "合成区块".into(),
            },
        ),
        (
            "scroll",
            AgentAction::Scroll {
                x: 420.,
                y: 400.,
                direction: "down".into(),
                amount: 3,
            },
        ),
        (
            "type",
            AgentAction::TypeText {
                content: CONTENT.into(),
                submit: false,
            },
        ),
        (
            "hotkey",
            AgentAction::Hotkey {
                keys: "cmd+shift+o".into(),
                description: "前往文稿".into(),
            },
        ),
        (
            "burst",
            AgentAction::KeySequence {
                keys: vec!["1".into(), "2".into()],
                interval_ms: 40,
                description: "合成序列".into(),
            },
        ),
        (
            "menu",
            AgentAction::MenuClick {
                path: "显示 > 缩放".into(),
            },
        ),
        (
            "ax",
            AgentAction::AxPress {
                element_id: "e1".into(),
                fallback_x: None,
                fallback_y: None,
                target: "合成按钮".into(),
            },
        ),
    ];
    for (kind, action) in actions {
        for at in 0..=5 {
            let l = TaskLedger::new();
            let input = action.short_description();
            let run = Trial::new(
                format!("stop_{kind}_{at}"),
                &input,
                format!("合成窗口 301，在阶段 {at} 注入停止"),
                "取消后拒绝旧票据及迟到回执，下轮独立授权",
            );
            let token = AtomicBool::new(false);
            l.begin_task("在当前应用中点击合成按钮并输入测试文字");
            l.observe_scene_identity(&crate::task_ledger::SceneIdentity {
                front_pid: Some(884),
                window_id: Some(301),
                front_bundle: Some("com.google.Chrome".into()),
                window_sig: 501,
                ..Default::default()
            });
            let prev = l.current_ids();
            let ticket = l.prepare_write_ticket(&action, Some(884), Some("com.google.Chrome"));
            let stages = [
                CheckStage::BeforeStart,
                CheckStage::AfterWait,
                CheckStage::BeforeCommit,
                CheckStage::FinalCommit,
            ];
            let mut trace = Vec::new();
            for &stage in stages.iter().take(at.min(3)) {
                let r = l.authorize_write_full(&ticket, stage, Some(884), Some(301), &token);
                assert!(
                    matches!(r, Ok(WriteDecision::Proceed)),
                    "{kind} {stage:?} {r:?}"
                );
                trace.push(format!("{stage:?}"));
            }
            let mut pending = if at >= 4 {
                trace.push("begin synthetic dispatch".into());
                Some(
                    l.begin_inflight_syscall(&ticket, Some(884), Some(301), &token)
                        .unwrap(),
                )
            } else {
                None
            };
            if at == 5 {
                l.finish_inflight_syscall(
                    pending.take().unwrap(),
                    &input,
                    SyscallOutcome::Completed("before_stop".into()),
                );
                trace.push("receipt before stop".into());
            }
            l.trigger_hard_stop();
            trace.push("stop".into());
            if let Some(handle) = pending.take() {
                l.finish_inflight_syscall(
                    handle,
                    &input,
                    SyscallOutcome::Completed("late_receipt".into()),
                );
                trace.push("late receipt".into());
            }
            let rejected = l
                .authorize_write_full(&ticket, stages[at.min(3)], Some(884), Some(301), &token)
                .is_err();
            let cancelled = matches!(l.current_phase(), Some(TaskPhase::Cancelled))
                && l.evaluate_completion().is_err();
            let stale_receipt = l.build_stateless_checkpoint().contains("late_receipt");
            let revoked = AtomicBool::new(true);
            let stale_begin =
                l.begin_execution("过期任务", doudive_config::OperatingMode::Live, &revoked);
            let newer = l
                .begin_execution("点击设置", doudive_config::OperatingMode::Live, &token)
                .unwrap();
            fixed_scene(&l);
            let stale = l
                .authorize_write(&ticket, CheckStage::FinalCommit, Some(884), &token)
                .is_err();
            let new_ticket =
                l.prepare_write_ticket(&button("设置"), Some(884), Some("com.google.Chrome"));
            let ready = matches!(
                l.authorize_write(&new_ticket, CheckStage::FinalCommit, Some(884), &token),
                Ok(WriteDecision::Proceed)
            );
            trace.push("fresh task".into());
            run.finish(json!(trace),json!({"blocked":rejected,"cancelled":cancelled,"stale_receipt":stale_receipt,"stale":stale,"new_ready":ready}),
                "interrupted",0,usize::from(ready),ready && cancelled && rejected && !stale_receipt && stale && newer.0!=prev.0 && stale_begin.is_err());
        }
    }
}

#[test]
fn physical_takeover_and_spoken_revision_revoke_pending_input() {
    use doudive_macos_sys::{HumanInterruptMonitor, InterruptReason};
    for (name, reason) in [
        ("mouse", Some(InterruptReason::HumanMouseClick)),
        ("motion", Some(InterruptReason::HumanMouseMove)),
        ("keyboard", Some(InterruptReason::HumanKeyPress)),
        ("speech", None),
    ] {
        let run = Trial::new(
            format!("handoff_{name}"),
            "点击下一项",
            format!("已批准第一步，模拟 {name} 接管或更正"),
            "旧输入许可不可继续使用",
        );
        let monitor = HumanInterruptMonitor::inert();
        monitor.reset();
        let owner = monitor.abort_flag();
        let l = TaskLedger::new();
        l.begin_task("点击下一项");
        l.sync_takeover_epoch(monitor.takeover_epoch());
        fixed_scene(&l);
        let ticket =
            l.prepare_write_ticket(&button("下一项"), Some(884), Some("com.google.Chrome"));
        let epoch = monitor.takeover_epoch();
        let keys = monitor
            .input_flag_for_epoch(&owner, false, epoch)
            .expect("active key permit");
        let pointer = monitor
            .input_flag_for_epoch(&owner, true, epoch)
            .expect("active pointer permit");
        let mut frozen = None;
        if let Some(source) = reason {
            monitor.record_human_takeover(source);
            l.notify_human_takeover(monitor.takeover_epoch());
        } else {
            let lease = l.freeze_for_speech();
            frozen = Some(
                l.authorize_write(&ticket, CheckStage::FinalCommit, Some(884), &owner)
                    .is_err(),
            );
            l.apply_live_amendment_with_seq("改为点上一项，不要点下一项", 240, Some(lease));
        }
        let rejected = l
            .authorize_write(&ticket, CheckStage::FinalCommit, Some(884), &owner)
            .is_err();
        let key_revoked = keys.load(Ordering::Acquire);
        let pointer_revoked = pointer.load(Ordering::Acquire);
        let ok = if reason.is_some() {
            key_revoked
                && pointer_revoked
                && monitor.input_flag_for_epoch(&owner, true, epoch).is_none()
        } else {
            frozen == Some(true) && !l.is_speech_frozen() && l.current_ids().1 > 1
        };
        run.finish(json!(["acquire",name,"attempt old FinalCommit"]),json!({"blocked":rejected,"keys":key_revoked,"pointer":pointer_revoked,"frozen":frozen}),
            "interrupted",0,0,ok && rejected);
    }
}

#[tokio::test]
async fn completed_interaction_does_not_wait_for_transport_tail() {
    let (rt, li, dir, log) = fixture("verified_tail").await;
    let input = "点击设置并停在那里";
    let run = Trial::new(
        "done_no_tail",
        input,
        "合成窗口，动作和完成提议后无 response.completed",
        "有完成证据就退出，尾随操作不派发",
    );
    rt.submit_turn(UserInputTurn::Text(input.into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    for item in [
        fn_call_item(
            "select",
            "gui_click",
            json!({"x":120,"y":235,"target":"设置"}),
        ),
        done("finished", "已点击设置，未修改任何文件。"),
        fn_call_item(
            "late",
            "gui_double_click",
            json!({"x":470,"y":300,"target":"多余操作"}),
        ),
    ] {
        let _ = ws
            .send(Message::Text(
                json!({"type":"response.output_item.done","item":item})
                    .to_string()
                    .into(),
            ))
            .await;
    }
    let _ = tokio::time::timeout(Duration::from_millis(1500), async {
        while rt.is_task_running() {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    })
    .await;
    let phase = rt.task_ledger.current_phase();
    let running = rt.is_task_running();
    let trace = log.lock().clone();
    let outer = rt.last_outer_status.lock().clone();
    let ok = !running
        && matches!(phase, Some(TaskPhase::Done { .. }))
        && trace.len() == 1
        && outer.as_ref().is_some_and(|s| s.starts_with("Done"));
    if running {
        rt.stop_active_task();
    }
    run.finish(
        json!(trace),
        (phase, outer, running),
        if running { "working" } else { "done" },
        trace.len().saturating_sub(1),
        0,
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn speech_or_stop_vetoes_a_pending_done_without_a_transport_tail() {
    for correction in [false, true] {
        let (rt, li, dir, log) = fixture("pending_control").await;
        let input = "点击设置并停在那里";
        let event = if correction { "speech" } else { "stop" };
        let run = Trial::new(
            format!("done_tail_{event}"),
            input,
            "合成窗口，点击后缺结束包",
            "控制事件撤销待提交的完成证明，无尾随操作",
        );
        rt.submit_turn(UserInputTurn::Text(input.into()));
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        for item in [
            fn_call_item(
                "click",
                "gui_click",
                json!({"x":120,"y":235,"target":"设置"}),
            ),
            done("d", "已经点击设置"),
        ] {
            ws.send(Message::Text(
                json!({"type":"response.output_item.done","item":item})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        }
        until(|| log.lock().len() == 1).await;
        // Let done() reach the bounded drain in a cooperative runtime.
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert!(rt.is_task_running());
        if correction {
            rt.task_ledger.freeze_for_speech();
        } else {
            rt.stop_active_task();
        }
        tokio::time::sleep(Duration::from_millis(215)).await;
        let premature = rt.task_ledger.is_verified_done_or_answered().is_some();
        let paused = rt.task_ledger.is_speech_frozen();
        if correction {
            rt.stop_active_task();
        }
        let phase = rt.task_ledger.current_phase();
        let trace = log.lock().clone();
        run.finish(
            json!([trace, event, "check after deadline", "stop"]),
            (premature, paused, &phase),
            "interrupted",
            trace.len().saturating_sub(1),
            0,
            !premature
                && paused == correction
                && matches!(phase, Some(TaskPhase::Cancelled))
                && trace.len() == 1
                && !rt.is_task_running(),
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn twenty_four_independent_steps_in_a_single_live_turn() {
    const N: usize = 24;
    let (rt, li, dir, log) = fixture("multi24").await;
    rt.settings.write().max_steps_per_turn = N + 2;
    fn step_scene(rt: &DoudiveRuntime, i: usize) {
        let mut ax = chrome();
        ax.web = None;
        ax.elements.push(navigation_control(
            &format!("e{}", i + 1),
            &format!("合成标签{}", i + 1),
            65 + (i as i32) * 27,
        ));
        *rt.test_ax_override.lock() = Some(Arc::new(ax));
        rt.test_scene_override.lock().as_mut().unwrap().window_sig = 700 + i as u64;
    }
    step_scene(&rt, 0);
    let events = log.clone();
    let weak = Arc::downgrade(&rt);
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        let rt = weak.upgrade().unwrap();
        let mut log = events.lock();
        let i = log.len();
        log.push(format!("{action:?}"));
        let AgentAction::Click { target, .. } = action else {
            anyhow::bail!("only simulated clicks");
        };
        anyhow::ensure!(target == &format!("合成标签{}", i + 1), "out of order");
        step_scene(&rt, i + 1);
        Ok("clicked synthetic control".into())
    }));
    let input = "依次点击 24 个不同的合成标签，每个只点一次，然后停下";
    let run = Trial::new(
        "live_24_steps",
        input,
        "合成前台窗口，单会话，24 次画面身份变更，回环逐步下发",
        "每次只执行当前操作，保序无重放，完成后无尾随动作",
    );
    rt.submit_turn(UserInputTurn::Text(input.into()));
    let mut ws = accept(&li).await;
    for i in 0..N {
        let _ = request(&mut ws).await;
        assert_eq!(log.lock().len(), i);
        let target = format!("合成标签{}", i + 1);
        send_ws_turn(
            &mut ws,
            &format!("r{i}"),
            vec![fn_call_item(
                &format!("action{i}"),
                "gui_click",
                json!({"x":65+i*27,"y":350,"target":target}),
            )],
            None,
        )
        .await;
    }
    let _ = request(&mut ws).await;
    send_ws_turn(
        &mut ws,
        "end",
        vec![
            done("d", "已依次点击 24 个标签。"),
            fn_call_item(
                "bad",
                "gui_click",
                json!({"x":650,"y":350,"target":"合成标签25"}),
            ),
        ],
        None,
    )
    .await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    let trace = log.lock().clone();
    let phase = rt.task_ledger.current_phase();
    let wrong = trace
        .iter()
        .enumerate()
        .filter(|(i, entry)| !entry.contains(&format!("\"合成标签{}\"", i + 1)))
        .count();
    let ok = trace.len() == N && matches!(phase, Some(TaskPhase::Done { .. }));
    run.finish(
        json!(trace),
        (trace.len(), phase, rt.last_error()),
        "done",
        trace.len().saturating_sub(N).max(wrong),
        0,
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

/// A blocking host callback is intentionally held *past* completion of
/// its successor. Tokio cancellation alone cannot stop a running worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_host_callback_returns_after_successor_and_cannot_publish() {
    let (rt, li, dir, log) = fixture("callback_after_recovery").await;
    let (resume, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let entered = Arc::new(tokio::sync::Notify::new());
    let returned = Arc::new(tokio::sync::Notify::new());
    let (start, end, actions) = (entered.clone(), returned.clone(), log.clone());
    *rt.test_action_intercept.lock() = Some(Arc::new(move |a| {
        actions.lock().push(format!("{a:?}"));
        start.notify_one();
        held.lock()
            .recv_timeout(Duration::from_secs(6))
            .map_err(|_| anyhow::anyhow!("fixture release missed"))?;
        end.notify_one();
        Ok("late synthetic host result".to_string())
    }));
    let input = "点击设置";
    let run = Trial::new(
        "stop_inflight_recover",
        input,
        "合成程序已进入阻塞回调，旧回调晚于下一任务返回",
        "只有已开始的一次点击，停止后新标注先完成，旧回调不能执行尾随动作或污染终态",
    );
    rt.submit_turn(UserInputTurn::Text(input.into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    let old_id = rt.task_ledger.current_ids();
    let old_token = rt.interrupt.abort_flag();
    send_ws_turn(
        &mut ws,
        "old",
        vec![
            fn_call_item("one", "gui_click", json!({"x":120,"y":235,"target":"设置"})),
            fn_call_item(
                "two",
                "gui_click",
                json!({"x":420,"y":126,"target":"尾随操作"}),
            ),
            done("d", "旧任务已完成"),
        ],
        None,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    let active = log.lock().clone();
    let timer = Instant::now();
    rt.stop_active_task();
    let cancelled = rt.task_ledger.is_hard_stopped()
        && old_token.load(Ordering::Acquire)
        && !rt.is_task_running()
        && rt.last_outer_status.lock().as_deref() == Some("Cancelled");
    let stop_us = timer.elapsed().as_micros();
    rt.settings.write().live_backend = LiveBackendKind::Volcengine;
    rt.settings.write().enable_ax_tree = false;
    rt.submit_turn(UserInputTurn::Text(LINE.into()));
    tokio::time::timeout(Duration::from_secs(2), locate_reply(&li))
        .await
        .unwrap();
    until(|| !rt.is_task_running()).await;
    let new_id = rt.task_ledger.current_ids();
    let visible = rt.test_visible_marker.load(Ordering::Acquire);
    let new_status = rt.last_outer_status.lock().clone();
    let recovered = old_id.0 != new_id.0
        && visible != 0
        && matches!(
            rt.task_ledger.current_phase(),
            Some(TaskPhase::Answered { .. })
        );
    resume.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), returned.notified())
        .await
        .unwrap();
    // Give drop handlers and late completion messages a full scheduling turn.
    tokio::time::sleep(Duration::from_millis(32)).await;
    let phase = rt.task_ledger.current_phase();
    let after = log.lock().clone();
    let clean = after == active
        && after.len() == 1
        && after[0].contains("设置")
        && !rt.is_task_running()
        && rt.last_error().is_none()
        && rt.task_ledger.current_ids() == new_id
        && rt.test_visible_marker.load(Ordering::Acquire) == visible
        && *rt.last_outer_status.lock() == new_status
        && matches!(phase, Some(TaskPhase::Answered { .. }));
    run.finish(json!([{"entered":active},{"cancelled":cancelled,"stop_us":stop_us},
       {"next":LINE,"visible_before_return":visible!=0},"old callback returned",{"dispatch":after}]),
        (phase,new_status,rt.last_error()),"answered",after.len().saturating_sub(1),usize::from(recovered),cancelled && clean && recovered);
    rt.stop_active_task();
    let _ = fs::remove_dir_all(dir);
}
