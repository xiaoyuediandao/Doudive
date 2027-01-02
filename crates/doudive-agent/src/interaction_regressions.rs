//! Speech, execution and presentation regressions. Uses isolated loopback transports.
use super::*;
use crate::orchestrator::{TestSceneOverride, UserInputTurn};
use crate::task_ledger::{CheckStage, FocusedInputKind, TaskLedger, TurnCapability, WriteDecision};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

pub(super) fn chrome() -> doudive_macos_sys::AxSnapshot {
    doudive_macos_sys::AxSnapshot {
        incomplete: false,
        app_name: "Google Chrome".into(),
        app_pid: 884,
        elements: vec![],
        web: Some(doudive_macos_sys::ax::WebPage {
            in_dialog: false,
            bounds: [0, 0, 800, 600],
            title: "OpenAI".into(),
            origin: "https://openai.com".into(),
        }),
        document: None,
        elapsed_ms: 0.0,
    }
}

fn fixed_scene(l: &TaskLedger) {
    l.observe_scene(Some(884), Some("com.google.Chrome"), 501);
}

fn write(l: &TaskLedger, a: &AgentAction, receipt: &str) {
    let ticket = l.prepare_write_ticket(a, Some(884), Some("com.google.Chrome"));
    assert!(matches!(
        l.authorize_write(
            &ticket,
            CheckStage::FinalCommit,
            Some(884),
            &AtomicBool::new(false)
        ),
        Ok(WriteDecision::Proceed)
    ));
    l.record_write_outcome(&ticket, &a.short_description(), Ok(receipt));
}

#[test]
fn website_is_not_a_native_application() {
    let l = TaskLedger::new();
    l.begin_task("帮我打开 OpenAI 官网");
    fixed_scene(&l);
    write(
        &l,
        &AgentAction::OpenUrl {
            url: "https://openai.com/".to_owned(),
            browser: Some("Google Chrome".into()),
        },
        "Opened https://openai.com/",
    );
    let ok = l.verify_done_observation(
        &[],
        &["OpenAI".into()],
        None,
        Some(&chrome()),
        Some("com.google.Chrome"),
    );
    println!("PROBE website reached correct AX origin and title => {ok:?}");
    assert!(
        ok.is_ok(),
        "URL already open in Chrome should not require a native app named OpenAI"
    );
}

#[test]
fn browser_tab_a_b_a_is_not_a_duplicate_write() {
    let l = TaskLedger::new();
    l.begin_task("依次切换到甲标签页、乙标签页，再回到甲标签页");
    fixed_scene(&l);
    let tab_a = AgentAction::Click {
        x: 377.,
        y: 97.,
        target: "甲 标签页".into(),
    };
    let tab_b = AgentAction::Click {
        x: 551.,
        y: 97.,
        target: "乙 标签页".into(),
    };
    write(&l, &tab_a, "Clicked 甲 标签页 at (377,97)");
    write(&l, &tab_b, "Clicked 乙 标签页 at (551,97)");
    let ticket = l.prepare_write_ticket(&tab_a, Some(884), Some("com.google.Chrome"));
    let decision = l.authorize_write(
        &ticket,
        CheckStage::BeforeStart,
        Some(884),
        &AtomicBool::new(false),
    );
    println!("PROBE tab A->B->A in a window with a stable scene signature => {decision:?}");
    assert!(matches!(decision, Ok(WriteDecision::Proceed)));
}

#[test]
fn click_same_position_different_control() {
    let l = TaskLedger::new();
    l.begin_task("先展开列表，再选第一项");
    fixed_scene(&l);
    write(
        &l,
        &AgentAction::Click {
            x: 377.,
            y: 97.,
            target: "展开".into(),
        },
        "Clicked 展开",
    );
    let second = AgentAction::Click {
        x: 377.,
        y: 97.,
        target: "第一项".into(),
    };
    let ticket = l.prepare_write_ticket(&second, Some(884), Some("com.google.Chrome"));
    let decision = l.authorize_write(
        &ticket,
        CheckStage::BeforeStart,
        Some(884),
        &AtomicBool::new(false),
    );
    println!("PROBE different target same position => {decision:?}");
    assert!(
        !matches!(decision, Ok(WriteDecision::ReuseVerified(_))),
        "A different control cannot inherit an earlier receipt"
    );
}

#[test]
fn polite_action_is_not_a_page_question() {
    let l = TaskLedger::new();
    let goal = "能不能帮我打开计算器？";
    l.begin_task(goal);
    let ok = l.current_capability().allows_tool_name("gui_open_app");
    println!(
        "PROBE {goal} => {:?}, can_open={ok}",
        l.current_capability()
    );
    assert!(
        ok,
        "Must be able to satisfy a direct, polite request for a reversible app launch"
    );
}

#[test]
fn action_redirected_to_read_only() {
    let l = TaskLedger::new();
    l.begin_task("打开浏览器，点设置");
    l.apply_live_amendment("不要点了，只看这页，指给我看", 280);
    let cap = l.current_capability();
    println!(
        "PROBE execution -> user says do not click => {cap:?}, can_click={}",
        cap.allows_tool_name("gui_click")
    );
    assert!(
        !cap.allows_tool_name("gui_click"),
        "the latest no-click directive must narrow the allowed tools"
    );
}

#[test]
fn explicit_action_after_read_only() {
    let l = TaskLedger::new();
    l.begin_task("这个按钮在哪？");
    assert_eq!(l.current_capability(), TurnCapability::ReadOnlyPage);
    l.apply_live_amendment("现在请打开计算器", 280);
    let cap = l.current_capability();
    println!(
        "PROBE question -> explicit open calculator => {cap:?}, can_open={}",
        cap.allows_tool_name("gui_open_app")
    );
    assert!(
        cap.allows_tool_name("gui_open_app"),
        "fresh explicit app launch must be admitted or routed separately"
    );
}

#[test]
fn corrected_goal_cannot_use_old_click_as_evidence() {
    let l = TaskLedger::new();
    l.begin_task("点击第一个标签页");
    fixed_scene(&l);
    write(
        &l,
        &AgentAction::Click {
            x: 377.,
            y: 97.,
            target: "甲 标签页".into(),
        },
        "Clicked 甲",
    );
    l.apply_live_amendment("改成打开计算器", 280);
    let result =
        l.verify_done_observation(&[], &[], None, Some(&chrome()), Some("com.google.Chrome"));
    println!(
        "PROBE earlier click as evidence for new app launch with Chrome still active => {result:?}"
    );
    assert!(
        result.is_err(),
        "No Calculator launch or presence evidence exists"
    );
}

#[test]
fn freeze_expiry_keeps_the_write_gate_closed() {
    let l = TaskLedger::new();
    l.begin_task("打开计算器");
    let t = l.prepare_write_ticket(
        &AgentAction::OpenApp {
            app_name: "计算器".into(),
        },
        None,
        None,
    );
    let stop = AtomicBool::new(false);
    l.acquire_speech_freeze(None);
    assert!(l
        .authorize_write(&t, CheckStage::FinalCommit, None, &stop)
        .is_err());
    assert!(l.expire_stale_speech_freezes(Duration::ZERO));
    assert!(l.is_paused());
    let decision = l.authorize_write(&t, CheckStage::FinalCommit, None, &stop);
    println!(
        "PROBE speech lease expired, phase={:?}, final dispatch={decision:?}",
        l.current_phase()
    );
    assert!(
        decision.is_err(),
        "a paused task may not commit an old action"
    );
}

#[test]
fn revoked_share_stays_revoked_for_next_task() {
    let l = TaskLedger::new();
    l.begin_task("看看当前页");
    let rev = l.revoke_screen_share();
    assert!(!l.is_screen_share_active());
    l.begin_task("继续讲解");
    println!(
        "PROBE share revoked at epoch={rev} -> new task epoch={}, active={}",
        l.share_epoch(),
        l.is_screen_share_active()
    );
    assert!(
        !l.is_screen_share_active(),
        "new tasks alone must not silently restart a revoked share"
    );
}

fn action_result(log: &Arc<Mutex<Vec<String>>>) -> crate::orchestrator::TestActionInterceptFn {
    let log = log.clone();
    Arc::new(move |a| {
        log.lock().push(a.short_description());
        Ok(format!("intercepted {}", a.short_description()))
    })
}
async fn fixture(
    tag: &str,
) -> (
    Arc<DoudiveRuntime>,
    TcpListener,
    PathBuf,
    Arc<Mutex<Vec<String>>>,
) {
    let dir = temp_test_dir(tag);
    let li = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base_url = format!("http://{}/v1", li.local_addr().unwrap());
    let rt = DoudiveRuntime::for_isolated_test(
        tokio::runtime::Handle::current(),
        &base_url,
        dir.join("memory.json"),
    );
    {
        let mut s = rt.settings.write();
        s.enable_openai_steer = false;
        s.enable_openai_live_video = false;
        s.model_speed = doudive_config::ModelSpeed::Fastest;
        s.enable_session_cache = true;
        s.max_steps_per_turn = 8;
    }
    let log = Arc::new(Mutex::new(vec![]));
    *rt.test_action_intercept.lock() = Some(action_result(&log));
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(884),
        front_bundle: Some("com.google.Chrome".into()),
        window_sig: 501,
        window_id: Some(301),
        focused_input: FocusedInputKind::Other,
        ..Default::default()
    });
    *rt.test_ax_override.lock() = Some(Arc::new(chrome()));
    (rt, li, dir, log)
}
type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;
async fn accept(li: &TcpListener) -> Socket {
    let (s, _) = tokio::time::timeout(Duration::from_secs(4), li.accept())
        .await
        .unwrap()
        .unwrap();
    s.set_nodelay(true).unwrap();
    tokio_tungstenite::accept_async(s).await.unwrap()
}
async fn request(ws: &mut Socket) -> Value {
    tokio::time::timeout(Duration::from_secs(4), recv_ws_json(ws))
        .await
        .unwrap()
}
fn done(id: &str, summary: &str) -> Value {
    fn_call_item(id, "done", json!({"summary":summary}))
}
fn arrow(id: &str) -> Value {
    fn_call_item(
        id,
        "annotate_callout",
        json!({"x":710,"y":123,"style":"arrow","tip":"设置在这里","target":"设置"}),
    )
}
fn has_tool(req: &Value, name: &str) -> bool {
    req["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == name)
}
fn print_request(name: &str, req: &Value) {
    println!("PROBE {name} model={} tools={} plan={} arrow={} brief={} done={} open_app={} tool_choice={} effort={} store={}",
    req["model"],req["tools"].as_array().unwrap().len(),has_tool(req,"gui_plan"),has_tool(req,"annotate_callout"),
    has_tool(req,"present_brief"),has_tool(req,"done"),has_tool(req,"gui_open_app"),req["tool_choice"],req["reasoning"]["effort"],req["store"]);
}
#[tokio::test]
async fn explicit_arrow_must_not_finish_by_summary_alone() {
    let (rt, li, dir, log) = fixture("arrow_negative").await;
    let (lost, _) = tokio::sync::watch::channel(false);
    rt.deliver_streaming_clause_with_seq(
        &AtomicBool::new(true),
        &lost,
        "指给我看，直接画个箭头指出设置在哪？",
        None,
    );
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    print_request("arrow_without_draw", &req);
    assert!(has_tool(&req, "annotate_callout"));
    send_ws_turn(
        &mut ws,
        "resp_1",
        vec![done("done_1", "**设置** 在右上角")],
        None,
    )
    .await;
    let retry = request(&mut ws).await;
    assert_eq!(retry["tool_choice"], "required");
    assert!(retry.to_string().contains("annotate_callout"));
    assert!(rt.task_ledger.is_verified_done_or_answered().is_none());
    send_ws_turn(
        &mut ws,
        "resp_bad_again",
        vec![done("done_2", "已经指过了")],
        None,
    )
    .await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(rt.task_ledger.is_awaiting_answer());
    let completed = rt.task_ledger.is_verified_done_or_answered().is_some();
    println!(
        "PROBE summary-only when arrow requested => phase={:?} dispatches={:?} briefs={}",
        rt.task_ledger.current_phase(),
        *log.lock(),
        rt.brief_push_log.lock().len()
    );
    let _ = fs::remove_dir_all(dir);
    assert!(
        !completed || !log.lock().is_empty(),
        "must not mark a visual request answered with no draw"
    );
}
#[tokio::test]
async fn location_has_one_bare_arrow_even_if_extra_tools_arrive_out_of_order() {
    let (rt, li, dir, _) = fixture("exclusive-marker").await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        capture.lock().push(action.clone());
        Ok("visible".into())
    }));
    rt.submit_turn(UserInputTurn::Text("Evolving 在哪？".into()));
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    assert!(has_tool(&req, "annotate_callout") && !has_tool(&req, "present_brief"));
    let brief = |id| {
        fn_call_item(
            id,
            "present_brief",
            json!({"title":"模型位置","sections":[{"heading":"位置","body":"第二张卡片"}]}),
        )
    };
    send_ws_turn(&mut ws,"resp_1",vec![
        brief("b1"),
        fn_call_item("a1","annotate_callout",json!({"x":810,"y":301,"style":"frame","target":"Evolving","tip":"在这里","step_number":3,"wait_for_user":true})),
        arrow("extra"),brief("b2"),done("d","在第二张卡片")
    ],None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(
        matches!(seen.lock().as_slice(),[AgentAction::AnnotateCallout{style,tip,wait_for_user:false,step_number:None,..}] if style=="arrow" && tip.is_empty())
    );
    assert!(rt.brief_push_log.lock().is_empty());
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn batch_presentation_needs_every_mark_and_finishes_on_the_native_receipt() {
    let (rt, li, dir, log) = fixture("batch-marker").await;
    rt.submit_turn(UserInputTurn::Text("圈出三个按钮".into()));
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    assert!(has_tool(&req, "screen_draw") && !has_tool(&req, "gui_click"));
    let batch = |id, count| {
        let items: Vec<_> = (0..count)
            .map(|n| json!({"kind":"rect","x1":130+n*190,"y1":200,"x2":210+n*190,"y2":250}))
            .collect();
        fn_call_item(id, "screen_draw", json!({"elements":items}))
    };
    send_ws_turn(&mut ws, "one", vec![batch("partial", 2)], None).await;
    let retry = request(&mut ws).await;
    assert!(retry.to_string().contains("数量") || rt.task_ledger.presentation().point);
    assert!(rt.task_ledger.is_verified_done_or_answered().is_none());
    send_ws_turn(&mut ws, "two", vec![batch("complete", 3)], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    assert!(rt.brief_push_log.lock().is_empty());
    assert!(log.lock().is_empty(), "a direct mark cannot issue OS input");
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn control_arrow_and_brief_can_be_dispatched() {
    let (rt, li, dir, log) = fixture("arrow_positive").await;
    let (lost, _) = tokio::sync::watch::channel(false);
    rt.deliver_streaming_clause_with_seq(
        &AtomicBool::new(true),
        &lost,
        "用箭头指出设置在哪，并给我简报解释一下。",
        None,
    );
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    print_request("arrow_with_draw", &req);
    send_ws_turn(
        &mut ws,
        "resp_1",
        vec![
            arrow("a1"),
            fn_call_item(
                "b1",
                "present_brief",
                json!({"title":"设置","sections":[{"heading":"位置","body":"工具栏右侧"}]}),
            ),
            done("d1", ""),
        ],
        None,
    )
    .await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    println!(
        "PROBE arrow + brief + done => phase={:?} dispatches={:?} briefs={}",
        rt.task_ledger.current_phase(),
        *log.lock(),
        rt.brief_push_log.lock().len()
    );
    let _ = fs::remove_dir_all(dir);
    assert_eq!(log.lock().len(), 1);
    assert_eq!(rt.brief_push_log.lock().len(), 1);
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
}
#[tokio::test]
async fn plain_question_should_not_pay_for_a_second_generation() {
    let (rt, li, dir, log) = fixture("plain_markdown").await;
    rt.submit_turn(UserInputTurn::Text("只看这页，这两处有什么区别？".into()));
    let mut ws = accept(&li).await;
    let req1 = request(&mut ws).await;
    print_request("read_only", &req1);
    let answer = "## 两处差异\n- 第一处在右上\n- 第二处在左下";
    send_ws_turn(&mut ws, "r1", vec![], Some(answer)).await;
    let second = tokio::time::timeout(Duration::from_millis(1400), recv_ws_json(&mut ws))
        .await
        .ok();
    let panel = rt.task_ledger.current_brief().expect("native panel");
    assert_eq!(panel.title, "两处差异");
    assert!(panel.sections[0].body.contains("第二处在左下"));
    let identical = second.as_ref().is_some_and(|r| *r == req1);
    if let Some(r) = &second {
        let changed: Vec<_> = req1
            .as_object()
            .unwrap()
            .keys()
            .filter(|k| req1[k] != r[k])
            .collect();
        println!(
            "PROBE differing top-level fields {:?} same_tool_policy={} feedback_in_prompt={}",
            changed,
            req1["tool_choice"] == r["tool_choice"],
            r.to_string().contains("第一处在右上")
        );
    }
    if second.is_some() {
        send_ws_turn(&mut ws, "r2", vec![], Some(answer)).await;
    }
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    println!("PROBE plain text count={} same_request={identical} phase={:?} dispatches={} brief_count={}",
    if second.is_some(){2}else{1},rt.task_ledger.current_phase(),log.lock().len(),rt.brief_push_log.lock().len());
    let _ = fs::remove_dir_all(dir);
    assert!(
        second.is_none(),
        "an adequate direct plain answer should not require another generation"
    );
}

#[tokio::test]
async fn correction_should_not_wait_for_stale_stream_end() {
    let (rt, li, dir, log) = fixture("old_stream").await;
    rt.deliver_user_utterance("点击第一项".into(), None);
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    print_request("first_action", &req);
    ws.send(Message::Text(
        json!({"type":"response.created","response":{"id":"resp_old"}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let start = Instant::now();
    rt.deliver_user_utterance("改点第二项".into(), None);
    let old = fn_call_item(
        "old",
        "gui_click",
        json!({"x":150,"y":120,"target":"第一项"}),
    );
    // The old server may race a closed connection. Neither result is
    // evidence that the next request was actually dispatched.
    let _ = ws
        .send(Message::Text(
            json!({"type":"response.output_item.done","item":old})
                .to_string()
                .into(),
        ))
        .await;
    let (mut ws, req2) = tokio::time::timeout(Duration::from_millis(900), async {
        let mut second = accept(&li).await;
        let next = request(&mut second).await;
        (second, next)
    })
    .await
    .expect("a new request must not wait for the stale response");
    assert!(log.lock().is_empty());
    println!(
        "PROBE correction -> fresh request without old completion {}ms",
        start.elapsed().as_millis()
    );
    assert!(req2.to_string().contains("改点第二项"));
    send_ws_turn(
        &mut ws,
        "resp_new",
        vec![
            fn_call_item(
                "new",
                "gui_click",
                json!({"x":180,"y":235,"target":"第二项"}),
            ),
            done("d2", ""),
        ],
        None,
    )
    .await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    println!(
        "PROBE corrected dispatches={:?}, phase={:?}",
        *log.lock(),
        rt.task_ledger.current_phase()
    );
    let _ = fs::remove_dir_all(dir);
    assert_eq!(log.lock().len(), 1);
    assert!(log.lock()[0].contains("第二项"));
}

#[tokio::test]
async fn should_not_send_repeated_requests_while_speech_frozen() {
    let (rt, li, dir, log) = fixture("frozen_requests").await;
    rt.deliver_user_utterance("点击设置".into(), None);
    let mut ws = accept(&li).await;
    let _req = request(&mut ws).await;
    let token = rt.task_ledger.acquire_speech_freeze(None);
    let mut seen = 1;
    for n in 1..=3 {
        send_ws_turn(
            &mut ws,
            &format!("r{n}"),
            vec![fn_call_item(
                &format!("c{n}"),
                "gui_click",
                json!({"x":120,"y":235,"target":"设置"}),
            )],
            None,
        )
        .await;
        if let Ok(next) =
            tokio::time::timeout(Duration::from_millis(800), recv_ws_json(&mut ws)).await
        {
            assert_eq!(next["type"], "response.create");
            seen += 1;
        } else {
            break;
        }
    }
    println!("PROBE speech frozen, model requests including original={seen}, dispatched={}, goal unchanged={}",log.lock().len(),rt.task_ledger.current_goal()=="点击设置");
    assert!(log.lock().is_empty());
    rt.task_ledger.release_speech_freeze(token);
    rt.submit_turn(UserInputTurn::Text("停".into()));
    let _ = fs::remove_dir_all(dir);
    assert_eq!(
        seen, 1,
        "hold requests while waiting for speech, do not repeatedly spend the model step budget"
    );
}

async fn until(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition failed");
}

#[tokio::test]
async fn fast_reply_during_ask_user_must_resume() {
    let (rt, li, dir, _) = fixture("fast_reply").await;
    rt.deliver_user_utterance("打开第二个文档".into(), None);
    let mut ws = accept(&li).await;
    let _req = request(&mut ws).await;
    ws.send(Message::Text(
        json!({"type":"response.created","response":{"id":"ask"}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let item = fn_call_item(
        "c1",
        "ask_user",
        json!({
            "kind":"disambiguate_file","question":"同名文件有两份，打开哪一份？",
            "options":[{"id":"a","label":"第一份","value":"v1"},{"id":"b","label":"第二份","value":"v2"}]
        }),
    );
    ws.send(Message::Text(
        json!({"type":"response.output_item.done","item":item})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    until(|| rt.task_ledger.is_awaiting_answer()).await;
    let inbox = rt.agent_inbox.lock().is_some();
    let (lost, _) = tokio::sync::watch::channel(false);
    rt.deliver_streaming_clause_with_seq(&AtomicBool::new(true), &lost, "第二份", None);
    let _ = ws.send(Message::Text(json!({"type":"response.completed","response":{"id":"ask","output":[item],"usage":{"input_tokens":64}}}).to_string().into())).await;
    let follow = tokio::time::timeout(Duration::from_millis(900), async {
        let mut second = accept(&li).await;
        request(&mut second).await
    })
    .await
    .expect("visible prompt must accept even an immediate answer");
    assert!(!inbox, "old receiver still owned the prompt");
    assert!(follow.to_string().contains("第二份"));
    assert!(rt.task_ledger.pending_question().is_none());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn audio_only_late_delegation_must_not_claim_a_popup() {
    use crate::openai_live_runner::{run_live_video_session_for_test, LiveUserCmd};
    use doudive_ark::openai_live_session::{LiveSessionEvent, OpenAiLiveSession};
    let (rt, _li, dir, _) = fixture("late_delegate").await;
    rt.task_ledger.begin_task("点击设置");
    let (itx, mut irx) = tokio::sync::mpsc::unbounded_channel::<String>();
    *rt.agent_inbox.lock() = Some((1, itx));
    let (session, peer) = OpenAiLiveSession::new_synthetic(false);
    let slot = Arc::new(Mutex::new(Some(session)));
    *rt.test_live_session_factory.lock() = Some(Arc::new(move || {
        slot.lock()
            .take()
            .ok_or_else(|| anyhow::anyhow!("consumed"))
    }));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let exec = rt.clone();
    let settings = rt.settings.read().clone();
    let task = tokio::spawn(async move {
        run_live_video_session_for_test(&exec, &settings, &mut rx, &Arc::new(AtomicBool::new(true)))
            .await
    });
    peer.event_tx
        .send(LiveSessionEvent::SessionStarted {
            session_id: Some("sim_audio".into()),
            at: Instant::now(),
        })
        .unwrap();
    peer.event_tx
        .send(LiveSessionEvent::InputTranscriptDelta {
            event_id: "asr1".into(),
            delta: "点击设置。".into(),
            start_ms: 100,
            end_ms: 510,
        })
        .unwrap();
    let clause = tokio::time::timeout(Duration::from_secs(2), irx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(clause.contains("点击设置"));
    peer.event_tx
        .send(LiveSessionEvent::DelegationCreated {
            event_id: "evt1".into(),
            delegation_id: "del1".into(),
            target: "client".into(),
            offset_ms: 510,
        })
        .unwrap();
    let extra = tokio::time::timeout(Duration::from_millis(200), irx.recv())
        .await
        .ok()
        .flatten();
    println!(
        "PROBE no video, no UI change, late delegation for consumed speech: extra inbox={extra:?}"
    );
    tx.send(LiveUserCmd::Shutdown).unwrap();
    assert!(task.await.unwrap());
    let _ = fs::remove_dir_all(dir);
    assert!(
        extra.is_none(),
        "audio-only delegation is not evidence of a visual change"
    );
}

#[tokio::test]
async fn acoustic_onsets_before_one_real_delta_must_not_strand_a_freeze() {
    use crate::openai_live_runner::{run_loopback_ears, LiveUserCmd};
    let (rt, li, dir, log) = fixture("two_onsets").await;
    rt.deliver_user_utterance("点击第一项".into(), None);
    let mut model = accept(&li).await;
    let _req = request(&mut model).await;
    drop(li); // Prewarming cannot reach an external provider.
    let voice = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = format!("http://{}/v1", voice.local_addr().unwrap());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let exec = rt.clone();
    let task = tokio::spawn(async move {
        run_loopback_ears(exec, &addr, rx, Arc::new(AtomicBool::new(true))).await;
    });
    let mut ws = accept(&voice).await;
    let setup = request(&mut ws).await;
    assert_eq!(setup["type"], "session.update");
    ws.send(Message::Text(
        json!({"type":"session.updated"}).to_string().into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(rt.is_task_running());
    assert!(!rt.task_ledger.is_speech_frozen());
    // A/B branch removes raw 20ms acoustic freeze to eliminate false pauses on clicks/ambient noise.
    tx.send(LiveUserCmd::Audio(vec![0.15; 320])).unwrap();
    for _ in 0..10 {
        tx.send(LiveUserCmd::Audio(vec![0.; 320])).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!rt.task_ledger.is_speech_frozen());
    ws.send(Message::Text(
        json!({"type":"conversation.item.input_audio_transcription.completed","transcript":"改点第二项。"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    until(|| rt.task_ledger.current_goal().contains("第二项")).await;
    let frozen = rt.task_ledger.is_speech_frozen();
    send_ws_turn(
        &mut model,
        "r0",
        vec![fn_call_item(
            "c1",
            "gui_click",
            json!({"x":122,"y":201,"target":"第一项"}),
        )],
        None,
    )
    .await;
    let next = request(&mut model).await;
    assert!(next.to_string().contains("第二项"));
    send_ws_turn(
        &mut model,
        "r1",
        vec![
            fn_call_item(
                "c2",
                "gui_click",
                json!({"x":140,"y":232,"target":"第二项"}),
            ),
            done("d", ""),
        ],
        None,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(160)).await;
    println!("PROBE streaming ears, two acoustic onsets, one accepted correction: frozen={frozen}, corrected dispatches={:?}, active={} phase={:?}",*log.lock(),rt.is_task_running(),rt.task_ledger.current_phase());
    tx.send(LiveUserCmd::Shutdown).unwrap();
    task.await.unwrap();
    rt.submit_turn(UserInputTurn::Text("停".into()));
    let _ = fs::remove_dir_all(dir);
    assert!(
        !frozen && log.lock().iter().any(|d| d.contains("第二项")),
        "one corrected utterance left an older freeze alive"
    );
}

#[tokio::test]
async fn a_no_click_correction_must_block_a_fresh_click_even_with_new_id() {
    let (rt, li, dir, log) = fixture("block_new_click").await;
    rt.deliver_user_utterance("打开浏览器，点设置".into(), None);
    let mut ws = accept(&li).await;
    let _req = request(&mut ws).await;
    let (lost, _) = tokio::sync::watch::channel(false);
    rt.deliver_streaming_clause_with_seq(
        &AtomicBool::new(true),
        &lost,
        "不要点了，只看这页，指给我看",
        None,
    );
    send_ws_turn(
        &mut ws,
        "r_old",
        vec![fn_call_item(
            "stale",
            "gui_click",
            json!({"x":121,"y":221,"target":"设置"}),
        )],
        None,
    )
    .await;
    let next = request(&mut ws).await;
    let has_correction = next.to_string().contains("不要点了");
    assert!(log.lock().is_empty(), "old action ran");
    assert!(has_correction && !has_tool(&next, "gui_click"));
    let click_exposed = has_tool(&next, "gui_click");
    send_ws_turn(
        &mut ws,
        "r_new",
        vec![
            fn_call_item(
                "fresh",
                "gui_click",
                json!({"x":122,"y":221,"target":"设置"}),
            ),
            done("d1", ""),
        ],
        None,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(180)).await;
    println!("PROBE new model call after no-click correction: has_correction={has_correction}, click_offered={click_exposed}, dispatched={:?}, phase={:?}",*log.lock(),rt.task_ledger.current_phase());
    rt.submit_turn(UserInputTurn::Text("停".into()));
    let _ = fs::remove_dir_all(dir);
    assert!(
        log.lock().is_empty(),
        "new tool call despite the latest no-click request"
    );
}

#[tokio::test]
async fn old_response_must_stop_after_real_speech_timeout() {
    use crate::openai_live_runner::{run_loopback_ears, LiveUserCmd};
    let (rt, li, dir, log) = fixture("real_lease").await;
    rt.deliver_user_utterance("点击设置".into(), None);
    let mut model = accept(&li).await;
    let _req = request(&mut model).await;
    drop(li);
    let voice = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = format!("http://{}/v1", voice.local_addr().unwrap());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let exec = rt.clone();
    let task = tokio::spawn(async move {
        run_loopback_ears(exec, &addr, rx, Arc::new(AtomicBool::new(true))).await;
    });
    let mut ws = accept(&voice).await;
    assert_eq!(request(&mut ws).await["type"], "session.update");
    ws.send(Message::Text(
        json!({"type":"session.updated"}).to_string().into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(!rt.task_ledger.is_speech_frozen());
    // A/B branch removes raw acoustic freeze / 12s auto-kill; an explicit streaming stop phrase
    // immediately cancels the in-flight response with zero stale click dispatched.
    tx.send(LiveUserCmd::Audio(vec![0.15; 320])).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!rt.task_ledger.is_speech_frozen());
    ws.send(Message::Text(
        json!({"type":"conversation.item.input_audio_transcription.delta","delta":"停"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    until(|| !rt.is_task_running()).await;
    let item = fn_call_item("old", "gui_click", json!({"x":120,"y":235,"target":"设置"}));
    let d = done("end", "");
    for a in [&item, &d] {
        let _ = model
            .send(Message::Text(
                json!({"type":"response.output_item.done","item":a})
                    .to_string()
                    .into(),
            ))
            .await;
    }
    let _ = model.send(Message::Text(json!({"type":"response.completed","response":{"id":"delayed","output":[item,d],"usage":{"input_tokens":64}}}).to_string().into())).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    tx.send(LiveUserCmd::Shutdown).unwrap();
    task.await.unwrap();
    let _ = fs::remove_dir_all(dir);
    assert!(
        log.lock().is_empty(),
        "the stopped task must not run a stale click"
    );
}

#[tokio::test]
async fn control_first_click_without_speech_or_correction() {
    let (rt, li, dir, log) = fixture("simple_click").await;
    rt.deliver_user_utterance("点击设置".into(), None);
    let mut ws = accept(&li).await;
    let _req = request(&mut ws).await;
    send_ws_turn(
        &mut ws,
        "r1",
        vec![
            fn_call_item(
                "click",
                "gui_click",
                json!({"x":120,"y":235,"target":"设置"}),
            ),
            done("end", ""),
        ],
        None,
    )
    .await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    println!(
        "PROBE simple click, no correction, 1 model call, dispatches={:?}, phase={:?}",
        *log.lock(),
        rt.task_ledger.current_phase()
    );
    let _ = fs::remove_dir_all(dir);
    assert_eq!(log.lock().len(), 1);
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
}
fn configure_question(l: &TaskLedger) {
    use crate::task_ledger::QuestionOption;
    l.begin_task("查看报价文档");
    l.record_ask_user(
        "disambiguate_file".into(),
        "要看哪一份？".into(),
        vec![
            QuestionOption {
                id: "one".into(),
                label: "第一份".into(),
                value: Some("v1".into()),
            },
            QuestionOption {
                id: "two".into(),
                label: "第二份".into(),
                value: Some("v2".into()),
            },
        ],
    );
}
#[test]
fn control_direct_digit_resolves_the_second_choice() {
    let l = TaskLedger::new();
    configure_question(&l);
    let selected = l
        .resolve_pending_question("2")
        .and_then(|r| r.selected_option)
        .map(|o| o.id);
    println!("PROBE direct digit 2: selected={selected:?}");
    assert_eq!(selected.as_deref(), Some("two"));
}
#[test]
fn corrected_ordinal_must_not_select_the_negated_first_choice() {
    let l = TaskLedger::new();
    configure_question(&l);
    let selected = l
        .resolve_pending_question("不是第一份，是第二份")
        .and_then(|r| r.selected_option)
        .map(|o| o.id);
    println!(
        "PROBE corrected two-choice reply: selected={selected:?}, expected second or clarification"
    );
    assert_ne!(
        selected.as_deref(),
        Some("one"),
        "must not open the rejected option"
    );
}
#[tokio::test]
async fn spoken_digit_must_reach_a_pending_question() {
    use crate::openai_live_runner::{run_loopback_ears, LiveUserCmd};
    let (rt, _li, dir, _) = fixture("short_choice").await;
    configure_question(&rt.task_ledger);
    let voice = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = format!("http://{}/v1", voice.local_addr().unwrap());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let exec = rt.clone();
    let task = tokio::spawn(async move {
        run_loopback_ears(exec, &addr, rx, Arc::new(AtomicBool::new(true))).await;
    });
    let mut ws = accept(&voice).await;
    assert_eq!(request(&mut ws).await["type"], "session.update");
    ws.send(Message::Text(
        json!({"type":"session.updated"}).to_string().into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(75)).await;
    ws.send(Message::Text(
        json!({"type":"conversation.item.input_audio_transcription.completed","transcript":"2"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(180)).await;
    let pending = rt.task_ledger.pending_question().is_some();
    println!(
        "PROBE spoken digit 2 after question (950ms): still_pending={pending}, active={}",
        rt.is_task_running()
    );
    tx.send(LiveUserCmd::Shutdown).unwrap();
    task.await.unwrap();
    let _ = fs::remove_dir_all(dir);
    assert!(
        !pending,
        "a matching digit should not be discarded as idle noise"
    );
}

#[tokio::test]
async fn live_handshake_failure_must_preserve_prestart_speech_on_fallback() {
    use crate::openai_live_runner::{run_loopback_ears, LiveUserCmd};
    use doudive_ark::openai_live_session::{LiveSessionEvent, OpenAiLiveSession};
    let (rt, _li, dir, _) = fixture("early_voice_loss").await;
    rt.settings.write().enable_openai_live_video = true;
    let (session, peer) = OpenAiLiveSession::new_synthetic(true);
    let slot = Arc::new(Mutex::new(Some(session)));
    *rt.test_live_session_factory.lock() = Some(Arc::new(move || {
        slot.lock()
            .take()
            .ok_or_else(|| anyhow::anyhow!("consumed"))
    }));
    let voice = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = format!("http://{}/v1", voice.local_addr().unwrap());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(LiveUserCmd::Audio(vec![0.2; 3200])).unwrap();
    let exec = rt.clone();
    let task = tokio::spawn(async move {
        run_loopback_ears(exec, &addr, rx, Arc::new(AtomicBool::new(true))).await;
    });
    let mut ws = accept(&voice).await;
    assert_eq!(request(&mut ws).await["type"], "session.update");
    ws.send(Message::Text(
        json!({"type":"session.updated"}).to_string().into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    peer.event_tx
        .send(LiveSessionEvent::Closed {
            reason: "test close before session.started".into(),
        })
        .unwrap();
    let prestart = tokio::time::timeout(Duration::from_millis(450), recv_ws_json(&mut ws))
        .await
        .ok();
    tx.send(LiveUserCmd::Audio(vec![0.15; 3200])).unwrap();
    let after = request(&mut ws).await;
    println!("PROBE Live failed before started, 200ms opening audio reached fallback={}, 200ms later audio reached fallback={}",
    prestart.is_some(),after["type"]=="input_audio_buffer.append");
    tx.send(LiveUserCmd::Shutdown).unwrap();
    task.await.unwrap();
    let _ = fs::remove_dir_all(dir);
    assert_eq!(after["type"], "input_audio_buffer.append");
    assert!(
        prestart.is_some(),
        "short pre-start audio silently dropped during failover"
    );
}

#[test]
fn native_answers_are_bound_to_the_visible_question_and_cannot_be_replayed() {
    use crate::task_ledger::BriefResponse;
    let l = TaskLedger::new();
    configure_question(&l);
    let b = l.current_brief().unwrap();
    let pq = b.pending_question.unwrap();
    let event = |id: &str, q: u64, rev: u64| {
        serde_json::from_value(json!({
            "task_id":pq.task_id, "session_gen":b.session_gen, "display_rev":rev,
            "list_rev": b.list_rev, "question_id":q, "ids":[id]
        }))
        .unwrap()
    };
    for input in [
        "0",
        "3",
        "第一份或第二份",
        "不要第一份",
        "不是第二份",
        "第十份",
        "第二份，第一份",
    ] {
        assert!(l.resolve_pending_question(input).is_none(), "{input}");
        assert!(l.is_awaiting_answer());
    }
    assert!(l
        .apply_brief_action(event("two", pq.question_id + 1, b.display_rev))
        .is_none());
    assert!(l
        .apply_brief_action(event("two", pq.question_id, b.display_rev + 1))
        .is_none());
    assert!(l
        .apply_brief_action(event("发出去", pq.question_id, b.display_rev))
        .is_none());
    let tap = || event("two", pq.question_id, b.display_rev);
    let Some(BriefResponse::Answer(res)) = l.apply_brief_action(tap()) else {
        panic!("missing answer")
    };
    assert_eq!(res.selected_option.unwrap().value.as_deref(), Some("v2"));
    assert!(l.apply_brief_action(tap()).is_none());
    l.clear_session_task();
    configure_question(&l);
    assert!(l.apply_brief_action(tap()).is_none());
    assert!(!l.is_send_authorized());
}

#[test]
fn interrupted_tickets_and_proofs_cannot_be_resurrected() {
    let l = TaskLedger::new();
    l.begin_task("看看这页");
    let proof = l.evaluate_completion().unwrap();
    let token = l.freeze_for_speech();
    l.apply_live_amendment("还是只看这页", 280);
    assert!(l.has_speech_lease(token));
    l.interrupt_unfinished_speech(token);
    l.set_working_stage(crate::task_ledger::SanitizedStage::Executing);
    assert!(l.is_paused() && l.commit_answered(false).is_err());
    let _ = l.try_resume_paused().unwrap();
    assert!(l.commit_verified_done_proof(&proof, false).is_err());
    let current = l.evaluate_completion().unwrap();
    l.revoke_screen_share();
    assert!(l.commit_response_proof(&current, false, true).is_err());
    l.begin_task("打开计算器");
    let old = l.prepare_write_ticket(
        &AgentAction::OpenApp {
            app_name: "计算器".into(),
        },
        None,
        None,
    );
    l.mark_paused("未知输入");
    let _ = l.try_resume_paused().unwrap();
    assert!(l
        .authorize_write(&old, CheckStage::FinalCommit, None, &AtomicBool::new(false))
        .is_err());
    l.apply_live_amendment("不要点了，只看这页", 280);
    let fresh = l.prepare_write_ticket(
        &AgentAction::OpenApp {
            app_name: "计算器".into(),
        },
        None,
        None,
    );
    assert!(l
        .authorize_write(
            &fresh,
            CheckStage::FinalCommit,
            None,
            &AtomicBool::new(false)
        )
        .is_err());
}

#[test]
fn identical_titles_do_not_verify_a_different_site() {
    let l = TaskLedger::new();
    l.begin_task("打开 OpenAI 官网");
    fixed_scene(&l);
    let mut fake = chrome();
    fake.web.as_mut().unwrap().origin = "https://openai.com.example.org".into();
    assert!(l
        .verify_done_observation(
            &[],
            &["OpenAI".into()],
            None,
            Some(&fake),
            Some("com.google.Chrome")
        )
        .is_err());
}

#[tokio::test]
async fn exact_app_requests_are_local_and_verified_even_when_model_is_offline() {
    use doudive_bridge::BridgeEvent;
    for (typed, initial, verify, phrase) in [
        (true, false, true, "打开计算器"),
        (false, false, true, "打开计算器"),
        (true, true, true, "打开计算器"),
        (true, false, false, "打开计算器"),
        (false, false, true, "请打开一下计算器"),
        (false, false, true, "帮我把计算器打开"),
        (false, false, true, "先帮我打开计算器"),
    ] {
        let (rt, listener, dir, log) = fixture("local_launch").await;
        let target = || TestSceneOverride {
            front_pid: Some(351),
            front_bundle: Some("com.apple.calculator".into()),
            ..Default::default()
        };
        if initial {
            *rt.test_scene_override.lock() = Some(target());
        }
        let calls = log.clone();
        let weak = Arc::downgrade(&rt);
        *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
            assert!(matches!(action,AgentAction::OpenApp{app_name} if app_name=="计算器"));
            calls.lock().push(action.short_description());
            if verify {
                *weak.upgrade().unwrap().test_scene_override.lock() = Some(target());
            }
            Ok("Opened and activated app 计算器".into())
        }));
        let before = Instant::now();
        if typed {
            rt.handle_bridge_event(BridgeEvent::EditorFocus(true));
            rt.handle_bridge_event(BridgeEvent::TextSubmit("打开计算器".into()));
            rt.handle_bridge_event(BridgeEvent::EditorFocus(false));
        } else {
            let (lost, _) = tokio::sync::watch::channel(false);
            rt.deliver_streaming_clause_with_seq(&AtomicBool::new(true), &lost, phrase, None);
            wait_for_outer_turn(&rt, Duration::from_secs(1)).await;
        }
        wait_for_outer_turn(&rt, Duration::from_secs(1)).await;
        assert_eq!(log.lock().len(), if initial { 0 } else { 1 });
        assert_eq!(
            rt.task_ledger.is_verified_done_or_answered().is_some(),
            verify
        );
        assert_eq!(rt.task_ledger.is_paused(), !verify);
        println!(
            "LOCAL typed={typed} already={initial} verified={verify} elapsed_ms={}",
            before.elapsed().as_millis()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[test]
fn similar_window_titles_are_not_app_identity() {
    for (expected, bundle, ax) in [
        ("计算器", "com.apple.finder", "计算器"),
        ("Safari", "com.apple.SafariHelper", "Safari"),
        ("系统设置", "com.example.设置", "设置"),
    ] {
        assert!(!crate::task_ledger::app_matches_observed(
            expected,
            Some(bundle),
            Some(ax)
        ));
    }
}

#[tokio::test]
async fn session_controls_preempt_the_model_for_both_input_paths() {
    for spoken in [false, true] {
        let (rt, li, dir, log) = fixture("session-controls").await;
        rt.submit_turn(UserInputTurn::Text("请帮我打开项目窗口".into()));
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        let goal = rt.task_ledger.current_goal();
        let id = rt.task_ledger.current_ids().0;
        let (lost, _) = tokio::sync::watch::channel(false);
        let control = |text: &str| {
            if spoken {
                let seq = rt.task_ledger.freeze_for_speech();
                rt.deliver_streaming_clause_with_seq(
                    &AtomicBool::new(true),
                    &lost,
                    text,
                    Some(seq),
                );
                assert!(!rt.task_ledger.is_speech_frozen());
            } else {
                rt.handle_bridge_event(doudive_bridge::BridgeEvent::TextSubmit(text.to_owned()));
            }
        };
        control("关麦");
        assert!(rt.is_task_running() && !rt.task_ledger.is_paused());
        assert_eq!(rt.task_ledger.current_goal(), goal);
        let now = Instant::now();
        control("暂停");
        assert!(rt.task_ledger.is_paused());
        wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
        println!(
            "LOCAL_PAUSE spoken={spoken} elapsed_us={}",
            now.elapsed().as_micros()
        );
        assert!(rt.task_ledger.is_paused());
        assert!(log.lock().is_empty());
        assert_eq!(rt.task_ledger.current_ids().0, id);
        assert_eq!(rt.task_ledger.current_goal(), goal);
        assert!(rt.task_ledger.is_verified_done_or_answered().is_none());
        control("停止任务");
        assert!(rt.task_ledger.is_hard_stopped());
        let _ = fs::remove_dir_all(dir);
    }
}

#[test]
fn a_guide_uses_semantic_controls_not_recycled_ax_ids_or_layout_changes() {
    use crate::walkthrough::Step;
    let el = |id: &str, role: &str, title: &str| doudive_macos_sys::ReadableElement {
        id: id.into(),
        role: role.into(),
        title: title.into(),
        value: String::new(),
        focused: false,
        enabled: true,
        occluded: false,
        checked: None,
        cx: 44,
        cy: 30,
        x1: 30,
        y1: 20,
        x2: 58,
        y2: 40,
    };
    let mut base = chrome();
    base.elements.push(el("e1", "AXMenuBarItem", "文件"));
    let gate = Step::new(
        1,
        true,
        Some(10),
        Some(Arc::new(base.clone())),
        "",
        "点「文件」",
    );
    let mut after = base.clone();
    after.elements[0].id = "e2".into();
    after.elements[0].cy = 160;
    after.elements.push(el("e3", "AXStaticText", "导出为 PDF"));
    after.elements.push(el("e4", "AXMenuItem", "导入"));
    let advance = |n, after: Option<&doudive_macos_sys::AxSnapshot>, id| {
        gate.permits(n, after, id, "", "点击「导出为 PDF」")
    };
    assert!(!advance(2, Some(&after), Some(10)));
    assert!(!advance(2, None, Some(10)));
    assert!(!gate.finished(Some(&after), Some(10)));
    after.elements.push(el("e1", "AXMenuItem", "导出为 PDF…"));
    assert!(advance(2, Some(&after), Some(10)));
    assert!(!advance(3, Some(&after), Some(10)));
    assert!(!advance(2, Some(&after), Some(23)));
    assert!(!advance(1, Some(&after), Some(10)));
    after.app_pid += 1;
    assert!(!advance(2, Some(&after), Some(10)));
}

#[tokio::test]
async fn ambiguous_reference_cannot_turn_into_a_new_click_under_the_pointer() {
    for (spoken, busy) in [(true, true), (false, true), (true, false), (false, false)] {
        let (rt, li, dir, log) = fixture("reference-no-anchor").await;
        let _ws = if busy {
            rt.submit_turn(UserInputTurn::Text("把这页给我讲一下".into()));
            let mut ws = accept(&li).await;
            let _ = request(&mut ws).await;
            Some(ws)
        } else {
            None
        };
        if spoken {
            let (lost, _) = tokio::sync::watch::channel(false);
            rt.deliver_streaming_clause_with_seq(&AtomicBool::new(true), &lost, "点刚才那个", None);
        } else {
            rt.handle_bridge_event(doudive_bridge::BridgeEvent::TextSubmit(
                "点刚才那个".to_owned(),
            ));
        }
        wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
        assert!(log.lock().is_empty());
        assert_eq!(rt.task_ledger.is_paused(), busy);
        assert!(tokio::time::timeout(Duration::from_millis(60), li.accept())
            .await
            .is_err());
        let _ = fs::remove_dir_all(dir);
    }
}

#[test]
fn only_the_latest_request_can_bind_a_click_to_a_pointer() {
    use crate::pointing::ClickKind;
    use crate::task_ledger::TaskPhase;
    let ledger = TaskLedger::new();
    ledger.begin_task("点这个按钮");
    assert_eq!(ledger.point_request(), Some((1, Some(ClickKind::Single))));
    ledger.apply_live_amendment("右键点击这里", 280);
    assert_eq!(ledger.point_request(), Some((2, Some(ClickKind::Right))));
    ledger.apply_live_amendment("打开计算器", 280);
    assert_eq!(ledger.point_request(), None);
    ledger.cancel_pending_point(ledger.current_ids());
    assert!(matches!(
        ledger.current_phase(),
        Some(TaskPhase::Working(_))
    ));
    ledger.begin_task("用箭头指出设置在哪");
    let old = ledger.current_ids();
    ledger.begin_task("用箭头指出帮助在哪");
    ledger.cancel_pending_point(old);
    assert!(matches!(
        ledger.current_phase(),
        Some(TaskPhase::Working(_))
    ));
    ledger.cancel_pending_point(ledger.current_ids());
    assert!(matches!(ledger.current_phase(), Some(TaskPhase::Cancelled)));
    assert!(!ledger.is_hard_stopped());
}

#[tokio::test]
async fn missing_onset_control_pauses_before_asking_the_model_to_click() {
    let (rt, li, dir, log) = fixture("point-no-onset").await;
    rt.submit_turn(UserInputTurn::Text("点这个按钮".into()));
    let peer = tokio::spawn(async move {
        let ws = accept(&li).await;
        Some(ws)
    });
    wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
    peer.abort();
    assert!(rt.task_ledger.is_paused());
    assert!(log.lock().is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn typed_single_marker_uses_one_read_only_response_without_a_done_round_trip() {
    let (rt, li, dir, log) = fixture("one-arrow").await;
    rt.handle_bridge_event(doudive_bridge::BridgeEvent::TextSubmit(
        "用箭头指出设置在哪".into(),
    ));
    let mut ws = accept(&li).await;
    let request = request(&mut ws).await;
    assert!(has_tool(&request, "annotate_callout") && !has_tool(&request, "gui_click"));
    assert_eq!(request["tools"].as_array().unwrap().len(), 3);
    assert_eq!(request["reasoning"]["effort"], "none");
    assert!(!request.to_string().contains("gui_plan"));
    send_ws_turn(&mut ws, "resp_1", vec![arrow("point")], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    assert_eq!(log.lock().len(), 1);
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn single_arrow_overrides_a_model_circle_and_accidental_wait_for_user() {
    let (rt, li, dir, _) = fixture("arrow-model-style").await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let screen = seen.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |act| {
        screen.lock().push(act.clone());
        Ok("visible".into())
    }));
    rt.submit_turn(UserInputTurn::Text("用箭头指出设置在哪".into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    let wrong = fn_call_item(
        "point",
        "annotate_callout",
        json!({"x":710,"y":123,"style":"circle","tip":"设置在这里","target":"设置",
               "wait_for_user":true, "step_number":2}),
    );
    send_ws_turn(&mut ws, "resp_1", vec![wrong], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    assert!(
        matches!(seen.lock().as_slice(), [AgentAction::AnnotateCallout {
        style, wait_for_user: false, step_number: None, ..
    }] if style == "arrow")
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn live_word_bursts_make_one_task_even_with_a_delegation_in_the_middle() {
    use crate::openai_live_runner::{run_live_video_session_for_test, LiveUserCmd};
    use doudive_ark::openai_live_session::{LiveSessionEvent, OpenAiLiveSession};
    let (rt, _, dir, _) = fixture("live-word-bursts").await;
    rt.task_ledger.begin_task("辅助查看");
    let (itx, mut irx) = tokio::sync::mpsc::unbounded_channel();
    *rt.agent_inbox.lock() = Some((1, itx));
    let (session, peer) = OpenAiLiveSession::new_synthetic(false);
    let slot = Mutex::new(Some(session));
    *rt.test_live_session_factory.lock() = Some(Arc::new(move || {
        slot.lock()
            .take()
            .ok_or_else(|| anyhow::anyhow!("no second session"))
    }));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let exec = rt.clone();
    let settings = rt.settings.read().clone();
    let job = tokio::spawn(async move {
        run_live_video_session_for_test(&exec, &settings, &mut rx, &Arc::new(AtomicBool::new(true)))
            .await
    });
    peer.event_tx
        .send(LiveSessionEvent::SessionStarted {
            session_id: None,
            at: Instant::now(),
        })
        .unwrap();
    for (n, (delay, text)) in [(0, "请用箭头"), (407, "指出蓝色方块"), (369, "的位置")]
        .into_iter()
        .enumerate()
    {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        assert!(irx.try_recv().is_err(), "split before {text}");
        peer.event_tx
            .send(LiveSessionEvent::InputTranscriptDelta {
                event_id: format!("word_{n}"),
                delta: text.into(),
                start_ms: 100 + n as u64 * 400,
                end_ms: 500 + n as u64 * 400,
            })
            .unwrap();
        if n == 0 {
            peer.event_tx
                .send(LiveSessionEvent::DelegationCreated {
                    event_id: "perceived".into(),
                    delegation_id: "d1".into(),
                    target: "client".into(),
                    offset_ms: 500,
                })
                .unwrap();
        }
    }
    let only = tokio::time::timeout(Duration::from_secs(2), irx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(only.ends_with("请用箭头指出蓝色方块的位置"), "{only}");
    tx.send(LiveUserCmd::Shutdown).unwrap();
    assert!(job.await.unwrap());
    assert!(irx.try_recv().is_err());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn only_observed_sources_can_be_reopened_and_stale_references_do_nothing() {
    use crate::task_ledger::{
        BriefProposal, BriefResponse, BriefSource, EgressSurface, LocalBriefCommand,
    };
    let (rt, _, dir, _) = fixture("verified-sources").await;
    rt.task_ledger.begin_task("只看当前页面");
    let mut ax = chrome();
    ax.elements.push(doudive_macos_sys::ReadableElement {
        id: "e1".into(),
        role: "AXButton".into(),
        title: "产品设置".into(),
        value: String::new(),
        enabled: true,
        occluded: false,
        focused: false,
        checked: None,
        cx: 155,
        cy: 160,
        x1: 125,
        y1: 136,
        x2: 185,
        y2: 184,
    });
    let surface = EgressSurface {
        front_pid: Some(884),
        front_bundle: Some("com.google.Chrome".into()),
        window_id: Some(120),
        display_id: Some(0),
        ..Default::default()
    };
    let proposal = |number, id: &str, label: &str, rect: [f64; 4]| BriefSource {
        id: id.into(),
        number,
        label: label.into(),
        rect: Some(rect),
        paragraph: None,
        kind: "screen".into(),
        anchor: None,
    };
    let area = [100.0, 120.0, 220.0, 200.0];
    let sources = crate::brief_sources::verified(
        &rt,
        vec![
            proposal(1, "one", "当前控件为产品设置", area),
            proposal(2, "two", "删除记录", area),
            proposal(3, "bounds", "产品设置", [-1.0, 100.0, 200.0, 200.0]),
            proposal(4, "dup", "产品设置", area),
            proposal(5, "dup", "产品设置", area),
        ],
        Some(&ax),
        Some(&surface),
    );
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].label, "产品设置");
    let snap = rt.task_ledger.apply_brief_proposal(BriefProposal {
        sources,
        ..Default::default()
    });
    let event = json!({"source_id":"one","task_id":snap.task_id,"session_gen":snap.session_gen,"display_rev":snap.display_rev,"list_rev":snap.list_rev});
    let send = || {
        rt.task_ledger
            .apply_brief_action(serde_json::from_value(event.clone()).unwrap())
    };
    assert!(matches!(send(), Some(BriefResponse::Source(_))));
    assert!(matches!(
        rt.task_ledger
            .try_handle_local_brief_command("第 2 条依据在哪？"),
        Some(LocalBriefCommand::SourceUnavailable)
    ));
    rt.task_ledger.try_handle_local_brief_command("收起简报");
    assert!(send().is_none());
    rt.task_ledger.clear_session_task();
    assert!(send().is_none());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn controls_stress_ordered_work_and_stop_never_wait_for_a_late_response() {
    use doudive_bridge::BridgeEvent;
    let (rt, li, dir, log) = fixture("ordered-controls").await;
    let post = rt.ui_handler().unwrap();
    let mut start_times = Vec::new();
    let mut stop_times = Vec::new();
    let mut attempts = Vec::with_capacity(30);
    let mut previous_id = 0;
    for cycle in 1..=30 {
        let started = Instant::now();
        post(BridgeEvent::TextSubmit("点击设置".to_owned()));
        tokio::time::timeout(Duration::from_secs(3), async {
            while rt.agent_inbox.lock().is_none() || rt.task_ledger.is_hard_stopped() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        let ready_us = started.elapsed().as_micros();
        start_times.push(ready_us);
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        let id = rt.task_ledger.current_ids().0;
        let now = Instant::now();
        post(BridgeEvent::StopClicked);
        assert!(rt.task_ledger.is_hard_stopped());
        let stop_us = now.elapsed().as_micros();
        stop_times.push(stop_us);
        let detached = rt.agent_inbox.lock().is_none() && rt.agent_audio_inbox.lock().is_none();
        let phase = rt.task_ledger.current_phase();
        let outer = rt.last_outer_status.lock().clone();
        let cancelled = phase == Some(crate::task_ledger::TaskPhase::Cancelled)
            && outer.as_deref() == Some("Cancelled");
        let terminal_us = now.elapsed().as_micros();
        assert!(
            detached && cancelled,
            "cycle={cycle} detached={detached} phase={phase:?} outer={outer:?} stop_us={stop_us}"
        );
        let offered=ws.send(Message::Text(json!({"type":"response.output_item.done","item":fn_call_item("late","gui_click",json!({"x":140,"y":232,"target":"设置"}))}).to_string().into())).await.is_ok();
        until(|| !rt.is_task_running() && rt.agent_inbox.lock().is_none()).await;
        let dispatches = log.lock().len();
        assert_eq!(dispatches, 0);
        assert!(id > previous_id, "the next cycle must own a fresh task");
        previous_id = id;
        attempts.push(json!({"cycle":cycle,"task":id,"ready_us":ready_us,"stop_us":stop_us,
            "terminal_us":terminal_us,"late_write_ok":offered,"detached":detached,"cancelled":cancelled,
            "dispatches":dispatches,"elapsed_us":started.elapsed().as_micros()}));
    }
    println!("LOCAL_SAMPLES {}", serde_json::Value::Array(attempts));
    for (name, mut samples) in [("start", start_times), ("stop", stop_times)] {
        samples.sort_unstable();
        println!(
            "LOCAL_TIMING {name} n=30 p50_us={} p95_us={} max_us={}",
            samples[14], samples[28], samples[29]
        );
        assert!(samples[28] < 100_000);
    }
    drop(post);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn fresh_mic_after_stop_permits_only_new_live_video_without_resurrecting_work() {
    use crate::task_ledger::{EgressKind, EgressSurface, ShareScopeMode};
    let l = TaskLedger::new();
    let old = l.grant_screen_share(ShareScopeMode::FullDisplay(13));
    let surface = EgressSurface {
        display_id: Some(13),
        front_pid: Some(17),
        window_id: Some(70),
        ..Default::default()
    };
    let video = |epoch| {
        l.verify_egress(EgressKind::LiveVideoFrame, &surface, Some(epoch))
            .is_ok()
    };
    assert!(video(old));
    l.trigger_hard_stop();
    assert!(!video(old));
    l.reopen_live_after_stop();
    let new = l.share_epoch();
    assert!(l.is_hard_stopped() && !video(old) && video(new));
    assert!(!l.live_epoch_is_open(old) && l.live_epoch_is_open(new));
    assert!(l
        .verify_egress(EgressKind::TerraKeyframe, &surface, Some(new))
        .is_err());
    assert!(l
        .verify_egress(
            EgressKind::LiveVideoFrame,
            &EgressSurface::default(),
            Some(new)
        )
        .is_err());
    l.close_reopened_live();
    assert!(!video(new));
    l.revoke_screen_share();
    l.reopen_live_after_stop();
    assert!(!video(l.share_epoch()));
    let window = l.grant_screen_share(ShareScopeMode::BoundWindow {
        pid: 17,
        window_id: 70,
    });
    l.reopen_live_after_stop();
    assert!(!video(window));
}

#[tokio::test]
async fn silent_live_socket_after_foreground_speech_falls_back_without_dispatch() {
    use crate::openai_live_runner::{run_live_video_session_for_test, LiveUserCmd};
    use doudive_ark::openai_live_session::{LiveSessionEvent, OpenAiLiveSession};
    let (rt, li, dir, log) = fixture("silent-live-socket").await;
    let (session, peer) = OpenAiLiveSession::new_synthetic(false);
    let slot = Mutex::new(Some(session));
    *rt.test_live_session_factory.lock() = Some(Arc::new(move || {
        slot.lock()
            .take()
            .ok_or_else(|| anyhow::anyhow!("unexpected restart"))
    }));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let exec = rt.clone();
    let settings = rt.settings.read().clone();
    let job = tokio::spawn(async move {
        run_live_video_session_for_test(&exec, &settings, &mut rx, &Arc::new(AtomicBool::new(true)))
            .await
    });
    peer.event_tx
        .send(LiveSessionEvent::SessionStarted {
            session_id: None,
            at: Instant::now(),
        })
        .unwrap();
    for _ in 0..25 {
        tx.send(LiveUserCmd::Audio(vec![0.14; 320])).unwrap();
    }
    let result = tokio::time::timeout(Duration::from_secs(8), job)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !result,
        "an unresponsive session must release control for transcription"
    );
    assert!(log.lock().is_empty() && !rt.is_task_running());
    assert!(tokio::time::timeout(Duration::from_millis(40), li.accept())
        .await
        .is_err());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn silent_execution_stream_is_paused_once_without_dispatch_or_replay() {
    let (rt, li, dir, log) = fixture("silent-response").await;
    rt.settings.write().model_speed = doudive_config::ModelSpeed::Fastest;
    rt.submit_turn(UserInputTurn::Text("点击第一项".into()));
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    ws.send(Message::Text(
        json!({"type":"response.created","response":{"id":"silent"}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    wait_for_outer_turn(&rt, Duration::from_secs(11)).await;
    assert!(
        rt.task_ledger.is_paused(),
        "{:?}",
        rt.task_ledger.current_phase()
    );
    assert!(log.lock().is_empty());
    assert!(tokio::time::timeout(Duration::from_millis(70), li.accept())
        .await
        .is_err());
    let _ = fs::remove_dir_all(dir);
}

fn article_fixture(rt: &DoudiveRuntime) {
    let mut ax = chrome();
    let page = ax.web.as_mut().unwrap();
    page.origin = "https://help.fixture.invalid".into();
    page.title = "Renewal and expiration. Test credits expire in 31 days.".into();
    *rt.test_ax_override.lock() = Some(Arc::new(ax));
}

fn article_answer() -> Value {
    fn_call_item(
        "brief_1",
        "present_brief",
        json!({"title":"测试积分有效期",
        "sections":[{"heading":"有效期","body":"测试文章说明，积分在 31 天后过期。"}]}),
    )
}

#[tokio::test]
async fn article_question_uses_offscreen_evidence_without_a_second_generation() {
    let (rt, li, dir, log) = fixture("article-quick").await;
    article_fixture(&rt);
    rt.submit_turn(UserInputTurn::Text("这个积分能一直保留吗？".into()));
    // Deliberately withhold the WebSocket handshake. A verbatim source
    // should already be on screen; no answer can yet have been verified.
    tokio::time::timeout(Duration::from_secs(1), async {
        while rt.brief_push_log.lock().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the article must not wait for a connection");
    assert!(rt.brief_push_log.lock()[0].ephemeral);
    assert!(rt.task_ledger.is_verified_done_or_answered().is_none());
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    assert!(req.to_string().contains("31 days"));
    assert!(has_tool(&req, "gui_scroll"));
    for name in [
        "gui_type",
        "gui_hotkey",
        "gui_click",
        "gui_open_app",
        "gui_word_doc",
        "gui_memory",
    ] {
        assert!(!has_tool(&req, name), "{name}");
    }
    send_ws_turn(&mut ws, "read_1", vec![article_answer()], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(
        rt.task_ledger.is_verified_done_or_answered().is_some(),
        "{:?}",
        rt.task_ledger.current_phase()
    );
    assert!(log.lock().is_empty());
    let panels = rt.brief_push_log.lock();
    assert!(matches!(panels.as_slice(),[pre,answer] if pre.ephemeral &&
        pre.sections[0].body.contains("31 days") && !answer.ephemeral &&
        answer.pending_question.is_none() && answer.display_rev>pre.display_rev));
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn article_question_recovers_a_manual_handoff_and_rejects_general_writes() {
    let (rt, li, dir, _) = fixture("article-blocked").await;
    article_fixture(&rt);
    let actions = Arc::new(Mutex::new(vec![]));
    let seen = actions.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        seen.lock().push(action.clone());
        Ok("scrolled in original article".to_owned())
    }));
    rt.submit_turn(UserInputTurn::Text("订阅赠送的积分会过期吗？".into()));
    let mut ws = accept(&li).await;
    let req = request(&mut ws).await;
    assert!(has_tool(&req, "gui_scroll"));
    let bad = fn_call_item(
        "misguided",
        "gui_click",
        json!({"x":80,"y":20,"target":"不允许的操作"}),
    );
    let manual = fn_call_item(
        "manual",
        "ask_user",
        json!({"kind":"blocked","question":"我目前无法操作或滚动这个网页。请点右侧「Renewal and expiration」。"}),
    );
    send_ws_turn(&mut ws, "read_1", vec![bad, manual], None).await;
    let req2 = request(&mut ws).await;
    assert!(has_tool(&req2, "gui_scroll"));
    assert!(!rt.task_ledger.is_awaiting_answer());
    assert!(
        matches!(rt.brief_push_log.lock().as_slice(),[preview] if preview.ephemeral &&
        preview.pending_question.is_none() && preview.sections[0].body.contains("31 days"))
    );
    assert!(rt.task_ledger.is_verified_done_or_answered().is_none());
    send_ws_turn(&mut ws, "read_2", vec![article_answer()], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(
        rt.task_ledger.is_verified_done_or_answered().is_some(),
        "{:?}",
        rt.task_ledger.current_phase()
    );
    let calls = actions.lock();
    assert!(
        matches!(calls.as_slice(), [AgentAction::Scroll{x,y,direction,amount}] if direction=="down" && (280.0..420.).contains(x) && (250.0..410.).contains(y) && (1..=960).contains(amount)),
        "{calls:?}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn article_question_cannot_override_view_lock_or_scroll_another_tab() {
    for (n, goal) in ["只看当前页面，积分会过期吗？", "积分会过期吗？"]
        .into_iter()
        .enumerate()
    {
        let (rt, li, dir, log) = fixture(&format!("article-lock-{n}")).await;
        article_fixture(&rt);
        rt.submit_turn(UserInputTurn::Text(goal.into()));
        let mut ws = accept(&li).await;
        let req = request(&mut ws).await;
        assert_eq!(has_tool(&req, "gui_scroll"), n == 1);
        if n == 0 {
            assert!(!req.to_string().contains("31 days"));
        } else {
            *rt.test_ax_override.lock() = Some(Arc::new(chrome()));
        }
        let scroll = fn_call_item(
            "scroll",
            "gui_scroll",
            json!({"x":0,"y":0,"direction":"down","amount":100000}),
        );
        send_ws_turn(
            &mut ws,
            "first",
            vec![scroll, done("d1", "已查看可见部分")],
            None,
        )
        .await;
        wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
        assert!(log.lock().is_empty(), "{n}");
        if n == 1 {
            assert!(rt.task_ledger.is_paused());
        }
        let _ = fs::remove_dir_all(dir);
    }
}

fn navigation_control(id: &str, title: &str, x: i32) -> doudive_macos_sys::ReadableElement {
    doudive_macos_sys::ReadableElement {
        id: id.to_string(),
        role: "AXButton".into(),
        title: title.into(),
        value: String::new(),
        focused: false,
        enabled: true,
        occluded: false,
        checked: None,
        cx: x,
        cy: 350,
        x1: x - 35,
        y1: 340,
        x2: x + 35,
        y2: 360,
    }
}

#[tokio::test]
async fn bound_voice_navigation_uses_the_original_write_gate_once() {
    for (n, goal) in ["点一下设置", "往下翻一页", "返回上一页"]
        .into_iter()
        .enumerate()
    {
        let (rt, listener, dir, _) = fixture(&format!("local-nav-{n}")).await;
        let mut ax = chrome();
        ax.elements.push(navigation_control("e1", "设置", 451));
        *rt.test_ax_override.lock() = Some(Arc::new(ax));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let out = actions.clone();
        *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
            out.lock().push(action.clone());
            Ok("acknowledged by target".into())
        }));
        *rt.speech_scene.lock() = crate::native_action::Scene::capture(&rt);
        let scene = crate::native_action::bind_navigation(&rt, goal).unwrap();
        let (lost, _) = tokio::sync::watch::channel(false);
        rt.deliver_bound_navigation(
            &AtomicBool::new(true),
            &lost,
            goal.into(),
            scene.clone(),
            Some(Instant::now()),
        );
        wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(45), listener.accept())
                .await
                .is_err(),
            "{goal}"
        );
        assert!(
            rt.task_ledger.is_verified_done_or_answered().is_some(),
            "{goal} {:?}",
            rt.task_ledger.current_phase()
        );
        // A delayed echo may still hold a clone of the original scene.
        rt.deliver_bound_navigation(&AtomicBool::new(true), &lost, goal.into(), scene, None);
        wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
        let actions = actions.lock();
        assert_eq!(actions.len(), 1);
        match (&actions[0], n) {
            (AgentAction::Click { x, y, target }, 0) => {
                assert_eq!((*x, *y, target.as_str()), (451., 350., "设置"))
            }
            (
                AgentAction::Scroll {
                    x, y, direction, ..
                },
                1,
            ) => assert!(*x > 0. && *y > 0. && direction == "down"),
            (AgentAction::Hotkey { keys, .. }, 2) => assert_eq!(keys, "cmd ["),
            _ => panic!("incorrect action {actions:?}"),
        }
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn only_complete_unambiguous_controls_can_bind_and_typed_turns_never_use_them() {
    for n in 0..7 {
        let (rt, li, dir, log) = fixture(&format!("local-nav-ambiguous-{n}")).await;
        let mut ax = chrome();
        let mut el = navigation_control("e1", "设置", 327);
        match n {
            0 => ax.elements.push(navigation_control("e2", "设置", 588)),
            1 => el.occluded = true,
            2 => el.title = "设置并支付".into(),
            3 => el.enabled = false,
            4 => ax.incomplete = true,
            5 => el.x2 = el.cx - 1,
            _ => {}
        }
        ax.elements.push(el);
        *rt.test_ax_override.lock() = Some(Arc::new(ax));
        *rt.speech_scene.lock() = crate::native_action::Scene::capture(&rt);
        if n < 6 {
            assert!(crate::native_action::bind_navigation(&rt, "点击设置").is_none());
        }
        rt.submit_turn(UserInputTurn::Text("点击设置".into()));
        let mut ws = accept(&li).await;
        let _ = request(&mut ws).await;
        assert!(log.lock().is_empty());
        rt.stop_active_task();
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn routine_browser_navigation_retries_without_bypassing_a_real_blocker() {
    for (n, message) in ["请点右侧的帮助目录", "请点击登录并输入验证码"]
        .into_iter()
        .enumerate()
    {
        let (rt, li, dir, log) = fixture(&format!("manual-{n}")).await;
        rt.submit_turn(UserInputTurn::Text("帮我打开这个网页的帮助目录".to_owned()));
        let mut ws = accept(&li).await;
        let req = request(&mut ws).await;
        assert!(has_tool(&req, "gui_click"));
        let handoff = fn_call_item(
            "a",
            "ask_user",
            json!({"kind":"blocked","question":message}),
        );
        send_ws_turn(&mut ws, "rs1", vec![handoff], None).await;
        if n == 0 {
            let retry = request(&mut ws).await;
            assert!(retry.to_string().contains("已授权的控件"));
            assert!(!rt.task_ledger.is_awaiting_answer());
            send_ws_turn(
                &mut ws,
                "rs2",
                vec![
                    fn_call_item(
                        "b",
                        "gui_click",
                        json!({"x":120,"y":235,"target":"帮助目录"}),
                    ),
                    done("d", "已打开帮助目录"),
                ],
                None,
            )
            .await;
        }
        wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
        assert_eq!(log.lock().len(), usize::from(n == 0));
        assert_eq!(rt.task_ledger.is_awaiting_answer(), n == 1);
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn voice_navigation_is_bound_to_the_heard_window_and_the_original_hit() {
    for mode in 0..15 {
        let (rt, li, dir, log) = fixture(&format!("spoken-identity-{mode}")).await;
        if mode == 11 {
            rt.task_ledger
                .grant_screen_share(crate::task_ledger::ShareScopeMode::BoundWindow {
                    pid: 884,
                    window_id: 999,
                });
        }
        let mut ax = chrome();
        ax.elements.push(navigation_control("e1", "设置", 451));
        *rt.test_ax_override.lock() = Some(Arc::new(ax));
        *rt.speech_scene.lock() = Some(crate::native_action::Scene::capture(&rt).unwrap());
        let goal = "帮我点一下设置";
        let scene = crate::native_action::bind_navigation(&rt, goal).unwrap();
        match mode {
            1 => rt.test_scene_override.lock().as_mut().unwrap().window_id = Some(505),
            2 => {
                let mut next = chrome();
                next.elements.push(navigation_control("e1", "设置", 654));
                *rt.test_ax_override.lock() = Some(Arc::new(next));
            }
            3 => rt.settings.write().enable_ax_tree = false,
            4 => {
                rt.task_ledger.revoke_screen_share();
            }
            5 => {
                rt.test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .focus_ambiguous = true
            }
            6 => {
                rt.test_scene_override
                    .lock()
                    .as_mut()
                    .unwrap()
                    .screen_has_sensitive_window = true
            }
            7 => rt
                .user_speaking
                .store(true, std::sync::atomic::Ordering::Release),
            8 => rt.interrupt.invalidate_input(),
            9 => rt.settings.write().custom_instructions = "每一步都先问我再执行".into(),
            12 => rt.settings.write().locked_display_id = Some(u32::MAX),
            13 => rt.settings.write().require_wake_word = true,
            14 => rt.test_scene_override.lock().as_mut().unwrap().front_pid = Some(897),
            _ => {}
        }
        let goal = if mode == 10 { "点击帮助" } else { goal };
        let (lost, _) = tokio::sync::watch::channel(false);
        rt.deliver_bound_navigation(&AtomicBool::new(true), &lost, goal.into(), scene, None);
        wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(40), li.accept())
                .await
                .is_err(),
            "mode {mode}"
        );
        assert_eq!(log.lock().len(), usize::from(mode == 0), "mode {mode}");
        assert_eq!(
            rt.task_ledger.is_verified_done_or_answered().is_some(),
            mode == 0,
            "mode {mode}"
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn voice_navigation_is_cancelled_by_a_new_utterance_or_pending_correction() {
    let (rt, _li, dir, log) = fixture("voice-nav-stale").await;
    let mut exec = Execution::for_isolated_test(rt.clone());
    let settings = rt.settings.read().clone();
    let goal = "往下翻一页";
    rt.task_ledger.begin_task(goal);
    let (tx, inbox) = tokio::sync::mpsc::unbounded_channel();
    *rt.agent_inbox.lock() = Some((7, tx.clone()));
    for pending_text in [false, true] {
        *rt.speech_scene.lock() = crate::native_action::Scene::capture(&rt);
        exec.voice_scene = Some(crate::native_action::bind_navigation(&rt, goal).unwrap());
        let freeze = rt.task_ledger.freeze_for_speech();
        if pending_text {
            tx.send("别动了".to_string()).unwrap();
            rt.task_ledger.release_speech_freeze(freeze);
        }
        assert!(!crate::native_action::try_action(&exec, goal, &settings, "", 7, &inbox).await);
        if !pending_text {
            rt.task_ledger.release_speech_freeze(freeze);
            // Releasing the freeze must not revive a cancelled phrase.
            assert!(!crate::native_action::try_action(&exec, goal, &settings, "", 7, &inbox).await);
        }
    }
    assert!(log.lock().is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn uncertain_navigation_receipt_never_retries_or_hands_off_to_the_model() {
    let (rt, listener, dir, log) = fixture("voice-nav-uncertain").await;
    let mut ax = chrome();
    ax.elements.push(navigation_control("e1", "帮助", 451));
    *rt.test_ax_override.lock() = Some(Arc::new(ax));
    let calls = log.clone();
    *rt.test_action_intercept.lock() = Some(Arc::new(move |action| {
        calls.lock().push(action.short_description());
        anyhow::bail!("target stopped responding after mouse-down")
    }));
    *rt.speech_scene.lock() = crate::native_action::Scene::capture(&rt);
    let goal = "点一下帮助";
    let scene = crate::native_action::bind_navigation(&rt, goal).unwrap();
    let (lost, _) = tokio::sync::watch::channel(false);
    rt.deliver_bound_navigation(&AtomicBool::new(true), &lost, goal.into(), scene, None);
    wait_for_outer_turn(&rt, Duration::from_secs(2)).await;
    assert_eq!(log.lock().len(), 1);
    assert!(rt.task_ledger.is_paused());
    assert!(
        tokio::time::timeout(Duration::from_millis(40), listener.accept())
            .await
            .is_err()
    );
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn alternative_spelling_needs_a_unique_visible_navigation_target_and_same_verb() {
    let (rt, _li, dir, _log) = fixture("voice-nbest").await;
    for mode in 0..4 {
        let mut ax = chrome();
        ax.elements.push(navigation_control("e1", "帮助", 451));
        ax.elements.push(navigation_control("e4", "下一页", 710));
        if mode == 1 {
            ax.elements.push(navigation_control("e2", "帮主", 320));
        }
        if mode == 2 {
            ax.elements.push(navigation_control("e3", "帮助", 681));
        }
        ax.incomplete = mode == 3;
        *rt.test_ax_override.lock() = Some(Arc::new(ax));
        *rt.speech_scene.lock() = Some(crate::native_action::Scene::capture(&rt).unwrap());
        let decide = |p: &str, c: &str| crate::native_action::disambiguate(&rt, p, &[c.to_owned()]);
        assert_eq!(
            decide("你帮我点开帮主", "你帮我点开帮助").is_some(),
            mode == 0
        );
        for (heard, alt) in [
            ("别点帮助", "点帮助"),
            ("点击帮助", "点击设置"),
            ("点帮主", "点击帮助"),
            ("点帮主", "点帮助然后继续"),
            ("点发松", "点发送"),
            ("点击设", "点击设置"),
            ("点下一步", "点下一页"),
        ] {
            assert!(decide(heard, alt).is_none(), "{heard}");
        }
    }
    let _ = fs::remove_dir_all(dir);
}

/// Hold a synthetic request open while the speaker cancels its permission
/// to send. No provider, real microphone or desktop action is involved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires installed Mandarin dictation and DOUDIVE_TEST_LOCAL_VOICE=1"]
async fn device_speech_freezes_and_vetoes_an_active_send() {
    use super::live_provider_acceptance::{speech_end_ms, spoken_fixture};
    use crate::openai_live_runner::OpenAiEarsHandle;
    use crate::orchestrator::NativeAudioPacket;
    use doudive_bridge::BridgeEvent;
    assert_eq!(
        std::env::var("DOUDIVE_TEST_LOCAL_VOICE").as_deref(),
        Ok("1")
    );
    doudive_bridge::set_mirror_logs_to_stdout(true);
    let (rt, li, dir, log) = fixture("device-hold").await;
    let settings = {
        let mut s = rt.settings.write();
        s.openai_model = "gpt-6.3-astra".into();
        s.enable_system_one_probe = false;
        s.enable_session_cache = false;
        s.clone()
    };
    let mut pcm = spoken_fixture(&dir, "先别发送。");
    let end = speech_end_ms(&pcm);
    pcm.extend([0.; 16000]);
    rt.frames
        .push_bgra(160, 100, 640, Default::default(), vec![60; 160 * 100 * 4]);
    rt.deliver_native_audio(
        &AtomicBool::new(true),
        NativeAudioPacket {
            wav: doudive_audio::encode_wav_16k_mono(&[0; 3200]),
            duration_ms: 200,
            onset: Instant::now(),
            steering: None,
            prepared: None,
            speech_end: Instant::now(),
            hold: false,
            urgent_interrupt: false,
            transcript: None,
        },
        None,
        None,
    );
    let mut ws = accept(&li).await;
    let _ = request(&mut ws).await;
    assert!(rt.is_task_running() && rt.task_ledger.is_send_authorized());
    let key = rt.openai_key.read().0.clone();
    rt.attach_synthetic_ears(OpenAiEarsHandle::start(rt.clone(), key, settings));
    let began = Instant::now();
    let mut frozen = None;
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    for packet in pcm.chunks(160) {
        tick.tick().await;
        rt.handle_bridge_event(BridgeEvent::AudioPcm(packet.to_vec()));
        if rt.task_ledger.is_speech_frozen() {
            frozen.get_or_insert(began.elapsed().as_millis());
        }
    }
    println!("NATIVE active hold end_ms={end} frozen_ms={frozen:?}");
    assert!(frozen.is_some_and(|at| at < end));
    assert!(!rt.task_ledger.is_speech_frozen());
    rt.task_ledger.apply_native_audio_send_policy(false);
    assert!(
        !rt.task_ledger.is_send_authorized(),
        "send must remain vetoed"
    );
    assert!(log.lock().is_empty());
    rt.stop_active_task();
    let _ = fs::remove_dir_all(dir);
}

#[tokio::test]
async fn native_voice_handoff_carries_each_clip_once_and_skips_only_the_verified_echo() {
    use crate::orchestrator::NativeAudioPacket;
    let (rt, li, dir, log) = fixture("speech-handoff").await;
    rt.settings.write().openai_model = "gpt-6.3-astra".into();
    rt.frames
        .push_bgra(160, 100, 640, Default::default(), vec![60; 160 * 100 * 4]);
    let source = AtomicBool::new(true);
    // Simulate a second clause arriving before the model task can even poll.
    for n in 1..=3 {
        rt.deliver_native_audio(
            &source,
            NativeAudioPacket {
                wav: doudive_audio::encode_wav_16k_mono(&[n; 3200]),
                duration_ms: 200,
                onset: Instant::now(),
                steering: None,
                prepared: None,
                speech_end: Instant::now(),
                hold: n == 3,
                urgent_interrupt: n == 3,
                transcript: None,
            },
            None,
            (n == 1).then(|| crate::native_launch::Opened {
                name: "谷歌浏览器".into(),
                bundle: "com.google.Chrome".into(),
            }),
        );
    }
    let mut ws = accept(&li).await;
    let first = request(&mut ws).await;
    let json = first.to_string();
    assert!(json.contains("[本机回执]") && json.contains("谷歌浏览器"));
    assert_eq!(json.matches("data:audio/wav;base64,").count(), 3);
    assert!(!rt.task_ledger.is_send_authorized());
    let echo = fn_call_item("echo", "gui_open_app", json!({"app_name":"Google Chrome"}));
    send_ws_turn(&mut ws, "voice", vec![echo, arrow("after")], None).await;
    let next = request(&mut ws).await.to_string();
    assert!(next.contains("Already opened and verified"));
    assert!(!next.contains("data:audio/wav;base64,"));
    assert_eq!(
        log.lock().len(),
        1,
        "only the follow-up arrow should be dispatched"
    );
    send_ws_turn(&mut ws, "finish", vec![done("done", "")], None).await;
    wait_for_outer_turn(&rt, Duration::from_secs(3)).await;
    assert!(rt.task_ledger.is_verified_done_or_answered().is_some());
    let _ = fs::remove_dir_all(dir);
}

#[path = "desktop_regressions/mod.rs"]
mod desktop_regressions;

#[path = "desktop_regressions/voice_and_press.rs"]
mod voice_and_press;
