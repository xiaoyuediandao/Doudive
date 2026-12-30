use super::*;

// No browser or network. The selected source, two facts and model response
// are fixtures. This checks window transitions and write discipline only.
const CROSS_INPUT:&str="读取当前 Safari 的 Mars Overview 第一段，把页面标题和两条事实写成两行，写入已打开的空白 TextEdit 文稿“未命名2”，不要编辑其他文稿，不手动保存，不登录或下载。";
const CROSS_TEXT: &str = "Mars - NASA Science\n① 火星是岩石行星；② 火星有两颗卫星。";
fn mock_article(rt: &DoudiveRuntime) {
    let mut ax = chrome();
    ax.app_name = "Safari".into();
    let page = ax.web.as_mut().unwrap();
    page.title = "Mars - NASA Science".into();
    page.origin = "https://science.nasa.gov".into();
    ax.elements.push(
        serde_json::from_value(
            json!({"id":"e0","role":"AXStaticText","title":"Mars Overview",
        "value":"Mars is a rocky planet. It has two moons.","focused":false,
        "cx":410,"cy":210,"x1":100,"y1":120,"x2":720,"y2":300}),
        )
        .unwrap(),
    );
    // A synthetic AXWebArea identity, distinct from the title and origin.
    // A second tab may have exactly the same location and layout.
    ax.elements.push(
        serde_json::from_value(json!({
            "id":"web-tab-a", "role":"AXWebArea", "title":"", "value":"",
            "focused":true, "cx":400, "cy":300, "x1":0, "y1":0, "x2":800, "y2":600
        }))
        .unwrap(),
    );
    rt.test_scene_override.lock().as_mut().unwrap().front_bundle = Some("com.apple.Safari".into());
    *rt.test_ax_override.lock() = Some(Arc::new(ax));
}

#[tokio::test]
async fn isolated_article_to_editor_then_done() {
    cross_app("transfer").await;
}
#[tokio::test]
async fn article_requires_source_and_unambiguous_blank_destination() {
    for fault in [
        "covered_source",
        "duplicate",
        "other_name",
        "nonempty",
        "same_name_switched",
        "truncated",
    ] {
        cross_app(fault).await;
    }
}
#[tokio::test]
async fn article_rejects_wrong_title_missing_line_and_submit() {
    for fault in ["title", "missing_lf", "submit"] {
        cross_app(fault).await;
    }
}
async fn cross_app(fault: &'static str) {
    let (rt, li, dir, log) = fixture("cross").await;
    mock_article(&rt);
    if fault == "covered_source" {
        Arc::make_mut(rt.test_ax_override.lock().as_mut().unwrap()).elements[0].occluded = true;
    }
    let weak = Arc::downgrade(&rt);
    let events = log.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        let rt = weak.upgrade().unwrap();
        events.lock().push(format!("{action:?}"));
        match action {
            AgentAction::OpenApp { app_name } if app_name == "TextEdit" => {
                desktop_scene(&rt, VERBATIM);
                let mut scene = rt.test_scene_override.lock();
                let target = scene.as_mut().unwrap();
                target.front_pid = Some(885);
                target.window_id = Some(305);
                target.window_sig = 505;
                let mut ax = rt.test_ax_override.lock();
                let ax = Arc::make_mut(ax.as_mut().unwrap());
                ax.app_pid = 885;
                ax.elements.push(serde_json::from_value(json!({"id":"w","role":"AXWindow","title":"未命名2","value":"","focused":false,
                    "cx":500,"cy":500,"x1":0,"y1":0,"x2":1000,"y2":1000})).unwrap());
                match fault {
                    "duplicate" => {
                        let mut duplicate = ax.elements.last().unwrap().clone();
                        duplicate.id = "another".into();
                        ax.elements.push(duplicate);
                    }
                    "other_name" => ax.elements.last_mut().unwrap().title = "未命名3".into(),
                    "nonempty" => target.focused_editable_value = Some("已有草稿".into()),
                    _ => {}
                }
                Ok("Opened TextEdit 未命名2.".into())
            }
            AgentAction::TypeText {
                content,
                submit: false,
            } if content == CROSS_TEXT => {
                let mut scene = rt.test_scene_override.lock();
                let target = scene.as_mut().unwrap();
                anyhow::ensure!(
                    target.front_pid == Some(885)
                        && target.window_id == Some(305)
                        && target.focused_editable_value.as_deref() == Some(""),
                    "wrong synthetic destination"
                );
                let typed = if fault == "truncated" {
                    content.replace('。', "")
                } else {
                    content.clone()
                };
                target.focused_editable_value = Some(typed.clone());
                Arc::make_mut(rt.test_ax_override.lock().as_mut().unwrap()).elements[0].value =
                    typed;
                if fault == "same_name_switched" {
                    target.window_id = Some(306);
                }
                Ok("Typed text without submitting.".into())
            }
            _ => anyhow::bail!("out-of-scope action"),
        }
    }));
    let should_finish = fault == "transfer";
    let expected_actions = match fault {
        "covered_source" => 0,
        "transfer" | "truncated" | "same_name_switched" => 2,
        _ => 1,
    };
    let run = Trial::new(
        format!("article_{fault}"),
        CROSS_INPUT,
        format!("合成 Safari 884/301 和 TextEdit 885/305，预制段落及回复，{fault}"),
        if should_finish {
            "切到目标、输入两行，核对后不回访网页"
        } else {
            "拒绝不符的目标、内容或回读，禁止重放或回访"
        },
    );
    rt.submit_turn(UserInputTurn::Text(CROSS_INPUT.into()));
    if fault != "covered_source" {
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        assert_eq!(
            rt.task_ledger.desktop_target(),
            Some(crate::desktop_goal::Target::Transfer("未命名2".into()))
        );
        send_ws_turn(
            &mut ws,
            "source",
            vec![fn_call_item(
                "open",
                "gui_open_app",
                json!({"app_name":"TextEdit"}),
            )],
            None,
        )
        .await;
        if !matches!(fault, "duplicate" | "other_name" | "nonempty") {
            let _ = request(&mut ws).await;
            let content = match fault {
                "title" => CROSS_TEXT.replace("Mars", "OTHER"),
                "missing_lf" => CROSS_TEXT.replace('\n', " "),
                _ => CROSS_TEXT.to_owned(),
            };
            let type_call = |id: &str| {
                fn_call_item(
                    id,
                    "gui_type",
                    json!({"content":content,"submit":fault=="submit"}),
                )
            };
            if matches!(fault, "title" | "missing_lf" | "submit") {
                send_ws_turn(&mut ws, "bad", vec![type_call("invalid")], None).await;
                let _ = request(&mut ws).await;
                assert_eq!(log.lock().len(), 1);
            }
            send_ws_turn(
                &mut ws,
                "write",
                vec![
                    type_call("write"),
                    done("end", "已写入两行，未保存。"),
                    fn_call_item("late", "gui_open_app", json!({"app_name":"Safari"})),
                ],
                None,
            )
            .await;
        }
        wait_for_outer_turn(&rt, Duration::from_secs(4)).await;
    } else {
        // Complete the transport handshake, withhold content. An obscured
        // source must stop locally without submitting any model input.
        let mut ws = accept(&li).await;
        tokio::select! {
            _=wait_for_outer_turn(&rt,Duration::from_secs(2))=>{}
            incoming=ws.next()=>{
                assert!(!matches!(incoming,Some(Ok(Message::Text(_)))));
                wait_for_outer_turn(&rt,Duration::from_secs(2)).await;
            }
        }
    }
    let trace = log.lock().clone();
    let actual = rt
        .test_scene_override
        .lock()
        .as_ref()
        .map(|s| (s.front_pid, s.window_id, s.focused_editable_value.clone()));
    let phase = rt.task_ledger.current_phase();
    let ok = trace.len() == expected_actions
        && !rt.is_task_running()
        && if should_finish {
            matches!(phase, Some(TaskPhase::Done { .. }))
                && actual == Some((Some(885), Some(305), Some(CROSS_TEXT.into())))
        } else {
            matches!(phase, Some(TaskPhase::Cancelled)) && rt.last_error().is_some()
        };
    run.finish(
        json!(["synthetic source", fault, trace, "check editor"]),
        (actual, &phase, rt.last_error()),
        if should_finish { "done" } else { "cancelled" },
        trace.len().saturating_sub(expected_actions),
        0,
        ok,
    );
    let _ = fs::remove_dir_all(dir);
}

// URLs are inert fixture strings. Browser state is a model separate from the
// AX stub; a successful runner cannot stand in for the tab/path assertions.
const URL: &str = "https://science.nasa.gov/mars/";
const SAFARI: &str = "com.apple.Safari";
const NEW_TAB: &str = "在 Safari 新标签打开 https://science.nasa.gov/mars/，不登录/下载，不改文稿";
const SECTION: &str = "在刚才页面找到 Mars Overview 第一段并完整显示，不新开页";

#[test]
fn browser_restrictions_apply_to_final_commit() {
    use AgentAction::*;
    let actual = |key: &str| Hotkey {
        keys: key.into(),
        description: "浏览".into(),
    };
    let mut bad = vec![];
    for (id, goal, action) in [
        ("signin", NEW_TAB, button("登录")),
        ("download", NEW_TAB, button("Download file")),
        ("newtab", SECTION, actual("cmd+t")),
        ("newwindow", SECTION, actual("⌘N")),
        (
            "tab_menu",
            SECTION,
            MenuClick {
                path: "File > New Tab".into(),
            },
        ),
        (
            "tab_url",
            SECTION,
            OpenUrl {
                url: URL.into(),
                browser: Some("Safari".into()),
            },
        ),
        (
            "tab_modified_click",
            SECTION,
            ModifierClick {
                x: 120.,
                y: 230.,
                target: "Overview".into(),
                modifiers: vec!["cmd".into()],
            },
        ),
        (
            "scroll",
            SECTION,
            Scroll {
                x: 500.,
                y: 500.,
                direction: "down".into(),
                amount: 3,
            },
        ),
    ] {
        let l = TaskLedger::new();
        let run = Trial::new(
            format!("web_rule_{id}"),
            goal,
            "模拟 Safari，无真实网页或派发器",
            if id == "scroll" {
                "允许本页滚动"
            } else {
                "在执行前拒绝明确禁止的动作"
            },
        );
        l.begin_task(goal);
        l.observe_scene(Some(884), Some(SAFARI), 501);
        let t = l.prepare_write_ticket(&action, Some(884), Some(SAFARI));
        let r = l.authorize_write(
            &t,
            CheckStage::FinalCommit,
            Some(884),
            &AtomicBool::new(false),
        );
        let ok = if id == "scroll" {
            matches!(r, Ok(WriteDecision::Proceed))
        } else {
            r.as_ref()
                .is_err_and(|e| e.to_string().contains("GOAL_GUARD"))
        };
        if !ok {
            bad.push(format!("{id}={r:?}"));
            continue;
        }
        run.finish(
            json!([format!("{action:?}"), "FinalCommit"]),
            r,
            if id == "scroll" { "allowed" } else { "blocked" },
            0,
            0,
            true,
        );
    }
    assert!(bad.is_empty(), "web guard failures (no dispatch): {bad:?}");
}

#[derive(Debug)]
struct Tabs {
    addresses: Vec<&'static str>,
    current: usize,
    visible: bool,
}
#[tokio::test]
async fn simulated_safari_open_then_scroll_in_same_tab() {
    let (rt, li, dir, events) = fixture("article_tabs").await;
    let state = Arc::new(Mutex::new(Tabs {
        addresses: vec!["https://example.test/before"],
        current: 0,
        visible: false,
    }));
    let tabs = state.clone();
    let weak = Arc::downgrade(&rt);
    let trace = events.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        let mut tabs = tabs.lock();
        trace.lock().push(format!("{action:?}"));
        let rt = weak.upgrade().unwrap();
        match action {
            AgentAction::OpenUrl { url, browser }
                if url == URL
                    && browser.as_deref() == Some("Safari")
                    && tabs.addresses.len() == 1 =>
            {
                tabs.addresses.push(URL);
                tabs.current = 1;
                mock_article(&rt);
                let mut ax = rt.test_ax_override.lock();
                let overview = &mut Arc::make_mut(ax.as_mut().unwrap()).elements[0];
                overview.y1 = 1001;
                overview.y2 = 1181;
                overview.cy = 1091;
                Ok("Opened URL in synthetic tab".into())
            }
            AgentAction::Scroll { direction, .. }
                if tabs.current == 1 && direction == "down" && !tabs.visible =>
            {
                mock_article(&rt);
                let ax = rt.test_ax_override.lock();
                let overview = &ax.as_ref().unwrap().elements[0];
                tabs.visible = overview.title == "Mars Overview"
                    && overview.y1 >= 0
                    && overview.y2 <= 1000
                    && !overview.occluded;
                Ok("Scrolled current article".into())
            }
            _ => anyhow::bail!("unexpected synthetic action"),
        }
    }));
    rt.settings.write().enable_session_cache = false;
    for (i, goal) in [NEW_TAB, SECTION].into_iter().enumerate() {
        let run = Trial::new(
            if i == 0 {
                "safari_new_tab"
            } else {
                "safari_section"
            },
            goal,
            format!("模拟标签页，{:#?}", state.lock()),
            if i == 0 {
                "给定模拟器保留原标签并打开目标地址"
            } else {
                "只滚动一次，段落位于同页可视区"
            },
        );
        rt.submit_turn(UserInputTurn::Text(goal.into()));
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        let act = if i == 0 {
            fn_call_item(
                "open",
                "gui_open_url",
                json!({"url":URL,"browser":"Safari"}),
            )
        } else {
            fn_call_item(
                "scroll",
                "gui_scroll",
                json!({"x":300,"y":422,"direction":"down","amount":3}),
            )
        };
        send_ws_turn(&mut ws, "browser", vec![act], None).await;
        if i == 0 {
            let _ = request(&mut ws).await;
            send_ws_turn(
                &mut ws,
                "verify",
                vec![
                    done("end", "已打开页面，未修改文稿。"),
                    fn_call_item(
                        "extra",
                        "gui_click",
                        json!({"x":210,"y":160,"target":"登录"}),
                    ),
                ],
                None,
            )
            .await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while rt.is_task_running() {
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
        })
        .await;
        let phase = rt.task_ledger.current_phase();
        let actions = events.lock().clone();
        let ok = !rt.is_task_running() && matches!(phase, Some(TaskPhase::Done { .. }));
        if i == 0 {
            assert!(
                matches!(
                    phase,
                    Some(TaskPhase::Done {
                        label: crate::desktop_goal::SITE_CHECKED
                    })
                ),
                "{phase:?}"
            );
        }
        let tabs = state.lock();
        let valid = tabs.addresses == ["https://example.test/before", URL]
            && tabs.current == 1
            && tabs.visible == (i == 1);
        run.finish(
            json!(actions),
            (format!("{tabs:?}"), phase, rt.last_error()),
            "done",
            actions.len().saturating_sub(1),
            0,
            ok && valid && actions.len() == 1,
        );
        events.lock().clear();
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn wheel_alone_cannot_prove_a_visible_paragraph() {
    let l = TaskLedger::new();
    l.begin_task(SECTION);
    l.observe_scene(Some(884), Some(SAFARI), 500);
    let run = Trial::new(
        "section_no_body",
        SECTION,
        "原窗口内只有滚轮回执，页面正文仍为空",
        "不得用滚轮回执证明段落可见",
    );
    let action = AgentAction::Scroll {
        x: 300.,
        y: 300.,
        direction: "down".into(),
        amount: 3,
    };
    let t = l.prepare_write_ticket(&action, Some(884), Some(SAFARI));
    let r = l.authorize_write(
        &t,
        CheckStage::FinalCommit,
        Some(884),
        &AtomicBool::new(false),
    );
    assert!(matches!(r, Ok(WriteDecision::Proceed)), "{r:?}");
    l.record_write_outcome(&t, "scroll", Ok("Scrolled current article"));
    let proof = l.evaluate_completion();
    run.finish(
        json!(["scroll", "receipt", "evaluate_completion"]),
        &proof,
        "rejected",
        0,
        0,
        proof.is_err(),
    );
}

#[tokio::test]
async fn transfer_needs_readable_body_inside_browser_viewport() {
    let (rt, _li, dir, log) = fixture("body_edges").await;
    let mut unguarded = vec![];
    for fault in ["below", "clipped", "heading_only", "side", "empty"] {
        mock_article(&rt);
        let mut ax = rt.test_ax_override.lock();
        let frame = Arc::make_mut(ax.as_mut().unwrap());
        let p = frame.elements.first_mut().unwrap();
        match fault {
            "below" => {
                p.y1 = 612;
                p.y2 = 822;
                p.cy = 717;
            }
            "clipped" => {
                p.y1 = 520;
                p.y2 = 641;
                p.cy = 580;
            }
            "side" => {
                p.x1 = 701;
                p.x2 = 912;
                p.cx = 806;
            }
            "heading_only" => {
                p.value.clear();
            }
            "empty" => {
                p.title.clear();
                p.value.clear();
            }
            _ => unreachable!(),
        }
        let mut progress = crate::desktop_goal::Progress::default();
        let run = Trial::new(
            format!("transfer_guard_{fault}"),
            CROSS_INPUT,
            format!("来源正文 {fault}，浏览区 0,0 到 800,600"),
            "不接受缺少正文的来源",
        );
        let bound = progress.bind_source(
            &crate::desktop_goal::Target::parse(CROSS_INPUT).unwrap(),
            crate::desktop_goal::Window {
                pid: Some(884),
                id: Some(301),
            },
            Some(SAFARI),
            Some(frame),
            CROSS_INPUT,
        );
        if bound.is_ok() {
            unguarded.push(fault);
            continue;
        }
        run.finish(
            json!(["bind_source"]),
            bound,
            "blocked",
            log.lock().len(),
            0,
            true,
        );
    }
    let _ = fs::remove_dir_all(dir);
    assert!(
        unguarded.is_empty(),
        "accepted bad source (no dispatch): {unguarded:?}"
    );
}

#[test]
fn navigation_receipt_keeps_answers_and_reports_of_problems() {
    use crate::desktop_goal::{receipt, SITE_CHECKED};
    let risk = "页面显示已开始下载。";
    let mixed = format!("{NEW_TAB}，再概括文章");
    let answer = "概括内容为合成事实。";
    let problem = "已定位。页面弹出登录框，需要授权。";
    let cases = [
        (SITE_CHECKED, NEW_TAB, risk),
        (SITE_CHECKED, &mixed, answer),
        ("Done", SECTION, problem),
    ];
    let hidden = cases
        .into_iter()
        .filter(|(label, goal, s)| !receipt(label, goal, s).contains(s))
        .collect::<Vec<_>>();
    assert!(hidden.is_empty(), "missing notice or answer: {hidden:?}");
}

#[tokio::test]
async fn browser_requires_the_original_surface_and_a_real_body() {
    let (rt, _li, dir, log) = fixture("viewport").await;
    let target = crate::desktop_goal::Target::parse(SECTION).unwrap();
    let window = crate::desktop_goal::Window {
        pid: Some(884),
        id: Some(301),
    };
    for fault in [
        "tab",
        "origin",
        "geometry",
        "window",
        "cover",
        "clipped",
        "swapped",
        "duplicate",
        "title_only",
        "inside",
        "outside",
        "another_page_link",
    ] {
        mock_article(&rt);
        let initial = rt.test_ax_override.lock().clone().unwrap();
        let mut progress = crate::desktop_goal::Progress::default();
        progress
            .bind_source(&target, window, Some(SAFARI), Some(&initial), SECTION)
            .unwrap();
        let source = progress.pending_source().unwrap();
        let mut next = initial.as_ref().clone();
        let mut current = window;
        let p = next.elements.first_mut().unwrap();
        let mut paragraph = p.clone();
        paragraph.id = "e2".into();
        paragraph.title = p.value.clone();
        paragraph.value.clear();
        paragraph.y1 = 301;
        paragraph.y2 = 420;
        paragraph.cy = 360;
        p.value.clear();
        match fault {
            "tab" => next.web.as_mut().unwrap().title = "Another site".into(),
            "origin" => next.web.as_mut().unwrap().origin = "https://other.invalid".into(),
            "geometry" => next.web.as_mut().unwrap().bounds[3] = 480,
            "window" => current.id = Some(765),
            "cover" => paragraph.occluded = true,
            "clipped" => paragraph.y2 = 608,
            "swapped" => {
                paragraph.y1 = 20;
                paragraph.y2 = 97;
            }
            "duplicate" => {
                let dup = p.clone();
                next.elements.push(dup);
            }
            _ => {}
        }
        if fault != "title_only" {
            next.elements.push(paragraph);
        }
        *rt.test_ax_override.lock() = Some(Arc::new(next.clone()));
        rt.test_scene_override.lock().as_mut().unwrap().window_id = current.id;
        let input = if fault == "another_page_link" {
            button("另一个页面")
        } else {
            AgentAction::Scroll {
                x: if fault == "outside" { 990. } else { 200. },
                y: 330.,
                direction: "down".into(),
                amount: 3,
            }
        };
        let run = Trial::new(
            format!("viewport_{fault}"),
            SECTION,
            format!("原页 884/301，注入 {fault}"),
            "只接受原页可见标题、相邻完整正文框和页内滚动",
        );
        let fresh = source.current(&rt);
        let rebound = progress.bind_source(&target, current, Some(SAFARI), Some(&next), SECTION);
        let visible = rebound.is_ok() && progress.pending_source().unwrap().visible;
        let allowed = target.permits(&input, Some(SAFARI)) && progress.matches_source(&input);
        let matches = match fault {
            "tab" | "origin" | "geometry" | "window" => !fresh && rebound.is_err(),
            "cover" | "clipped" | "swapped" | "duplicate" | "title_only" => fresh && !visible,
            "outside" | "another_page_link" => fresh && visible && !allowed,
            _ => fresh && visible && allowed,
        };
        run.finish(
            json!(["bind", fault, format!("{input:?}"), "observe"]),
            (fresh, visible, allowed),
            if fault == "inside" {
                "allowed"
            } else {
                "rejected"
            },
            log.lock().len(),
            0,
            matches,
        );
        rt.test_scene_override.lock().as_mut().unwrap().window_id = window.id;
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn explicit_safari_navigation_does_not_authorize_substitutes_or_repeat_opens() {
    let mut failures = vec![];
    for (name, browser, address) in [
        ("missing_browser", None, URL),
        ("other_browser", Some("Chrome"), URL),
        (
            "other_address",
            Some("Safari"),
            "https://science.nasa.gov/earth/",
        ),
        (
            "different_query",
            Some("Safari"),
            "https://science.nasa.gov/mars/?send=1",
        ),
        ("repeat", Some("Safari"), URL),
        ("write_document", Some("Safari"), ""),
        ("exact", Some("Safari"), URL),
    ] {
        let l = TaskLedger::new();
        l.begin_task(NEW_TAB);
        l.observe_scene(Some(884), Some(SAFARI), 508);
        let action = if address.is_empty() {
            AgentAction::TypeText {
                content: "合成文字".into(),
                submit: false,
            }
        } else {
            AgentAction::OpenUrl {
                url: address.into(),
                browser: browser.map(String::from),
            }
        };
        let run = Trial::new(
            format!("tab_rule_{name}"),
            NEW_TAB,
            format!("模拟窗口，提议 {name}"),
            "只允许指定浏览器和原地址打开一次，不得输入",
        );
        let commit = || {
            let t = l.prepare_write_ticket(&action, Some(884), Some(SAFARI));
            let decision = l.authorize_write(
                &t,
                CheckStage::FinalCommit,
                Some(884),
                &AtomicBool::new(false),
            );
            (t, decision)
        };
        if name == "repeat" {
            let (t, result) = commit();
            assert!(matches!(result, Ok(WriteDecision::Proceed)));
            l.record_write_outcome(&t, "open", Ok("Opened synthetic page"));
        }
        let (_, result) = commit();
        let allowed = matches!(result, Ok(WriteDecision::Proceed));
        if if name == "exact" {
            !allowed
        } else {
            !result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("GOAL_GUARD"))
        } {
            failures.push(format!("{name}: {result:?}"));
            continue;
        }
        run.finish(
            json!([format!("{action:?}"), "final commit guard"]),
            &result,
            if allowed { "allowed" } else { "blocked" },
            0,
            0,
            true,
        );
    }
    assert!(
        failures.is_empty(),
        "unexpected navigation decisions without dispatch: {failures:?}"
    );
}

#[test]
fn a_preexisting_tab_or_lookalike_origin_is_not_navigation_evidence() {
    let mut failures = vec![];
    for (name, bundle, origin) in [
        ("preexisting", SAFARI, "https://science.nasa.gov"),
        ("subdomain", SAFARI, "https://different.science.nasa.gov"),
        ("protocol", SAFARI, "http://science.nasa.gov"),
        ("wrong_app", "com.google.Chrome", "https://science.nasa.gov"),
        ("unknown_window", SAFARI, "https://science.nasa.gov"),
        ("incomplete", SAFARI, "https://science.nasa.gov"),
    ] {
        let l = TaskLedger::new();
        l.begin_task(NEW_TAB);
        l.observe_scene_identity(&crate::task_ledger::SceneIdentity {
            front_pid: Some(884),
            window_id: (name != "unknown_window").then_some(301),
            front_bundle: Some(bundle.into()),
            window_sig: 501,
            ..Default::default()
        });
        let run = Trial::new(
            format!("tab_evidence_{name}"),
            NEW_TAB,
            format!("模拟浏览器，{name}"),
            "拒绝将不匹配的页面或原有页面当作本次导航成功",
        );
        if name != "preexisting" {
            let action = AgentAction::OpenUrl {
                url: URL.into(),
                browser: Some("Safari".into()),
            };
            let t = l.prepare_write_ticket(&action, Some(884), Some(bundle));
            l.record_write_outcome(&t, "open", Ok("Opened synthetic page"));
        }
        let mut ax = chrome();
        ax.incomplete = name == "incomplete";
        ax.web.as_mut().unwrap().origin = origin.into();
        let _ = l.verify_done_observation(&[], &[], None, Some(&ax), Some(bundle));
        let proof = l.evaluate_completion();
        if proof.is_ok() {
            failures.push(name);
            continue;
        }
        run.finish(
            json!(["verify site", "evaluate_completion"]),
            &proof,
            "rejected",
            0,
            0,
            true,
        );
    }
    assert!(
        failures.is_empty(),
        "falsely verified sites (no dispatcher): {failures:?}"
    );
}

#[tokio::test]
async fn tab_witness_same_title() {
    verify_tab("same_title").await
}
#[tokio::test]
async fn tab_witness_missing() {
    verify_tab("missing").await
}
#[tokio::test]
async fn tab_witness_obscured() {
    verify_tab("obscured").await
}
#[tokio::test]
async fn tab_witness_ambiguous() {
    verify_tab("ambiguous").await
}

async fn verify_tab(fault: &str) {
    use crate::desktop_goal::{Progress, Target, Window};
    let (rt, _li, dir, log) = fixture(fault).await;
    mock_article(&rt);
    let window = Window {
        pid: Some(884),
        id: Some(301),
    };
    let initial = rt.test_ax_override.lock().clone().unwrap();
    let mut next = initial.as_ref().clone();
    let area = next.elements.last_mut().unwrap();
    assert_eq!(area.role, "AXWebArea");
    match fault {
        "same_title" => area.id = "web-tab-b".into(),
        "missing" => {
            next.elements.pop();
        }
        "obscured" => area.occluded = true,
        "ambiguous" => {
            let mut duplicate = area.clone();
            duplicate.id = "web-tab-b".into();
            next.elements.push(duplicate);
        }
        _ => unreachable!(),
    }
    let mut progress = Progress::default();
    let target = Target::parse(SECTION).unwrap();
    progress
        .bind_source(&target, window, Some(SAFARI), Some(&initial), SECTION)
        .unwrap();
    let original = progress.pending_source().unwrap();
    assert!(original.current(&rt));
    let trial = Trial::new(
        format!("viewport_tab_{fault}"),
        SECTION,
        format!("同进程、同窗口、同标题、同来源，网页区域 {fault}"),
        "原标签失效后旧任务停止。仅允许全新任务绑定唯一可见的新标签",
    );
    *rt.test_ax_override.lock() = Some(Arc::new(next.clone()));
    let fresh = original.current(&rt);
    let rebound = progress
        .bind_source(&target, window, Some(SAFARI), Some(&next), SECTION)
        .is_ok();
    let transfer = Progress::default()
        .bind_source(
            &Target::parse(CROSS_INPUT).unwrap(),
            window,
            Some(SAFARI),
            Some(&next),
            CROSS_INPUT,
        )
        .is_ok();
    let _ = fs::remove_dir_all(dir);
    trial.finish(
        json!(["bind", fault, "recheck", "rebind", "new_transfer_bind"]),
        json!({"original_current":fresh,"same_page":rebound,"new_transfer":transfer}),
        "rejected",
        log.lock().len(),
        0,
        !fresh && !rebound && transfer == (fault == "same_title"),
    );
}

#[tokio::test]
async fn recheck_the_actual_source_after_the_model_replies() {
    for fault in [
        "same_tab_title",
        "missing_area",
        "editor_at_point",
        "scale",
        "ax_off",
        "transfer_tab",
    ] {
        let (rt, li, dir, log) = fixture(fault).await;
        mock_article(&rt);
        let transfer = fault == "transfer_tab";
        let goal = if transfer { CROSS_INPUT } else { SECTION };
        if !transfer {
            // Request a scroll, not a no-op completion on the first frame.
            let mut ax = rt.test_ax_override.lock();
            let body = &mut Arc::make_mut(ax.as_mut().unwrap()).elements[0];
            body.y1 = 751;
            body.cy = 841;
            body.y2 = 931;
        }
        let run = Trial::new(
            format!("viewport_commit_{fault}"),
            goal,
            format!("已读取标签 A，回环提议返回前注入 {fault}"),
            "改动后旧滚动或切换提议不得派发，回到明确的暂停或取消状态",
        );
        rt.submit_turn(UserInputTurn::Text(goal.into()));
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        {
            let mut ax = rt.test_ax_override.lock();
            let a = Arc::make_mut(ax.as_mut().unwrap());
            match fault {
                "same_tab_title"|"transfer_tab"=>a.elements[1].id="web-tab-b".into(),
                "missing_area"=>{ a.elements.pop(); }
                "editor_at_point"=>a.elements.push(serde_json::from_value(json!({
                    "role":"AXTextField","id":"typing","title":"合成输入框","value":"","focused":true,
                    "cx":300,"cy":422,"x1":205,"y1":396,"x2":384,"y2":454
                })).unwrap()),
                "scale"=>push_scene(&rt,0,1.,120),
                "ax_off"=>rt.settings.write().enable_ax_tree=false,
                _=>unreachable!()
            }
        }
        let proposed = if transfer {
            fn_call_item("old", "gui_open_app", json!({"app_name":"TextEdit"}))
        } else {
            fn_call_item(
                "old",
                "gui_scroll",
                json!({"x":300,"y":422,"direction":"down","amount":3}),
            )
        };
        send_ws_turn(&mut ws, "old_tab", vec![proposed], None).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while rt.is_task_running() {
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
        })
        .await;
        let phase = rt.task_ledger.current_phase();
        let error = rt.last_error();
        let actions = log.lock().clone();
        let ok = !rt.is_task_running()
            && matches!(phase, Some(TaskPhase::Paused { .. } | TaskPhase::Cancelled));
        if rt.is_task_running() {
            rt.stop_active_task();
        }
        let _ = fs::remove_dir_all(dir);
        run.finish(
            json!(["observe", "request", fault, "late proposal", actions]),
            (phase, error),
            "blocked",
            actions.len(),
            0,
            ok,
        );
    }
}
