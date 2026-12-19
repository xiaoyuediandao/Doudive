use super::*;

impl Check {
    /// One replacement at the original coordinates, followed by a site
    /// that reverts a real, successful menu press in its change handler.
    pub(super) async fn picker_fault(&self) -> Result<()> {
        let geom = self.runtime.display_geom();
        let ax = doudive_macos_sys::AxEngine::new();
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let start = now();
        self.require_target()?;
        let fields = loop {
            let snap = ax.capture_frontmost_with_hint(Some(self.pid), None, geom, 100);
            let fields = snap
                .elements
                .into_iter()
                .filter(|e| e.role == "AXPopUpButton")
                .collect::<Vec<_>>();
            if fields.len() == 4 {
                break fields;
            }
            ensure!(now() < start + 1800, "missing popup controls");
            sleep(Duration::from_millis(32)).await;
        };
        for (name, value) in [
            ("新样本", "薄片"),
            ("已归档", "低温"),
            ("样品去向", "保藏"),
            ("合同复核", "二次复核"),
        ] {
            self.require_target()?;
            let e = fields
                .iter()
                .find(|e| e.title == name)
                .context("missing dropdown")?;
            let (x, y) = geom.norm_to_logical(e.cx as f64, e.cy as f64);
            ensure!(
                hit_test(x, y).is_some_and(|h| h.pid == self.pid && h.matches_name(name)),
                "picker covered"
            );
            let error = ctl
                .select_option_at(x, y, value, self.pid, ActionSpeed::Fast)
                .expect_err("accepted an unverified change");
            sleep(Duration::from_millis(85)).await;
            let log = self.events();
            if name == "新样本" {
                ensure!(
                    error.is::<doudive_macos_sys::input::StaleClick>()
                        && log.contains("replaced")
                        && !log.contains("press ")
                        && !log.contains("native_down"),
                    "clicked replaced field: {error}"
                );
            } else if name == "样品去向" {
                ensure!(
                    error.to_string().contains("未核对到下拉框")
                        && !error.is::<doudive_macos_sys::input::SelectionCovered>()
                        && log.matches("swapped").count() == 1
                        && log.matches("changed swap 保藏").count() == 1
                        && log.matches("press swap").count() <= 1
                        && log.matches("native_down").count() == 2,
                    "replacement check or click count failed: {error} {log}"
                );
            } else if name == "合同复核" {
                ensure!(
                    error.is::<doudive_macos_sys::input::SelectionCovered>()
                        && log.matches("covered").count() == 1
                        && log.matches("changed layer 二次复核").count() == 1
                        && log.matches("press layer").count() <= 1
                        && log.matches("changed ").count() == 3
                        && log.matches("press ").count() <= 3
                        && log.matches("native_down").count() == 3,
                    "did not suspend the batch under an overlay: {error} {log}"
                );
            } else {
                ensure!(
                    error.to_string().contains("未核对到下拉框")
                        && log.matches("changed archive 低温").count() == 1
                        && log.matches("native_down").count() == 1
                        && log.matches("changed ").count() == 1
                        && log.matches("reverted").count() == 1,
                    "did not report reverted value or retried: {error} {log}"
                );
            }
        }
        println!(
            "PICKER stale_blocked=true reverted_blocked=true swap_blocked=true covered_paused=true"
        );
        Ok(())
    }

    /// Interleave different native menus with immediate text entry. An
    /// accepted press is not evidence of the selected value. Check both
    /// actual page events and final readback outside the input controller.
    pub(super) async fn picker_sweep(&self) -> Result<()> {
        let geom = self.runtime.display_geom();
        let ax = doudive_macos_sys::AxEngine::new();
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let read = || ax.capture_frontmost_with_hint(Some(self.pid), None, geom, 140);
        self.require_target()?;
        let mut snap = read();
        let mut edits = Vec::new();
        let start = now();
        for n in 0..18 {
            let k = n / 3;
            let name = format!("{}{}", ["制备方式", "寄存柜", "封签"][n % 3], k + 1);
            let value = match n % 3 {
                0 => ["常温", "低温", "热风", "蒸汽", "蒸烤", "超低温"][k].to_owned(),
                1 => ["P1", "P20", "P2", "P200", "P10", "P100"][k].to_owned(),
                _ => format!("S-{n:03}"),
            };
            self.require_target()?;
            let field = |s: &doudive_macos_sys::AxSnapshot| {
                s.elements
                    .iter()
                    .find(|e| {
                        e.enabled
                            && e.title == name
                            && e.role
                                == if n % 3 == 2 {
                                    "AXTextField"
                                } else {
                                    "AXPopUpButton"
                                }
                    })
                    .cloned()
            };
            let began = now();
            while field(&snap).is_none() && now() - began < 1000 {
                sleep(Duration::from_millis(25)).await;
                self.require_target()?;
                snap = read();
            }
            let field = field(&snap).with_context(|| format!("missing {name}"))?;
            let (x, y) = geom.norm_to_logical(field.cx as f64, field.cy as f64);
            ensure!(
                hit_test(x, y).is_some_and(|h| h.pid == self.pid && h.matches_name(&name)),
                "covered field {n}"
            );
            if n == 0 || n == 1 {
                ax.test_popup_capabilities(&field)?;
            }
            let t = now();
            if n % 3 == 2 {
                ctl.fill_editor(
                    &value,
                    (x, y, self.pid),
                    ActionSpeed::Fast,
                    &ax,
                    &field,
                    false,
                )?;
            } else {
                let status = ctl.select_option_at(x, y, &value, self.pid, ActionSpeed::Fast)?;
                ensure!(status.starts_with("Selected"), "unconfirmed option {n}");
            }
            println!("PICK n={n} elapsed_ms={}", now() - t);
            edits.push((name, value));
        }
        let elapsed = now() - start;
        sleep(Duration::from_millis(160)).await;
        self.require_target()?;
        let snap = read();
        let log = self.events();
        let received = log
            .lines()
            .filter(|l| l.contains(" input "))
            .collect::<Vec<_>>();
        ensure!(
            received.len() == edits.len(),
            "expected 18 edits, got {}",
            received.len()
        );
        for (n, (name, value)) in edits.iter().enumerate() {
            ensure!(
                received[n].contains(&format!(" input {n} {value} ")),
                "out-of-order or wrong input {n}"
            );
            ensure!(
                snap.elements
                    .iter()
                    .any(|e| e.title == *name && e.value == *value),
                "wrong final value {name}"
            );
        }
        println!("PICKER total_ms={elapsed} checked={}", edits.len());
        Ok(())
    }

    /// Feed actual key events to a mix of number, shadow-root and plain
    /// controls without a model on the critical path. Every input starts empty.
    pub(super) async fn editor_sweep(&self, insert: bool) -> Result<()> {
        let geom = self.runtime.display_geom();
        let ax = doudive_macos_sys::AxEngine::new();
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        self.require_target()?;
        let read = || ax.capture_frontmost_with_hint(Some(self.pid), None, geom, 180);
        let mut snap = read();
        let start = now();
        let mut failed = 0;
        let mut inserted = 0;
        for n in 0..48 {
            let name = format!("{}{}", ["份数", "标记", "工位", "版本"][n % 4], n + 1);
            let value = match n % 4 {
                0 => (1200 + n).to_string(),
                1 => format!("纸样{}", n + 1),
                2 => format!("T-{n:04}"),
                _ => format!("修订 {n} / 2.0"),
            };
            self.require_target()?;
            let locate = |s: &doudive_macos_sys::AxSnapshot| {
                s.elements
                    .iter()
                    .find(|e| {
                        e.title == name
                            && e.role == "AXTextField"
                            && e.enabled
                            && e.value.is_empty()
                    })
                    .cloned()
            };
            let await_layout = std::time::Instant::now();
            while locate(&snap).is_none() && await_layout.elapsed() < Duration::from_millis(1600) {
                sleep(Duration::from_millis(45)).await;
                self.require_target()?;
                snap = ax.retry_frontmost_with_hint(Some(self.pid), None, geom, 180);
            }
            let field = locate(&snap).with_context(|| {
                format!("missing field {n}, observed {} nodes", snap.elements.len())
            })?;
            let (x, y) = geom.norm_to_logical(field.cx as f64, field.cy as f64);
            ensure!(
                hit_test(x, y).is_some_and(|h| h.pid == self.pid),
                "fixture covered"
            );
            let opened = now();
            if insert {
                self.require_target()?;
                if ax.test_insert(&field, (x, y, self.pid), &value)? {
                    inserted += 1;
                    println!("INSERT n={n} time={}", now() - opened);
                    continue;
                }
            }
            match ctl.fill_editor(
                &value,
                (x, y, self.pid),
                ActionSpeed::Fast,
                &ax,
                &field,
                false,
            ) {
                Ok(_) => println!("SWEEP n={n} time={}", now() - opened),
                Err(e) => {
                    failed += 1;
                    let focus = focused_text()
                        .filter(|f| f.pid == self.pid)
                        .map(|f| (f.role, f.value.map(|v| v.len()), f.selection));
                    println!(
                        "SWEEP n={n} err={e} time={} focus={focus:?}",
                        now() - opened
                    );
                }
            }
        }
        sleep(Duration::from_millis(150)).await;
        self.require_target()?;
        let log = self.events();
        println!(
            "SWEEP total_ms={} errors={failed} writes={}",
            now() - start,
            log.matches(" input ").count()
        );
        if insert {
            println!("INSERT checked={inserted}");
        }
        for n in 0..48 {
            let matching = log
                .lines()
                .filter(|line| line.contains(&format!(" input {n} ")))
                .count();
            if matching != 1 {
                println!(
                    "SWEEP n={n} events={:?}",
                    log.lines()
                        .filter(
                            |line| line.split_whitespace().nth(2) == Some(n.to_string().as_str())
                        )
                        .collect::<Vec<_>>()
                );
            }
            ensure!(
                matching == 1,
                "expected exactly one input at position {n}, got {matching}"
            );
        }
        ensure!(failed == 0, "failed to verify {failed} writes");
        Ok(())
    }

    pub(super) async fn editor_stress(&self) -> Result<()> {
        let geom = self.runtime.display_geom();
        let ax = doudive_macos_sys::AxEngine::new();
        let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
        let locate = |label: &str| -> Result<(f64, f64, doudive_macos_sys::ReadableElement)> {
            self.require_target()?;
            let mut snap = ax.capture_frontmost_with_hint(Some(self.pid), None, geom, 60);
            if !snap.elements.iter().any(|e| e.title == label && e.enabled) {
                self.require_target()?;
                std::thread::sleep(Duration::from_millis(70));
                snap = ax.retry_frontmost_with_hint(Some(self.pid), None, geom, 60);
            }
            let field = snap
                .elements
                .iter()
                .find(|e| {
                    e.title == label
                        && e.enabled
                        && matches!(e.role.as_str(), "AXButton" | "AXTextField" | "AXTextArea")
                })
                .with_context(|| {
                    format!(
                        "fixture control {label} missing in {}",
                        snap.to_prompt_text(30)
                    )
                })?;
            let xy = geom.norm_to_logical(field.cx as f64, field.cy as f64);
            ensure!(
                hit_test(xy.0, xy.1).is_some_and(|h| h.pid == self.pid),
                "fixture covered"
            );
            Ok((xy.0, xy.1, field.clone()))
        };
        let point = |label: &str| locate(label).map(|(x, y, _)| (x, y));
        let fill = |label: &str, text: &str| -> Result<String> {
            let (x, y, field) = locate(label)?;
            ctl.fill_editor(
                text,
                (x, y, self.pid),
                ActionSpeed::Fast,
                &ax,
                &field,
                false,
            )
        };
        let value = "记录号 06-C / 清点 5 个批次，保留原标识。复核结果汇总在第 29 页，切勿合并！";
        let start = now();
        fill("原记录", value)?;
        let end = now() + 600;
        let mut seen = None;
        while seen.is_none() && now() < end {
            sleep(Duration::from_millis(30)).await;
            self.require_target()?;
            seen = focused_text()
                .filter(|f| f.pid == self.pid && !f.secure)
                .and_then(|f| f.value);
        }
        let log = self.events();
        ensure!(
            seen.as_deref() == Some(value)
                && log
                    .trim()
                    .ends_with(&format!("input lag {}", value.encode_utf16().count())),
            "stalled input missing or doubled, len={:?}, events={log:?}",
            seen.as_ref().map(String::len)
        );
        println!(
            "EDITOR busy_ms={} chars={}",
            now() - start,
            value.chars().count()
        );
        let err = fill("备用说明", value).expect_err("must stop if focus moves");
        sleep(Duration::from_millis(110)).await;
        self.require_target()?;
        let log = self.events();
        let mut seen = None;
        let timeout = now() + 720;
        while seen.is_none() && now() < timeout {
            self.require_target()?;
            seen = focused_text()
                .filter(|e| e.pid == self.pid && !e.secure)
                .and_then(|e| e.value);
            if seen.is_none() {
                sleep(Duration::from_millis(25)).await;
            }
        }
        println!(
            "EDITOR jump_len={:?} events={:?}",
            seen.as_ref().map(String::len),
            log
        );
        ensure!(
            !log.contains("input untouched"),
            "received input in the wrong field, error={err}"
        );
        ensure!(
            log.matches("input jump").count() == 1,
            "no first chunk, or another chunk after focus change, error={err}"
        );
        ensure!(
            seen.as_deref() == Some("不可改动"),
            "could not verify destination after switch, error={err}"
        );
        println!("EDITOR focus_change={err}");

        let err = fill("原位换框", "不允许发送的文字")
            .expect_err("must reject a replacement at the same point");
        sleep(Duration::from_millis(100)).await;
        self.require_target()?;
        let mut after = None;
        let deadline = now() + 600;
        while now() < deadline {
            self.require_target()?;
            after = focused_text();
            if after
                .as_ref()
                .is_some_and(|f| f.pid == self.pid && f.value.as_deref() == Some(""))
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        let log = self.events();
        let observed = after.as_ref().map(|f| {
            (
                f.pid == self.pid,
                &f.role,
                f.value.as_ref().map(String::len),
            )
        });
        println!("EDITOR replacement={observed:?}");
        ensure!(
            log.matches("replacement active 0").count() == 2
                && !log.contains("input substitute")
                && !log.contains("input swapped")
                && after.is_some_and(|f| f.pid == self.pid && f.value.as_deref() == Some("")),
            "replacement was written or never focused, events={log:?} err={err}"
        );
        println!("EDITOR substitution={err}");
        let start = now();
        fill("备料批号", "L-803")?;
        sleep(Duration::from_millis(55)).await;
        let log = self.events();
        ensure!(
            log.matches("input batch 5").count() == 1 && !log.contains("input substitute"),
            "lost focused writer"
        );
        println!(
            "EDITOR clean_ms={} mouse_down={}",
            now() - start,
            log.matches(" mouse ").count()
        );
        // Intentionally request an AX value update on an unfocused field
        // while the batch code is still being edited. Both must survive intact.
        let (_, _, other) = locate("保留值")?;
        let original = ax.target_info(&other.id)?;
        let err = ax
            .set_element_value_checked(&other.id, "不得写入", &original, &AtomicBool::new(false))
            .expect_err("unfocused assignment");
        self.require_target()?;
        sleep(Duration::from_millis(90)).await;
        let log = self.events();
        ensure!(
            err.to_string().contains("未向其他输入框写入")
                && !log.contains("input untouched")
                && log.matches("input batch").count() == 1
                && focused_text()
                    .is_some_and(|f| f.pid == self.pid && f.value.as_deref() == Some("L-803")),
            "an unrelated first responder was mutated, {err} {log:?}"
        );
        println!("EDITOR wrong_responder_blocked=true");
        let err = fill("延时跳焦", "U-032").expect_err("delayed focus shift");
        sleep(Duration::from_millis(80)).await;
        let log = self.events();
        ensure!(
            log.contains("late-redirect")
                && !log.contains("input delayed")
                && !log.contains("input untouched"),
            "late target got text: {err}"
        );
        println!("EDITOR late_redirect_blocked=true");
        let (x, y) = point("派工组别 ▼")?;
        for attempt in 1..=3 {
            self.require_target()?;
            ensure!(
                hit_test(x, y).is_some_and(|h| h.pid == self.pid && h.matches_name("派工组别 ▼")),
                "wrong dropdown"
            );
            let result = ctl.select_option_at(x, y, "P1", self.pid, ActionSpeed::Fast);
            sleep(Duration::from_millis(90)).await;
            let log = self.events();
            println!(
                "PICKER attempt={attempt} result={result:?} events={:?}",
                log.lines()
                    .filter(|l| l.contains("picked") || l.contains("moved"))
                    .collect::<Vec<_>>()
            );
            if attempt < 3 {
                ensure!(
                    log.contains(&format!("opened {attempt}")) && !log.contains("picked"),
                    "partial ID or moved row was selected"
                );
                ensure!(
                    attempt == 1 || log.contains("moved"),
                    "hover was not exercised"
                );
                ensure!(
                    hit_test(x, y)
                        .is_some_and(|h| h.pid == self.pid && h.matches_name("派工组别 ▼")),
                    "trigger moved"
                );
                ctl.click(x, y, ActionSpeed::Fast)?;
                sleep(Duration::from_millis(100)).await;
            } else {
                ensure!(
                    result.is_ok()
                        && log.matches("picked").count() == 1
                        && log.lines().last().is_some_and(|e| e.ends_with("picked P1")),
                    "stable exact option was not selected"
                );
            }
        }
        // A recycling list can change a non-leading label after pointer
        // movement without replacing the indicator, identifier or name.
        let capture_row = |dept: &str| -> Result<_> {
            let deadline = std::time::Instant::now() + Duration::from_millis(1200);
            loop {
                self.require_target()?;
                let snap = ax.retry_frontmost_with_hint(Some(self.pid), None, geom, 120);
                if let Some(row) = snap.elements.iter().find(|e| {
                    e.role == "AXRadioButton"
                        && e.enabled
                        && e.checked == Some(false)
                        && e.title.is_empty()
                        && e.value.starts_with("B-72")
                        && e.value.contains(dept)
                }) {
                    let at = geom.norm_to_logical(row.cx as f64, row.cy as f64);
                    ensure!(
                        hit_test(at.0, at.1).is_some_and(|h| h.pid == self.pid),
                        "fixture covered"
                    );
                    return Ok((row.clone(), at.0, at.1));
                }
                ensure!(
                    std::time::Instant::now() < deadline,
                    "radio missing {}",
                    snap.to_prompt_text(24)
                );
                std::thread::sleep(Duration::from_millis(35));
            }
        };
        let (old, x, y) = capture_row("包装工位")?;
        ensure!(ax.toggle_at(&old, x, y), "initial selection invalid");
        self.require_target()?;
        let attempt = ctl.guarded_click(x, y, ActionSpeed::Fast, || ax.toggle_at(&old, x, y));
        sleep(Duration::from_millis(150)).await;
        let events = self.events();
        ensure!(
            attempt.is_err() && events.contains("row-reused") && !events.contains("station-picked"),
            "row identity change was missed: {attempt:?}"
        );
        let (new, x, y) = capture_row("分拣工位")?;
        self.require_target()?;
        ctl.guarded_click(x, y, ActionSpeed::Fast, || ax.toggle_at(&new, x, y))?;
        sleep(Duration::from_millis(140)).await;
        let events = self.events();
        ensure!(
            events.matches("station-picked").count() == 1
                && events.contains("station-picked station"),
            "stable row was not picked"
        );
        println!("EDITOR row_change_blocked=true clean_picks=1");
        let (x, y) = point("校准显示")?;
        self.require_target()?;
        let hit = |name: &str| {
            hit_test(x, y)
                .is_some_and(|v| v.pid == self.pid && v.role == "AXButton" && v.matches_name(name))
        };
        ensure!(hit("校准显示"), "initial button not visible");
        let attempt = ctl.click_button(x, y, ActionSpeed::Fast, || hit("校准显示"));
        sleep(Duration::from_millis(100)).await;
        let events = self.events();
        ensure!(
            attempt.is_err() && events.contains("button-reused") && !events.contains("triggered"),
            "changed button hit"
        );
        self.require_target()?;
        ctl.click_button(x, y, ActionSpeed::Fast, || hit("切换图层"))?;
        sleep(Duration::from_millis(120)).await;
        ensure!(
            self.events().matches("triggered").count() == 1,
            "stable button was not clicked"
        );
        println!("EDITOR button_change_blocked=true clean_clicks=1");
        Ok(())
    }

    pub(super) async fn transcribe(&self, voice: bool) -> Result<()> {
        self.require_target()?;
        let rt = &self.runtime;
        rt.settings.write().max_steps_per_turn = 10;
        rt.bind_navigation_fixture(self.dir.clone());
        let start = if voice {
            self.clock.lock().await.reset_immediately();
            bridge::fixture_command(None);
            self.silence(1100).await;
            let start = self.input("copy").await?;
            println!("COPY_START {start}");
            start
        } else {
            let prompt = fs::read_to_string(self.dir.join("prompt"))?;
            let start = now();
            println!("COPY_START {start}");
            bridge::fixture_command(Some(prompt.trim()));
            start
        };
        while now() < start + 36_000
            && !rt.test_action_state().1
            && rt.last_error().is_none()
            && rt.last_tip().is_none()
        {
            self.silence(80).await;
        }
        self.silence(240).await;
        let log = self.events();
        let at = |event: &str| {
            log.lines().find_map(|line| {
                let (t, m) = line.split_once(' ')?;
                m.starts_with(event)
                    .then(|| t.parse::<u64>().ok()?.checked_sub(start))
                    .flatten()
            })
        };
        println!(
            "COPY first={:?} complete={:?} checked={:?} stop={}ms writes={} error={:?}",
            at("input "),
            at("result 111"),
            at("checked 1"),
            now() - start,
            log.matches("input notes").count(),
            rt.last_error()
        );
        ensure!(
            at("checked 1").is_some()
                && log.matches("checked ").count() == 1
                && log.trim().ends_with("checked 1")
                && !log.contains("input date")
                && !log.contains("地址栏误触"),
            "not an exact, preserved copy"
        );
        ensure!(
            rt.test_action_state().1 && rt.last_error().is_none() && rt.last_tip().is_none(),
            "client timed out, failed or replied"
        );
        Ok(())
    }
}
