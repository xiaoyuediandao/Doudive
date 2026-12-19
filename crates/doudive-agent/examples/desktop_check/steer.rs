use super::*;

pub(super) async fn exercise(check: &Check, mode: &str) -> Result<()> {
    check.require_target()?;
    let rt = &check.runtime;
    rt.bind_navigation_fixture(check.dir.clone());
    let prompt = fs::read_to_string(check.dir.join("prompt"))?;
    rt.settings.write().max_steps_per_turn = 30;
    check.clock.lock().await.reset_immediately();
    bridge::fixture_command(None);
    check.silence(940).await;
    let start = now();
    bridge::fixture_command(Some(prompt.trim()));
    while !check.events().contains(" pick ") && now() - start < 7000 && rt.last_error().is_none() {
        check.silence(40).await;
    }
    let (task, listening) = rt.test_voice_state();
    ensure!(
        listening && check.events().contains(" pick ") && rt.is_task_running(),
        "no overlapping job"
    );
    let file = if mode == "resume" || mode.starts_with("hold") {
        if mode == "hold" {
            let onset = check.input("hold").await?;
            while rt.is_task_running() && now() < onset + 2800 {
                check.silence(20).await;
            }
            println!("PAUSE elapsed={}ms", now() - onset);
        } else {
            rt.test_takeover();
        }
        check.silence(550).await;
        let before = check.events();
        if mode == "holdmark" {
            let label = before
                .lines()
                .rev()
                .find(|s| s.contains(" ready "))
                .and_then(|s| s.split_whitespace().nth(3))
                .context("no control")?;
            let stamp = rt.test_voice_state();
            let t = now();
            bridge::fixture_command(Some(&format!("只圈出「{label}」按钮，不要点击")));
            while bridge::visible_marker() == 0 && now() < t + 4400 {
                check.silence(20).await;
            }
            ensure!(bridge::visible_marker() != 0, "no marker on pause");
            bridge::fixture_command(Some("点刚才圈出来的那个"));
            check.silence(410).await;
            ensure!(
                !rt.is_task_running() && rt.test_voice_state() == stamp && before == check.events(),
                "inspection replaced or resumed work"
            );
            println!("GUIDE paused inspection preserved task");
            bridge::fixture_command(Some("清除刚才的屏幕标记"));
        }
        if mode == "hold" || mode == "holdkeep" {
            check.input("aside").await?;
            check
                .silence(if mode == "holdkeep" { 3380 } else { 700 })
                .await;
            if mode == "holdkeep" {
                fs::remove_file(check.dir.join("drop-end"))?;
            }
            ensure!(
                rt.test_voice_state().0 == task,
                "unsolicited correction resumed work"
            );
        }
        ensure!(
            !rt.is_task_running() && rt.last_error().is_some_and(|s| s.contains("让出")),
            "not suspended"
        );
        check.silence(760).await;
        ensure!(before == check.events(), "uncommanded resume");
        "resume"
    } else {
        "change"
    };
    if mode == "steerlate" {
        while rt.is_task_running() && now() < start + 32_000 {
            check.silence(40).await;
        }
        ensure!(
            !rt.is_task_running()
                && check.events().trim().ends_with(" done 8")
                && rt.last_error().is_none(),
            "initial task not completed"
        );
    }
    if mode == "steercross" {
        while rt.is_task_running()
            && check.events().matches(" pick ").count() < 6
            && now() < start + 26_000
        {
            check.silence(35).await;
        }
        ensure!(
            rt.is_task_running() && !check.events().contains(" done "),
            "missing in-flight addendum"
        );
    }
    let last_voiced = check.input(file).await?;
    while rt.test_voice_state().0 == task && now() < last_voiced + 4500 {
        check.silence(20).await;
    }
    let redirected = now();
    let (next, listening) = rt.test_voice_state();
    let prior = check.events().matches(" pick ").count();
    println!(
        "STEER mode={mode} initial={task} new={next} transition={}ms picks_before={prior}",
        redirected - last_voiced
    );
    ensure!(
        listening
            && if mode == "switchkeep" {
                next == task
            } else {
                next == task + 1 && redirected <= last_voiced + 4500
            },
        "no timely direction change"
    );
    while now() < redirected + 55000 && rt.is_task_running() {
        check.silence(80).await;
    }
    check.silence(500).await;
    let events = check.events();
    let count = events.matches(" pick ").count();
    let stats = events.matches(" stats ").count();
    println!(
        "STEER end={}ms picks={count} stats={stats} err={:?}",
        now() - start,
        rt.last_error()
    );
    ensure!(
        rt.test_voice_state().0 == next
            && !rt.is_task_running()
            && rt.last_error().is_none()
            && rt.last_tip().is_none(),
        "intervention did not finish silently"
    );
    ensure!(
        !events.contains(" outside ")
            && !events.contains("地址栏误触")
            && !events.contains(" wrong "),
        "unexpected pointer input"
    );
    let mut expected = None;
    for row in events.lines() {
        let mut iter = row.split_whitespace().skip(1);
        match iter.next() {
            Some("ready") => {
                expected = Some((iter.next(), iter.next()));
            }
            Some("pick") => {
                ensure!(
                    expected.take() == Some((iter.next(), iter.next())),
                    "wrong or duplicated pick: {row}"
                );
            }
            _ => {}
        }
    }
    ensure!(
        if mode == "switchkeep" {
            true
        } else if matches!(mode, "steerlate" | "steercross") {
            prior == 8
        } else {
            prior < 8
        },
        "wrong test timing, new instruction received after {prior} picks"
    );
    match mode {
        "switchgoal" | "switchcut" => ensure!(
            prior == count
                && stats == 1
                && !events.contains(" done ")
                && events.contains(&format!(" stats {count}")),
            "old goal not retired"
        ),
        "steer" | "steerlate" | "steercross" => ensure!(
            count == 8 && stats == 1 && events.trim().ends_with(" stats 8"),
            "did not apply new direction to original goal"
        ),
        "resume" | "hold" | "holdmark" | "holdempty" | "holdcut" | "holdkeep" | "switchkeep" => {
            ensure!(
                count == 8 && stats == 0 && events.trim().ends_with(" done 8"),
                "incomplete or duplicate work"
            )
        }
        _ => unreachable!(),
    }
    Ok(())
}
