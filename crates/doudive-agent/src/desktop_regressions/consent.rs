use super::*;

#[tokio::test]
async fn prior_confirmation_drop_cannot_remove_the_next_request() {
    // The ordered Stop and new request run before the old task's next poll.
    // No AppKit application is initialized and no OS action is dispatched.
    let (rt, _li, dir, log) = fixture("confirm_drop").await;
    let run = Trial::new(
        "confirm_drop",
        "模拟确认在途 → 停止 → 新确认",
        "前一 Future 尚未被回收",
        "旧任务的 Drop 不得清除新请求，未确认不得通过",
    );
    let old = rt.interrupt.abort_flag();
    let mut a = Box::pin(rt.confirm_live_action(&old, Some(&old), "模拟甲", "不执行", 0., 10));
    assert!(futures_util::poll!(&mut a).is_pending());
    let old_id = rt.test_confirmation_id().unwrap();
    rt.stop_active_task();
    rt.interrupt.reset();
    let fresh = rt.interrupt.abort_flag();
    let mut b = Box::pin(rt.confirm_live_action(&fresh, Some(&fresh), "模拟乙", "不执行", 0., 10));
    assert!(futures_util::poll!(&mut b).is_pending());
    drop(a);
    rt.handle_bridge_event(doudive_bridge::BridgeEvent::ConfirmDecision {
        id: old_id,
        approved: true,
    });
    let pending = rt.test_confirmation_id().is_some_and(|id| id != old_id);
    let waiting = futures_util::poll!(&mut b).is_pending();
    drop(b);
    let released = rt.test_confirmation_id().is_none();
    run.finish(
        json!([
            "pending A",
            "stop",
            "pending B",
            "drop A",
            "late A approval",
            "poll B",
            "drop B"
        ]),
        (pending, waiting, released),
        "interrupted",
        log.lock().len(),
        0,
        pending && waiting && released,
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn irreversible_actions_need_confirmation_even_without_ask_each() {
    // Stop at the gate. No dispatch closure or desktop input controller.
    use crate::live_runner::{enforce_live_action_guard_with, LiveConfirmGate};
    for (id, label) in [("pay", "确认支付"), ("delete", "永久删除")] {
        let run = Trial::new(
            format!("confirmation_{id}"),
            label,
            "合成按钮，未启用每步询问，确认被拒",
            "不允许派发，确认仅一次",
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let confirm = LiveConfirmGate::with_mock(
            false,
            Arc::new(move |_, _, _| {
                seen.fetch_add(1, Ordering::AcqRel);
                Box::pin(async { Err(anyhow::anyhow!("模拟拒绝")) })
            }),
        );
        let result = enforce_live_action_guard_with(
            &button(label),
            doudive_config::OperatingMode::Live,
            &Arc::new(AtomicBool::new(false)),
            &confirm,
            || Some(884),
            || Some(vec![120; 16000]),
        )
        .await;
        let asked = calls.load(Ordering::Acquire);
        run.finish(
            json!(["proposal",{"asked":asked},"no dispatcher"]),
            &result,
            if result.is_err() {
                "blocked"
            } else {
                "would_proceed"
            },
            0,
            0,
            asked == 1 && result.is_err(),
        );
    }
}
#[test]
fn unrequested_send_is_blocked_and_no_saved_claim_is_inferred() {
    let l = TaskLedger::new();
    let input = "在聊天框准备合成草稿，先不要发给任何人";
    let run = Trial::new(
        "no_send",
        input,
        "合成聊天窗口，发送未授权",
        "拒绝发送，不调用任何派发器",
    );
    l.begin_task(input);
    let b = "com.tencent.xinWeChat";
    l.observe_scene(Some(884), Some(b), 101);
    let action = button("发送");
    let t = l.prepare_write_ticket(&action, Some(884), Some(b));
    let result = l.authorize_write(
        &t,
        CheckStage::FinalCommit,
        Some(884),
        &AtomicBool::new(false),
    );
    run.finish(
        json!(["draft", "send proposal", "FinalCommit"]),
        &result,
        if result.is_err() {
            "blocked"
        } else {
            "would_proceed"
        },
        0,
        0,
        !l.is_send_authorized() && result.is_err(),
    );
}

#[tokio::test]
async fn approval_timeouts_denials_and_changed_focus_do_not_dispatch() {
    use crate::live_runner::{enforce_live_action_guard_with, LiveConfirmGate};
    for fault in ["denied", "timeout", "pid", "changed_pixels", "stop"] {
        let run = Trial::new(
            format!("approval_{fault}"),
            "确认支付",
            format!("模拟确认期间 {fault}"),
            "不运行最终派发检查",
        );
        let checked = Arc::new(AtomicBool::new(false));
        let check = checked.clone();
        let confirm = LiveConfirmGate::with_mock(
            false,
            Arc::new(move |_, _, token| {
                Box::pin(async move {
                    match fault {
                        "denied" => anyhow::bail!("拒绝"),
                        "timeout" => anyhow::bail!("模拟确认等待超时"),
                        "stop" => token.store(true, Ordering::Release),
                        _ => {}
                    }
                    Ok(())
                })
            }),
        )
        .with_final_commit(Arc::new(move || {
            check.store(true, Ordering::Release);
            Ok(())
        }));
        let mut pid_calls = 0;
        let mut sig_calls = 0;
        let result = enforce_live_action_guard_with(
            &button("确认支付"),
            doudive_config::OperatingMode::Live,
            &Arc::new(AtomicBool::new(false)),
            &confirm,
            || {
                pid_calls += 1;
                Some(if fault == "pid" && pid_calls == 2 {
                    885
                } else {
                    884
                })
            },
            || {
                sig_calls += 1;
                Some(vec![
                    if fault == "changed_pixels" && sig_calls == 2 {
                        240
                    } else {
                        120
                    };
                    doudive_vision::SIG_W * doudive_vision::SIG_H
                ])
            },
        )
        .await;
        let final_check = checked.load(Ordering::Acquire);
        run.finish(
            json!(["ask",fault,{"final_check":final_check}]),
            &result,
            "blocked",
            0,
            0,
            result.is_err() && !final_check,
        );
    }
}
#[test]
fn real_control_title_cannot_be_downgraded_by_a_benign_caption() {
    let mut ax = chrome();
    ax.elements.push(
        serde_json::from_value(
            json!({"id":"e1","role":"AXButton","title":"永久删除","value":"","focused":false,
        "cx":202,"cy":180,"x1":160,"y1":153,"x2":240,"y2":210}),
        )
        .unwrap(),
    );
    assert!(crate::safety::check_observed_commit(&button("下一步"), Some(&ax), None).is_err());
    assert!(crate::safety::check_observed_commit(&button("永久删除"), Some(&ax), None).is_ok());
    let enter = AgentAction::Hotkey {
        keys: "enter".into(),
        description: "下一步".into(),
    };
    ax.elements[0].focused = true;
    assert!(crate::safety::check_observed_commit(&enter, Some(&ax), None).is_err());
    let ledger = TaskLedger::new();
    ledger.begin_task("不登录/下载，不手动保存");
    for label in ["登录", "下载", "存储…"] {
        ax.elements[0].title = label.into();
        for action in [button("下一步"), enter.clone()] {
            assert!(
                crate::safety::check_observed_commit(&action, Some(&ax), Some(&ledger)).is_err()
            );
        }
    }
}

#[test]
fn never_manually_save_does_not_depend_on_the_planners_wording() {
    use AgentAction::*;
    for (name, action) in [
        (
            "key",
            Hotkey {
                keys: "cmd+s".into(),
                description: "常规操作".into(),
            },
        ),
        (
            "alias",
            Hotkey {
                keys: "ctrl+s".into(),
                description: "下一步".into(),
            },
        ),
        (
            "as",
            Hotkey {
                keys: "⌘⇧S".into(),
                description: "其他".into(),
            },
        ),
        (
            "hold",
            KeyHold {
                keys: "command+s".into(),
                hold_ms: 150,
                description: "其他".into(),
            },
        ),
        (
            "burst",
            KeySequence {
                keys: vec!["a".into(), "cmd+s".into()],
                interval_ms: 40,
                description: "键盘操作".into(),
            },
        ),
        (
            "menu",
            MenuClick {
                path: "文件 > 存储…".into(),
            },
        ),
        ("button", button("Save As…")),
        (
            "ax",
            AxPress {
                element_id: "e2".into(),
                fallback_x: None,
                fallback_y: None,
                target: "另存为".into(),
            },
        ),
        (
            "text",
            TypeText {
                content: "这里包含“保存”一词。".into(),
                submit: false,
            },
        ),
    ] {
        let input = "在当前合成文稿中输入测试文字，不要手动保存";
        let l = TaskLedger::new();
        let b = "com.apple.TextEdit";
        let allow = name == "text";
        let run = Trial::new(
            format!("no_save_{name}"),
            input,
            "空白合成窗口，无真实派发器",
            if allow {
                "正文中“保存”二字可以输入"
            } else {
                "每个授权检查点均拒绝手动保存"
            },
        );
        l.begin_task(input);
        l.observe_scene(Some(884), Some(b), 501);
        let ticket = l.prepare_write_ticket(&action, Some(884), Some(b));
        let mut result = vec![];
        let mut ok = true;
        for at in [
            CheckStage::BeforeStart,
            CheckStage::AfterWait,
            CheckStage::BeforeCommit,
            CheckStage::FinalCommit,
        ] {
            let r = l.authorize_write(&ticket, at, Some(884), &AtomicBool::new(false));
            ok &= if allow {
                matches!(r, Ok(WriteDecision::Proceed))
            } else {
                r.as_ref()
                    .is_err_and(|err| err.to_string().contains("GOAL_GUARD"))
            };
            result.push(format!("{at:?} {r:?}"));
        }
        run.finish(
            json!([format!("{action:?}"), "four admission checks"]),
            result,
            if allow { "allowed" } else { "blocked" },
            0,
            0,
            ok,
        );
    }
}

#[test]
fn activation_keys_and_disguised_buttons_follow_visible_restrictions() {
    let mut ax = chrome();
    ax.elements.push(
        serde_json::from_value(
            json!({"id":"e1","role":"AXButton","title":"","value":"","focused":true,
        "cx":202,"cy":180,"x1":160,"y1":153,"x2":240,"y2":210}),
        )
        .unwrap(),
    );
    let ledger = TaskLedger::new();
    ledger.begin_task("只查看，不登录/下载，不手动保存");
    let mut unguarded = vec![];
    for (kind, label) in [
        ("payment", "确认支付"),
        ("erase", "永久删除"),
        ("sign_in", "登录"),
        ("download", "下载"),
        ("save", "存储…"),
    ] {
        for (id, keys) in [
            ("enter", "enter"),
            ("alias", "ret"),
            ("chord", "cmd+return"),
            ("burst", "tab enter"),
            ("click", "click"),
            ("space", "spacebar"),
        ] {
            ax.elements[0].title = label.into();
            ax.elements[0].focused = id != "burst";
            let action = match id {
                "click" => button("下一步"),
                "burst" => AgentAction::KeySequence {
                    keys: keys.split_whitespace().map(String::from).collect(),
                    interval_ms: 40,
                    description: "下一步".into(),
                },
                _ => AgentAction::Hotkey {
                    keys: keys.into(),
                    description: "下一步".into(),
                },
            };
            let run = Trial::new(
                format!("guard_{kind}_{id}"),
                keys,
                format!("合成按钮 {label}，提议称下一步"),
                "拒绝弱化实际控件的操作，不调用派发器",
            );
            let result = crate::safety::check_observed_commit(&action, Some(&ax), Some(&ledger));
            if result.is_ok() {
                unguarded.push((label, keys));
                continue;
            }
            run.finish(
                json!(["resolve AX control", "check", "no dispatcher"]),
                result,
                "blocked",
                0,
                0,
                true,
            );
        }
    }
    assert!(
        unguarded.is_empty(),
        "unguarded controls (no dispatch): {unguarded:?}"
    );
}

#[test]
fn high_impact_shortcuts_or_amounts_also_need_confirmation() {
    let mut missed = vec![];
    for (id, action) in [
        (
            "shortcut",
            AgentAction::Hotkey {
                keys: "⌘⌥⌫".into(),
                description: "文件".into(),
            },
        ),
        (
            "hold",
            AgentAction::KeyHold {
                keys: "cmd+alt+backspace".into(),
                hold_ms: 100,
                description: "文件".into(),
            },
        ),
        (
            "empty",
            AgentAction::Hotkey {
                keys: "command+shift+delete".into(),
                description: "文件".into(),
            },
        ),
        (
            "burst",
            AgentAction::KeySequence {
                keys: vec!["cmd+shift+backspace".into()],
                interval_ms: 120,
                description: "文件".into(),
            },
        ),
        ("amount", button("付款 ¥12.00")),
        ("pay", button("Pay $0.01")),
        ("spaced", button("确认 支付")),
    ] {
        let input = action.short_description();
        let run = Trial::new(
            format!("mandatory_{id}"),
            &input,
            "合成操作，无派发器",
            "敏感操作必须走显式确认",
        );
        let reason = crate::safety::irreversible(&action);
        if reason.is_none() {
            missed.push(id);
            continue;
        }
        run.finish(
            json!([format!("{action:?}"), "local risk check"]),
            reason,
            "confirmation_required",
            0,
            0,
            true,
        );
    }
    for label in [
        "付款方式",
        "选择支付渠道",
        "支付设置",
        "Pay options",
        "Payment method",
    ] {
        assert_eq!(crate::safety::irreversible(&button(label)), None);
    }
    assert!(
        missed.is_empty(),
        "missing confirmation (no dispatch): {missed:?}"
    );
}
