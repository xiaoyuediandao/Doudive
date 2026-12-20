//! Simulate faults on either side of the first executable event using
//! loopback and a dummy token. The server is never given OS access.
use super::*;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

pub(super) async fn incoming(listener: &TcpListener) -> Result<TcpStream> {
    Ok(observed(listener).await?.0)
}
pub(super) async fn observed(listener: &TcpListener) -> Result<(TcpStream, String, String)> {
    observed_with_policy(listener, false).await
}
async fn observed_with_policy(
    listener: &TcpListener,
    stateful: bool,
) -> Result<(TcpStream, String, String)> {
    let (mut stream, _) = timeout(Duration::from_secs(6), listener.accept()).await??;
    let mut data = Vec::new();
    let mut buf = [0; 8192];
    let mut end = None;
    while end.is_none_or(|n| data.len() < n) {
        let n = timeout(Duration::from_secs(3), stream.read(&mut buf)).await??;
        ensure!(n > 0 && data.len() < 4 * 1024 * 1024, "invalid request");
        data.extend_from_slice(&buf[..n]);
        if end.is_none() {
            if let Some(p) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                let h = std::str::from_utf8(&data[..p])?.to_ascii_lowercase();
                ensure!(
                    h.lines()
                        .any(|line| line == "authorization: bearer local-test"),
                    "wrong dummy"
                );
                let n = h
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .context("length")?
                    .parse::<usize>()?;
                end = Some(p + 4 + n);
            }
        }
    }
    let start = data
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("offset")?
        + 4;
    let input: serde_json::Value = serde_json::from_slice(&data[start..])?;
    if stateful {
        ensure!(
            input["store"] == true && input["caching"]["type"] == "enabled",
            "missing cache opt in"
        );
    } else {
        ensure!(
            input["store"] == false
                && input.get("previous_response_id").is_none()
                && input.get("caching").is_none()
                && input["input"]
                    .as_array()
                    .is_some_and(|list| list.iter().all(|m| m["type"] != "function_call_output")),
            "unexpected server-side state"
        );
    }
    let note = input["input"]
        .as_array()
        .context("input")?
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter_map(|m| m["text"].as_str())
        .collect::<String>();
    let jpeg = input["input"]
        .as_array()
        .context("input")?
        .iter()
        .rev()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_array())
        .flat_map(|parts| parts.iter().rev())
        .find_map(|part| {
            part["image_url"]
                .as_str()?
                .strip_prefix("data:image/jpeg;base64,")
        })
        .unwrap_or_default()
        .to_owned();
    Ok((stream, note.replace(char::is_whitespace, ""), jpeg))
}

async fn answer(stream: &mut TcpStream, name: &str, x: i32) -> Result<()> {
    let item = json!({"type":"function_call","id":"test","call_id":"c1","name":"gui_click",
        "arguments":json!({"x":x,"y":397,"target":name,"final":true}).to_string()});
    let action = json!({"type":"response.output_item.done","item":item});
    let completed = json!({"type":"response.completed","response":{"id":"ok","output":[item]}});
    let body = format!("data: {action}\n\ndata: {completed}\n\n");
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
    Ok(())
}

async fn switch_before_first_response(check: &Check, listener: &TcpListener) -> Result<()> {
    check.runtime.bind_navigation_fixture(check.dir.clone());
    let hover = check.dir.join("revisehover").exists();
    let canvas = check.dir.join("revisecanvas").exists();
    if hover {
        // A prior check can finish on the first button, in which case
        // moving to the same point will never dispatch a hover event.
        let g = fs::read_to_string(check.dir.join("geometry"))?
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<f64>, _>>()?;
        let (lx, ly) = (g[0] + 800., g[1] + 238.);
        ensure!(
            hit_test(lx, ly).is_some_and(|h| h.pid == check.pid && h.matches_name("蓝色按钮")),
            "bad hover start point"
        );
        InputController::new(Arc::new(AtomicBool::new(false)), None).move_smooth(
            lx,
            ly,
            ActionSpeed::Fast,
        )?;
        sleep(Duration::from_millis(85)).await;
        fs::write(check.dir.join("armed"), b"")?;
    }
    let started = now();
    bridge::fixture_command(Some(if canvas {
        "看下面黑底的数字，大于五百点红色按钮，否则点绿色按钮。只点一次"
    } else {
        "点击左下角当前目标指明的那个颜色按钮，只点一次"
    }));
    let (mut first, old, old_jpeg) = observed(listener).await?;
    ensure!(
        if canvas {
            old.contains("AX_TREE") && !old_jpeg.is_empty() && !old.contains("\"843\"")
        } else {
            old.contains("当前目标绿色按钮")
        },
        "expected initial target in prompt, AX={} marker={}",
        old.contains("AX_TREE"),
        old.contains("绿色按钮")
    );
    // Keep the first prediction stalled. Change the label indicating
    // the target while all buttons, their positions and the window persist.
    // In the canvas case there are no AX changes or speech events.
    // Do not give a slow text detector a head start on this test.
    let switched = now();
    if hover {
        answer(&mut first, "绿色按钮", 167).await?;
    } else {
        fs::write(check.dir.join("switch-target"), b"")?;
    }
    let (mut second, new, new_jpeg) = timeout(Duration::from_millis(2000), observed(listener))
        .await
        .context("no fresh inference while old one was blocked")??;
    ensure!(
        (if canvas {
            use base64::Engine;
            let latest = check.runtime.frames.latest().context("frame missing")?;
            let speed = check.runtime.settings.read().model_speed;
            let expected = latest.jpeg(speed.max_image_width(), speed.jpeg_quality())?;
            old_jpeg != new_jpeg
                && !new.contains("\"216\"")
                && base64::engine::general_purpose::STANDARD
                    .decode(new_jpeg)?
                    .as_slice()
                    == expected.as_slice()
        } else {
            new.contains("当前目标红色按钮") && !new.contains("当前目标绿色按钮")
        }) && new.contains("只点一次"),
        "fresh observation or goal missing"
    );
    let issued = now();
    ensure!(
        check
            .events()
            .lines()
            .all(|v| v.ends_with(" target-revised")),
        "premature action"
    );
    // A late output from the first request must not win, even though
    // its proposed target remains a real, enabled and reachable button.
    if !hover {
        let _ = answer(&mut first, "绿色按钮", 167).await;
    }
    sleep(Duration::from_millis(100)).await;
    answer(&mut second, "红色按钮", 500).await?;
    while now() < started + 5500 && !check.runtime.test_action_state().1 {
        sleep(Duration::from_millis(20)).await;
    }
    sleep(Duration::from_millis(180)).await;
    let body = check.events();
    println!(
        "REVISE first_ms={} after_signal_ms={} events={body:?} error={:?}",
        switched - started,
        issued - switched,
        check.runtime.last_error()
    );
    ensure!(
        check.runtime.last_error().is_none()
            && check.runtime.test_action_state().1
            && body.lines().count() == 2
            && body.trim_end().ends_with(" 红色按钮")
            && body.contains("target-revised"),
        "stale or missing click"
    );
    Ok(())
}

pub(super) async fn exercise(check: &Check, mode: &str) -> Result<()> {
    check.require_target()?;
    let rt = &check.runtime;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    rt.settings.write().enable_session_cache = false;
    rt.ark.write().update_credentials(
        format!("http://{}", listener.local_addr()?),
        doudive_config::SecretKey::new("local-test"),
    );
    if mode.starts_with("flow") {
        return form_step(check, &listener, mode).await;
    }
    if mode == "stalesheet" {
        return stale_sheet(check, &listener).await;
    }
    if matches!(mode, "overlap" | "overlapbase") {
        return overlap(check, &listener, mode == "overlapbase").await;
    }
    if matches!(mode, "revise" | "revisehover" | "revisecanvas") {
        return switch_before_first_response(check, &listener).await;
    }
    let start = now();
    let covered = mode.starts_with("cover");
    bridge::fixture_command(Some(match mode {
        "covertext" => "在当前输入框输入「未公开的测试内容」，不要回车",
        "coverkeys" => "在当前输入框里全选文字",
        _ => "点击绿色按钮",
    }));
    let mut hung = None;
    let mut first = incoming(&listener).await?;
    let mut stream = match mode {
        "reconnect" => {
            first.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            first.shutdown().await?;
            incoming(&listener).await?
        }
        "slowconnect" => {
            hung = Some(first);
            incoming(&listener).await?
        }
        "cutstream" => first,
        _ if covered => {
            fs::write(check.dir.join("show-cover"), b"")?;
            while !check.events().contains("cover-ready") && now() < start + 2700 {
                sleep(Duration::from_millis(30)).await;
            }
            ensure!(check.events().contains("cover-ready"), "no second window");
            check.require_target()?;
            first
        }
        _ => unreachable!(),
    };
    let item = json!({"type":"function_call","id":"test","call_id":"c1","name":"gui_click",
        "arguments":json!({"x":167,"y":397,"target":"绿色按钮","final":true}).to_string()});
    let item = match mode {
        "covertext" => json!({"type":"function_call","id":"test","call_id":"c1","name":"gui_type",
          "arguments":json!({"content":"未公开的测试内容","submit":false,"final":true}).to_string()}),
        "coverkeys" => {
            json!({"type":"function_call","id":"test","call_id":"c1","name":"gui_hotkey",
          "arguments":json!({"keys":"cmd a","final":true}).to_string()})
        }
        _ => item,
    };
    let action = json!({"type":"response.output_item.done","item":item});
    let completed = json!({"type":"response.completed","response":{"id":"ok","output":[item]}});
    let mut body = format!("data: {action}\n\n");
    if mode != "cutstream" {
        body.push_str(&format!("data: {completed}\n\n"))
    }
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
    stream.shutdown().await?;
    drop(hung);
    while now() < start + 11500 && !rt.test_action_state().1 {
        sleep(Duration::from_millis(32)).await;
    }
    let log = check.events();
    println!(
        "TRANSPORT {mode} elapsed={}ms events={log:?} error={:?}",
        now() - start,
        rt.last_error()
    );
    if covered {
        sleep(Duration::from_millis(200)).await;
        ensure!(
            rt.test_action_state().1
                && rt.last_error().is_some_and(|s| s.contains("让出"))
                && check.events().lines().count() == 1
                && log.trim().ends_with("cover-ready"),
            "unrelated window received an event or task did not pause"
        );
        let (before, _) = rt.test_voice_state();
        bridge::fixture_command(Some("继续"));
        sleep(Duration::from_millis(400)).await;
        ensure!(
            rt.test_voice_state().0 == before
                && rt.last_tip().is_some_and(|s| s.contains("回到"))
                && check.events() == log,
            "wrong window accepted resume"
        );
        return Ok(());
    }
    ensure!(
        rt.test_action_state().1
            && log.lines().count() == 1
            && log.matches("绿色按钮").count() == 1,
        "missing or duplicate action"
    );
    ensure!(
        if mode == "cutstream" {
            rt.last_error().is_some_and(|e| e.contains("中途断开"))
        } else {
            rt.last_error().is_none()
        },
        "wrong terminal state"
    );
    ensure!(
        timeout(Duration::from_millis(390), listener.accept())
            .await
            .is_err(),
        "request replayed after action"
    );
    Ok(())
}

// A real response has produced one complete tool, but has not finished.
// The UI gives evidence the action took effect. Require the following
// request before we complete the previous SSE response. A stale tool from
// the old response must never get a second chance at the input gate.
async fn overlap(check: &Check, listener: &TcpListener, baseline: bool) -> Result<()> {
    let rt = &check.runtime;
    rt.settings.write().enable_session_cache = baseline;
    let start = now();
    let goal = "先在当前界面按一下绿色按钮。看到收到点击的提示后按红色按钮，看到两个结果以后结束。";
    bridge::fixture_command(Some(goal));
    let (mut current, first, _) = observed_with_policy(listener, baseline).await?;
    ensure!(first.contains(goal), "unexpected initial goal");
    let mut transitions = vec![];
    for (i, (title, x)) in [("绿色按钮", 167), ("红色按钮", 500)]
        .into_iter()
        .enumerate()
    {
        let item = json!({"type":"function_call","id":format!("i{i}"),"call_id":format!("c{i}"),"name":"gui_click",
            "arguments":json!({"x":x,"y":397,"target":title,"final":false}).to_string()});
        let command = json!({"type":"response.output_item.done","item":item});
        let obsolete = json!({"type":"function_call","id":"obsolete","call_id":"blue","name":"gui_click",
            "arguments":json!({"x":833,"y":397,"target":"蓝色按钮","final":true}).to_string()});
        let late = json!({"type":"response.output_item.done","item":obsolete});
        let completed =
            json!({"type":"response.completed","response":{"id":format!("r{i}"),"output":[item]}});
        let begin = format!("data: {command}\n\n");
        let mut end = format!("data: {completed}\n\n");
        if !baseline {
            end = format!("data: {late}\n\n{end}");
        }
        current.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{begin}",begin.len()+end.len()).as_bytes()).await?;
        let before = now();
        if baseline {
            sleep(Duration::from_millis(1450)).await;
            current.write_all(end.as_bytes()).await?;
        }
        let (next, note, image) = timeout(
            Duration::from_millis(2600),
            observed_with_policy(listener, baseline),
        )
        .await
        .context("no request while response remained open")??;
        let log = check.events();
        let time = log
            .lines()
            .find_map(|s| {
                let (t, b) = s.split_once(' ')?;
                (b == title).then(|| t.parse::<u64>().ok()).flatten()
            })
            .context("plan preceded actual event")?;
        let elapsed = now().checked_sub(time).context("out of order")?;
        ensure!(
            log.lines().count() == i + 1
                && !image.is_empty()
                && note.contains(&format!("收到点击{title}")),
            "next request lacked fresh visual evidence"
        );
        if !baseline {
            ensure!(
                note.contains(goal) && note.contains("执行回执"),
                "goal or receipt dropped"
            );
            let _ = current.write_all(end.as_bytes()).await;
            ensure!(elapsed < 1250, "new request started too late");
        }
        println!(
            "OVERLAP step={} event_ms={} ready_ms={elapsed} prior_open={}",
            i + 1,
            time.saturating_sub(before),
            !baseline
        );
        transitions.push(elapsed);
        current = next;
    }
    let item = json!({"type":"function_call","id":"finish","call_id":"finish","name":"done","arguments":"{\"summary\":\"\"}"});
    let completed = json!({"type":"response.completed","response":{"id":"final","output":[item]}});
    let body = format!("data: {completed}\n\n");
    current.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
    while now() < start + 8200 && !rt.test_action_state().1 {
        sleep(Duration::from_millis(16)).await;
    }
    let end = now();
    sleep(Duration::from_millis(250)).await;
    let log = check.events();
    ensure!(
        log.lines().count() == 2
            && log.lines().next().is_some_and(|s| s.ends_with("绿色按钮"))
            && log.lines().last().is_some_and(|s| s.ends_with("红色按钮"))
            && rt.test_action_state().1
            && rt.last_error().is_none()
            && rt.last_tip().is_none(),
        "wrong event or reported success with pending response"
    );
    println!(
        "OVERLAP overall_ms={} receipt_to_new_request={transitions:?} inputs=2",
        end - start
    );
    Ok(())
}

// Send a stale click after the page really changed. Even a plausible reply
// with a one-pixel drift must not hit the note editor behind the dialog.
async fn stale_sheet(check: &Check, listener: &TcpListener) -> Result<()> {
    let rt = &check.runtime;
    let goal = "请在选择素材窗口点选取蓝图，看到已选结果就结束。";
    bridge::fixture_command(Some(goal));
    let mut xy = (0_i32, 0_i32);
    for i in 0..3 {
        let (mut stream, note, _) = observed(listener).await?;
        ensure!(note.contains(goal), "missing original request");
        if i == 0 {
            let (x, y) = note
                .split_once("Button\"选取蓝图\"@(")
                .context("sheet button not found")?
                .1
                .split_once(')')
                .context("coord end")?
                .0
                .split_once(',')
                .context("coords")?;
            xy = (x.parse()?, y.parse()?);
        } else {
            ensure!(
                note.contains("本页备注") && note.contains("已选蓝图"),
                "page not yet updated"
            );
            if i == 2 {
                ensure!(
                    note.contains("控件已消失"),
                    "stale input not explicitly rejected"
                );
            }
        }
        let (name, args) = if i < 2 {
            (
                "gui_click",
                json!({"x":xy.0+i,"y":xy.1,"target":"选取蓝图","final":false}),
            )
        } else {
            ("done", json!({"summary":""}))
        };
        let item = json!({"type":"function_call","id":format!("item{i}"),"call_id":format!("call{i}"),"name":name,"arguments":args.to_string()});
        let completed =
            json!({"type":"response.completed","response":{"id":format!("r{i}"),"output":[item]}});
        let body = format!("data: {completed}\n\n");
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
    }
    timeout(Duration::from_secs(3), async {
        while !rt.test_action_state().1 {
            sleep(Duration::from_millis(12)).await;
        }
    })
    .await?;
    sleep(Duration::from_millis(160)).await;
    let events = check.events();
    ensure!(
        events.matches("sheet-down").count() == 1
            && events.matches("sheet-choice").count() == 1
            && !events.contains("unexpected-down")
            && rt.last_error().is_none()
            && rt.last_tip().is_none(),
        "wrong click count or task outcome"
    );
    println!("SHEET clicks=1 discarded=1 underlying=0");
    Ok(())
}

// The synthetic server returns one form with an optional continuation.
// No second model decision can click the button. Verify actual page events.
async fn form_step(check: &Check, listener: &TcpListener, mode: &str) -> Result<()> {
    let rt = &check.runtime;
    let row = mode.starts_with("flowrow");
    bridge::fixture_command(Some(match mode {
        "flowrowlimit" => "只填第一行的主题春雨和地点海棠厅，禁止新增。",
        _ if row => {
            "填写主题为春雨、地点为海棠厅，保留分组。如果这一行各项完整且原值没变就新增活动行。"
        }
        _ => "填写主题为春雨、地点为海棠厅，保留分组，内容没变就点预览。如有变化保留现场。",
    }));
    let (mut stream, request, _) = observed(listener).await?;
    let id = |role: &str, title: &str| -> Result<String> {
        let marker = format!("{role}\"{title}\"@(");
        let before = request
            .split_once(&marker)
            .with_context(|| {
                format!(
                    "missing {role} {title}, inputs={}, buttons={}",
                    request.matches("TextField").count(),
                    request.matches("Button").count()
                )
            })?
            .0
            .trim_end_matches('*');
        let index = before.rfind('e').context("missing node id")?;
        let key = &before[index..];
        ensure!(
            key.len() <= 12 && key[1..].parse::<u64>().is_ok(),
            "invalid id"
        );
        Ok(key.into())
    };
    let fields = json!([{"id":id("TextField","主题")?,"value":"春雨"},{"id":id("TextField","地点")?,"value":"海棠厅"}]);
    let button = id("Button", if row { "+新增活动行" } else { "预览" })?;
    if mode == "flowrow" {
        ensure!(
            request.contains("当前空行") && request.contains("after"),
            "row was not offered"
        );
    }
    let args = json!({"fields":fields,"after":button});
    let item = json!({"type":"function_call","id":"f","call_id":"write","name":"gui_form","arguments":args.to_string()});
    let end = json!({"type":"response.completed","response":{"id":"r1","output":[item]}});
    let body = format!("data: {end}\n\n");
    let start = now();
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
    let (mut stream, note, _) = observed(listener).await?;
    let item = json!({"type":"function_call","id":"d","call_id":"stop","name":"done","arguments":"{\"summary\":\"\"}"});
    let end = json!({"type":"response.completed","response":{"id":"r2","output":[item]}});
    let body = format!("data: {end}\n\n");
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
    timeout(Duration::from_secs(3), async {
        while !rt.test_action_state().1 {
            sleep(Duration::from_millis(14)).await;
        }
    })
    .await?;
    let actions = check.events();
    let normal = matches!(mode, "flowstep" | "flowrow");
    println!(
        "FLOW {mode} down={} result={} elapsed_ms={} err={:?}",
        actions.matches("preview-down").count(),
        actions.matches("preview-ready").count(),
        now().saturating_sub(start),
        rt.last_error()
    );
    ensure!(
        actions.matches("fields-updated").count() == 1
            && actions.matches("hover-change").count()
                == usize::from(mode.starts_with("flowhover"))
            && !actions.contains("unexpected-data")
            && actions.matches("preview-down").count() == usize::from(normal)
            && actions.matches("preview-ready").count() == usize::from(normal)
            && note.contains(if row {
                "新活动行"
            } else {
                "邀请卡样稿"
            }) == normal
            && rt.last_error().is_none(),
        "continuation not verified"
    );
    Ok(())
}

/// Either real planning, or one deterministic program and a read-only
/// receipt. No response can contain coordinates to click the second button.
pub(super) async fn program(check: &Check, mode: &str) -> Result<()> {
    check.require_target()?;
    let voice = mode == "kernelcapvoice";
    let capped = voice || mode == "kernelcap";
    let live = mode == "kernellive" || voice;
    let race = matches!(mode, "kernelrace" | "kerneldrift");
    let queue = mode == "kernelqueue" || capped;
    let entry = mode == "kernelentry";
    let rt = &check.runtime;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    if !live {
        rt.settings.write().enable_session_cache = false;
        rt.ark.write().update_credentials(
            format!("http://{}", listener.local_addr()?),
            doudive_config::SecretKey::new("local-test"),
        );
    }
    let [a, b, _, d, e, f, x, y]: [String; 8] =
        serde_json::from_slice(&std::fs::read(check.dir.join("targets"))?)?;
    let request = format!(
        "把「{a}」设为 {x}，把「{b}」设为 {y}，其他都不动。然后点「{d}」，等出现「{e}」再点它。"
    );
    let request = if entry {
        format!("点选「{a}」，输入「{x}」。")
    } else if capped {
        format!("Only click the button {d} once.")
    } else if queue {
        format!("选择「{d}」，核对当前状态。")
    } else {
        request
    };
    let start = if voice {
        rt.bind_navigation_fixture(check.dir.clone());
        check.clock.lock().await.reset_immediately();
        bridge::fixture_command(None);
        check.silence(1000).await;
        check.require_target()?;
        check.input("cap").await?
    } else {
        let t = now();
        bridge::fixture_command(Some(&request));
        t
    };
    let mut proposal_ms = 0;
    if !live {
        let (mut stream, text, _) = observed(&listener).await?;
        let id = |role: &str, label: &str| -> Result<String> {
            let (head, _) = text
                .split_once(&format!("{role}\"{label}\"@("))
                .context("probe cannot read label")?;
            let h = head.trim_end_matches('*');
            let off = h.rfind('e').context("probe lacks id")?;
            let id = &h[off..];
            ensure!(id[1..].parse::<u32>().is_ok(), "unexpected ID");
            Ok(id.into())
        };
        let steps = json!({"steps":[{"target":id("TextField",&a)?,"value":x},
            {"target":id("TextField",&b)?,"value":y},
            {"target":id("Button",&d)?},{"target":e}]});
        let point = |input: &str| -> Result<(i32, i32)> {
            let rest = input
                .split_once(&format!("TextField\"{a}\"@("))
                .context("field")?
                .1;
            let (x, y) = rest
                .split_once(')')
                .context("coordinates")?
                .0
                .split_once(',')
                .context("comma")?;
            Ok((x.parse()?, y.parse()?))
        };
        let response = if entry {
            let (px, py) = point(&text)?;
            reply("gui_click", json!({"target":a,"x":px,"y":py,"final":true}))
        } else if queue {
            // Put two *valid* clicks for the original UI into one packet.
            // The second button is intentionally still present. Only the
            // response ownership boundary should prevent its activation.
            let click = |name: &str| -> Result<serde_json::Value> {
                let (_, rest) = text
                    .split_once(&format!("Button\"{name}\"@("))
                    .context("button")?;
                let (x, y) = rest
                    .split_once(')')
                    .context("position")?
                    .0
                    .split_once(',')
                    .context("comma")?;
                Ok(
                    json!({"type":"function_call","id":name,"call_id":name,"name":"gui_click","arguments":
                        json!({"x":x.parse::<i32>()?,"y":y.parse::<i32>()?,"target":name,"final":false}).to_string()
                    }),
                )
            };
            let (first, last) = (click(&d)?, click(&f)?);
            let end =
                json!({"type":"response.completed","response":{"id":"r","output":[first,last]}});
            let body = format!("data: {end}\n\n");
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len())
        } else {
            reply("gui_plan", steps)
        };
        proposal_ms = now();
        stream.write_all(response.as_bytes()).await?;
        if entry {
            // The model claims completion twice, once on the click and
            // again on a subsequent inference before actually writing.
            let (mut early, focus, _) = observed(&listener).await?;
            ensure!(focus.contains("尚无已核实的文本写入"), "no pending value");
            early
                .write_all(reply("done", json!({"summary":""})).as_bytes())
                .await?;
            let (mut write, current, _) = observed(&listener).await?;
            let (px, py) = point(&current)?;
            write
                .write_all(
                    reply(
                        "gui_fill",
                        json!({"target":a,"content":x,"x":px,"y":py,"replace":true}),
                    )
                    .as_bytes(),
                )
                .await?;
        }
        if !capped {
            let (mut next, _, _) = observed(&listener).await?;
            next.write_all(reply("done", json!({"summary":""})).as_bytes())
                .await?;
        }
    }
    timeout(Duration::from_secs(24), async {
        while !rt.test_action_state().1 {
            if voice {
                check.silence(40).await;
            } else {
                sleep(Duration::from_millis(18)).await;
            }
        }
    })
    .await?;
    if capped {
        check.require_target()?;
        if voice {
            check.silence(300).await;
        } else {
            sleep(Duration::from_millis(180)).await;
        }
    }
    let events = check.events();
    let observed = events
        .lines()
        .filter_map(|s| s.split_once(' ').map(|x| x.1.to_string()))
        .collect::<Vec<_>>();
    let mut expected = vec![format!("write {a} {x}"), format!("write {b} {y}")];
    if entry {
        expected = vec![format!("focus {a}"), format!("write {a} {x}")];
    } else if queue {
        expected = vec![format!("down {d}"), format!("activated {d}")];
    } else if race {
        expected.push(if mode == "kernelrace" {
            "swapped".into()
        } else {
            "mutated".into()
        });
    } else {
        expected.extend([
            format!("down {d}"),
            "revealed".into(),
            format!("down {e}"),
            "complete".into(),
        ]);
    }
    println!("PROGRAM mode={mode} start={start} proposal={proposal_ms} end={} events={events:?} error={:?}",now(),rt.last_error());
    ensure!(
        observed.len() == expected.len()
            && (!(queue || entry) || observed == expected)
            && observed[..2].contains(&expected[0])
            && observed[..2].contains(&expected[1])
            && observed[2..] == expected[2..],
        "unexpected input trace"
    );
    ensure!(race || rt.last_error().is_none(), "program did not finish");
    Ok(())
}

fn reply(name: &str, args: serde_json::Value) -> String {
    let item = json!({"type":"function_call","id":"t","call_id":"c","name":name,"arguments":args.to_string()});
    let completed = json!({"type":"response.completed","response":{"id":"r","output":[item]}});
    let body = format!("data: {completed}\n\n");
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len())
}

// Real AppKit/WKWebView inputs through the live planner adapter. The
// loopback provider intentionally supplies an off-target start or a stale
// prior. Only the independent page can attest to the final editor value.
pub(super) async fn physical(check: &Check, mode: &str) -> Result<()> {
    check.require_target()?;
    let rt = &check.runtime;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    rt.settings.write().enable_session_cache = false;
    rt.ark.write().update_credentials(
        format!("http://{}", listener.local_addr()?),
        doudive_config::SecretKey::new("local-test"),
    );
    let [a, b, v, w]: [String; 4] =
        serde_json::from_slice(&std::fs::read(check.dir.join("targets"))?)?;
    let terminal = matches!(mode, "kernelsettle" | "kernelpeer");
    let scalar = mode == "kernelrange" || terminal;
    let drag = matches!(mode, "kernelgraphic" | "kernelshift");
    let conflict = matches!(mode, "kernelconflict" | "kernelchanged" | "kernelshift");
    let drafting = matches!(mode, "kernelblank" | "kernelchanged");
    let locked = mode == "kerneledit" || mode == "kernelblank";
    let request = if drafting {
        format!("在「{a}」里分行写下 {v} 与 {w}。不要提交。")
    } else if scalar {
        format!("把「{a}」的数值设为{w}。其余控件不要动。")
    } else if drag {
        format!("将图形「{a}」拖至「{b}」中心。")
    } else {
        format!("将「{a}」中每一处 {v} 改为 {w}，保留其余原文。")
    };
    let start = now();
    bridge::fixture_command(Some(&request));
    let (mut stream, text, _) = observed(&listener).await?;
    let point = |prefix: String| -> Result<(i32, i32)> {
        let (_, rest) = text.split_once(&prefix).context("missing observed point")?;
        let (x, y) = rest
            .split_once(')')
            .context("missing coordinates")?
            .0
            .split_once(',')
            .context("malformed coordinates")?;
        Ok((x.parse()?, y.parse()?))
    };
    let response = if drafting {
        let (x, y) = point(format!("TextArea\"{a}\"@("))?;
        reply(
            "gui_fill",
            json!({"target":a,"replace":true,"content":format!("{v}\n{w}"),"x":x,"y":y}),
        )
    } else if scalar {
        let (prefix, _) = text
            .split_once(&format!("Slider\"{a}\"@("))
            .context("missing named slider")?;
        let head = prefix.trim_end_matches('*');
        let id = &head[head.rfind('e').context("missing id")?..];
        ensure!(
            id[1..].parse::<u32>().is_ok() && text.contains(&format!("{id}范围[-13,28]当前{v}")),
            "missing scalar range metadata"
        );
        reply(
            "gui_form",
            json!({"fields":[{"id":id,"value":w}],"final":terminal}),
        )
    } else if drag {
        let (x, y) = point(format!("仅定位]\"{a}\"("))?;
        let (ex, ey) = point(format!("Button\"{b}\"@("))?;
        reply(
            "gui_drag",
            json!({"target":a,"start_x":x+34,"start_y":y,"end_x":ex,"end_y":ey}),
        )
    } else {
        ensure!(text.contains("gui_edit"), "missing edit offer");
        let (prefix, _) = text
            .split_once(&format!("TextArea\"{a}\"@("))
            .context("missing named area")?;
        let head = prefix.trim_end_matches('*');
        let id = &head[head.rfind('e').context("missing control")?..];
        ensure!(id[1..].parse::<u32>().is_ok(), "missing numeric id");
        reply(
            "gui_edit",
            json!({"field":id,"changes":[{"find":v,"replacement":w,"all":true}]}),
        )
    };
    let proposal = now();
    stream.write_all(response.as_bytes()).await?;
    let mut replay_blocked = false;
    let mut second = false;
    let next = async {
        if terminal {
            let (mut conn, after, _) = observed(&listener).await?;
            second = true;
            ensure!(
                mode == "kernelpeer",
                "unexpected second request on a verified final write"
            );
            ensure!(after.contains("当前7"), "peer change not observed");
            conn.write_all(reply("done", json!({"summary":""})).as_bytes())
                .await?;
            return Ok::<_, anyhow::Error>(());
        }
        if scalar {
            let (mut retry, after, _) = observed(&listener).await?;
            ensure!(
                after.contains("本任务内只读") && after.contains(&format!("当前{w}")),
                "missing verified scalar"
            );
            let (x, y) = point(format!("Slider\"{a}\"@("))?;
            retry
                .write_all(reply("gui_click", json!({"x":x,"y":y,"target":a})).as_bytes())
                .await?;
        } else if locked {
            // Issue a later, materially different whole-value overwrite
            // through a different tool, after a successful exact patch.
            let (mut retry, after, _) = observed(&listener).await?;
            ensure!(after.contains("本任务内只读"), "no verified edit evidence");
            let (x, y) = point(format!("TextArea\"{a}\"@("))?;
            retry
                .write_all(
                    reply(
                        "gui_fill",
                        json!({"x":x,"y":y,"target":a,
                "content":format!("{w}{w}"),"replace":true}),
                    )
                    .as_bytes(),
                )
                .await?;
        }
        let (mut next, read, _) = observed(&listener).await?;
        if locked || scalar {
            ensure!(read.contains("本任务内只读"), "commit lost after replay");
            replay_blocked = true;
        }
        next.write_all(reply("done", json!({"summary":""})).as_bytes())
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        result=next=>{if !conflict{result?}},
        _=async{while !rt.test_action_state().1{sleep(Duration::from_millis(25)).await;}}=>{}
    }
    if conflict {
        sleep(Duration::from_millis(250)).await;
        if !rt.test_action_state().1 {
            rt.stop_active_task();
        }
    } else {
        timeout(Duration::from_secs(6), async {
            while !rt.test_action_state().1 {
                sleep(Duration::from_millis(18)).await;
            }
        })
        .await?;
    }
    sleep(Duration::from_millis(120)).await;
    let events = check.events();
    let proof = events
        .lines()
        .filter_map(|s| s.split_once(' ').map(|v| v.1))
        .filter(|v| !locked || !v.starts_with("input "))
        .collect::<Vec<_>>();
    println!("PHYSICAL mode={mode} start={start} proposal={proposal} end={} events={events:?} error={:?}",now(),rt.last_error());
    ensure!(
        proof
            == if conflict {
                vec!["changed"]
            } else if mode == "kernelpeer" {
                vec!["exact", "peer"]
            } else if drag {
                vec!["down", "dropped"]
            } else {
                vec!["exact"]
            },
        "unexpected physical events"
    );
    ensure!(
        second == (mode == "kernelpeer"),
        "unverified terminal result"
    );
    ensure!(
        (!locked && !scalar || terminal) || replay_blocked,
        "overwrite test did not run"
    );
    ensure!(conflict || rt.last_error().is_none(), "unverified input");
    Ok(())
}
