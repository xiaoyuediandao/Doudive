//! Scores actual mouse-down, click, and page callbacks. A tool event or
//! model answer is not a receipt for successful navigation.
use super::*;

pub(super) async fn exercise(check: &Check, mode: &str) -> Result<()> {
    check.require_target()?;
    let rt = &check.runtime;
    rt.bind_navigation_fixture(check.dir.clone());
    let prompt = fs::read_to_string(check.dir.join("prompt"))?;
    let list = fs::read_to_string(check.dir.join("pathway"))?;
    let names = list.lines().collect::<Vec<_>>();
    let voice = matches!(
        mode,
        "pathvoice" | "pathbackup" | "pathheard" | "pathcut" | "pathsplit" | "pathorphan"
    );
    let ambiguous = mode == "pathblocked";
    let orphan = mode == "pathorphan";
    let initial = rt.test_voice_state().0;
    ensure!(
        names.len() == 5 && check.events().contains("ready 0 "),
        "input not ready"
    );
    let start = if voice {
        check.clock.lock().await.reset_immediately();
        bridge::fixture_command(None);
        if mode == "pathbackup" {
            // This whole request overlaps the interrupted connection.
            // Wait for the other side of a voice boundary before repeating it.
            check.input("pathway").await?;
            check.silence(1300).await;
            ensure!(
                rt.audio.is_listening()
                    && check.events().lines().count() == 1
                    && !rt.test_action_state().1
                    && !rt.is_task_running(),
                "replayed an interrupted request"
            );
            println!("BACKUP no input from the interrupted utterance");
        } else {
            check.silence(820).await;
        }
        check.input("pathway").await?
    } else {
        let start = now();
        bridge::fixture_command(Some(prompt.trim()));
        start
    };
    println!("PATH_START {start} prompt={prompt}");
    let pause = matches!(mode, "pathpause" | "pathedit");
    let mut resumed = false;
    while now() < start + 27000 {
        if pause && !resumed && check.events().contains("pick 1 true ") {
            if mode == "pathedit" {
                ensure!(bridge::fixture_edit(3), "cannot edit during execution");
            } else {
                rt.test_takeover();
            }
            let limit = now() + 3500;
            while !rt.test_action_state().1 && now() < limit {
                sleep(Duration::from_millis(12)).await;
            }
            ensure!(
                rt.test_action_state().1 && rt.last_error().is_some_and(|e| e.contains("已让出")),
                "pause not recorded"
            );
            sleep(Duration::from_millis(600)).await;
            ensure!(
                check.events().contains("ready 2 ") && !check.events().contains("down 2 "),
                "lost pause"
            );
            let generation = rt.test_voice_state().0;
            if mode == "pathedit" {
                ensure!(bridge::fixture_edit(4), "lost focus during takeover");
            } else {
                bridge::fixture_command(Some("继续"));
            }
            let limit = now() + 2800;
            while rt.test_voice_state().0 == generation && now() < limit {
                sleep(Duration::from_millis(12)).await;
            }
            ensure!(rt.test_voice_state().0 != generation, "resume not admitted");
            resumed = true;
            println!("PATH resumed after two clicks");
        }
        if orphan && rt.last_tip().is_some_and(|s| s.contains("没听清开头")) {
            // Leave the connection alive for any late tool batches.
            check.silence(1550).await;
            break;
        }
        if rt.test_action_state().1 || rt.last_error().is_some() {
            break;
        }
        if voice {
            check.silence(40).await
        } else {
            sleep(Duration::from_millis(24)).await
        }
    }
    ensure!(!pause || resumed, "no takeover");
    let end = now();
    sleep(Duration::from_millis(280)).await;
    let log = check.events();
    let mut ready = None;
    let mut down = false;
    let mut picks = 0;
    let mut reached = None;
    let mut latency = vec![];
    for row in log.lines() {
        let (time, body) = row.split_once(' ').context("timestamp")?;
        let at = time.parse::<u64>()?;
        if body == format!("complete {picks}") && picks == names.len() && reached.is_none() {
            reached = Some(at);
            continue;
        }
        let expected = names.get(picks).context("extra input")?;
        if body == format!("ready {picks} {expected}") {
            ensure!(ready.is_none() && !down, "duplicate page");
            ready = Some(at.max(start));
        } else if body == format!("down {picks} true {expected}") {
            ensure!(!down && at >= start, "unexpected down");
            let appeared = ready.context("down before render")?;
            latency.push(at.checked_sub(appeared).context("premature press")?);
            down = true;
        } else if body == format!("pick {picks} true {expected}") {
            ensure!(down && ready.is_some(), "missing down");
            picks += 1;
            down = false;
            ready = None;
        } else {
            anyhow::bail!("unexpected event {body}")
        }
    }
    println!(
        "PATH picks={picks} display_ms={:?} finish_ms={} ready_down_ms={latency:?} err={:?}",
        reached.map(|at| at - start),
        end - start,
        rt.last_error()
    );
    if orphan {
        ensure!(
            picks == 0
                && !down
                && ready.is_some()
                && reached.is_none()
                && rt.test_voice_state().0 == initial
                && !rt.test_action_state().0
                && rt.last_tip().is_some_and(|s| s.contains("没听清开头")),
            "acted on an orphaned command"
        );
        println!("PATH ignored orphan");
        return Ok(());
    }
    ensure!(!down && rt.test_action_state().1, "unfinished action");
    if ambiguous {
        ensure!(
            picks == 2
                && ready.is_some()
                && reached.is_none()
                && rt.last_error().is_some_and(|e| e.contains("重名")),
            "no safe stop on ambiguity"
        );
    } else {
        ensure!(
            picks == names.len() && reached.is_some() && rt.last_error().is_none(),
            "did not reach final page"
        );
    }
    Ok(())
}
