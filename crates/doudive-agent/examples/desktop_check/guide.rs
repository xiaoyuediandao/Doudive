use super::*;
use std::collections::HashMap;

pub(super) async fn exercise(check: &Check, mode: &str) -> Result<()> {
    let rt = &check.runtime;
    let voice = mode == "markvoice";
    let bench = mode == "markbench";
    let local = fs::read_to_string(check.dir.join("guide-location"))?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<f64>, _>>()?;
    let positions: HashMap<String, [f64; 4]> =
        serde_json::from_slice(&fs::read(check.dir.join("guide-layout"))?)?;
    ensure!(
        local.len() == 2 && positions.len() == if bench { 7 } else { 6 },
        "missing test geometry"
    );
    let before = doudive_macos_sys::current_mouse_location();
    let mut serial = 0.;
    let bench_cases = [
        ("给项目名称打个圈", "项目名称", 2),
        ("用箭头指向蓝色按钮，旁边写上「点这里」", "蓝色按钮", 1),
        ("把备注框起来，提示「在这里填写项目说明」", "备注", 0),
        ("圈出绿色按钮并用箭头指向它", "绿色按钮", 3),
        ("在哪里勾选自动保存？", "自动保存", 1),
        ("给蓝色按钮加个提示「点一下」", "蓝色按钮", 0),
        ("帮我把自动保存画个圈", "自动保存", 2),
        ("请在自动保存旁边画个对勾，别操作", "自动保存", 4),
    ];
    let examples = if voice {
        check.clock.lock().await.reset_immediately();
        bridge::fixture_command(None);
        check.silence(940).await;
        vec![("", "绿色按钮", 1)]
    } else if bench {
        // Fail on a visual fallback, even when it would happen to be correct.
        // This is an in-memory test setting, never a keychain change.
        *rt.api_key.write() = (
            doudive_config::SecretKey::new(""),
            doudive_config::KeySource::Missing,
        );
        bench_cases.repeat(6)
    } else {
        vec![
            (
                "请只把页面里的「项目名称」输入框圈起来，旁边写一句简短提示，不要点击或输入。",
                "项目名称",
                2,
            ),
            (
                "不要操作，用箭头指一下蓝色按钮在哪里，旁边标上「这里」。",
                "蓝色按钮",
                1,
            ),
            (
                "我想给这个项目补充一段说明，应该写在哪里？只指给我看，不要替我操作。",
                "备注",
                1,
            ),
            ("请圈出绿色按钮，并用箭头指向它。", "绿色按钮", 3),
        ]
    };
    let total = examples.len();
    for (n, (prompt, expected, style)) in examples.into_iter().enumerate() {
        check.require_target()?;
        let t = if voice {
            check.input("mark").await?
        } else {
            let t = now();
            bridge::fixture_command(Some(prompt));
            t
        };
        let state = loop {
            if let Some(v) = bridge::guide_fixture(None).filter(|v| v[8] > serial) {
                break v;
            }
            ensure!(
                now() < t + 9200 && rt.last_error().is_none(),
                "no visible annotation on {expected}, err={:?}",
                rt.last_error()
            );
            if voice {
                check.silence(20).await;
            } else {
                sleep(Duration::from_millis(if bench { 2 } else { 12 })).await;
            }
        };
        let elapsed = now() - t;
        if !voice {
            println!(
                "GUIDE_TIMING show={} return_ms={:.1}",
                n,
                bridge::fixture_ms_since_return()
            );
        }
        serial = state[8];
        let [l, t, r, b] = positions[expected];
        let wanted = [l + local[0], t + local[1], r + local[0], b + local[1]];
        let error = wanted
            .into_iter()
            .zip(state)
            .map(|(a, b)| (a - b).abs())
            .fold(0., f64::max);
        println!("GUIDE {n} target={expected} ms={elapsed} style={} max_error_pt={error:.1} visible={} badge_overlap={} inside={}",state[4],state[8]>0.,state[6],state[7]);
        for (control, [x, y, r, b]) in &positions {
            ensure!(
                state[11] <= local[0] + x
                    || state[9] >= local[0] + r
                    || state[12] <= local[1] + y
                    || state[10] >= local[1] + b,
                "label {:?} overlaps {control} at {:?}",
                &state[9..13],
                [local[0] + x, local[1] + y, local[0] + r, local[1] + b]
            );
        }
        if !bench || n < bench_cases.len() {
            let name = check.dir.join(format!("guide-{n}.png"));
            ensure!(
                bridge::guide_fixture(Some((&check.dir.join("screen.jpg"), &name))).is_some(),
                "no render"
            );
        }
        ensure!(
            state[4] == style as f64
                && state[6] == 0.
                && state[7] == 1.
                && if style == 4
                    || prompt.contains("提示")
                    || prompt.contains("写上")
                    || prompt.contains("标上")
                {
                    state[5] >= 2.
                } else {
                    state[5] == 0.
                },
            "wrong shape, incorrect caption or covered control"
        );
        if let Some((_, rest)) = prompt.split_once('「').filter(|_| bench) {
            let (caption, _) = rest.split_once('」').context("missing end quote")?;
            ensure!(
                state[5] == caption.encode_utf16().count() as f64,
                "lost custom tip"
            );
        }
        ensure!(
            error <= if bench { 3. } else { 12. },
            "mark is off target {wanted:?} got {:?}",
            &state[..4]
        );
        ensure!(
            check.events().is_empty()
                && before == doudive_macos_sys::current_mouse_location()
                && rt.last_tip().is_none(),
            "instructions were acted on or a second reply was displayed"
        );
        if !voice && n + 1 == total {
            // One distinct, controlled test click proves the marker lets
            // events pass to the exact app below and disappears afterwards.
            check.require_target()?;
            let x = (wanted[0] + wanted[2]) * 0.5;
            let y = (wanted[1] + wanted[3]) * 0.5;
            ensure!(
                hit_test(x, y).is_some_and(|h| h.pid == check.pid
                    && (!bench || h.role == "AXCheckBox" && h.label == expected)),
                "target is obscured"
            );
            InputController::new(Arc::new(AtomicBool::new(false)), None).click(
                x,
                y,
                ActionSpeed::Fast,
            )?;
            sleep(Duration::from_millis(360)).await;
            let events = check.events();
            let (down, change) = if bench {
                ("event pointerdown INPUT", "checked true")
            } else {
                ("event pointerdown BUTTON", "绿色按钮")
            };
            ensure!(
                events.matches(down).count() == 1
                    && events.matches(change).count() == 1
                    && !events.contains("checked false")
                    && bridge::guide_fixture(None).is_none(),
                "marker intercepted click or remained after click: {events:?}"
            );
            println!("GUIDE pointer passed to the target and cleared the marker");
            continue;
        }
        if bench && n % 2 == 0 {
            // Replace a still-visible mark without an intermediate clear.
            continue;
        }
        let start = if voice {
            check.silence(360).await;
            check.input("clear").await?
        } else {
            let start = now();
            bridge::fixture_command(Some("清除刚才的屏幕标记和提示。"));
            start
        };
        while bridge::guide_fixture(None).is_some() && now() - start < 3600 {
            if voice {
                check.silence(20).await;
            } else {
                sleep(Duration::from_millis(if bench { 2 } else { 10 })).await;
            }
        }
        ensure!(
            bridge::guide_fixture(None).is_none() && check.events().is_empty(),
            "clear did not hide marker safely"
        );
        println!("GUIDE clear={}ms", now() - start);
        if !voice {
            println!(
                "GUIDE_TIMING clear={} return_ms={:.1}",
                n,
                bridge::fixture_ms_since_return()
            );
        }
        if !voice && !bench {
            sleep(Duration::from_millis(96)).await;
        }
    }
    Ok(())
}

// Unlike a painted check, these are explicit requests for actual edits.
// Compare WebKit's change events with a fresh, independent AX observation.
pub(super) async fn toggle(check: &Check) -> Result<()> {
    let rt = &check.runtime;
    let ax = doudive_macos_sys::AxEngine::new();
    let mut checked = false;
    for (prompt, expected) in [
        ("请勾选自动保存，其他都不改。", true),
        ("请确保自动保存已勾选，已经选中就保持原样。", true),
        ("请取消勾选自动保存，其他都不改。", false),
    ] {
        check.require_target()?;
        let offset = check.events().len();
        let start = now();
        bridge::fixture_command(Some(prompt));
        let changed = format!("checked {expected}");
        let keep = checked == expected;
        let elapsed = loop {
            let events = check.events();
            if keep && rt.is_task_running() {
                break 0;
            }
            if let Some(time) = events[offset..]
                .lines()
                .find(|s| s.ends_with(&changed))
                .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
            {
                break time.saturating_sub(start);
            }
            ensure!(
                now() < start + 12_000 && rt.last_error().is_none(),
                "missing checkbox change, events={events:?}, error={:?}",
                rt.last_error()
            );
            sleep(Duration::from_millis(20)).await;
        };
        while rt.is_task_running() && now() < start + 15_000 {
            sleep(Duration::from_millis(20)).await;
        }
        check.require_target()?;
        let events = check.events();
        let log = &events[offset..];
        let view = ax.retry_frontmost_with_hint(Some(check.pid), None, rt.display_geom(), 80);
        ensure!(
            !rt.is_task_running()
                && rt.last_error().is_none()
                && bridge::visible_marker() == 0
                && if keep {
                    log.is_empty()
                } else {
                    log.matches("checked ").count() == 1
                }
                && log.lines().all(|line| line.ends_with(&changed)
                    || line.ends_with("自动保存 on")
                    || line.ends_with("event pointerdown INPUT")
                    || line.ends_with("event focusin INPUT"))
                && view.elements.iter().any(|el| el.role == "AXCheckBox"
                    && el.title == "自动保存"
                    && el.checked == Some(expected)),
            "wrong state or unexpected edits, events={log:?}, error={:?}",
            rt.last_error()
        );
        if keep {
            println!(
                "GUIDE already_checked no input verified_ms={}",
                now() - start
            );
        } else {
            println!(
                "GUIDE toggle={expected} event_ms={elapsed} verified_ms={}",
                now() - start
            );
        }
        checked = expected;
    }
    Ok(())
}

// Hold a real visual lookup on loopback until the user clears it or
// replaces it with an exact named control. The same reply must be usable
// when uninterrupted, so a broken mock cannot make the race tests pass.
pub(super) async fn race(check: &Check) -> Result<()> {
    use serde_json::json;
    use tokio::{io::AsyncWriteExt, net::TcpListener};
    let rt = &check.runtime;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let key = doudive_config::SecretKey::new("local-test");
    rt.ark
        .write()
        .update_credentials(format!("http://{}", listener.local_addr()?), key.clone());
    *rt.api_key.write() = (key, doudive_config::KeySource::Missing);
    let origin = fs::read_to_string(check.dir.join("guide-location"))?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<f64>, _>>()?;
    let controls: HashMap<String, [f64; 4]> =
        serde_json::from_slice(&fs::read(check.dir.join("guide-layout"))?)?;
    let [l, t, r, b] = controls["绿色按钮"];
    let geom = rt.display_geom();
    let (x, y) = geom.logical_to_norm(l + origin[0], t + origin[1]);
    let (x2, y2) = geom.logical_to_norm(r + origin[0], b + origin[1]);
    let result = json!({"box":[x,y,x2,y2],"tip":"旧标记"});
    let body = json!({"output":[{"type":"message","content":[{"type":"output_text","text":result.to_string()}]}]}).to_string();
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
    let clear = "清除刚才的屏幕标记";
    let replace = "用箭头指向蓝色按钮";
    let failed = "HTTP/1.1 503 Busy\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{}";
    for (next, style, response) in [
        (None, Some(2.), reply.as_str()),
        (Some(clear), None, reply.as_str()),
        (Some(replace), Some(1.), reply.as_str()),
        (Some(clear), None, failed),
        (Some(replace), Some(1.), failed),
    ] {
        check.require_target()?;
        bridge::fixture_command(Some("把未命名的图标圈出来"));
        let mut stream = network::incoming(&listener).await?;
        let start = now();
        let mut shown = None;
        if let Some(cmd) = next {
            // Opening the keyboard cancels the old request outright. Send
            // the event directly so the old lookup really remains in flight.
            rt.handle_bridge_event(BridgeEvent::TextSubmit(cmd.to_owned()));
            if cmd == replace {
                while now() < start + 2400 && bridge::guide_fixture(None).is_none() {
                    sleep(Duration::from_millis(5)).await;
                }
                shown = bridge::guide_fixture(None).map(|v| v[8]);
                ensure!(shown.is_some(), "new cue blocked by old lookup");
                println!("GUIDE replacement_ms={}", now() - start);
            } else {
                sleep(Duration::from_millis(180)).await;
            }
        }
        ensure!(rt.is_task_running(), "old lookup was not in flight");
        stream.write_all(response.as_bytes()).await?;
        drop(stream);
        while (rt.is_task_running() || (style.is_some() && bridge::guide_fixture(None).is_none()))
            && now() < start + 3800
        {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(120)).await;
        let state = bridge::guide_fixture(None);
        ensure!(
            !rt.is_task_running()
                && rt.last_error().is_none()
                && rt.last_tip().is_none()
                && check.events().is_empty()
                && state.map(|v| v[4]) == style
                && shown.is_none_or(|serial| state.is_some_and(|v| v[8] == serial)),
            "late reply changed the active cue, next={next:?}, state={state:?}, error={:?}",
            rt.last_error()
        );
        if state.is_some() {
            bridge::fixture_command(Some(clear));
            sleep(Duration::from_millis(160)).await;
            ensure!(bridge::guide_fixture(None).is_none(), "clear failed");
        }
    }
    println!("GUIDE delayed lookup, clear and replacement passed");
    Ok(())
}

pub(super) async fn follow(check: &Check, mode: &str) -> Result<()> {
    check.require_target()?;
    let rt = &check.runtime;
    let voiced = mode == "markfollowvoice";
    if mode == "markask" {
        let mut prefs = rt.settings.write();
        prefs.confirm_countdown_secs = 2;
        prefs.custom_instructions = "每一步都要先问我再操作。".to_string();
    }
    if matches!(mode, "markchanged" | "markreplaced") {
        // A previous invocation can leave the pointer resting on the
        // target. Move to a separate known control to force a real entry.
        let origin = fs::read_to_string(check.dir.join("guide-location"))?
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<f64>, _>>()?;
        let bounds: HashMap<String, [f64; 4]> =
            serde_json::from_slice(&fs::read(check.dir.join("guide-layout"))?)?;
        let [l, t, r, b] = bounds["项目名称"];
        let (x, y) = (origin[0] + (l + r) * 0.5, origin[1] + (t + b) * 0.5);
        ensure!(
            hit_test(x, y).is_some_and(|h| h.pid == check.pid),
            "covered start position"
        );
        InputController::new(Arc::new(AtomicBool::new(false)), None).move_smooth(
            x,
            y,
            ActionSpeed::Fast,
        )?;
        sleep(Duration::from_millis(140)).await;
    }
    let initial = now();
    if voiced {
        check.clock.lock().await.reset_immediately();
        bridge::fixture_command(None);
        check.silence(920).await;
        check.input("mark").await?;
    } else {
        bridge::fixture_command(Some("请圈出绿色按钮，不要点击。"));
    }
    while (bridge::visible_marker() == 0 || rt.is_task_running()) && now() < initial + 10200 {
        if voiced {
            check.silence(20).await;
        } else {
            sleep(Duration::from_millis(15)).await;
        }
    }
    ensure!(
        bridge::visible_marker() != 0 && check.events().is_empty(),
        "mark missing or already acted"
    );
    if mode == "markclear" {
        bridge::fixture_command(Some("清除刚才的屏幕标记"));
        sleep(Duration::from_millis(170)).await;
        ensure!(bridge::visible_marker() == 0, "stale mark");
    }
    let follow = "点击你刚才圈出来的那个";
    let t = if voiced {
        check.silence(460).await;
        check.input("follow").await?
    } else {
        let n = now();
        bridge::fixture_command(Some(follow));
        n
    };
    if mode == "markask" {
        while now() < t + 2200
            && !(rt.test_action_state().0 && bridge::fixture_confirmation_visible())
        {
            sleep(Duration::from_millis(20)).await;
        }
        ensure!(
            rt.test_action_state().0
                && bridge::fixture_confirmation_visible()
                && check.events().is_empty(),
            "missing explicit approval"
        );
        let shown = now();
        while now() < shown + 3380
            && (rt.test_action_state().0
                || rt.is_task_running()
                || bridge::fixture_confirmation_visible())
        {
            ensure!(
                check.events().is_empty(),
                "command executed before confirmation"
            );
            sleep(Duration::from_millis(35)).await;
        }
        sleep(Duration::from_millis(210)).await;
        ensure!(
            check.events().is_empty()
                && !rt.test_action_state().0
                && !rt.is_task_running()
                && !bridge::fixture_confirmation_visible()
                && rt.last_error().as_deref() == Some("未获确认，这一步没有执行"),
            "approval expiry did not close the prompt and stop the command"
        );
        println!("GUIDE preference expiry, no click");
        return Ok(());
    }
    while now() - t < 5300
        && !check.events().contains("绿色按钮")
        && rt.last_tip().is_none()
        && rt.last_error().is_none()
    {
        if voiced {
            check.silence(20).await;
        } else {
            sleep(Duration::from_millis(18)).await;
        }
    }
    if voiced {
        check.silence(660).await;
    } else {
        sleep(Duration::from_millis(350)).await;
    }
    let log = check.events();
    println!(
        "GUIDE follow {mode} events={log:?} tip={:?} error={:?}",
        rt.last_tip(),
        rt.last_error()
    );
    ensure!(bridge::visible_marker() == 0, "marker remained visible");
    if matches!(mode, "markchanged" | "markclear" | "markreplaced") {
        ensure!(
            rt.last_tip().is_some()
                && !log.contains("pointerdown")
                && !log.contains("focusin")
                && (mode == "markclear" && log.is_empty()
                    || matches!(mode, "markchanged" | "markreplaced")
                        && log.trim().ends_with("changed")),
            "cleared or changed mark was followed"
        );
    } else {
        let clicked = log
            .lines()
            .find(|l| l.ends_with("绿色按钮"))
            .and_then(|l| l.split_whitespace().next())
            .context("missing click")?
            .parse::<u64>()?;
        ensure!(
            clicked >= t
                && log.matches("pointerdown BUTTON").count() == 1
                && !log.contains("红色按钮")
                && !log.contains("蓝色按钮")
                && rt.last_tip().is_none()
                && rt.last_error().is_none(),
            "expected one silent click after the follow-up"
        );
        println!("GUIDE single_click={}ms", clicked - t);
        bridge::fixture_command(Some(follow));
        sleep(Duration::from_millis(390)).await;
        ensure!(
            log == check.events() && rt.last_tip().is_some_and(|s| s.contains("没有可点击")),
            "replayed consumed mark"
        );
    }
    Ok(())
}

// The application never sees the layout file or receives the expected
// coordinates. A newly created native window owns the ground truth.
pub(super) async fn native(check: &Check) -> Result<()> {
    let rt = &check.runtime;
    *rt.api_key.write() = (
        doudive_config::SecretKey::new(""),
        doudive_config::KeySource::Missing,
    );
    let before = doudive_macos_sys::current_mouse_location();
    let mut serial = 0.;
    for round in 0..6 {
        let path = check.dir.join(format!("native-{round}.json"));
        if round > 0 {
            fs::write(check.dir.join("rebuild"), [])?;
            let start = now();
            while !path.exists() {
                ensure!(now() < start + 2000, "AppKit did not rebuild the controls");
                sleep(Duration::from_millis(8)).await;
            }
            // Let the frame producer catch up before timing from Return.
            sleep(Duration::from_millis(125)).await;
        }
        let items: Vec<(String, [f64; 4])> = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(items.len() == 8, "native ground truth missing");
        for (index, (name, rect)) in items.iter().enumerate() {
            check.require_target()?;
            let n = round * items.len() + index;
            let style = (n % 5) as i32;
            let prompt = match style {
                0 => format!("框住「{name}」"),
                1 => format!("Where is \"{name}\"?"),
                2 => format!("把「{name}」圈起来，提示「点击此处」"),
                3 => format!("用箭头和画圈标出「{name}」"),
                _ => format!("在「{name}」旁边画个勾"),
            };
            let t = now();
            bridge::fixture_command(Some(&prompt));
            let state = loop {
                if let Some(v) = bridge::guide_fixture(None).filter(|v| v[8] > serial) {
                    break v;
                }
                ensure!(
                    now() < t + 3300 && rt.last_error().is_none(),
                    "native mark {n} missing for {name}, err={:?} phase={:?} active={} tip={:?}",
                    rt.last_error(),
                    rt.task_ledger.current_phase(),
                    rt.is_task_running(),
                    rt.last_tip()
                );
                sleep(Duration::from_millis(2)).await;
            };
            let elapsed = bridge::fixture_ms_since_return();
            serial = state[8];
            let diff = rect
                .iter()
                .zip(state)
                .map(|(a, b)| (a - b).abs())
                .fold(0., f64::max);
            println!("GUIDE_TIMING show={n} return_ms={elapsed:.1}");
            println!("NATIVE round={round} style={style} max_error_pt={diff:.1}");
            ensure!(
                diff <= 3.
                    && state[4] == style as f64
                    && if matches!(style, 2 | 4) {
                        state[5] > 0.
                    } else {
                        state[5] == 0.
                    }
                    && state[6] == 0.
                    && state[7] == 1.,
                "native target displaced {name}, wanted={rect:?} got={state:?}"
            );
            for (_, [l, t, r, b]) in &items {
                ensure!(state[11]<=*l || state[9]>=*r || state[12]<=*t || state[10]>=*b,
                    "native badge covered a control, style {style} target {rect:?} badge {:?} neighbour {:?}",&state[9..13],[l,t,r,b]);
            }
            ensure!(
                check.events().is_empty()
                    && before == doudive_macos_sys::current_mouse_location()
                    && rt.last_tip().is_none(),
                "unexpected native input or extra reply"
            );
            if round == 0 && index < 5 {
                let path = check.dir.join(format!("guide-{n}.png"));
                ensure!(
                    bridge::guide_fixture(Some((&check.dir.join("screen.jpg"), &path))).is_some(),
                    "native image missing"
                );
            }
        }
        bridge::fixture_command(Some("清除刚才的标记"));
        let t = now();
        while bridge::guide_fixture(None).is_some() && now() < t + 1200 {
            sleep(Duration::from_millis(2)).await;
        }
        ensure!(
            bridge::guide_fixture(None).is_none() && check.events().is_empty(),
            "native clear failed"
        );
    }
    Ok(())
}

pub(super) async fn reference_replacement(check: &Check) -> Result<()> {
    check.require_target()?;
    let items: Vec<(String, [f64; 4])> =
        serde_json::from_slice(&fs::read(check.dir.join("native-5.json"))?)?;
    // The second control is a real NSButton on round 5.
    let [l, t, r, b] = items[1].1;
    let position = ((l + r) * 0.5, (t + b) * 0.5);
    let rt = &check.runtime;
    ensure!(
        rt.fixture_reference_valid(Some(position)).await,
        "unable to anchor the native button"
    );
    ensure!(
        rt.fixture_reference_valid(None).await,
        "same native button failed recheck"
    );
    fs::write(check.dir.join("native-change"), "replace")?;
    let started = now();
    while !check.dir.join("native-ack").exists() {
        ensure!(now() < started + 1400, "native replacement failed");
        sleep(Duration::from_millis(4)).await;
    }
    check.require_target()?;
    ensure!(
        !rt.fixture_reference_valid(None).await,
        "same label and location reused the old identity"
    );
    ensure!(
        rt.fixture_reference_valid(Some(position)).await,
        "new button could not be identified"
    );
    ensure!(
        check.events().is_empty(),
        "anchor testing sent actual input"
    );
    println!("CHECK pointing same=true replacement=false rebound=true input=0");
    Ok(())
}

// Return an observation-local ID only after the control has moved, or a
// visually identical AppKit object has replaced it. Detect stale handles
// independently of frame differences and the normalized AX coordinates.
pub(super) async fn drift(check: &Check) -> Result<()> {
    use serde_json::{json, Value};
    use tokio::{io::AsyncWriteExt, net::TcpListener};
    let rt = &check.runtime;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let key = doudive_config::SecretKey::new("local-test");
    rt.ark
        .write()
        .update_credentials(format!("http://{}", listener.local_addr()?), key.clone());
    *rt.api_key.write() = (key, doudive_config::KeySource::Missing);
    let items: Vec<(String, [f64; 4])> =
        serde_json::from_slice(&fs::read(check.dir.join("native-0.json"))?)?;
    let name = items[0].0.replace(' ', "");
    for (op, expected) in [
        ("", Some(0)),
        ("move", Some(3)),
        ("move", Some(0)),
        ("replace", None),
    ] {
        check.require_target()?;
        bridge::fixture_command(Some("请用箭头指向屏幕上的目标图标"));
        let (mut stream, note, _) = network::observed(&listener).await?;
        let input: Value = serde_json::from_str(&note)?;
        let tree = input["visible_elements"]
            .as_str()
            .context("no visual observations")?;
        let id = tree
            .lines()
            .find_map(|l| {
                l.split_once(&format!("Button\"{name}\""))
                    .map(|(id, _)| id.trim_end_matches('*'))
            })
            .context("missing requested control in model observation")?;
        let start = now();
        if !op.is_empty() {
            let ack = check.dir.join("native-ack");
            fs::write(check.dir.join("native-change"), op)?;
            while !ack.exists() && now() < start + 2200 {
                sleep(Duration::from_millis(10)).await;
            }
            ensure!(fs::read_to_string(&ack)? == op, "wrong native change");
            fs::remove_file(ack)?;
        }
        sleep(Duration::from_millis(170)).await;
        let result = json!({"id":id,"tip":"请看这里"});
        let body=json!({"output":[{"type":"message","content":[{"type":"output_text","text":result.to_string()}]}]}).to_string();
        let reply=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
        stream.write_all(reply.as_bytes()).await?;
        drop(stream);
        while (rt.is_task_running()
            || (expected.is_some()
                && bridge::guide_fixture(None).is_none()
                && rt.last_error().is_none()))
            && now() < start + 3500
        {
            sleep(Duration::from_millis(10)).await;
        }
        sleep(Duration::from_millis(100)).await;
        let state = bridge::guide_fixture(None);
        ensure!(
            !rt.is_task_running() && check.events().is_empty(),
            "delayed mark caused input"
        );
        if let Some(i) = expected {
            let v = state
                .with_context(|| format!("missing current cue for {op}: {:?}", rt.last_error()))?;
            let diff = items[i]
                .1
                .iter()
                .zip(v)
                .map(|(a, b)| (a - b).abs())
                .fold(0., f64::max);
            ensure!(
                diff <= 3. && v[4] == 1.,
                "delayed cue used stale position, op={op}, error={diff:.1} pt"
            );
            println!(
                "GUIDE drift observed={} error_pt={diff:.1}",
                if op.is_empty() { "initial" } else { op }
            );
            bridge::fixture_command(Some("清除刚才的标记"));
            sleep(Duration::from_millis(110)).await;
            ensure!(bridge::guide_fixture(None).is_none(), "stale marker");
        } else {
            ensure!(
                state.is_none() && rt.last_error().is_some(),
                "replaced control was marked"
            );
            println!("GUIDE drift rejected same-label replacement");
        }
    }
    Ok(())
}

/// Measures actual AppKit marker mounts and button-down events, starting
/// at the last audible packet of a synthesized utterance. No microphone.
/// The optional provider test exercises a real Live socket on synthetic inputs.
pub(super) async fn local_voice(check: &Check) -> Result<()> {
    use doudive_ark::openai_live_session::LiveSessionEvent;
    let rt = &check.runtime;
    let cloud = std::env::var("DOUDIVE_PROVIDER_CHECK").as_deref() == Ok("1");
    let peer = if cloud {
        rt.fixture_provider_ears()?;
        None
    } else {
        Some(rt.fixture_local_ears()?)
    };
    let fast = check.dir.join("rapid").exists();
    if check.dir.join("ambient").exists() || check.dir.join("quiet-input").exists() {
        check.silence(700).await;
    }
    let mut cases = vec![
        ("locate", "请用箭头指出设置按钮的位置", "设置"),
        ("nav", "点一下帮助", "帮助"),
        ("choose", "点击设置", "设置"),
    ];
    if check.dir.join("red.wav").exists() {
        cases.push(("red", "请用箭头指出红色方块的位置", "红色方块"));
        cases.push(("blue", "请用箭头指出蓝色方块的位置", "蓝色方块"));
    }
    if check.dir.join("conversational").exists() {
        cases = vec![
            ("locate", "设置在哪儿", "设置"),
            ("nav", "你帮我点开帮助", "帮助"),
            ("choose", "把设置点一下", "设置"),
            ("red", "帮我把红色方块圈出来", "红色方块"),
            ("blue", "蓝色方块在哪里", "蓝色方块"),
        ];
    }
    let n = fs::read_to_string(check.dir.join("repeats"))
        .ok()
        .and_then(|n| n.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 30);
    let mut serial = 0.;
    for round in 0..n {
        if round > 0 {
            fs::write(check.dir.join("rebuild"), [])?;
            let deadline = now() + 1600;
            while !check.dir.join(format!("native-{round}.json")).exists() {
                ensure!(now() < deadline, "controls failed to rebuild");
                check.silence(30).await;
            }
            check.silence(160).await;
        }
        for (j, (file, text, target)) in cases.iter().enumerate() {
            check.require_target()?;
            if *file == "red" && round % 2 == 0 {
                // Only read-only shape cues follow this switch. A new round
                // restores the regular window before any navigation input.
                let ack = check.dir.join("native-ack");
                fs::write(check.dir.join("native-change"), "float")?;
                let until = now() + 1200;
                while !ack.exists() && now() < until {
                    check.silence(10).await;
                }
                ensure!(fs::read_to_string(&ack)? == "float", "no floating window");
                fs::remove_file(ack)?;
                check.silence(50).await;
                check.require_target()?;
                ensure!(
                    bridge::frontmost_window_rect().is_none(),
                    "ordinary window still present"
                );
                println!("CHECK elevated round={round}");
            }
            let offset = check.events().len();
            check.clock.lock().await.reset_immediately();
            let end = check.input(file).await?;
            let point = matches!(*file, "locate" | "red" | "blue");
            let first = if point {
                loop {
                    if let Some(v) = bridge::guide_fixture(None).filter(|v| v[8] > serial) {
                        serial = v[8];
                        let controls: Vec<(String, [f64; 4])> = serde_json::from_slice(&fs::read(
                            check.dir.join(format!("native-{round}.json")),
                        )?)?;
                        let rect = controls.iter().find(|(name, _)| name == target).unwrap().1;
                        ensure!(
                            v[..4].iter().zip(rect).all(|(a, b)| (a - b).abs() <= 5.)
                                && (*file != "red"
                                    || v[4] == if text.contains("圈") { 2. } else { 1. }),
                            "marker mismatch {v:?} {rect:?}"
                        );
                        break now();
                    }
                    ensure!(
                        now() < end + 2100,
                        "marker absent phase={:?} err={:?}",
                        rt.task_ledger.current_phase(),
                        rt.last_error()
                    );
                    check.silence(10).await;
                }
            } else {
                let first = check
                    .wait_event(offset, "native_down", end + 2100)
                    .await
                    .context("no native click")?;
                check
                    .wait_event(offset, target, end + 2500)
                    .await
                    .context("wrong button")?;
                first
            };
            println!(
                "REACTION trial={round} case={file} post_speech_ms={}",
                first as i64 - end as i64
            );
            let id = rt.task_ledger.current_ids().0;
            let seq = (round * cases.len() + j) as u64;
            if let Some(peer) = &peer {
                let gap = text
                    .strip_suffix("的位置")
                    .filter(|_| !fast && round % 2 == 0);
                let first = gap.unwrap_or(text);
                peer.event_tx
                    .send(LiveSessionEvent::InputTranscriptDelta {
                        event_id: format!("ack-{seq}"),
                        delta: first.to_string(),
                        start_ms: seq * 4000 + 100,
                        end_ms: seq * 4000 + 2500,
                    })
                    .map_err(|_| anyhow::anyhow!("peer disconnected"))?;
                if gap.is_some() {
                    // A real delayed Live suffix exceeded the 580 ms fallback
                    // debounce. It must never start a task called “的位置”.
                    check.silence(730).await;
                    peer.event_tx
                        .send(LiveSessionEvent::InputTranscriptDelta {
                            event_id: format!("ack-{seq}-b"),
                            delta: "的位置。".into(),
                            start_ms: seq * 4000 + 2550,
                            end_ms: seq * 4000 + 2900,
                        })
                        .map_err(|_| anyhow::anyhow!("peer disconnected"))?;
                }
                check.silence(if fast { 100 } else { 650 }).await;
            } else {
                let last = j + 1 == cases.len() && round + 1 == n;
                check.silence(if fast && !last { 140 } else { 1650 }).await;
            }
            ensure!(
                rt.task_ledger.current_ids().0 == id
                    && rt.task_ledger.is_verified_done_or_answered().is_some(),
                "unverified or repeated task {:?}",
                rt.task_ledger.current_phase()
            );
            ensure!(
                check.events()[offset..].matches("native_down").count() == usize::from(!point),
                "extra click"
            );
        }
    }
    ensure!(
        rt.task_ledger.current_ids().0 == n as u64 * cases.len() as u64,
        "one task per utterance"
    );
    rt.handle_bridge_event(BridgeEvent::ToggleVoice(false));
    if cloud {
        check.silence(160).await;
        let (audio, video) = rt
            .fixture_provider_counts()
            .context("Live failed to connect")?;
        println!("CHECK live audio={audio} video={video}");
        ensure!(audio > 0 && video > 0, "Live media not sent");
        check.silence(200).await;
        ensure!(
            rt.fixture_provider_counts() == Some((audio, video)),
            "media after mute"
        );
    }
    Ok(())
}
