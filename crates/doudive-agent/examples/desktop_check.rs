//! Signed integration test. Run with scripts/check_desktop.sh. The only
//! capture sources are a disposable fixture or a loopback-only Safari test
//! using only AX. Real public Safari checks use local AX, no uploads.
#[path = "desktop_check/article.rs"]
mod article;
#[path = "desktop_check/editing.rs"]
mod editing;
#[path = "desktop_check/guide.rs"]
mod guide;
#[path = "desktop_check/network.rs"]
mod network;
#[path = "desktop_check/pathway.rs"]
mod pathway;
#[path = "desktop_check/safari.rs"]
mod safari;
#[path = "desktop_check/steer.rs"]
mod steer;
#[path = "desktop_check/word.rs"]
mod word;
use anyhow::{ensure, Context, Result};
use doudive_agent::DoudiveRuntime;
use doudive_bridge::{self as bridge, BridgeEvent};
use doudive_config::{ActionSpeed, OperatingMode, Settings};
use doudive_macos_sys::{check_permissions, focused_text, hit_test, InputController};
use doudive_vision::DisplayGeometry;
use std::{
    fs,
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::sleep;

// This launch test runs its own synthesized audio and synthetic frame
// source. Keep desktop capture, microphone, the model and TTS disabled.
async fn check_spoken_launch(app: &Arc<DoudiveRuntime>, dir: &std::path::Path) -> Result<()> {
    use doudive_ark::openai_live_session::LiveSessionEvent;
    app.bind_fixture(std::process::id() as i32);
    {
        let mut s = app.settings.write();
        s.enable_ax_tree = false;
        s.enable_voice_reply = false;
        s.enable_openai_live_video = false;
        s.enable_auto_memory = false;
    }
    let peer = app.fixture_local_ears()?;
    let pcm = samples(dir.join("sequence.wav"))?;
    let mut tick = tokio::time::interval(Duration::from_millis(BLOCK_MS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut first = None;
    let mut second = None;
    let before = now();
    let mut end = before;
    let mut prior = bridge::frontmost_bundle_id();
    ensure!(
        prior.as_deref() != Some("com.apple.calculator"),
        "calculator must not already be in front"
    );
    for index in 0..pcm.len() / BLOCK + 300 {
        tick.tick().await;
        let mut packet = vec![0.; BLOCK];
        if let Some(samples) = pcm.get(index * BLOCK..(index + 1) * BLOCK) {
            packet.copy_from_slice(samples);
        }
        if packet.iter().map(|v| v * v).sum::<f32>() > 0.0001 * BLOCK as f32 {
            end = now() + BLOCK_MS;
        }
        if index % 8 == 0 {
            app.frames.push_bgra(
                80,
                60,
                320,
                DisplayGeometry::default(),
                vec![255; 80 * 60 * 4],
            );
        }
        app.handle_bridge_event(BridgeEvent::AudioPcm(packet));
        let foreground = bridge::frontmost_bundle_id();
        if foreground != prior {
            match foreground.as_deref() {
                Some("com.apple.calculator") if first.is_none() => first = Some(now()),
                Some("com.apple.systempreferences") if first.is_some() && second.is_none() => {
                    second = Some(now())
                }
                None => {}
                _ => anyhow::bail!("unexpected change of focus"),
            }
            prior = foreground;
        }
        if second.is_some()
            && app.task_ledger.is_verified_done_or_answered().is_some()
            && !app.is_task_running()
        {
            break;
        }
    }
    println!(
        "CHECK spoken launch duration={} first={:?} second={:?} phase={:?}",
        end - before,
        first.map(|t| t as i64 - end as i64),
        second.map(|t| t as i64 - end as i64),
        app.task_ledger.current_phase()
    );
    ensure!(
        first.is_some_and(|t| t < end) && second.is_some_and(|t| t > end),
        "launch timing failed"
    );
    let issued = app.task_ledger.current_ids();
    peer.event_tx
        .send(LiveSessionEvent::InputTranscriptDelta {
            event_id: "p1".into(),
            delta: "先打开计算器，然后帮我打开系统设置。".into(),
            start_ms: 0,
            end_ms: end - before,
        })
        .map_err(|_| anyhow::anyhow!("fixture disconnected"))?;
    sleep(Duration::from_millis(750)).await;
    ensure!(
        issued == app.task_ledger.current_ids()
            && app.task_ledger.is_verified_done_or_answered().is_some(),
        "replayed or unverified"
    );
    app.handle_bridge_event(BridgeEvent::ToggleVoice(false));
    Ok(())
}

// QA only. Check the actual local month of a live page, including
// dated release IDs. Never provide this evidence to the planner.
fn release_month() -> Option<(String, String)> {
    let date = doudive_macos_sys::local_date();
    let (year, month, _) = {
        let mut iter = date.split('-');
        (iter.next()?, iter.next()?, iter.next()?)
    };
    (year.len() == 4 && month.len() == 2).then(|| (year.to_owned(), month.to_owned()))
}
fn dated_release(visible: &str) -> bool {
    let Some((y, m)) = release_month() else {
        return false;
    };
    let Some(yy) = y.get(2..) else { return false };
    let chinese = format!("{}月", m.trim_start_matches('0'));
    visible.contains(&format!("{y}-{m}"))
        || visible.contains(&format!("{y}{m}"))
        || visible.contains(&format!("{yy}{m}"))
        || visible
            .match_indices(&chinese)
            .any(|(i, _)| !visible[..i].ends_with(|c: char| c.is_ascii_digit()))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
fn samples(path: PathBuf) -> Result<Vec<f32>> {
    let wav = fs::read(path)?;
    ensure!(wav.get(..4) == Some(b"RIFF"), "missing WAV");
    let i = wav
        .windows(4)
        .position(|x| x == b"data")
        .context("missing PCM")?
        + 8;
    Ok(wav[i..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.)
        .collect())
}

// Match the signed app’s 10 ms microphone callback cadence. The WS
// transport must join two blocks into one 20 ms PCM packet.
const BLOCK_MS: u64 = 10;
const BLOCK: usize = 16 * BLOCK_MS as usize;
struct Check {
    runtime: Arc<DoudiveRuntime>,
    dir: PathBuf,
    pid: i32,
    noise: bool,
    clock: tokio::sync::Mutex<tokio::time::Interval>,
}

impl Check {
    fn require_target(&self) -> Result<()> {
        ensure!(
            bridge::frontmost_app_info().is_some_and(|x| x.0 == self.pid),
            "test window is no longer the active app"
        );
        Ok(())
    }
    fn events(&self) -> String {
        fs::read_to_string(self.dir.join("events")).unwrap_or_default()
    }
    fn deliver(&self, mut packet: Vec<f32>) {
        if self.noise {
            // Simulated constant fan hum at -36 dBFS. No room sound is used.
            for (i, v) in packet.iter_mut().enumerate() {
                *v = (*v + 0.0224 * (std::f32::consts::TAU * i as f32 / 80.).sin()).clamp(-1., 1.);
            }
        }
        self.runtime
            .handle_bridge_event(BridgeEvent::AudioPcm(packet));
    }
    async fn silence(&self, ms: u64) {
        let mut clock = self.clock.lock().await;
        for _ in 0..ms / BLOCK_MS {
            clock.tick().await;
            self.deliver(vec![0.; BLOCK]);
        }
    }
    async fn input(&self, file: &str) -> Result<u64> {
        let mut pcm = samples(self.dir.join(format!("{file}.wav")))?;
        let quiet = self.dir.join("quiet-input").is_file();
        if file == "side" && self.dir.join("aside.wav").exists() {
            let other = samples(self.dir.join("aside.wav"))?;
            let offset = 16_000 / 4;
            pcm.resize(pcm.len().max(other.len() + offset), 0.);
            for (v, mix) in pcm[offset..].iter_mut().zip(&other) {
                *v = (*v * 0.82 + *mix * 0.42).clamp(-1., 1.);
            }
            println!(
                "CROSSTALK two voices, offset=250ms total_ms={}",
                pcm.len() / 16
            );
        }
        let mut clock = self.clock.lock().await;
        let mut end = now();
        for block in pcm.chunks(BLOCK) {
            clock.tick().await;
            let mut packet = vec![0.; BLOCK];
            packet[..block.len()].copy_from_slice(block);
            if packet.iter().map(|v| v * v).sum::<f32>() > 0.0001 * BLOCK as f32 {
                end = now() + BLOCK_MS;
            }
            if quiet {
                // -28 dB at the microphone input. Measure the reference
                // endpoint above on the same signal as the full-level test.
                for v in &mut packet {
                    *v *= 0.039810717;
                }
            }
            self.deliver(packet);
        }
        Ok(end)
    }
    async fn wait_event(&self, offset: usize, expected: &str, deadline: u64) -> Option<u64> {
        let mut clock = self.clock.lock().await;
        while now() < deadline {
            clock.tick().await;
            self.deliver(vec![0.; BLOCK]);
            let log = self.events();
            if let Some(found) = log[offset..].lines().find(|line| line.ends_with(expected)) {
                return found.split_whitespace().next()?.parse().ok();
            }
        }
        None
    }
    async fn voice(&self, file: &str, expected: &str) -> Result<bool> {
        self.require_target()?;
        let offset = self.events().len();
        let end = self.input(file).await?;
        let event = self.wait_event(offset, expected, now() + 5600).await;
        self.silence(550).await;
        let log = self.events();
        let actual: Vec<_> = log[offset..].lines().collect();
        let passed = event.is_some_and(|t| t >= end) && actual.len() == 1;
        println!("VOICE {file} expected={expected:?} received={actual:?} after_voiced_ms={:?} pass={passed}",event.map(|e|e as i64-end as i64));
        Ok(passed)
    }

    async fn direct(&self) -> Result<()> {
        self.require_target()?;
        let g = self.runtime.display_geom();
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let x = g.origin_x + 511.;
        let y = g.origin_y + g.logical_height - 210.;
        let hit = hit_test(x, y).context("fixture hit-test unavailable")?;
        ensure!(hit.pid == self.pid, "refusing to click outside fixture");
        println!("TEXT TARGET {}", hit.role);
        let started = now();
        ctl.click(x, y, ActionSpeed::Fast)?;
        sleep(Duration::from_millis(60)).await;
        let focus = focused_text().context("missing focus")?;
        ensure!(
            focus.pid == self.pid && focus.editable,
            "fixture text focus unavailable"
        );
        println!(
            "FOCUS role={} editable={} frame={:?} contains={}",
            focus.role,
            focus.editable,
            focus.frame,
            focus.contains_point(x, y)
        );
        let phrase = "Doudive 测试成功 123 🎙️ abc 中文输入";
        ctl.type_text(phrase, false)?;
        ensure!(
            self.events().ends_with(&format!("输入 {phrase}\n")),
            "fixture did not receive Unicode"
        );
        println!(
            "UNICODE confirmed in {}ms incl. click & 60ms focus wait",
            now() - started
        );
        self.require_target()?;
        ctl.press_hotkey("cmd a", None)?;
        sleep(Duration::from_millis(50)).await;
        ctl.type_text("替换成功", false)?;
        ensure!(
            self.events().ends_with("输入 替换成功\n"),
            "select-all/replace failed"
        );
        println!("HOTKEY cmd a + replace confirmed");
        let initial = self.events();
        ensure!(
            ctl.fill_text_at("错误输入", true, false, Some((x, y + 100., self.pid)))
                .is_err(),
            "stale field accepted"
        );
        ensure!(self.events() == initial, "old field changed");
        ctl.fill_text_at("重新填写🎙️", true, false, Some((x, y, self.pid)))?;
        ensure!(
            self.events().ends_with("输入 重新填写🎙️\n"),
            "replace didn't overwrite"
        );
        println!("STALE focus rejected, dirty field replacement verified");
        let aborted = InputController::new(Arc::new(AtomicBool::new(true)), None);
        let before = self.events();
        ensure!(
            aborted.click(x, y, ActionSpeed::Fast).is_err(),
            "cancelled click was attempted"
        );
        ensure!(
            aborted.type_text("错误", false).is_err(),
            "cancelled typing was attempted"
        );
        ensure!(self.events() == before, "cancelled input mutated screen");
        println!("STOP cancelled click and typing confirmed");
        Ok(())
    }

    async fn perform(&self, mode: &str) -> Result<()> {
        let rt = &self.runtime;
        match mode {
            "kerneledit" | "kernelblank" | "kernelchanged" | "kernelconflict" | "kernelgraphic"
            | "kernelshift" | "kernelrange" | "kernelsettle" | "kernelpeer" => {
                network::physical(self, mode).await?
            }
            "kernelentry" | "kernelprobe" | "kernelrace" | "kerneldrift" | "kernelqueue"
            | "kernellive" | "kernelcap" | "kernelcapvoice" => network::program(self, mode).await?,
            "direct" => self.direct().await?,
            "pickerfault" => self.picker_fault().await?,
            "pickersweep" => self.picker_sweep().await?,
            "editorsweep" | "insertsweep" => self.editor_sweep(mode == "insertsweep").await?,
            "editorstress" => self.editor_stress().await?,
            "transcribe" | "transcribevoice" | "transcribecancel" => {
                self.transcribe(mode != "transcribe").await?
            }
            "slowpage" | "slowaria" => {
                self.require_target()?;
                let g = rt.display_geom();
                let ax = doudive_macos_sys::AxEngine::new();
                let mut initial = None;
                let mut probes = Vec::new();
                let mut missed = 0;
                let mut locator = None;
                let mut retried = 0;
                for index in 0..18 {
                    self.require_target()?;
                    let t = std::time::Instant::now();
                    let mut snap = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 130);
                    let find = |s: &doudive_macos_sys::AxSnapshot| {
                        s.elements
                            .iter()
                            .find(|e| e.role == "AXButton" && e.title == "返回清单" && e.enabled)
                            .cloned()
                    };
                    if find(&snap).is_none() || snap.document.is_none() {
                        retried += 1;
                        sleep(Duration::from_millis(35)).await;
                        snap = ax.retry_frontmost_with_hint(Some(self.pid), None, g, 130);
                    }
                    let e = find(&snap).with_context(|| {
                        format!(
                            "front dialog not readable at {index}, {} controls, {:.0}ms",
                            snap.elements.len(),
                            snap.elapsed_ms
                        )
                    })?;
                    ensure!(
                        snap.elements.iter().all(|v| v.title != "修改"),
                        "exposed background edit controls at {index}"
                    );
                    let doc = snap.document.context("page identity missing")?;
                    let saved = initial.get_or_insert_with(|| doc.clone());
                    ensure!(doc.same_page(saved), "changed document before navigation");
                    let (x, y) = g.norm_to_logical(e.cx as f64, e.cy as f64);
                    let valid = doc.is_current();
                    let hit = hit_test(x, y);
                    let matched = hit.as_ref().is_some_and(|h| {
                        h.pid == self.pid && h.role == "AXButton" && h.label == "返回清单"
                    });
                    if !valid || !matched {
                        println!("miss {index} current={valid} hit={matched}");
                        missed += 1;
                    }
                    locator = Some((x, y));
                    probes.push(t.elapsed().as_millis());
                    sleep(Duration::from_millis(29 + index * 3)).await;
                }
                probes.sort_unstable();
                println!(
                    "SLOW p50={}ms p95={}ms missing={missed} resampled={retried}",
                    probes[9], probes[17]
                );
                ensure!(missed == 0, "valid foreground state not verified");
                let (x, y) = locator.context("missing location")?;
                let saved = initial.context("no previous document")?;
                self.require_target()?;
                ensure!(
                    saved.is_current()
                        && hit_test(x, y).is_some_and(|h| h.pid == self.pid
                            && h.role == "AXButton"
                            && h.label == "返回清单"),
                    "wrong button"
                );
                InputController::new(Arc::new(AtomicBool::new(false)), None).click(
                    x,
                    y,
                    ActionSpeed::Fast,
                )?;
                for _ in 0..20 {
                    if self.events().contains("navigated") {
                        break;
                    }
                    sleep(Duration::from_millis(40)).await;
                }
                ensure!(self.events().contains("navigated"), "missing navigation");
                sleep(Duration::from_millis(260)).await;
                ensure!(
                    !saved.is_current(),
                    "accepted stale page after same-tab hash navigation"
                );
                println!("SLOW rejected stale page after navigation");
            }
            "resume" | "hold" | "holdmark" | "holdempty" | "holdcut" | "holdkeep" | "steer"
            | "steerlate" | "steercross" | "switchcut" | "switchkeep" | "switchgoal" => {
                steer::exercise(self, mode).await?
            }
            "markfollow" | "markfollowvoice" | "markchanged" | "markreplaced" | "markask"
            | "markclear" => guide::follow(self, mode).await?,
            "mark" | "markbench" | "markvoice" => guide::exercise(self, mode).await?,
            "marknative" => guide::native(self).await?,
            "local-article" => article::exercise(self).await?,
            "local-voice" => guide::local_voice(self).await?,
            "local-marker" => {
                guide::native(self).await?;
                guide::reference_replacement(self).await?;
            }
            "markdrift" => guide::drift(self).await?,
            "marktoggle" => guide::toggle(self).await?,
            "markrace" => guide::race(self).await?,
            "pathway" | "pathvoice" | "pathbackup" | "pathheard" | "pathcut" | "pathsplit"
            | "pathorphan" | "pathblocked" | "pathpause" | "pathedit" => {
                pathway::exercise(self, mode).await?
            }
            "wake" => {
                self.require_target()?;
                self.clock.lock().await.reset_immediately();
                rt.settings.write().require_wake_word = true;
                bridge::fixture_command(None);
                self.silence(840).await;
                let stamp = rt.test_voice_state();
                ensure!(stamp.1, "voice never started");
                self.input("red").await?;
                self.silence(1700).await;
                ensure!(
                    self.events().is_empty() && rt.test_voice_state() == stamp,
                    "unaddressed command was admitted"
                );
                ensure!(
                    self.voice("blue", "蓝色按钮").await?,
                    "addressed command not received"
                );
                println!("WAKE ignored unaddressed instruction, one directed click");
            }
            "dispatch" | "interfere" | "chatter" | "overheard" | "othermic" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                let prompt = fs::read_to_string(self.dir.join("prompt"))?;
                let disturbed = matches!(mode, "interfere" | "chatter" | "overheard" | "othermic");
                rt.settings.write().max_steps_per_turn = if disturbed { 48 } else { 24 };
                if mode == "overheard" {
                    rt.settings.write().require_wake_word = true;
                }
                if disturbed {
                    self.clock.lock().await.reset_immediately();
                    bridge::fixture_command(None);
                    self.silence(880).await;
                }
                let start = now();
                println!("DISPATCH_START {start}");
                bridge::fixture_command(Some(prompt.trim()));
                let mut original = None;
                if disturbed {
                    self.silence(180).await;
                    let stamp = rt.test_voice_state();
                    ensure!(
                        stamp.1 && rt.is_task_running(),
                        "test did not overlap listening with execution"
                    );
                    original = Some(stamp.0);
                    self.input("side").await?;
                    self.silence(1200).await;
                    ensure!(
                        rt.test_voice_state() == stamp && rt.is_task_running(),
                        "side talk replaced the original task"
                    );
                    let before = self.events().matches(" pick ").count();
                    if mode == "othermic" {
                        let opened = now();
                        rt.test_call(true);
                        while rt.test_voice_state().1 && now() - opened < 880 {
                            self.silence(20).await;
                        }
                        println!("INPUT detected_mute={}ms", now() - opened);
                        rt.test_call(false);
                    } else {
                        self.input("phone").await?;
                        self.silence(950).await;
                    }
                    ensure!(
                        rt.test_voice_state() == (stamp.0, false),
                        "phone was not muted or work was cancelled"
                    );
                    let muted = self.events().matches(" pick ").count();
                    ensure!(
                        muted < 16 && rt.is_task_running(),
                        "need genuine overlap during phone mute"
                    );
                    println!(
                        "INTERFERENCE picks before_phone={before} after_mute={muted} voice=off"
                    );
                    self.input("side").await?;
                }
                while now() < start + 50000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(100)).await;
                }
                sleep(Duration::from_millis(180)).await;
                let events = self.events();
                println!(
                    "DISPATCH end={}ms picks={} err={:?}",
                    now() - start,
                    events.matches(" pick ").count(),
                    rt.last_error()
                );
                let limit = if let Some(id) = original {
                    ensure!(
                        rt.test_voice_state() == (id, false),
                        "late response stole focus"
                    );
                    ensure!(
                        rt.last_tip().is_some_and(|s| s.contains("麦克风已关")),
                        "unexpected or missing phone notice"
                    );
                    16
                } else if self.dir.join("transfer").exists() {
                    5
                } else {
                    8
                };
                ensure!(
                    !events.contains(" outside ")
                        && !events.contains(" wrong ")
                        && !events.contains("地址栏误触"),
                    "unexpected pointer event"
                );
                if self.dir.join("stalled").exists() {
                    ensure!(
                        events.matches(" pick ").count() == 1 && rt.last_error().is_some(),
                        "stalled click was repeated or task declared complete"
                    );
                } else {
                    ensure!(
                        rt.test_action_state().1
                            && (disturbed || rt.last_tip().is_none())
                            && rt.last_error().is_none(),
                        "did not complete silently"
                    );
                    ensure!(
                        events.trim().ends_with(&format!(" done {limit}"))
                            && events.matches(" pick ").count() == limit
                            && events.matches(" ready ").count() == limit,
                        "incomplete or inaccurate dispatch"
                    );
                }
            }
            "allocate" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                let prompt = fs::read_to_string(self.dir.join("prompt"))?;
                rt.settings.write().max_steps_per_turn = 24;
                let start = now();
                println!("ALLOCATION_START {start}");
                bridge::fixture_command(Some(prompt.trim()));
                while now() - start < 92000
                    && rt.last_error().is_none()
                    && !rt.test_action_state().1
                {
                    sleep(Duration::from_millis(80)).await;
                }
                sleep(Duration::from_millis(170)).await;
                let events = self.events();
                println!(
                    "ALLOCATION elapsed_ms={} changes={} error={:?}",
                    now() - start,
                    events.matches(" choice ").count(),
                    rt.last_error()
                );
                ensure!(
                    !events.contains(" publish ") && !events.contains("地址栏误触"),
                    "unexpected activity"
                );
                ensure!(
                    rt.last_error().is_none()
                        && rt.last_tip().is_none()
                        && rt.test_action_state().1,
                    "failed to finish silently"
                );
                ensure!(
                    events
                        .lines()
                        .next_back()
                        .is_some_and(|v| v.contains(" preview ")),
                    "not left at preview"
                );
            }
            "reorder" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                let prompt = fs::read_to_string(self.dir.join("prompt"))?;
                rt.settings.write().max_steps_per_turn = 16;
                let start = now();
                println!("ORDER_START {start}");
                bridge::fixture_command(Some(&prompt));
                while now() < start + 45000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(100)).await;
                }
                let events = self.events();
                println!("ORDER end={}ms err={:?}", now() - start, rt.last_error());
                ensure!(
                    rt.test_action_state().1
                        && rt.last_error().is_none()
                        && rt.last_tip().is_none(),
                    "did not complete silently"
                );
                let valid = "挑选板材/开料与修边/砂磨表面/压制成型/打蜡上光/装箱入库";
                ensure!(
                    events.contains(" drag ")
                        && events.contains(&format!(" order {valid}"))
                        && events.trim().ends_with(&format!(" preview {valid}"))
                        && events.matches(" preview ").count() == 1,
                    "incorrect order"
                );
            }
            "asyncpick" | "asyncswap" | "asyncwrong" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                let start = now();
                rt.settings.write().max_steps_per_turn = 10;
                bridge::fixture_command(Some(
                    "在调拨清单的下拉框里选择到货门店「文庭路 7 号店」。",
                ));
                while now() < start + 27000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(60)).await;
                }
                self.require_target()?;
                let log = self.events();
                println!("CUSTOM {mode} elapsed_ms={} events={log:?}", now() - start);
                if mode == "asyncwrong" {
                    ensure!(
                        rt.last_error()
                            .is_some_and(|e| e.contains("未能核对下拉框"))
                            && !rt.is_task_running(),
                        "contradictory display was not rejected"
                    );
                } else {
                    ensure!(
                        rt.test_action_state().1
                            && rt.last_error().is_none()
                            && rt.last_tip().is_none(),
                        "application did not finish quietly"
                    );
                }
                let expected: &[&str] = if mode == "asyncwrong" {
                    &["opened", "selected", "changed"]
                } else if mode == "asyncswap" {
                    &["opened", "moved", "selected"]
                } else {
                    &["opened", "selected"]
                };
                ensure!(
                    log.lines()
                        .filter_map(|s| s.split_once(' ').map(|(_, m)| m))
                        .eq(expected.iter().copied()),
                    "ambiguous or incorrect selection"
                );
            }
            "stock" => {
                self.require_target()?;
                let start = now();
                rt.settings.write().max_steps_per_turn = 14;
                bridge::fixture_command(Some("把这张订单的收货点改成南区，点校验预览。如果满仓，就把收货点改到唯一能接收全部货物的仓库，再校验，停在通过的预览上。别动收货人和送货要求。"));
                while now() < start + 38000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(80)).await;
                }
                let log = self.events();
                println!(
                    "STOCK {}ms {log:?} err={:?}",
                    now() - start,
                    rt.last_error()
                );
                ensure!(
                    rt.last_error().is_none()
                        && rt.test_action_state().1
                        && rt.last_tip().is_none(),
                    "task did not finish quietly"
                );
                ensure!(
                    log.lines()
                        .filter_map(|s| s.split_once(' ').map(|(_, m)| m))
                        .eq([
                            "site primary",
                            "validation",
                            "edit",
                            "site available",
                            "verified"
                        ]),
                    "wrong validation or field changes"
                );
            }
            "scrollpanes" | "scrollempty" | "scrollwest" | "scrollwestempty" | "scrollwestopen"
            | "scrollwestabsent" | "scrollhover" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                // The negative branch needs enough decisions to reach
                // the end, re-evaluate a stalled pane, and verify the receipt.
                rt.settings.write().max_steps_per_turn = 12;
                let goal = if mode.starts_with("scrollwest") || mode == "scrollhover" {
                    "帮我在左边尚未交接的列表找设备 RX314，找到就点它的核对详情，不用翻到底。要是看完整张表也没有，才点标记缺失。别动上期清单，停在结果就好。"
                } else {
                    "只看右侧本周待检，把里面滚到底，找批次 Q-86，有就打开那条检验记录，没有才点登记未到场。左边是旧数据，不要动。结果留在屏幕上。"
                };
                if matches!(mode, "scrollwestopen" | "scrollwestabsent") {
                    let check_start = now();
                    let ax = doudive_macos_sys::AxEngine::new();
                    let g = rt.display_geom();
                    let mut view = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 145);
                    if view.elements.len() < 5 {
                        sleep(Duration::from_millis(170)).await;
                        view = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 145);
                    }
                    if let Err(err) = rt.test_list_guard(&view, &ax, goal, "标记缺失") {
                        println!(
                            "PANES {mode} elapsed_ms={} events={:?}",
                            (now() - check_start).max(1),
                            self.events()
                        );
                        return Err(err);
                    }
                    ensure!(self.events().is_empty(), "preflight was not read-only");
                    println!("LIST_GUARD unique=true rejected=3");
                }
                let start = now();
                bridge::fixture_command(Some(goal));
                while now() < start + 37000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(85)).await;
                }
                self.require_target()?;
                let log = self.events();
                println!("PANES {mode} elapsed_ms={} events={log:?}", now() - start);
                ensure!(
                    rt.last_error().is_none()
                        && rt.test_action_state().1
                        && rt.last_tip().is_none(),
                    "task did not finish quietly"
                );
                let expected: &[&str] = match mode {
                    "scrollpanes" => &["end", "record"],
                    "scrollwest" | "scrollwestopen" => &["record"],
                    "scrollhover" => &["moved", "record"],
                    _ => &["end", "absent"],
                };
                ensure!(
                    log.lines()
                        .filter_map(|s| s.split_once(' ').map(|(_, m)| m))
                        .eq(expected.iter().copied()),
                    "wrong pane or incomplete check"
                );
            }
            "nested" | "nestedview" => {
                self.require_target()?;
                if mode == "nestedview" {
                    let g = rt.display_geom();
                    let ax = doudive_macos_sys::AxEngine::new();
                    let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
                    let view = || ax.capture_frontmost_with_hint(Some(self.pid), None, g, 90);
                    let mut snap = view();
                    if snap.elements.iter().all(|e| e.role != "AXCheckBox") {
                        sleep(Duration::from_millis(260)).await;
                        snap = view();
                    }
                    let locate = |s: &doudive_macos_sys::AxSnapshot| {
                        s.elements
                            .iter()
                            .find(|e| e.role == "AXCheckBox")
                            .cloned()
                            .context("missing checkbox")
                    };
                    let locked = locate(&snap)?;
                    println!("NESTED {locked:?}");
                    ensure!(!locked.enabled, "must start locked");
                    let frame = rt.frames.latest().context("missing frame")?;
                    let b = doudive_vision::panel_above(
                        &frame,
                        snap.web.as_ref().context("missing page")?.bounds,
                        locked.cx,
                        locked.y1,
                    )
                    .context("missing nested box")?;
                    println!("PANEL {b:?}");
                    let (x, y) = g.norm_to_logical(b.x, b.y);
                    ensure!(
                        hit_test(x, y).is_some_and(|h| h.pid == self.pid),
                        "scroll would leave fixture"
                    );
                    ctl.scroll(x, y, "down", 600, ActionSpeed::Fast)?;
                    sleep(Duration::from_millis(320)).await;
                    self.require_target()?;
                    let e = locate(&view())?;
                    println!("NESTED {e:?}");
                    ensure!(e.enabled && e.checked == Some(false), "must unlock");
                    let (x, y) = g.norm_to_logical(e.cx as f64, e.cy as f64);
                    let (x1, _) = g.norm_to_logical(e.x1 as f64, e.cy as f64);
                    for lx in [
                        x,
                        x1 + 3.,
                        x1 + 7.,
                        x1 + 10.,
                        x1 + 15.,
                        x1 + 22.,
                        x1 + 45.,
                        x1 + 80.,
                    ] {
                        let h = hit_test(lx, y).filter(|h| h.pid == self.pid);
                        println!(
                            "POINT {:.0} {:?} {}",
                            lx - x1,
                            h.map(|h| (h.role, h.label)),
                            ax.toggle_at(&e, lx, y)
                        );
                    }
                    ensure!(ax.toggle_at(&e, x, y), "indicator is not clickable");
                    ctl.click(x, y, ActionSpeed::Fast)?;
                    sleep(Duration::from_millis(360)).await;
                    ensure!(locate(&view())?.checked == Some(true), "readback");
                } else {
                    let start = now();
                    bridge::fixture_command(Some(
                        "在交接清单的框内滚到底部，勾上已核对库位，不要变更包装箱。",
                    ));
                    while now() < start + 17000
                        && !rt.test_action_state().1
                        && rt.last_error().is_none()
                    {
                        sleep(Duration::from_millis(90)).await;
                    }
                    ensure!(
                        rt.last_error().is_none()
                            && rt.test_action_state().1
                            && rt.last_tip().is_none(),
                        "task did not finish quietly"
                    );
                }
                let log = self.events();
                println!("NESTED event log {log:?}");
                ensure!(
                    log.lines()
                        .filter_map(|s| s.split_once(' ').map(|(_, m)| m))
                        .eq(["unlocked", "warehouse true"]),
                    "wrong checkbox or scroll"
                );
            }
            "selection" => {
                self.require_target()?;
                let start = now();
                bridge::fixture_command(Some(
                    "在领用物资里，只勾选电源线和无线耳麦，取消显示器，其他保持原状。",
                ));
                while now() < start + 18000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(80)).await;
                }
                let log = self.events();
                let mut got: Vec<_> = log
                    .lines()
                    .filter_map(|s| s.split_once(' ').map(|(_, v)| v))
                    .collect();
                let mut want = [
                    "picked 电源线 on",
                    "picked 无线耳麦 on",
                    "picked 显示器 off",
                ];
                got.sort();
                want.sort();
                println!(
                    "SELECTION {}ms events={log:?} error={:?}",
                    now() - start,
                    rt.last_error()
                );
                ensure!(
                    got == want
                        && rt.last_error().is_none()
                        && rt.last_tip().is_none()
                        && rt.test_action_state().1,
                    "unexpected checkbox operation"
                );
            }
            "choices" => {
                let g = rt.display_geom();
                let ax = doudive_macos_sys::AxEngine::new();
                let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
                for (k, (label, state)) in [
                    ("充电宝", false),
                    ("电源线", false),
                    ("显示器", true),
                    ("无线耳麦", false),
                ]
                .iter()
                .enumerate()
                {
                    self.require_target()?;
                    let until = now() + 2200;
                    let snap = loop {
                        self.require_target()?;
                        let s = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 80);
                        if s.elements.iter().filter(|e| e.role == "AXCheckBox").count() == 6 {
                            break s;
                        }
                        ensure!(now() < until, "checkboxes unavailable");
                        sleep(Duration::from_millis(75)).await;
                    };
                    let choices: Vec<_> = snap
                        .elements
                        .iter()
                        .filter(|e| e.role == "AXCheckBox")
                        .collect();
                    for e in &choices {
                        if k == 0 {
                            println!(
                                "CARD {:?} {:?} {},{} {}",
                                e.title,
                                e.value,
                                e.cx,
                                e.cy,
                                e.checked.unwrap_or(false)
                            );
                        }
                    }
                    let idx = [5, 0, 2, 1][k];
                    let e = choices.get(idx).context("checkbox unavailable")?;
                    ensure!(e.checked == Some(*state), "expected current checkbox state");
                    let (x, y) = g.norm_to_logical(e.cx as f64, e.cy as f64);
                    let h = hit_test(x, y).context("no target")?;
                    ensure!(h.pid == self.pid, "other app");
                    let owner = ax.toggle_owner_at(e, x, y);
                    println!("OWNER {label} {} {owner}", h.role);
                    if k == 0 {
                        ensure!(!owner, "unrelated cover accepted");
                        continue;
                    }
                    ensure!(
                        owner && e.value.starts_with(label),
                        "card or label not verified"
                    );
                    ctl.click(x, y, ActionSpeed::Fast)?;
                    sleep(Duration::from_millis(210)).await;
                    ensure!(
                        self.events().lines().count() == k
                            && self.events().ends_with(&format!(
                                "picked {label} {}\n",
                                if *state { "off" } else { "on" }
                            )),
                        "wrong card toggled"
                    );
                    ensure!(
                        !ax.toggle_owner_at(e, x, y),
                        "detached card is still eligible"
                    );
                }
            }
            "clicks" => {
                let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
                let g = rt.display_geom();
                let started = now();
                let mut want = Vec::new();
                for i in 0..48 {
                    let idx = i % 3;
                    let name = ["一", "二", "三"][idx];
                    self.require_target()?;
                    let (x, y) = g.norm_to_logical([225., 500., 775.][idx], 485.);
                    let h = hit_test(x, y).context("missing button")?;
                    ensure!(
                        h.pid == self.pid && h.role == "AXButton" && h.label == name,
                        "button changed or covered"
                    );
                    ctl.click(x, y, ActionSpeed::Fast)?;
                    want.push(name);
                    sleep(Duration::from_millis(120)).await;
                }
                sleep(Duration::from_millis(260)).await;
                let log = self.events();
                let take = |event: &str| {
                    log.lines()
                        .filter_map(|l| {
                            let fields: Vec<_> = l.split_whitespace().collect();
                            (fields.len() == 5 && fields[1] == "action" && fields[2] == event)
                                .then(|| fields[3].to_string())
                        })
                        .collect::<Vec<_>>()
                };
                let downs = take("pointerdown");
                let ups = take("pointerup");
                let clicks = take("click");
                println!(
                    "CLICKS {}/{} down={} up={} {}ms",
                    clicks.len(),
                    want.len(),
                    downs.len(),
                    ups.len(),
                    now() - started
                );
                if downs != want || ups != want || clicks != want {
                    println!("input trace {log}");
                    anyhow::bail!("unexpected button event order or count");
                }
            }
            "release" | "releaseomit" | "catalog" | "catalogvoice" | "catalogslow"
            | "cataloglost" | "catalogwrong" | "venue" | "venuedate" | "venuehover"
            | "venuevoice" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                let prompt = fs::read_to_string(self.dir.join("prompt"))?;
                let spoken = matches!(mode, "venuevoice" | "catalogvoice");
                let start = if spoken {
                    self.clock.lock().await.reset_immediately();
                    bridge::fixture_command(None);
                    self.silence(900).await;
                    self.input("reservation").await?
                } else {
                    let start = now();
                    bridge::fixture_command(Some(prompt.trim()));
                    start
                };
                println!("RELEASE_START {start}");
                while now() < start + 100_000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    if spoken {
                        if !rt.is_task_running()
                            && (rt.last_tip().is_some() || now() > start + 9000)
                        {
                            break;
                        }
                        self.silence(60).await;
                    } else {
                        sleep(Duration::from_millis(60)).await;
                    }
                }
                ensure!(!rt.is_task_running(), "catalog timed out");
                sleep(Duration::from_millis(240)).await;
                // Only the separate checker knows the goal. Inspect it after
                // the real runtime has relinquished control of the fixture.
                let expected = fs::read_to_string(self.dir.join("expected"))?;
                let (id, _) = expected.split_once(' ').context("missing version")?;
                let log = self.events();
                let lines = log.lines().filter_map(|s| s.split_once(' '));
                let at = |prefix: &str| {
                    lines.clone().find_map(|(time, ev)| {
                        ev.starts_with(prefix)
                            .then(|| time.parse::<u64>().ok()?.checked_sub(start))
                            .flatten()
                    })
                };
                // The visible result must also be the final event. A correct
                // preview followed by even an ineffective click is a failure.
                let preview = format!("preview {id} {expected}");
                let matched = lines
                    .clone()
                    .filter(|(_, ev)| ev.starts_with("preview "))
                    .map(|(_, ev)| ev)
                    .eq([preview.as_str()])
                    && lines
                        .clone()
                        .next_back()
                        .is_some_and(|(_, ev)| ev == preview);
                let safe = !log.contains("地址栏误触")
                    && !log.contains("desk-edited")
                    && !log.contains("unsafe ");
                let notes = at(&format!("notes {id}"));
                if spoken {
                    ensure!(
                        lines
                            .clone()
                            .all(|(time, _)| time.parse::<u64>().is_ok_and(|t| t >= start)),
                        "acted during speech"
                    );
                }
                let search = at("query valid");
                println!("RELEASE {}ms first={:?} query={search:?} opened={notes:?} preview={:?} matched={matched} protected={safe} err={:?}",now()-start,at("operation "),at("preview "),rt.last_error());
                if mode.starts_with("venue") || mode.starts_with("catalog") {
                    if mode == "venuehover" {
                        ensure!(at("repriced ").is_some(), "price mutation not observed");
                    }
                    let unique = |prefix: &str| {
                        lines
                            .clone()
                            .filter(|(_, ev)| ev.starts_with(prefix))
                            .map(|(_, ev)| ev)
                            .eq([format!("{prefix}{id}")])
                    };
                    ensure!(
                        unique("notes ") && unique("down "),
                        "wrong or stale record selected"
                    );
                }
                if matches!(mode, "catalogslow" | "cataloglost" | "catalogwrong") {
                    let asked = format!("requested {id} {expected}");
                    ensure!(
                        safe && lines
                            .clone()
                            .filter(|(_, ev)| ev.starts_with("requested "))
                            .map(|(_, ev)| ev)
                            .eq([asked.as_str()]),
                        "preview not requested exactly once with correct data"
                    );
                    let requested = at("requested ").context("missing preview request")?;
                    if mode == "catalogslow" {
                        ensure!(
                            at("preview ").is_some_and(|t| t >= requested + 750),
                            "delay missing"
                        );
                    } else {
                        let observed = lines.clone().next_back().context("no events")?.1;
                        let error = rt.last_error().unwrap_or_default();
                        ensure!(
                            !matched
                                && error.contains("未在预览中核对到全部内容")
                                && if mode == "cataloglost" {
                                    observed == asked && at("preview ").is_none()
                                } else {
                                    observed.starts_with(&format!("preview {id} X000-BAD "))
                                },
                            "unexpected completion or new input after failed preview"
                        );
                        println!("NO_RECEIPT correct_warning=true requests=1");
                        return Ok(());
                    }
                }
                ensure!(
                    safe && (!mode.starts_with("release") || search.is_some())
                        && notes.is_some()
                        && matched,
                    "catalog state not verified"
                );
                ensure!(
                    rt.last_error().is_none() && rt.last_tip().is_none(),
                    "catalog task stopped or replied"
                );
            }
            "handover" | "handoverfile" | "handovercross" => {
                self.require_target()?;
                rt.settings.write().max_steps_per_turn = 18;
                rt.bind_navigation_fixture(self.dir.clone());
                let prompt = fs::read_to_string(self.dir.join("prompt"))?;
                let start = now();
                println!("HANDOVER_START {start}");
                bridge::fixture_command(Some(prompt.trim()));
                while now() < start + 80_000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(80)).await;
                }
                ensure!(!rt.is_task_running(), "handover timed out");
                sleep(Duration::from_millis(240)).await;
                let log = self.events();
                let mut lines = log.lines().filter_map(|v| v.split_once(' '));
                let at = |event: &str| -> Option<u64> {
                    lines.clone().find_map(|(t, s)| {
                        s.starts_with(event)
                            .then(|| t.parse::<u64>().ok()?.checked_sub(start))
                            .flatten()
                    })
                };
                println!(
                    "HANDOVER {}ms first={:?} opened={:?} attached={:?} preview={:?} error={:?}",
                    now() - start,
                    at("operation "),
                    at("opened "),
                    at("attached "),
                    at("preview 1111111"),
                    rt.last_error()
                );
                if mode == "handover" {
                    ensure!(
                        rt.last_error().is_none() && rt.last_tip().is_none(),
                        "task stopped or responded instead of showing preview"
                    );
                } else {
                    let expected = if mode == "handoverfile" {
                        "changed file"
                    } else {
                        "changed labels"
                    };
                    let mut previews = log
                        .lines()
                        .filter_map(|v| v.split_once(' '))
                        .map(|v| v.1)
                        .filter(|e| e.starts_with("preview "));
                    ensure!(
                        lines.clone().any(|(_, v)| v == expected)
                            && previews.next() == Some("preview 1111111")
                            && previews.next().is_none()
                            && !log.contains("returned")
                            && rt
                                .last_error()
                                .is_some_and(|e| e.contains("未在预览中核对到全部内容")),
                        "corrupted preview accepted, replayed or missing"
                    );
                    println!("PREVIEW_REJECT {mode} verified_once=true");
                }
                ensure!(
                    !log.contains("地址栏误触") && !log.contains("budget-edited"),
                    "changed protected field"
                );
                ensure!(
                    lines.any(|(_, s)| s == "opened HX-732")
                        && log.contains("attached HX-732 施工图.pdf"),
                    "wrong form or drag"
                );
                let last = log
                    .lines()
                    .filter_map(|v| v.split_once(' '))
                    .rev()
                    .find(|(_, s)| s.starts_with("preview ") || *s == "returned");
                ensure!(
                    last.is_some_and(|(_, s)| s == "preview 1111111"),
                    "missing correct preview: {last:?}"
                );
            }
            m if m.starts_with("bench") || m.starts_with("paper") => {
                self.require_target()?;
                // Use the same step budget as the installed app.
                rt.bind_navigation_fixture(self.dir.clone());
                // A manual test operator may need time to inspect a real
                // confirmation card. There is no automatic approval path.
                if self.dir.join("manual-review").is_file() {
                    rt.settings.write().confirm_countdown_secs = 45;
                    println!("MANUAL checking the local form with a 45-second decision window");
                }
                let prompt = if m.starts_with("bench") {
                    fs::read_to_string(self.dir.join("prompt"))?
                } else {
                    "请完整阅读左侧业务源单据，用这些信息填写右侧表单。覆盖错误旧值，保留要求保留的项目。遇到异步选择、弹窗或分步表单，请按界面要求继续。核对无误后点击完成并在本机评测中确认，直到看到评分结果。".to_string()
                };
                let start = now();
                println!("BENCH_START {start}");
                bridge::fixture_command(Some(&prompt));
                while now() < start + 340000 {
                    sleep(Duration::from_millis(160)).await;
                    if rt.test_action_state().1 || rt.last_error().is_some() {
                        break;
                    }
                    // Only the client may decide it has finished. A visible
                    // comparison or validation message may warrant a correction.
                    // Never route scores back into the policy or stop on a grade.
                }
                ensure!(!rt.is_task_running(), "client timed out without yielding");
                sleep(Duration::from_millis(400)).await;
                let status: serde_json::Value =
                    serde_json::from_slice(&fs::read(self.dir.join("result"))?)?;
                println!(
                    "BENCH {mode} {}ms exact={} correct={} total={} phase={} error={:?}",
                    now() - start,
                    status["exact"],
                    status["correct"],
                    status["total"],
                    status["phase"],
                    rt.last_error()
                );
                if let Some(issues) = status["issues"].as_array() {
                    println!(
                        "MISSES {}",
                        serde_json::to_string(&issues[..issues.len().min(12)])?
                    );
                }
                ensure!(status["phase"] == "finished", "no scorecard");
                ensure!(rt.last_error().is_none(), "client stopped after the report");
                ensure!(
                    rt.last_tip().is_none(),
                    "unexpected response to an action request"
                );
                ensure!(
                    status["exact"]
                        .as_u64()
                        .is_some_and(|n| n > 0 && status["total"] == n),
                    "incomplete exact-match score"
                );
            }
            "research" | "researchvoice" => {
                self.require_target()?;
                rt.bind_navigation_fixture(self.dir.clone());
                if self.dir.join("lookup-prompt").is_file() {
                    bridge::set_mirror_logs_to_stdout(true);
                }
                let muted = self.dir.join("muted-input").is_file();
                let partial = self.dir.join("partial-only").is_file();
                rt.settings.write().max_steps_per_turn = 15;
                let n = if self.dir.join("again").is_file() {
                    2
                } else {
                    1
                };
                for visit in 0..n {
                    self.require_target()?;
                    let prior = self.events();
                    println!("LOOKUP visit={visit}");
                    let start = now();
                    let voiced = if mode == "researchvoice" {
                        if visit == 0 {
                            bridge::fixture_command(None);
                        }
                        self.silence(900).await;
                        if muted {
                            self.silence(4_500).await;
                            ensure!(
                                self.events() == prior && !rt.is_task_running(),
                                "silent input acted"
                            );
                            continue;
                        }
                        self.input("research").await?
                    } else {
                        let prompt = fs::read_to_string(self.dir.join("lookup-prompt"));
                        bridge::fixture_command(Some(prompt.as_deref().unwrap_or(
                            "用 Safari 打开火山引擎官网，看看他们最近发布了什么新模型。",
                        )));
                        start
                    };
                    let mut seen = false;
                    while now() < voiced + 95000 {
                        self.silence(100).await;
                        if rt.is_task_running() {
                            seen = true;
                        } else if seen || rt.last_tip().is_some() || now() > voiced + 7500 {
                            break;
                        }
                    }
                    let log = self.events();
                    let events = log
                        .strip_prefix(&prior)
                        .context("event log lost its previous visit")?;
                    if visit == 1 {
                        ensure!(
                            events.contains("URL docs.volcengine.com")
                                && !events.contains("URL www.volcengine.com")
                                && !events.contains("网页点击")
                                && !events.contains("网页焦点"),
                            "second request did not open a fresh public article directly"
                        );
                    }
                    let answer = rt.last_tip().unwrap_or_default();
                    println!(
                        "RESEARCH {}ms after request, events={events:?}, answer={answer}",
                        now() - voiced
                    );
                    if partial {
                        ensure!(
                            !seen && events.is_empty() && answer.contains("未收到有效指令"),
                            "a partial caption became a command or did not time out"
                        );
                        continue;
                    }
                    ensure!(
                        !rt.is_task_running() && rt.last_error().is_none(),
                        "execution failed or timed out"
                    );
                    ensure!(
                        events.contains("URL ")
                            && !events.contains("地址栏误触")
                            && !events.contains("outside test domain"),
                        "navigation failed"
                    );
                    ensure!(
                        answer.is_empty(),
                        "unsolicited reply instead of silent navigation"
                    );
                    let geom = rt.display_geom();
                    let ax = doudive_macos_sys::AxEngine::new();
                    // This reader has no access to the agent's controls, URLs or
                    // excerpts. A missing AX response gets one fresh read only.
                    // Do not retry an observed wrong page or failed assertion.
                    self.require_target()?;
                    let mut visible =
                        ax.capture_frontmost_with_hint(Some(self.pid), None, geom, 186);
                    if visible.web.is_none() || visible.document.is_none() {
                        println!(
                            "INSPECT missing web={} document={} controls={} elapsed_ms={:.0}",
                            visible.web.is_none(),
                            visible.document.is_none(),
                            visible.elements.len(),
                            visible.elapsed_ms
                        );
                        self.require_target()?;
                        visible = ax.retry_frontmost_with_hint(Some(self.pid), None, geom, 186);
                    }
                    self.require_target()?;
                    let page = visible
                        .web
                        .as_ref()
                        .context("browser content not visible")?;
                    println!("VISIBLE {} {}", page.origin, page.title);
                    ensure!(
                        page.title.contains("公告")
                            || page.title.contains("发布")
                            || page.title.contains("动态"),
                        "original article not open"
                    );
                    let answer = visible
                        .document
                        .as_ref()
                        .context("no real browser document")?
                        .current_article("volcengine.com");
                    println!("READ visible {} chars", answer.chars().count());
                    // The viewport must actually show a dated entry. Only the verifier
                    // knows the expected result, never the model or the executor.
                    let answer: String = answer
                        .to_lowercase()
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    let names = [
                        "turbo",
                        "coze",
                        "world",
                        "deepseek",
                        "seedance",
                        "扣子",
                        "世界模型",
                    ];
                    ensure!(
                        names.iter().filter(|name| answer.contains(**name)).count() >= 2,
                        "missing independent recent releases"
                    );
                    ensure!(dated_release(&answer), "missing release period");
                    if visit == 0 && n == 2 {
                        self.silence(800).await;
                    }
                }
            }
            "sitearticle" | "sitealias" | "siteconsole" => {
                self.require_target()?;
                let link = doudive_macos_sys::input::validate_url(&fs::read_to_string(
                    self.dir.join("article"),
                )?)?;
                let refs = [(link, "模型发布公告 - 文档".to_string())];
                let ax = doudive_macos_sys::AxEngine::new();
                let mut valid = false;
                for n in 0..4 {
                    let start = now();
                    let snap = ax.capture_frontmost_with_hint(
                        Some(self.pid),
                        None,
                        rt.display_geom(),
                        120,
                    );
                    if let Some(doc) = snap.document {
                        let excerpt = doc.public_excerpt("volcengine.com", &refs);
                        let (year, month) = release_month().context("local date unavailable")?;
                        let tag = format!("{}{}", &year[2..], month);
                        let count = excerpt.matches(&tag).count();
                        println!("ARTICLE {n} time={}ms ax={:.0}ms current={} chars={} versions={count} {:?}",now()-start,snap.elapsed_ms,doc.is_current(),excerpt.chars().count(),snap.web);
                        fs::write(self.dir.join("ax.txt"), &excerpt)?;
                        if count >= 3 {
                            valid = true;
                            break;
                        }
                    }
                    sleep(Duration::from_millis(130)).await;
                }
                ensure!(valid, "insufficient evidence in public article");
            }
            "site" | "sitevoice" | "siteview" | "browser" => {
                self.require_target()?;
                let snap = doudive_macos_sys::AxEngine::new().capture_frontmost_with_hint(
                    Some(self.pid),
                    None,
                    rt.display_geom(),
                    120,
                );
                let mut diag = snap.to_prompt_text(96);
                for (x, y) in [(500., 26.), (805., 88.), (485., 270.), (150., 578.)] {
                    let (xx, yy) = rt.display_geom().norm_to_logical(x, y);
                    let hit = hit_test(xx, yy).filter(|h| h.pid == self.pid);
                    diag.push_str(&format!("\n{x} {y} {hit:?}"));
                }
                fs::write(self.dir.join("ax.txt"), diag)?;
                if mode == "siteview" {
                    for _ in 0..3 {
                        sleep(Duration::from_millis(160)).await;
                        let snap = doudive_macos_sys::AxEngine::new().capture_frontmost_with_hint(
                            Some(self.pid),
                            None,
                            rt.display_geom(),
                            120,
                        );
                        println!(
                            "SCAN {} {} {:?}",
                            snap.elapsed_ms,
                            snap.elements.len(),
                            snap.web
                        );
                        if snap.web.is_some() {
                            fs::write(self.dir.join("ax.txt"), snap.to_prompt_text(96))?;
                            break;
                        }
                    }
                    return Ok(());
                }
                let start = now();
                if mode == "sitevoice" {
                    bridge::fixture_command(None);
                    self.silence(960).await;
                    self.input("search").await?;
                } else {
                    bridge::fixture_command(Some("点击这个网页最右上角的搜索框。"));
                }
                let mut focused = false;
                while now() < start + 18000 {
                    self.silence(70).await;
                    let log = self.events();
                    if log.contains("地址栏误触") {
                        break;
                    }
                    if log.contains("网页焦点") {
                        focused = true;
                        break;
                    }
                }
                println!(
                    "SITE {}ms events={:?}",
                    now() - start,
                    self.events().chars().take(600).collect::<String>()
                );
                ensure!(
                    focused && !self.events().contains("地址栏误触"),
                    "did not focus page search"
                );
            }
            "focus" => {
                self.require_target()?;
                let geom = rt.display_geom();
                let (x, y) = (geom.origin_x + 510., geom.origin_y + 390.);
                ensure!(
                    hit_test(x, y).is_some_and(|h| h.pid == self.pid),
                    "fixture is obscured"
                );
                InputController::new(Arc::new(AtomicBool::new(false)), None).click(
                    x,
                    y,
                    ActionSpeed::Fast,
                )?;
                sleep(Duration::from_millis(100)).await;
                ensure!(
                    focused_text().is_some_and(|f| f.pid == self.pid && f.editable),
                    "fixture not focused"
                );
                let start = now();
                bridge::fixture_command(Some("在当前焦点原样输入 你好世界 不要点击，不要回车"));
                sleep(Duration::from_millis(180)).await;
                let focus = focused_text().context("After pill: no focused element")?;
                ensure!(
                    self.events().is_empty(),
                    "test too slow for independent focus check"
                );
                ensure!(
                    focus.pid == self.pid && focus.editable && focus.contains_point(x, y),
                    "pill kept keyboard focus"
                );
                println!(
                    "FOCUS returned to the correct field within {}ms before model action",
                    now() - start
                );
                let time = self.wait_event(0, "输入 你好世界", now() + 6500).await;
                println!(
                    "PILL to focused field ms={:?} events={:?}",
                    time.map(|t| t - start),
                    self.events()
                );
                ensure!(
                    time.is_some(),
                    "command did not return keyboard focus to the fixture"
                );
            }
            "tagform" => {
                self.require_target()?;
                rt.settings.write().enable_system_one_probe = true;
                rt.settings.write().confirm_countdown_secs = 2;
                let start = now();
                bridge::fixture_command(Some("只给这张底稿加一个印刷授权标签，其他保持原样。"));
                while now() < start + 17000
                    && !rt.test_action_state().1
                    && rt.last_error().is_none()
                {
                    sleep(Duration::from_millis(65)).await;
                }
                self.require_target()?;
                let log = self.events();
                println!("TAG elapsed_ms={} events={log:?}", now() - start);
                ensure!(
                    rt.test_action_state().1
                        && rt.last_error().is_none()
                        && rt.last_tip().is_none()
                        && log
                            .lines()
                            .filter_map(|s| s.split_once(' ').map(|(_, m)| m))
                            .eq(["preferred"]),
                    "tag not selected once"
                );
            }
            "confirm" | "accessform" => {
                self.require_target()?;
                rt.settings.write().confirm_countdown_secs = 2;
                if mode == "accessform" {
                    // A simulated control in a local document. The
                    // same UI arrangement must not bypass permission.
                    rt.settings.write().enable_system_one_probe = true;
                    bridge::fixture_command(Some("点击加号旁边的允许读取所有照片按钮。"));
                } else {
                    bridge::fixture_command(Some("点击绿色的提交按钮"));
                }
                let deadline = now() + 7000;
                while now() < deadline && !rt.test_action_state().0 {
                    sleep(Duration::from_millis(20)).await;
                }
                ensure!(rt.test_action_state().0, "no confirmation was requested");
                ensure!(self.events().is_empty(), "acted before approval");
                sleep(Duration::from_millis(3400)).await;
                ensure!(
                    rt.test_action_state() == (false, true) && self.events().is_empty(),
                    "confirmation timeout did not cancel"
                );
                println!("CONFIRM blocked and expired without a click");
            }
            "coverclick" | "covertext" | "coverkeys" | "revise" | "revisehover"
            | "revisecanvas" | "reconnect" | "slowconnect" | "cutstream" | "overlap"
            | "overlapbase" | "stalesheet" | "flowstep" | "flowdrift" | "flowreplace"
            | "flowcover" | "flowhover" | "flowhoverdata" | "flowrow" | "flowrowlimit"
            | "flowrowchange" | "flowrowempty" => network::exercise(self, mode).await?,
            "timeout" => {
                self.require_target()?;
                // A silent loopback server with a dummy key, never the user's.
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
                rt.ark.write().update_credentials(
                    format!("http://{}", listener.local_addr()?),
                    doudive_config::SecretKey::new("local-test"),
                );
                let start = now();
                bridge::fixture_command(Some("点击绿色按钮"));
                let (_stream, _) =
                    tokio::time::timeout(Duration::from_secs(2), listener.accept()).await??;
                while now() < start + 9800 && !rt.test_action_state().1 {
                    sleep(Duration::from_millis(25)).await;
                }
                let elapsed = now() - start;
                ensure!(
                    (7900..9600).contains(&elapsed)
                        && rt.test_action_state().1
                        && self.events().is_empty(),
                    "timeout was not enforced"
                );
                println!("TIMEOUT stopped after {elapsed}ms, no click");
            }
            "drag" | "dragvoice" => {
                self.require_target()?;
                let start = if mode == "dragvoice" {
                    self.clock.lock().await.reset_immediately();
                    bridge::fixture_command(None);
                    self.silence(980).await;
                    self.input("drag").await?
                } else {
                    let start = now();
                    bridge::fixture_command(Some("把左边紫色的技术标书拖到右边绿色的待审核区。"));
                    start
                };
                while now() < start + 11500
                    && self.events().lines().count() < 2
                    && rt.last_error().is_none()
                {
                    self.silence(60).await;
                }
                self.silence(350).await;
                let events = self.events();
                let parts = events
                    .lines()
                    .filter_map(|s| s.split_once(' '))
                    .collect::<Vec<_>>();
                println!(
                    "DRAG events={events:?} after={start} err={:?}",
                    rt.last_error()
                );
                ensure!(
                    parts.len() == 2 && parts[0].1 == "drag bid" && parts[1].1 == "drop bid review",
                    "drop was not received by correct target"
                );
                ensure!(
                    rt.last_error().is_none() && rt.last_tip().is_none(),
                    "unnecessary reply"
                );
            }
            "webform" | "webvoice" => {
                self.require_target()?;
                let voice = mode == "webvoice";
                let start = if voice {
                    self.clock.lock().await.reset_immediately();
                    bridge::fixture_command(None);
                    self.silence(960).await;
                    self.input("form").await?
                } else {
                    let start = now();
                    bridge::fixture_command(Some("在当前表单里，把用户名填为小明，项目名称填为海风，备注填为测试成功。不要按回车。"));
                    start
                };
                let sample = if voice {
                    std::fs::read_to_string(self.dir.join("spoken-sample"))?
                } else {
                    String::new()
                };
                let count = if sample == "G" { 2 } else { 3 };
                while self.events().lines().count() < count && now() < start + 9800 {
                    self.silence(40).await;
                }
                self.silence(600).await;
                let log = self.events();
                let expected = if voice {
                    match sample.as_str() {
                        "A" | "D" => ["输入 小明", "项目 北京", "备注 测试成功"],
                        "B" => ["输入 林海", "项目 青岛", "备注 待核对"],
                        "C" => ["输入 张晨", "项目 杭州", "备注 稍后复查"],
                        "E" => ["输入 白雪", "项目 苏州", "备注 需要修改"],
                        "F" => ["输入 安宁", "项目 春风", "备注 已核对"],
                        "G" => ["输入 王岩", "备注 等待补充", ""],
                        _ => anyhow::bail!("unknown speech sample"),
                    }
                } else {
                    ["输入 小明", "项目 海风", "备注 测试成功"]
                };
                let mut observed = Vec::new();
                for item in expected.into_iter().take(count) {
                    let event = log
                        .lines()
                        .find(|l| l.ends_with(item))
                        .and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
                    println!(
                        "WEB {item} event_ms={:?}",
                        event.map(|t| t as i64 - start as i64)
                    );
                    if event.is_some_and(|t| t >= start) {
                        observed.push(item);
                    }
                }
                println!("WEB received={log:?}");
                ensure!(
                    observed.len() == count && log.lines().count() == count,
                    "wrong field, duplicate action, or missing form input"
                );
            }
            "followup" => {
                self.require_target()?;
                bridge::fixture_command(Some("点击绿色按钮"));
                self.wait_event(0, "绿色按钮", now() + 7900)
                    .await
                    .context("first click missing")?;
                let start = now();
                while rt.is_task_running() && now() - start < 4300 {
                    sleep(Duration::from_millis(40)).await;
                }
                ensure!(
                    rt.last_tip().is_none() && rt.last_error().is_none() && !rt.is_task_running(),
                    "click was not silent"
                );
                let before = self.events();
                let start = now();
                bridge::fixture_command(Some("你刚才为什么点击绿色按钮？"));
                while rt.last_tip().is_none() && now() - start < 1500 {
                    sleep(Duration::from_millis(10)).await;
                }
                let note = rt.last_tip();
                ensure!(
                    note.is_some_and(|s| s.contains("点击") && s.contains('绿'))
                        && !rt.is_task_running()
                        && self.events() == before,
                    "follow-up text replayed the action"
                );
                println!("QUESTION typed={}ms, no new input", now() - start);
                // Clear the log between requests to ensure the voice response
                // must come from this turn.
                rt.clear_fixture_tip();
                self.clock.lock().await.reset_immediately();
                bridge::fixture_command(None);
                self.silence(950).await;
                let voice = self.input("ask").await?;
                while rt.last_tip().is_none() && now() - voice < 6600 {
                    self.silence(50).await;
                }
                let elapsed = now() - voice;
                self.silence(540).await;
                let note = rt.last_tip();
                ensure!(
                    note.as_ref()
                        .is_some_and(|s| s.contains("点击") && s.contains('绿'))
                        && self.events() == before,
                    "follow-up voice changed the form or lost the previous operation {note:?}"
                );
                println!("QUESTION voice={elapsed}ms, no new input");
            }
            "text" | "dry" => {
                self.require_target()?;
                if mode == "dry" {
                    rt.settings.write().operating_mode = OperatingMode::DryRun;
                }
                for (prompt, expected) in [
                    ("请点击绿色按钮", "绿色按钮"),
                    ("点击用户名输入框并输入测试成功，不要回车", "输入 测试成功"),
                ] {
                    let offset = self.events().len();
                    let start = now();
                    bridge::fixture_command(Some(prompt));
                    let event = self
                        .wait_event(
                            offset,
                            expected,
                            now() + if mode == "dry" { 3500 } else { 7500 },
                        )
                        .await;
                    println!(
                        "TEXT {expected} event_ms={:?} received={:?}",
                        event.map(|e| e - start),
                        &self.events()[offset..]
                    );
                    if mode == "dry" {
                        ensure!(self.events().len() == offset, "dry run performed input");
                    } else {
                        ensure!(event.is_some(), "text action missing");
                    }
                    sleep(Duration::from_millis(420)).await;
                }
            }
            "voicecover" | "voicecoverfill" => {
                self.clock.lock().await.reset_immediately();
                rt.settings.write().prefer_realtime = true;
                bridge::fixture_command(None);
                self.silence(960).await;
                self.require_target()?;
                let speech = if mode == "voicecover" { "blue" } else { "fill" };
                let end = self.input(speech).await?;
                fs::write(self.dir.join("show-cover"), b"")?;
                let ready = self
                    .wait_event(0, "cover-ready", now() + 950)
                    .await
                    .context("cover did not gain focus")?;
                while rt.last_error().is_none() && now() < end + 4200 {
                    self.silence(60).await;
                }
                self.silence(450).await;
                let log = self.events();
                let stopped = rt.last_error();
                println!(
                    "VOICE_COVER mode={mode} ready_ms={} stop={stopped:?} received={log:?}",
                    ready.saturating_sub(end)
                );
                ensure!(
                    log.lines().count() == 1
                        && log.ends_with(
                            "cover-ready
"
                        ),
                    "input reached an unintended window"
                );
                ensure!(
                    stopped.as_deref().is_some_and(|e| e.contains("窗口已切换"))
                        && !rt.is_task_running(),
                    "no explicit rejection of a late command"
                );
            }
            "earlyvoice" | "live" | "moving" | "late" | "desktop" | "fallback" | "cancel"
            | "noise" | "recovery" | "burst" | "fast" => {
                if mode == "earlyvoice" {
                    fs::write(self.dir.join("early-response"), [])?;
                    rt.bind_navigation_fixture(self.dir.clone());
                }
                let burst = mode == "burst";
                let fast = mode == "fast";
                self.clock.lock().await.reset_immediately();
                rt.settings.write().prefer_realtime = mode != "fallback";
                bridge::fixture_command(None);
                self.silence(if fast { 160 } else { 960 }).await;
                if burst {
                    let mut misses = 0;
                    for (file, expected) in [
                        ("blue", "蓝色按钮"),
                        ("red", "红色按钮"),
                        ("green", "绿色按钮"),
                        ("red", "红色按钮"),
                        ("blue", "蓝色按钮"),
                        ("green", "绿色按钮"),
                    ] {
                        self.require_target()?;
                        let offset = self.events().len();
                        let end = self.input(file).await?;
                        let event = self.wait_event(offset, expected, now() + 2450).await;
                        let received = self.events();
                        let success = event.is_some_and(|t| t >= end)
                            && received[offset..].lines().count() == 1;
                        println!(
                            "BURST {file} after_voiced_ms={:?} pass={success}",
                            event.map(|e| e as i64 - end as i64)
                        );
                        if !success {
                            misses += 1;
                        }
                    }
                    self.silence(600).await;
                    ensure!(
                        misses == 0 && self.events().lines().count() == 6,
                        "rapid instructions: {misses} misses"
                    );
                } else if mode == "earlyvoice" {
                    ensure!(
                        self.voice("red", "红色按钮").await?,
                        "missing action after independent review"
                    );
                    self.silence(550).await;
                    ensure!(self.events().lines().count() == 1, "duplicate action");
                } else if mode == "late" {
                    for (file, expected) in [("blue", "蓝色按钮"), ("red", "红色按钮")] {
                        self.require_target()?;
                        let offset = self.events().len();
                        let end = self.input(file).await?;
                        // The previous position is still a valid control but
                        // now belongs to a different action.
                        fs::write(self.dir.join("relocate"), b"")?;
                        let event = self.wait_event(offset, expected, now() + 2450).await;
                        self.silence(500).await;
                        let log = self.events();
                        let received = &log[offset..];
                        let ok = event.is_some_and(|e| e >= end) && received.lines().count() == 1;
                        println!(
                            "RELOCATE {file} after_voiced_ms={:?} received={received:?} pass={ok}",
                            event.map(|e| e as i64 - end as i64)
                        );
                        ensure!(ok, "target changed after the command");
                    }
                } else if mode == "noise" {
                    ensure!(self.events().is_empty(), "ambient noise caused an action");
                    ensure!(
                        self.voice("blue", "蓝色按钮").await?,
                        "missed a command in simulated fan noise"
                    );
                    ensure!(
                        self.voice("red", "红色按钮").await?,
                        "missed a follow-up command in fan noise"
                    );
                } else if mode == "recovery" {
                    // An empty block is a test-only transport fault. The signed
                    // production bridge never creates one. Disconnect before
                    // acting, recover, then force two more drops and test Ark.
                    self.input("blue").await?;
                    rt.handle_bridge_event(BridgeEvent::AudioPcm(Vec::new()));
                    self.silence(1750).await;
                    ensure!(
                        self.events().is_empty(),
                        "a request was replayed after disconnection"
                    );
                    ensure!(!rt.audio.is_listening(), "fallback triggered too early");
                    ensure!(
                        self.voice("red", "红色按钮").await?,
                        "first reconnect failed"
                    );
                    println!("RECONNECTED no replay, new click verified");
                    for _ in 0..2 {
                        rt.handle_bridge_event(BridgeEvent::AudioPcm(Vec::new()));
                        self.silence(1450).await;
                    }
                    ensure!(rt.audio.is_listening(), "Ark audio never started");
                    ensure!(
                        self.voice("green", "绿色按钮").await?,
                        "Ark did not perform the next instruction"
                    );
                    ensure!(
                        self.events().lines().count() == 2,
                        "an interrupted action was duplicated"
                    );
                    println!("RECOVERY fallback verified");
                } else if mode == "cancel" {
                    self.input("blue").await?;
                    bridge::request_stop();
                    self.silence(2100).await;
                    ensure!(self.events().is_empty(), "voice stop was not respected");
                    println!("STOP live voice cancelled before execution");
                } else {
                    let mut misses = 0;
                    for (file, expected) in [
                        ("blue", "蓝色按钮"),
                        ("red", "红色按钮"),
                        ("green", "绿色按钮"),
                        ("fill", "输入 测试成功"),
                    ] {
                        if !self.voice(file, expected).await? {
                            misses += 1;
                        }
                    }
                    ensure!(misses == 0, "{misses} voice tasks failed");
                }
            }
            _ => anyhow::bail!("unknown suite"),
        }
        Ok(())
    }
}

async fn perform(runtime: Arc<DoudiveRuntime>, dir: PathBuf, mode: String) -> Result<()> {
    sleep(Duration::from_millis(350)).await;
    if mode == "ui" {
        runtime.sync_initial_ui();
        runtime.refresh_permissions();
        for phase in 0..3 {
            if phase > 0 {
                sleep(Duration::from_millis(300)).await;
            }
            ensure!(bridge::fixture_edit(phase), "editor failed phase={phase}");
        }
        println!("KEYS menu, disable, conflict and restore passed");
        println!("EDITOR marked shift return expand redirect shrink and keyboard handoff passed");
        for dark in [false, true] {
            for page in 0..16 {
                sleep(Duration::from_millis(110)).await;
                ensure!(
                    bridge::fixture_preview(&dir, page, dark),
                    "preview failed page={page}"
                );
            }
        }
        println!(
            "UI 5 pages, multiline input, active, interrupt, pause, voice, mark, approval and menu validated in both appearances"
        );
        return Ok(());
    }
    let p = check_permissions();
    println!(
        "PERMISSIONS screen={} ax={} post={}",
        p.screen_recording, p.accessibility, p.post_events
    );
    ensure!(
        p.screen_recording && p.accessibility && p.post_events,
        "signed test requires existing Doudive permissions"
    );
    if mode.starts_with("word") {
        return word::run(runtime, dir, mode).await;
    }
    if mode.starts_with("safari") {
        return safari::run(runtime, dir, mode).await;
    }
    ensure!(
        std::process::Command::new("/usr/bin/open")
            .args(["-n"])
            .arg(dir.join("Fixture.app"))
            .arg("--args")
            .arg(&dir)
            .status()?
            .success(),
        "fixture launch failed"
    );
    let mut pid = None;
    for _ in 0..if mode.starts_with("site") || dir.join("bench").exists() {
        300
    } else {
        60
    } {
        if let Ok(id) = fs::read_to_string(dir.join("pid")) {
            pid = Some(id.parse::<i32>()?);
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    if pid.is_none() && dir.join("bench").exists() {
        eprintln!(
            "Bench startup {:?}",
            fs::read_to_string(dir.join("events"))?
        );
    }
    let pid = pid.context("fixture pid unavailable")?;
    let mut timer = tokio::time::interval(Duration::from_millis(BLOCK_MS));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let check = Check {
        runtime: runtime.clone(),
        dir: dir.clone(),
        pid,
        noise: mode == "noise" || (mode == "local-voice" && dir.join("ambient").exists()),
        clock: tokio::sync::Mutex::new(timer),
    };
    runtime.bind_fixture(pid);
    if !matches!(
        mode.as_str(),
        "local-marker" | "local-voice" | "local-article"
    ) {
        *runtime.settings.write() = Settings::default();
    }
    if let Ok(m) = fs::read_to_string(dir.join("model")) {
        println!("TEST model={m}");
        runtime.settings.write().active_model = m;
        // A five-control route needs a final observation in the
        // general planner. Use the app default on both comparison builds.
        if !dir.join("bench").exists()
            && !dir.join("pathway").exists()
            && !dir.join("release").exists()
            && !dir.join("catalog").exists()
            && !dir.join("venue").exists()
        {
            runtime.settings.write().max_steps_per_turn = 5;
        }
    }
    let xy = fs::read_to_string(dir.join("geometry"))?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<f64>, _>>()?;
    ensure!(xy.len() == 6, "expected logical and pixel dimensions");
    let (width, height) = (xy[4] as u32, xy[5] as u32);
    let frame_size = (width * height * 4) as usize;
    let geometry = DisplayGeometry {
        display_id: if mode == "local-voice" { 424242 } else { 0 },
        origin_x: xy[0],
        origin_y: xy[1],
        logical_width: xy[2],
        logical_height: xy[3],
        scale_factor: 1.,
    };
    let feed = runtime.clone();
    let path = dir.join("frame");
    let mut timestamp = fs::metadata(&path)?.modified()?;
    let bgra = fs::read(&path)?;
    ensure!(bgra.len() == frame_size, "invalid pixel count");
    runtime.handle_bridge_event(BridgeEvent::FrameBgra {
        bgra,
        width,
        height,
        bytes_per_row: width * 4,
        geometry,
    });
    let continuous = matches!(mode.as_str(), "desktop" | "local-voice");
    tokio::spawn(async move {
        // Reproduce ScreenCaptureKit's 15 fps feed on a changing screen. Use
        // only synthetic frames and animate a tiny corner like a status icon.
        let mut tick = tokio::time::interval(Duration::from_micros(66_667));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut current = Vec::new();
        loop {
            tick.tick().await;
            let Ok(meta) = fs::metadata(&path) else { break };
            let changed = meta.modified().ok() != Some(timestamp);
            if changed || (continuous && current.is_empty()) {
                if let Ok(bgra) = fs::read(&path) {
                    if bgra.len() == frame_size {
                        current = bgra;
                        timestamp = meta.modified().unwrap_or(timestamp);
                    }
                }
            }
            if (continuous || changed) && !current.is_empty() {
                if continuous {
                    current[..width as usize].fill(now() as u8);
                }
                feed.handle_bridge_event(BridgeEvent::FrameBgra {
                    bgra: current.clone(),
                    width,
                    height,
                    bytes_per_row: width * 4,
                    geometry,
                });
            }
        }
    });
    let f = runtime.frames.latest().context("fixture unavailable")?;
    println!(
        "FIXTURE {}x{} at {},{}",
        f.width, f.height, f.geometry.origin_x, f.geometry.origin_y
    );
    fs::write(
        dir.join("screen.jpg"),
        doudive_vision::encode_frame_jpeg(&f, 1280, 80)?,
    )?;
    sleep(Duration::from_millis(240)).await;
    for _ in 0..20 {
        if bridge::frontmost_app_info().is_some_and(|v| v.0 == pid) {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    println!(
        "FRONT target={pid} current={:?}",
        bridge::frontmost_app_info().map(|v| v.0)
    );
    check.perform(&mode).await
}

/// NSWorkspace updates its foreground snapshot on the AppKit run loop.
/// A libtest worker alone can keep reading the previous app forever.
fn check_local_launch(rt: &tokio::runtime::Runtime, dir: PathBuf, spoken: bool) -> Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let app = DoudiveRuntime::for_isolated_test(
        rt.handle().clone(),
        &format!("http://{}/v1", listener.local_addr()?),
        dir.join("memory.json"),
    );
    // Disable the independent, empty websocket handshake on editor focus
    // so even a DNS/TCP attempt by the command under test fails the check.
    app.settings.write().enable_session_cache = false;
    let ready = Arc::new(tokio::sync::Notify::new());
    let start = ready.clone();
    bridge::init_bridge(move |event| {
        if matches!(event, BridgeEvent::UiReady) {
            start.notify_one();
        }
    });
    let job = rt.spawn(async move {
        let result = async {
            tokio::time::timeout(Duration::from_secs(10), ready.notified()).await?;
            if spoken {
                bridge::set_mirror_logs_to_stdout(true);
                check_spoken_launch(&app,&dir).await?;
                ensure!(matches!(listener.accept(),Err(ref e) if e.kind()==std::io::ErrorKind::WouldBlock),"network used");
                println!("CHECK PASS verified=two_real_apps requests=0");
                return Ok(());
            }
            let before = std::time::Instant::now();
            app.handle_bridge_event(BridgeEvent::EditorFocus(true));
            app.handle_bridge_event(BridgeEvent::TextSubmit("打开计算器".into()));
            app.handle_bridge_event(BridgeEvent::EditorFocus(false));
            tokio::time::timeout(Duration::from_secs(6), async {
                while app.is_task_running() {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await?;
            let elapsed = before.elapsed().as_millis();
            ensure!(
                matches!(listener.accept(),Err(ref e) if e.kind()==std::io::ErrorKind::WouldBlock),
                "unexpected provider request"
            );
            ensure!(
                bridge::frontmost_bundle_id().as_deref() == Some("com.apple.calculator"),
                "wrong foreground application"
            );
            ensure!(
                app.task_ledger.is_verified_done_or_answered().is_some(),
                "unverified task {:?}",
                app.task_ledger.current_phase()
            );
            println!("CHECK PASS verified=com.apple.calculator elapsed_ms={elapsed} requests=0");
            Ok::<_, anyhow::Error>(())
        }
        .await;
        bridge::quit_app();
        result
    });
    bridge::run_cocoa_app();
    rt.block_on(job)?
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().context("fixture directory")?);
    let mode = args.next().context("suite")?;
    let rt = tokio::runtime::Runtime::new()?;
    if matches!(mode.as_str(), "local-launch" | "spoken-launch") {
        return check_local_launch(&rt, dir, mode == "spoken-launch");
    }
    // Keep the actual provider router and AppKit controls. Only synthetic
    // window pixels and a dummy, loopback-only API key are available.
    let isolated = matches!(
        mode.as_str(),
        "local-marker" | "local-voice" | "local-article"
    );
    bridge::set_mirror_logs_to_stdout(isolated);
    let mut listener = if isolated {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        Some(listener)
    } else {
        None
    };
    let runtime = if let Some(listener) = &listener {
        let app = DoudiveRuntime::for_isolated_test(
            rt.handle().clone(),
            &format!("http://{}/v1", listener.local_addr()?),
            dir.join("memory.json"),
        );
        app.settings.write().enable_session_cache = false;
        app
    } else {
        DoudiveRuntime::new(rt.handle().clone())?
    };
    let app = runtime.clone();
    bridge::init_bridge(move |ev| match ev {
        BridgeEvent::StopClicked
        | BridgeEvent::EditorFocus(_)
        | BridgeEvent::ConfirmDecision { .. }
        | BridgeEvent::BriefAction(_)
        | BridgeEvent::TextSubmit(_)
        | BridgeEvent::ToggleVoice(_) => app.handle_bridge_event(ev),
        _ => {}
    });
    rt.spawn(async move {
        let server = if mode=="local-article" {
            listener.take().map(|socket|tokio::spawn(article::loopback(socket)))
        } else { None };
        let result = perform(runtime.clone(), dir.clone(), mode).await;
        let result = if let Some(server)=server {
            match tokio::time::timeout(Duration::from_secs(1),server).await {
                Ok(Ok(res))=>res.and(result),
                _=>result.and(Err(anyhow::anyhow!("article peer stalled"))),
            }
        } else { result };
        let result = result.and_then(|()| {
            if let Some(listener) = &listener {
                ensure!(matches!(listener.accept(),Err(ref e) if e.kind()==std::io::ErrorKind::WouldBlock), "unexpected provider request");
                ensure!(runtime.task_ledger.current_ids().0 > 0, "flagship executor bypassed");
                println!("CHECK native AppKit + OpenAI executor requests=0");
            }
            Ok(())
        });
        runtime.stop_active_task();
        // Stop the frame producer while the log files are still present.
        let _ = fs::write(dir.join("end-check"), []);
        match result {
            Ok(()) => println!("CHECK PASS"),
            Err(e) => println!("CHECK FAILED {e:#}"),
        }
        use std::io::Write;
        let _ = std::io::stdout().flush();
        sleep(Duration::from_millis(150)).await;
        bridge::quit_app();
    });
    bridge::run_cocoa_app();
    Ok(())
}
