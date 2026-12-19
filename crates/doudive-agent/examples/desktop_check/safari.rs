//! Guard every interaction with the front application, window, exact test
//! URL and viewport. No existing windows, Safari prompts or private tabs.
use super::*;
use doudive_macos_sys::{input::validate_url, AxEngine, AxSnapshot};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};
extern "C" {
    fn doudive_qa_safari_window(pid: i32, frame: *mut f64) -> i32;

}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    Search,
    Mixed,
    Editors,
}
impl Layout {
    fn new(mode: &str) -> Self {
        match mode {
            "safarigrid" => Self::Mixed,
            "safarientry" => Self::Editors,
            _ => Self::Search,
        }
    }
    /// Exactly the same mixed menu choices and editor values as the
    /// disposable WebKit test, but no JS, telemetry or screenshotter.
    fn controls(self) -> String {
        if self == Self::Search {
            return include_str!("../../../../scripts/check/browser.html")
                .split("<script>")
                .next()
                .unwrap()
                .into();
        }
        let mut body = String::from(
            r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>本机控件核验</title>
<style>
body{margin:3vh 4vw;font:16px system-ui;background:#f6f8f9;color:#273440}
main{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:1.2vh 3vw}
label{display:block}
input,select{display:block;font:16px system-ui;box-sizing:border-box;width:100%;margin-top:3px;height:clamp(23px,4.4vh,34px)}
</style><h3>本机控件核验</h3><main>"#,
        );
        for n in 0..18 {
            let (label, element, _) = self.expected(n);
            body.push_str(&format!("<label>{label}"));
            if element == "AXTextField" {
                body.push_str(&format!(
                    r#"<input autocomplete="off" aria-label="{label}">"#
                ));
            } else {
                let entries = if n % 3 == 0 {
                    ["蒸烤", "蒸汽", "热风", "常温", "超低温", "低温"]
                } else {
                    ["P10", "P1", "P2", "P20", "P100", "P200"]
                };
                body.push_str(&format!(
                    r#"<select aria-label="{label}"><option>请选择</option>"#
                ));
                for i in 0..entries.len() {
                    let value = entries[(i + (n * 7) % 5) % entries.len()];
                    body.push_str(&format!("<option>{value}</option>"));
                }
                body.push_str("</select>");
            }
            body.push_str("</label>");
        }
        body.push_str("</main></html>");
        body
    }
    fn expected(self, n: usize) -> (String, &'static str, String) {
        if self == Self::Editors {
            return (
                format!("条目 {:02}", n + 1),
                "AXTextField",
                format!("仓区 {:02} 号  F-{n:03}", n + 1),
            );
        }
        let k = n / 3;
        let label = format!("{}{}", ["制备方式", "寄存柜", "封签"][n % 3], k + 1);
        let (role, value) = match n % 3 {
            0 => (
                "AXPopUpButton",
                ["常温", "低温", "热风", "蒸汽", "蒸烤", "超低温"][k].to_string(),
            ),
            1 => (
                "AXPopUpButton",
                ["P1", "P20", "P2", "P200", "P10", "P100"][k].to_string(),
            ),
            _ => ("AXTextField", format!("S-{n:03}")),
        };
        (label, role, value)
    }
}

fn loopback_page(layout: Layout) -> Result<String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let path = format!("/verify-{}-{}", std::process::id(), now());
    let url = format!("http://{}{}", listener.local_addr()?, path);
    thread::spawn(move || {
        for incoming in listener.incoming().take(8) {
            let Ok(mut client) = incoming else { continue };
            let _ = client.set_read_timeout(Some(Duration::from_secs(2)));
            let mut head = [0u8; 4096];
            let Ok(n) = client.read(&mut head) else {
                continue;
            };
            if head[..n].starts_with(format!("GET {path} HTTP/").as_bytes()) {
                let page = layout.controls();
                let _=write!(&mut client,"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",page.len());
            } else {
                let _ = client.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    });
    Ok(url)
}

fn active_pid() -> Option<i32> {
    if bridge::frontmost_bundle_id().as_deref() != Some("com.apple.Safari") {
        return None;
    }
    bridge::frontmost_app_info().map(|f| f.0)
}

struct Session {
    pid: i32,
    window: i32,
    geom: DisplayGeometry,
    url: String,
    ax: AxEngine,
}
impl Session {
    fn observe(&self) -> Result<AxSnapshot> {
        ensure!(active_pid() == Some(self.pid), "Safari no longer focused");
        let mut rect = [0.; 4];
        ensure!(
            unsafe { doudive_qa_safari_window(self.pid, rect.as_mut_ptr()) } == self.window,
            "window changed"
        );
        let snapshot =
            self.ax
                .capture_frontmost_with_hint(Some(self.pid), Some("Safari"), self.geom, 120);
        let url = validate_url(&self.url)?;
        ensure!(
            snapshot
                .document
                .as_ref()
                .is_some_and(|doc| doc.matches_destination(&url) && doc.is_current()),
            "test URL not current"
        );
        Ok(snapshot)
    }
    fn close(&self, ctl: &InputController) -> Result<()> {
        let _ = self.observe()?;
        ctl.press_hotkey("cmd w", Some("com.apple.Safari"))
    }
    fn run_controls(&self, ctl: &InputController, layout: Layout) -> Result<()> {
        let start = now();
        let mut actions = 0;
        let mut checks = 0;
        let read = || -> Result<AxSnapshot> {
            let s = self.observe()?;
            ensure!(
                s.web
                    .as_ref()
                    .is_some_and(|w| !w.in_dialog && w.title.contains("本机控件核验"))
                    && s.app_pid == self.pid,
                "not the test document"
            );
            Ok(s)
        };
        let initial = read()?;
        let document = initial.document.context("missing starting document")?;
        let mut edits = Vec::new();
        for n in 0..18 {
            let (label, role, value) = layout.expected(n);
            let check = now();
            let s = read()?;
            ensure!(
                s.document.as_ref().is_some_and(|p| document.same_page(p)),
                "page changed"
            );
            let mut matching = s
                .elements
                .iter()
                .filter(|e| e.role == role && e.title == label);
            let field = matching
                .next()
                .with_context(|| format!("missing {role} at {n}"))?;
            ensure!(
                matching.next().is_none()
                    && field.enabled
                    && !field.occluded
                    && s.web
                        .as_ref()
                        .is_some_and(|w| w.contains(field.cx as f64, field.cy as f64))
                    && (field.value.is_empty()
                        || (role == "AXPopUpButton" && field.value == "请选择")),
                "control unavailable or previously edited {n}"
            );
            let (x, y) = self.geom.norm_to_logical(field.cx as f64, field.cy as f64);
            ensure!(
                hit_test(x, y)
                    .is_some_and(|h| h.pid == self.pid && h.role == role && h.matches_name(&label))
                    && active_pid() == Some(self.pid)
                    && document.is_current(),
                "target changed {n}"
            );
            checks += now() - check;
            let t = now();
            if role == "AXTextField" {
                ctl.fill_editor(
                    &value,
                    (x, y, self.pid),
                    ActionSpeed::Fast,
                    &self.ax,
                    field,
                    false,
                )?;
            } else {
                let verified = ctl.select_option_at(x, y, &value, self.pid, ActionSpeed::Fast)?;
                ensure!(verified.starts_with("Selected"), "unconfirmed choice {n}");
            }
            let elapsed = now() - t;
            actions += elapsed;
            println!("GRID n={n} role={role} elapsed_ms={elapsed}");
            edits.push((label, role, value));
        }
        thread::sleep(Duration::from_millis(120));
        let final_state = read()?;
        ensure!(
            final_state
                .document
                .as_ref()
                .is_some_and(|p| document.same_page(p)),
            "document changed on readback"
        );
        for (n, (name, role, value)) in edits.iter().enumerate() {
            ensure!(
                final_state
                    .elements
                    .iter()
                    .filter(|e| e.title == *name && e.role == *role && e.value == *value)
                    .count()
                    == 1,
                "readback differs at {n}"
            );
        }
        println!(
            "GRID verified={} total_ms={} input_ms={actions} guards_ms={checks}",
            edits.len(),
            now() - start
        );
        Ok(())
    }

    async fn run_local(&self, rt: Arc<DoudiveRuntime>, dir: PathBuf, mode: &str) -> Result<()> {
        let snap = self.observe()?;
        let page = snap.web.context("Safari document not found")?;
        ensure!(page.title.contains("书页周刊"), "not the local page");
        let width = self.geom.logical_width as i32;
        let height = self.geom.logical_height as i32;
        ensure!(
            (500..=6000).contains(&width) && (360..=3600).contains(&height),
            "wrong window geometry"
        );
        let bounds: [i32; 4] = std::array::from_fn(|i| {
            page.bounds[i] * if i % 2 == 0 { width } else { height } / 1000
        });
        println!("SAFARI AX only {width}x{height} viewport={bounds:?}");
        // Deliberately provide no visual data. The controller has to
        // distinguish the two page search fields using real AX alone.
        let bgra = vec![255u8; (width * height * 4) as usize];
        let snap = self.observe()?;
        let target = snap
            .elements
            .iter()
            .find(|e| e.title.contains("搜索文章和作者"))
            .context("target search control absent")?;
        let at = self
            .geom
            .norm_to_logical(target.cx as f64, target.cy as f64);
        println!(
            "SAFARI site field {:?} @ {},{} other fields={}",
            target.role,
            target.cx,
            target.cy,
            snap.elements
                .iter()
                .filter(|e| e.role.contains("Field"))
                .count()
                .saturating_sub(1)
        );
        rt.bind_fixture(self.pid);
        *rt.settings.write() = Settings::default();
        rt.settings.write().max_steps_per_turn = 2;
        if let Ok(name) = fs::read_to_string(dir.join("model")) {
            rt.settings.write().active_model = name;
        }
        rt.handle_bridge_event(BridgeEvent::FrameBgra {
            bgra,
            width: width as u32,
            height: height as u32,
            bytes_per_row: width as u32 * 4,
            geometry: self.geom,
        });
        if mode == "safariview" {
            return Ok(());
        }
        let mut clock = tokio::time::interval(Duration::from_millis(BLOCK_MS));
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let check = Check {
            pid: self.pid,
            dir,
            noise: false,
            runtime: rt.clone(),
            clock: tokio::sync::Mutex::new(clock),
        };
        let start = if mode == "safarivoice" {
            bridge::fixture_command(None);
            check.silence(900).await;
            check.input("search").await?
        } else {
            bridge::fixture_command(Some(
                "点击网页最右上角的搜索框，输入「云海计划」，不要回车。",
            ));
            now()
        };
        let mut focused = false;
        let mut misdirected = false;
        while now() < start + 16000 {
            check.silence(50).await;
            check.require_target()?;
            if let Some(f) = focused_text().filter(|f| f.pid == self.pid && f.editable) {
                if !f.contains_point(at.0, at.1) {
                    misdirected = true;
                    break;
                }
                if mode == "safarivoice" || f.value.as_deref() == Some("云海计划") {
                    focused = true;
                    break;
                }
            }
            if rt.last_error().is_some() {
                break;
            }
        }
        println!(
            "SAFARI after={}ms site_focus={focused} wrong_target={misdirected} error={:?}",
            now() - start,
            rt.last_error()
        );
        rt.stop_active_task();
        ensure!(
            focused && !misdirected,
            "Safari wrong target or missing text"
        );
        self.observe()?;
        Ok(())
    }
}

pub(super) async fn run(rt: Arc<DoudiveRuntime>, dir: PathBuf, mode: String) -> Result<()> {
    let count = unsafe { doudive_qa_safari_window(0, std::ptr::null_mut()) };
    ensure!(
        count == 0,
        "existing Safari windows or unavailable window list {count}"
    );
    let goal = "用 Safari 打开火山引擎官网，看看他们最近发布了什么新模型。";
    let time = now();
    let plan = if mode == "safariresearch" {
        doudive_macos_sys::control_stamp("site_begin");
        let planner = rt.ark.read().clone();
        let suggestion = planner.public_plan(goal).await?.context("no public plan")?;
        ensure!(
            matches!(
                suggestion.url.as_str(),
                "https://www.volcengine.com" | "https://www.volcengine.com/"
            ) && suggestion.browser.eq_ignore_ascii_case("safari"),
            "unexpected start destination"
        );
        doudive_macos_sys::control_stamp("site_plan");
        Some(suggestion)
    } else {
        None
    };
    let url = if let Some(ref plan) = plan {
        validate_url(&plan.url)?.to_string()
    } else if mode == "safaripublic" {
        "https://www.volcengine.com/".to_owned()
    } else {
        loopback_page(Layout::new(&mode))?
    };
    let ctl = InputController::new(Arc::new(AtomicBool::new(false)), None);
    ctl.open_url(&url, Some("Safari"))?;
    if plan.is_some() {
        doudive_macos_sys::control_stamp("site_request");
    }
    let mut session = None;
    for _ in 0..65 {
        sleep(Duration::from_millis(170)).await;
        let Some(pid) = active_pid() else { continue };
        let mut rect = [0.; 4];
        let window = unsafe { doudive_qa_safari_window(pid, rect.as_mut_ptr()) };
        if window <= 0 {
            continue;
        }
        let geom = DisplayGeometry {
            origin_x: rect[0],
            origin_y: rect[1],
            logical_width: rect[2],
            logical_height: rect[3],
            scale_factor: 1.,
            ..Default::default()
        };
        let test = Session {
            pid,
            window,
            geom,
            url: url.clone(),
            ax: AxEngine::new(),
        };
        if test.observe().is_ok_and(|s| s.elements.len() >= 2) {
            session = Some(test);
            break;
        }
    }
    let session = session.context("Safari test window unavailable")?;
    if let Some(plan) = plan {
        doudive_macos_sys::control_stamp("site_window");
        rt.bind_fixture(session.pid);
        *rt.settings.write() = Settings {
            operating_mode: OperatingMode::Live,
            completion_tip: false,
            ..Settings::default()
        };
        // Keep the diagnostic-only wait visible in the baseline. Never
        // compare it directly with the application's frame-driven path.
        sleep(Duration::from_millis(750)).await;
        doudive_macos_sys::control_stamp("site_ready");
        let result = rt
            .verify_safari_listing(goal, session.pid, session.geom, plan)
            .await;
        let elapsed = now() - time;
        doudive_macos_sys::control_stamp("site_complete");
        rt.stop_active_task();
        let mut verified = false;
        for _ in 0..4 {
            sleep(Duration::from_millis(550)).await;
            if active_pid() != Some(session.pid) {
                break;
            }
            let mut size = [0.; 4];
            if unsafe { doudive_qa_safari_window(session.pid, size.as_mut_ptr()) } != session.window
            {
                break;
            }
            let snap = session.ax.capture_frontmost_with_hint(
                Some(session.pid),
                Some("Safari"),
                session.geom,
                144,
            );
            let (Some(doc), Some(web)) = (snap.document.as_ref(), snap.web.as_ref()) else {
                break;
            };
            if !doc.belongs_to("volcengine.com") || !doc.is_current() {
                break;
            }
            let root = doc.matches_destination(&validate_url(&session.url)?);
            let article =
                web.origin == "https://docs.volcengine.com" && web.title.contains("模型发布公告");
            if article {
                let text = doc.current_article("volcengine.com");
                let matches = ["doubao-seed-", "coze-", "deepseek-", "seedance", "world-"]
                    .iter()
                    .filter(|s| text.contains(**s))
                    .count();
                println!(
                    "SAFARI current={}ms distinct={} visible_chars={}",
                    elapsed,
                    matches,
                    text.chars().count()
                );
                verified = matches >= 2 && dated_release(&text);
            }
            let search = web.title.contains("搜索") && web.origin == "https://www.volcengine.com";
            if !(root || article || search) {
                break;
            }
            ensure!(
                active_pid() == Some(session.pid) && doc.is_current(),
                "Safari window changed before cleanup"
            );
            ctl.press_hotkey("cmd w", Some("com.apple.Safari"))?;
            if root {
                break;
            }
        }
        result?;
        ensure!(verified, "Safari article not independently verified");
        return Ok(());
    }
    let layout = Layout::new(&mode);
    let result = if layout != Layout::Search {
        session.run_controls(&ctl, layout)
    } else if mode == "safaripublic" {
        sleep(Duration::from_millis(1750)).await;
        session.observe().and_then(|s| {
            let web = s.web.context("official website not rendered")?;
            println!(
                "SAFARI PUBLIC origin={} controls={} viewport={:?}",
                web.origin,
                s.elements.len(),
                web.bounds
            );
            ensure!(
                web.origin == "https://www.volcengine.com" && s.elements.len() > 8,
                "public page failed to load"
            );
            Ok(())
        })
    } else {
        session.run_local(rt.clone(), dir, &mode).await
    };
    rt.stop_active_task();
    sleep(Duration::from_millis(180)).await;
    session.close(&ctl)?;
    result
}

#[test]
fn local_grid_has_no_script_or_network_references() {
    for layout in [Layout::Editors, Layout::Mixed] {
        let body = layout.controls();
        assert_eq!(body.matches("<label>").count(), 18);
        assert_eq!(
            body.matches("<select ").count(),
            if layout == Layout::Mixed { 12 } else { 0 }
        );
        assert!(!["<script", "http:", "https:", "href=", "src=", "action="]
            .iter()
            .any(|v| body.contains(v)));
        for i in 0..18 {
            let (label, _, _) = layout.expected(i);
            assert_eq!(body.matches(&format!("aria-label=\"{label}\"")).count(), 1);
        }
    }
}
