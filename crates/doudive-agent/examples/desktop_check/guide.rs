use super::*;
use std::collections::HashMap;

pub(super) async fn exercise(check: &Check, voice: bool) -> Result<()> {
    let rt = &check.runtime;
    let local = fs::read_to_string(check.dir.join("guide-location"))?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<f64>, _>>()?;
    let positions: HashMap<String, [f64; 4]> =
        serde_json::from_slice(&fs::read(check.dir.join("guide-layout"))?)?;
    ensure!(
        local.len() == 2 && positions.len() == 6,
        "missing test geometry"
    );
    let before = doudive_macos_sys::current_mouse_location();
    let mut serial = 0.;
    let examples = if voice {
        check.clock.lock().await.reset_immediately();
        bridge::fixture_command(None);
        check.silence(940).await;
        vec![("", "绿色按钮", 1)]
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
                0,
            ),
            ("请圈出绿色按钮，并用箭头指向它。", "绿色按钮", 3),
        ]
    };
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
                sleep(Duration::from_millis(12)).await;
            }
        };
        let elapsed = now() - t;
        serial = state[8];
        let [l, t, r, b] = positions[expected];
        let wanted = [l + local[0], t + local[1], r + local[0], b + local[1]];
        let error = wanted
            .into_iter()
            .zip(state)
            .map(|(a, b)| (a - b).abs())
            .fold(0., f64::max);
        println!("GUIDE {n} target={expected} ms={elapsed} style={} max_error_pt={error:.1} visible={} badge_overlap={} inside={}",state[4],state[5]>0.,state[6],state[7]);
        for (control, [x, y, r, b]) in &positions {
            ensure!(
                state[11] <= local[0] + x
                    || state[9] >= local[0] + r
                    || state[12] <= local[1] + y
                    || state[10] >= local[1] + b,
                "label overlaps {control}"
            );
        }
        let name = check.dir.join(format!("guide-{n}.png"));
        ensure!(
            bridge::guide_fixture(Some((&check.dir.join("screen.jpg"), &name))).is_some(),
            "no render"
        );
        ensure!(
            state[4] == style as f64 && state[5] >= 2. && state[6] == 0. && state[7] == 1.,
            "wrong mark, missing label or label covers the marked control"
        );
        ensure!(
            error <= 12.,
            "mark is off target {wanted:?} got {:?}",
            &state[..4]
        );
        ensure!(
            check.events().is_empty()
                && before == doudive_macos_sys::current_mouse_location()
                && rt.last_tip().is_none(),
            "instructions were acted on or a second reply was displayed"
        );
        if !voice && style == 3 {
            // One distinct, controlled test click proves the marker lets
            // events pass to the exact app below and disappears afterwards.
            check.require_target()?;
            let x = (wanted[0] + wanted[2]) * 0.5;
            let y = (wanted[1] + wanted[3]) * 0.5;
            ensure!(
                hit_test(x, y).is_some_and(|h| h.pid == check.pid),
                "target is obscured"
            );
            InputController::new(Arc::new(AtomicBool::new(false)), None).click(
                x,
                y,
                ActionSpeed::Fast,
            )?;
            sleep(Duration::from_millis(360)).await;
            let events = check.events();
            ensure!(
                events.contains("event pointerdown BUTTON")
                    && events.matches("绿色按钮").count() == 1
                    && bridge::guide_fixture(None).is_none(),
                "marker intercepted click or remained after click: {events:?}"
            );
            println!("GUIDE pointer passed to the target and cleared the marker");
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
                sleep(Duration::from_millis(10)).await;
            }
        }
        ensure!(
            bridge::guide_fixture(None).is_none() && check.events().is_empty(),
            "clear did not hide marker safely"
        );
        println!("GUIDE clear={}ms", now() - start);
        if !voice {
            sleep(Duration::from_millis(96)).await;
        }
    }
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
