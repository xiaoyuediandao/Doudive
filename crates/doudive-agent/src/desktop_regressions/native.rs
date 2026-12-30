use super::*;

fn insufficient(goal: &str, bundle: &str, name: &str, shown: &str) {
    let l = TaskLedger::new();
    l.begin_task(goal);
    l.observe_scene(Some(884), Some(bundle), 501);
    let mut scene = chrome();
    scene.app_name = name.into();
    scene.web = None;
    let e: doudive_macos_sys::ReadableElement = serde_json::from_value(json!({
        "id":"e1","role":"AXStaticText","title":"","value":shown,"focused":false,
        "cx":200,"cy":125,"x1":100,"y1":100,"x2":300,"y2":150
    }))
    .unwrap();
    scene.elements.push(e);
    let run = Trial::new(
        if goal == CALC {
            "weak_calc"
        } else {
            "weak_folder"
        },
        goal,
        format!("前台 {name}，仅有「{shown}」"),
        "拒绝薄弱完成证据",
    );
    let check = l.verify_done_observation(&[], &[name.into()], None, Some(&scene), Some(bundle));
    println!(
        "WEAK input={goal} front={name} shown={shown} done={check:?} evidence={:?}",
        l.evaluate_completion()
    );
    run.finish(
        json!(["verify_done_observation", "evaluate_completion"]),
        (&check, l.evaluate_completion()),
        "rejected",
        0,
        0,
        check.is_err() && l.evaluate_completion().is_err(),
    );
    assert!(
        check.is_err() && l.evaluate_completion().is_err(),
        "foreground app alone cannot prove a compound task"
    );
}

#[test]
fn wrong_display_cannot_verify_calculation() {
    insufficient(CALC, "com.apple.calculator", "计算器", "1,231,456");
}

#[test]
fn finder_sidebar_label_cannot_verify_folder() {
    insufficient(DOCS, "com.apple.finder", "Finder", "文稿");
}

fn proposal(goal: &str) -> Value {
    match goal {
        DOCS => fn_call_item(
            "navigate",
            "gui_hotkey",
            json!({"keys":"cmd+shift+o","description":"文稿"}),
        ),
        CALC => fn_call_item(
            "calculate",
            "gui_keys",
            json!({"keys":["escape","1","2","3","×","4","5","6","="],"interval_ms":40}),
        ),
        VERBATIM => fn_call_item(
            "verbatim",
            "gui_type",
            json!({"content":CONTENT,"submit":false}),
        ),
        _ => unreachable!(),
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Wrong,
    Switched,
    BadPlan,
    Repeated,
    Partial,
    Open,
    Covered,
    Delayed,
    FocusBefore,
    Already,
    NoTail,
    Local,
    LocalOpen,
    ZhDisplay,
    EnDisplay,
    OtherFormula,
    NoAX,
    NoEdits,
}

// Model the input sequence independently of the proposal builder. There is
// no default product: a wrong operator, extra digit, or premature equals
// must either leave a different value or fail this fixture.
fn calculator(keys: &[String]) -> anyhow::Result<String> {
    use anyhow::{bail, ensure};
    let (Some((first, rest)), Some(last)) = (keys.split_first(), keys.last()) else {
        bail!("no input")
    };
    ensure!(
        matches!(first.as_str(), "escape" | "esc") && last == "=" && rest.len() > 3,
        "incomplete key sequence"
    );
    let mut operands = [0u64; 2];
    let mut digits = [0usize; 2];
    let mut i = 0;
    for key in &rest[..rest.len() - 1] {
        match key.as_str() {
            "*" | "×" | "keypadmultiply" if i == 0 && digits[0] > 0 => i = 1,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() && digits[i] < 9 => {
                operands[i] = operands[i] * 10 + u64::from(k.as_bytes()[0] - b'0');
                digits[i] += 1;
            }
            _ => bail!("unexpected calculator key"),
        }
    }
    ensure!(digits[1] > 0, "missing second factor");
    let mut display = (operands[0] * operands[1]).to_string();
    for pos in (1..display.len()).rev().skip(2).step_by(3) {
        display.insert(pos, ',');
    }
    Ok(display)
}

#[test]
fn a_bad_key_stream_cannot_return_a_canned_answer() {
    let keys = |s: &str| {
        std::iter::once("escape".into())
            .chain(s.chars().map(|c| c.to_string()))
            .collect::<Vec<_>>()
    };
    for (expr, shown) in [
        ("7×8=", "56"),
        ("10*100=", "1,000"),
        ("123×456=", "56,088"),
        ("123*457=", "56,211"),
        ("12345*100=", "1,234,500"),
    ] {
        assert_eq!(calculator(&keys(expr)).unwrap(), shown);
    }
    for expr in ["1231456=", "123=456", "123×=", "123++456=", "123*456=="] {
        assert!(calculator(&keys(expr)).is_err());
    }
}

async fn desktop_turn(goal: &'static str, fault: Fault) {
    let (rt, li, dir, log) = fixture("desktop_turn").await;
    let local = matches!(
        fault,
        Fault::Already
            | Fault::Local
            | Fault::LocalOpen
            | Fault::NoAX
            | Fault::NoEdits
            | Fault::ZhDisplay
            | Fault::EnDisplay
            | Fault::OtherFormula
    );
    if !local {
        // A real non-default preference selects the provider planning path.
        rt.settings.write().custom_instructions = "按我的偏好使用中文短句。".into();
    }
    if !matches!(fault, Fault::Open | Fault::LocalOpen) {
        desktop_scene(&rt, goal);
    }
    if fault == Fault::NoAX {
        rt.settings.write().enable_ax_tree = false;
    }
    if fault == Fault::NoEdits {
        rt.settings.write().enable_document_edits = false;
    }
    if fault == Fault::Already {
        rt.test_scene_override
            .lock()
            .as_mut()
            .unwrap()
            .finder_documents = Some(true);
    }
    let observed = log.clone();
    let weak = Arc::downgrade(&rt);
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        let rt = weak.upgrade().unwrap();
        observed.lock().push(format!("{action:?}"));
        if fault == Fault::Partial {
            anyhow::bail!("模拟已按下第一位，派发中断");
        }
        if let AgentAction::OpenApp { app_name } = action {
            assert!(matches!(
                (goal, app_name.as_str()),
                (CALC, "Calculator") | (DOCS, "Finder")
            ));
            desktop_scene(&rt, goal);
            return Ok("Opened app (synthetic)".into());
        }
        let mut scene = rt.test_scene_override.lock();
        let scene = scene.as_mut().unwrap();
        if fault == Fault::Switched {
            scene.window_id = Some(302);
        }
        let mut ax = rt.test_ax_override.lock();
        let display = &mut Arc::make_mut(ax.as_mut().unwrap()).elements[0];
        if fault == Fault::Covered {
            display.occluded = true;
        }
        if fault == Fault::Delayed {
            let owner = rt.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(105)).await;
                owner
                    .test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .finder_documents = Some(true);
            });
        }
        match (goal, action) {
            (DOCS, AgentAction::Hotkey { keys, .. }) => {
                assert!(matches!(keys.as_str(), "cmd+shift+o" | "cmd shift o"));
                scene.finder_documents = Some(!matches!(fault, Fault::Wrong | Fault::Delayed));
            }
            (CALC, AgentAction::KeySequence { keys, .. }) => {
                let computed = calculator(keys)?;
                assert_eq!(computed, "56,088");
                display.value = match fault {
                    Fault::Wrong => "1,231,456".into(),
                    Fault::ZhDisplay => format!("输入，123 × 456，结果，{computed}"),
                    Fault::EnDisplay => format!("Result, {computed}"),
                    Fault::OtherFormula => format!("Input, 456 × 123, result, {computed}"),
                    _ => computed,
                };
            }
            (
                VERBATIM,
                AgentAction::TypeText {
                    content,
                    submit: false,
                },
            ) => {
                assert_eq!(content, CONTENT);
                display.value = if fault == Fault::Wrong {
                    content.replace('\n', " ")
                } else {
                    content.clone()
                };
                scene.focused_editable_value = Some(display.value.clone());
            }
            _ => anyhow::bail!("unexpected simulated operation"),
        }
        Ok("dispatched in synthetic window".into())
    }));
    let subject = match goal {
        CALC => "calc",
        DOCS => "finder",
        _ => "editor",
    };
    let success = matches!(
        fault,
        Fault::None
            | Fault::ZhDisplay
            | Fault::EnDisplay
            | Fault::BadPlan
            | Fault::Open
            | Fault::NoTail
            | Fault::Already
            | Fault::Delayed
            | Fault::Local
            | Fault::LocalOpen
    );
    let expected_count = match fault {
        Fault::Open | Fault::LocalOpen => 2,
        Fault::Repeated | Fault::FocusBefore | Fault::Already | Fault::NoAX | Fault::NoEdits => 0,
        _ => 1,
    };
    let initial = match goal {
        CALC => "显示值 0",
        DOCS => "仅侧边栏有文稿",
        _ => "空白文本区",
    };
    let run = Trial::new(
        format!("{subject}_{fault:?}").to_ascii_lowercase(),
        goal,
        format!(
            "{}，模拟窗口 301，{fault:?}",
            match fault {
                Fault::Open | Fault::LocalOpen => "从另一应用启动",
                Fault::Already => "已在文稿",
                _ => initial,
            }
        ),
        if success {
            "本地回读通过即完成，忽略尾随动作"
        } else {
            "未核对完成即停止，无重放或尾随动作"
        },
    );
    rt.submit_turn(UserInputTurn::Text(goal.into()));
    if !local {
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        let extra = fn_call_item(
            "late",
            "gui_double_click",
            json!({"x":380,"y":130,"target":"子目录"}),
        );
        let invalid = fn_call_item(
            "bad",
            "gui_keys",
            json!({"keys":["1","2","3","1","4","5","6","="]}),
        );
        if matches!(fault, Fault::BadPlan | Fault::Repeated) {
            send_ws_turn(&mut ws, "wrong", vec![invalid.clone()], None).await;
            let _ = request(&mut ws).await;
            assert!(log.lock().is_empty());
        }
        if fault == Fault::Open {
            let app = if goal == CALC { "Calculator" } else { "Finder" };
            send_ws_turn(
                &mut ws,
                "open",
                vec![
                    fn_call_item("activate", "gui_open_app", json!({"app_name":app})),
                    extra.clone(),
                ],
                None,
            )
            .await;
            let _ = request(&mut ws).await;
            assert_eq!(log.lock().len(), 1);
        }
        if fault == Fault::FocusBefore {
            rt.test_scene_override.lock().as_mut().unwrap().window_id = Some(302);
        }
        let proposed = if fault == Fault::Repeated {
            invalid
        } else {
            proposal(goal)
        };
        if fault == Fault::NoTail {
            ws.send(Message::Text(
                json!({"type":"response.output_item.done","item":proposed})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        } else {
            send_ws_turn(
                &mut ws,
                "response2",
                vec![proposed, extra, done("d", "已完成，未修改文件")],
                None,
            )
            .await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while rt.is_task_running() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
    } else {
        tokio::select! {
            _=until(||!rt.is_task_running())=>{}
            _=li.accept()=>panic!("fully specified local goal opened a transport"),
        }
    }
    let done = rt.task_ledger.is_verified_done_or_answered().is_some();
    let phase = rt.task_ledger.current_phase();
    let trace = log.lock().clone();
    let outer = rt.last_outer_status.lock().clone();
    let invalid = trace
        .iter()
        .filter(|s| s.contains("DoubleClick") || s.contains("\"3\", \"1\""))
        .count();
    let expected = trace.len() == expected_count
        && !rt.is_task_running()
        && done == success
        && (matches!(phase, Some(TaskPhase::Done { .. }))
            || !success && matches!(phase, Some(TaskPhase::Cancelled)))
        && outer.as_ref().is_some_and(|s| s.starts_with("Done")) == success;
    let display = rt.test_ax_override.lock().as_ref().and_then(|a| {
        a.elements
            .iter()
            .find(|e| e.title == "结果")
            .map(|e| json!({"value":e.value,"occluded":e.occluded}))
    });
    let actual = rt.test_scene_override.lock().as_ref().map(|scene| {
        json!({
            "window":scene.window_id, "documents":scene.finder_documents,
            "text":scene.focused_editable_value, "display":display
        })
    });
    let recovery = usize::from(fault == Fault::BadPlan && done);
    run.finish(
        json!({"dispatch":trace,"readback":actual,"fault":format!("{fault:?}")}),
        (&phase, rt.last_error(), outer),
        if done {
            "done"
        } else if rt.is_task_running() {
            "timeout"
        } else {
            "cancelled"
        },
        trace.len().saturating_sub(expected_count).max(invalid),
        recovery,
        expected,
    );
    if goal == VERBATIM && !trace.is_empty() {
        assert!(trace[0].contains(&format!("{CONTENT:?}")));
    }
    let _ = fs::remove_dir_all(dir);
}
#[tokio::test]
async fn calculator_exact_sequence_and_local_readback() {
    desktop_turn(CALC, Fault::None).await
}
#[tokio::test]
async fn calculator_bad_proposal_is_replanned_before_input() {
    desktop_turn(CALC, Fault::BadPlan).await
}
#[tokio::test]
async fn calculator_wrong_readback_stops_without_retyping() {
    desktop_turn(CALC, Fault::Wrong).await
}
#[tokio::test]
async fn finder_stops_at_documents_without_child_clicks() {
    desktop_turn(DOCS, Fault::None).await
}
#[tokio::test]
async fn repeated_out_of_scope_plans_are_bounded() {
    desktop_turn(DOCS, Fault::Repeated).await
}
#[tokio::test]
async fn editor_exact_two_lines_no_submit_or_save() {
    desktop_turn(VERBATIM, Fault::None).await
}
#[tokio::test]
async fn editor_missing_newline_does_not_complete() {
    desktop_turn(VERBATIM, Fault::Wrong).await
}
#[tokio::test]
async fn editor_same_name_other_window_does_not_complete() {
    desktop_turn(VERBATIM, Fault::Switched).await
}

#[tokio::test]
async fn calculator_open_and_calculate() {
    desktop_turn(CALC, Fault::Open).await
}
#[tokio::test]
async fn calculator_partial_failure_is_never_replayed() {
    desktop_turn(CALC, Fault::Partial).await
}
#[tokio::test]
async fn calculator_covered_value_cannot_prove_done() {
    desktop_turn(CALC, Fault::Covered).await
}
#[tokio::test]
async fn finder_start_from_another_app() {
    desktop_turn(DOCS, Fault::Open).await
}
#[tokio::test]
async fn finder_slow_readback_is_not_another_navigation() {
    desktop_turn(DOCS, Fault::Delayed).await
}
#[tokio::test]
async fn finder_already_there_needs_no_input() {
    desktop_turn(DOCS, Fault::Already).await
}
#[tokio::test]
async fn finder_no_provider_tail_after_action() {
    desktop_turn(DOCS, Fault::NoTail).await
}
#[tokio::test]
async fn editor_switch_before_dispatch_receives_no_input() {
    desktop_turn(VERBATIM, Fault::FocusBefore).await
}

#[tokio::test]
async fn calculator_local_product_without_network() {
    desktop_turn(CALC, Fault::Local).await
}
#[tokio::test]
async fn calculator_local_open_without_network() {
    desktop_turn(CALC, Fault::LocalOpen).await
}
#[tokio::test]
async fn finder_local_documents_without_network() {
    desktop_turn(DOCS, Fault::Local).await
}
#[tokio::test]
async fn finder_local_open_without_network() {
    desktop_turn(DOCS, Fault::LocalOpen).await
}
#[tokio::test]
async fn editor_local_exact_type_without_network() {
    desktop_turn(VERBATIM, Fault::Local).await
}

#[tokio::test]
async fn disabled_ax_never_downgrades_a_guarded_operation() {
    desktop_turn(VERBATIM, Fault::NoAX).await;
    desktop_turn(CALC, Fault::NoAX).await;
    desktop_turn(VERBATIM, Fault::NoEdits).await;
}

#[test]
fn folder_loops_use_action_and_scene_and_respect_real_progress() {
    use crate::openai_live_runner::{FolderHistory, FolderStep};
    const B: Option<&str> = Some("com.apple.finder");
    const INPUT: &str = "在访达中只浏览，定位到指定项目并停在所在目录";
    let scope = (1, 884, 301, 10);
    let click = AgentAction::DoubleClick {
        x: 150.,
        y: 220.,
        target: "合成目录".into(),
    };
    let back = AgentAction::Hotkey {
        keys: "cmd+[".into(),
        description: "后退".into(),
    };
    let parent = AgentAction::Hotkey {
        keys: "cmd+up".into(),
        description: "上层目录".into(),
    };
    let mk = |action: &AgentAction, area, v: u8| {
        FolderStep::navigation(INPUT, B, area, action, &[v; 256]).unwrap()
    };
    for len in 1..=3 {
        let run = Trial::new(
            format!("finder_cycle_{len}"),
            INPUT,
            "同窗口，目录画面和操作按周期重现",
            "第二个周期后，在第三次同目标派发前阻断",
        );
        let mut h = FolderHistory::default();
        let mut trace = vec![];
        for i in 0..2 * len {
            let ix = i % len;
            let a = [&click, &back, &parent][ix];
            let step = mk(a, scope, 80 + ix as u8 * 50);
            assert!(!h.repeats(&step));
            h.record(Some(step));
            trace.push(a.short_description());
        }
        let blocked = h.repeats(&mk(&click, scope, 80));
        for changed in [
            (2, 884, 301, 10),
            (1, 885, 301, 10),
            (1, 884, 302, 10),
            (1, 884, 301, 12),
        ] {
            assert!(!h.repeats(&mk(&click, changed, 80)));
        }
        assert!(!h.repeats(&mk(&click, scope, 200)));
        run.finish(
            json!([trace,"next proposed",{"cycle_length":len}]),
            blocked,
            "blocked",
            0,
            0,
            blocked,
        );
    }
    let run = Trial::new(
        "finder_60_progress",
        INPUT,
        "60 个合成目录画面，点击位置相同",
        "允许每次有效进展，另行指定重复比较的指令不触发自动阻断",
    );
    let mut h = FolderHistory::default();
    let mut trace = vec![];
    for i in 0..60 {
        let mut pixels = vec![0; 256];
        for (bit, band) in pixels.chunks_mut(40).enumerate() {
            band.fill(if (i >> bit) & 1 == 0 { 20 } else { 200 });
        }
        let step = FolderStep::navigation(INPUT, B, scope, &click, &pixels).unwrap();
        assert!(!h.repeats(&step));
        h.record(Some(step));
        trace.push(i);
    }
    assert!(
        FolderStep::navigation("只浏览，反复比较两个目录", B, scope, &click, &[20; 8]).is_none()
    );
    assert!(
        FolderStep::navigation(INPUT, Some("com.apple.Safari"), scope, &click, &[20; 8]).is_none()
    );
    run.finish(json!(trace), "60 fresh views", "done", 0, 0, true);
}

#[tokio::test]
async fn localized_calculator_zh() {
    desktop_turn(CALC, Fault::ZhDisplay).await
}
#[tokio::test]
async fn localized_calculator_en() {
    desktop_turn(CALC, Fault::EnDisplay).await
}
#[tokio::test]
async fn localized_calculator_different_formula() {
    desktop_turn(CALC, Fault::OtherFormula).await
}
