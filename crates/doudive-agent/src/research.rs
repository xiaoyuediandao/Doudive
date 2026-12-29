//! Browser navigation and public research. General navigation stays in
//! the real browser. A bounded bulletin plan can also read the named
//! vendors' public release notes directly, without an external index.
use super::*;
use doudive_macos_sys::input::validate_url;

#[path = "research/briefing.rs"]
pub(super) mod briefing;

pub(super) struct Research {
    pub site: String,
    pub document: String,
    pub note: String,
    pub(super) direct: Option<PreviousVisit>,
}

#[path = "research/browser.rs"]
mod browser;
pub(super) use browser::{
    after_browser_prefix, browser_id, browser_launch, browser_lead, correct_app, public_browser,
    same_spoken_browser, site_clause, spoken_site,
};
#[path = "research/revisit.rs"]
mod revisit;
#[path = "research/search.rs"]
mod search;
pub(super) use revisit::{PreviousVisit, RecentDocument};

/// Runs concurrently with the tail of the speech stream. It receives
/// only a short public request. No window, site data or input handle can
/// reach this task. A revised instruction invalidates it in full.
pub(super) struct Suggestion {
    caption: String,
    started: Instant,
    credentials: std::sync::Weak<()>,
    task: tokio::task::JoinSet<Option<doudive_ark::responses::PublicPlan>>,
}
fn may_prepare(settings: &Settings, text: &str) -> bool {
    desktop::can_prepare(settings)
        && grounding::public_request(text)
        && focus::plain_request(text)
        && !crate::safety::ask_each(text)
        && !grounding::wants_reply(text)
}

impl Suggestion {
    pub(super) fn begin(rt: &DoudiveRuntime, caption: &str) -> Option<Self> {
        if !may_prepare(&rt.settings.read(), caption) || rt.api_key.read().0.is_empty() {
            return None;
        }
        let client = rt.ark.read().clone();
        let credentials = client.credential_epoch();
        let goal = caption.to_owned();
        let mut task = tokio::task::JoinSet::new();
        task.spawn(async move { client.public_plan(&goal).await.ok().flatten() });
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_prepare");
        Some(Self {
            caption: caption.to_owned(),
            started: Instant::now(),
            credentials,
            task,
        })
    }
    fn matches(&self, client: &ResponsesClient, settings: &Settings, goal: &str) -> bool {
        self.started.elapsed() < Duration::from_millis(1900)
            && self.caption.trim_end_matches('。').trim() == goal.trim_end_matches('。').trim()
            && may_prepare(settings, goal)
            && self.credentials.ptr_eq(&client.credential_epoch())
    }
}
fn heading(title: &str) -> String {
    let mut end = title.len();
    for sep in [" - ", " – ", " | ", "--", "｜"] {
        if let Some(i) = title.find(sep) {
            end = end.min(i);
        }
    }
    title[..end]
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(85)
        .collect()
}

/// Only auto-follow a close heading match. A different article containing
/// some of the same words ("removed" vs. "released") is not equivalent.
fn search_title<'a>(topic: &str, title: &'a str) -> &'a str {
    let mut short = title;
    if let Some(name) = topic
        .split_whitespace()
        .next()
        .filter(|t| t.chars().count() >= 2)
    {
        if let Some(t) = short.strip_prefix(name).filter(|t| t.chars().count() >= 5) {
            short = t.trim();
        }
    }
    for prefix in [
        "最新发布的",
        "新发布的",
        "最新的",
        "最新",
        "新发布",
        "新",
        "Recent ",
        "Latest ",
        "New ",
    ] {
        if let Some(t) = short
            .strip_prefix(prefix)
            .filter(|t| t.chars().count() >= 5)
        {
            return t.trim();
        }
    }
    short
}
fn aligned_heading<'a>(goal: &str, title: &'a str) -> &'a str {
    if !title.starts_with(|c: char| matches!(c, '\u{4e00}'..='\u{9fff}')) {
        return title;
    }
    for suffix in [
        "发布公告",
        "发布记录",
        "发布说明",
        "更新公告",
        "上线公告",
        "更新日志",
    ] {
        if let Some(noun) = title
            .strip_suffix(suffix)
            .filter(|s| s.chars().count() <= 18)
        {
            for (at, _) in noun.char_indices() {
                let subject = &noun[at..];
                if subject.chars().count() >= 2 && goal.contains(subject) {
                    return &title[at..];
                }
            }
        }
    }
    for (skip, (i, _)) in title.char_indices().take(3).enumerate() {
        let rest = &title[i..];
        if rest.chars().count() < 5 {
            break;
        }
        let prefix = rest.chars().take(2).collect::<String>();
        if goal.contains(&prefix)
            && (skip == 0 || !matches!(prefix.as_str(), "发布" | "更新" | "官方" | "公告" | "上线"))
        {
            return rest;
        }
    }
    title
}

fn release_subject<'a>(goal: &str, document: &'a str) -> Option<&'a str> {
    let subject = document.trim_start_matches(['新', '近']).trim();
    ((goal.contains("发布") || goal.contains("上线"))
        && (2..=8).contains(&subject.chars().count())
        && goal.contains(subject)
        && !["发布", "公告", "上线", "更新", "日志", "记录", "说明"]
            .iter()
            .any(|s| subject.contains(s))
        && subject
            .chars()
            .all(|c| matches!(c, '\u{4e00}'..='\u{9fff}')))
    .then_some(subject)
}

pub(super) fn relevance(expected: &str, title: &str) -> usize {
    let a = heading(expected);
    let b = heading(title);
    let (small, large) = if a.chars().count() < b.chars().count() {
        (a, b)
    } else {
        (b, a)
    };
    let n = small.chars().count();
    let m = large.chars().count();
    if n < 4 || n * 4 < m * 3 {
        return 0;
    }
    if small == large {
        return 100;
    }
    let mut haystack = large.chars();
    if n >= 5 && small.chars().all(|c| haystack.any(|d| d == c)) {
        n * 100 / m
    } else {
        0
    }
}

const BROWSERS: &[(&str, &[&str])] = &[
    ("Safari", &["safari"]),
    ("Google Chrome", &["chrome", "谷歌浏览器"]),
    ("Microsoft Edge", &["edge", "微软浏览器"]),
    ("Firefox", &["firefox", "火狐"]),
    ("Brave Browser", &["brave"]),
    ("Arc", &["arc 浏览器", "arc浏览器", "arc browser"]),
];

pub(super) fn requested_browser(goal: &str, proposed: &str) -> Option<Option<String>> {
    let goal = goal.to_ascii_lowercase();
    let mut explicit = BROWSERS
        .iter()
        .filter(|(_, aliases)| aliases.iter().any(|s| browser::names_app(&goal, s)));
    if let Some((name, _)) = explicit.next() {
        if explicit.next().is_some() {
            return None;
        }
        return Some(Some(name.to_string()));
    }
    if proposed.trim().is_empty() || proposed.eq_ignore_ascii_case("default") {
        Some(None)
    } else {
        None
    }
}

fn public_navigation(url: &str, browser: &Option<String>) -> Option<ToolInvocation> {
    navigation(url, browser, false)
}

// A language argument is accepted only on the already verified document
// read from the browser. A new model-supplied homepage still takes no query.
pub(super) fn navigation(
    url: &str,
    browser: &Option<String>,
    from_document: bool,
) -> Option<ToolInvocation> {
    let u = validate_url(url).ok()?;
    if u.scheme() != "https"
        || !doudive_macos_sys::ax::public_route(&u)
        || u.query()
            .is_some_and(|q| !from_document || !matches!(q, "lang=zh" | "lang=en" | "lang=zh-CN"))
        || u.fragment().is_some()
        || u.port().is_some()
        || [
            "logout",
            "signout",
            "unsubscribe",
            "delete",
            "download",
            "checkout",
            "/auth/",
            "/login",
            "/account/",
            "/settings/",
        ]
        .iter()
        .any(|s| u.path().to_lowercase().contains(s))
    {
        return None;
    }
    let action = AgentAction::OpenUrl {
        url: u.to_string(),
        browser: browser.clone(),
    };
    if evaluate_local_risk(&action).suspicious {
        return None;
    }
    Some(ToolInvocation {
        call_id: String::new(),
        name: "gui_open_url".to_owned(),
        arguments_raw: "{}".into(),
        action,
    })
}
fn document_heading(goal: &str, plan: &doudive_ark::responses::PublicPlan) -> String {
    let document = search_title(&plan.query, &plan.document);
    // A model may prefix a category with a modifier the user didn't
    // specify. Keep a subject explicitly present in the original request.
    let compact: String = if document
        .chars()
        .any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'))
    {
        document.chars().filter(|c| !c.is_whitespace()).collect()
    } else {
        document.to_string()
    };
    let document = aligned_heading(goal, &compact);
    // A planner may put the subject in its query but give only a category
    // as the heading. Require a single literal subject traceable to the
    // user's words. Never let a site, or a guessed brand, supply the topic.
    if matches!(document, "发布公告" | "发布记录" | "发布说明" | "上线公告") {
        let mut tokens = plan.query.split_whitespace();
        if let (Some(_brand), Some(noun), Some(kind), None) =
            (tokens.next(), tokens.next(), tokens.next(), tokens.next())
        {
            if kind == document {
                if let Some(what) = release_subject(goal, noun) {
                    return format!("{what}{kind}");
                }
            }
        }
    }
    let title;
    let document = if let Some(subject) = release_subject(goal, document) {
        title = format!("{subject}发布公告");
        &title
    } else if document.ends_with("发布") && document.chars().count() <= 10 {
        title = format!("{document}公告");
        &title
    } else {
        document
    };
    document.to_owned()
}
impl Research {
    pub(super) fn search_tool(&self) -> Value {
        serde_json::json!({"type":"function","name":"gui_site_search",
            "description":format!("在当前已打开的官网里，点击站内搜索框或放大镜，自动输入「{}」并执行搜索。给出网页内搜索框坐标，切勿点击浏览器地址栏。此工具会操作真实网页并停在结果页，不会回答问题。",self.document),
            "parameters":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"],"additionalProperties":false}})
    }
}
impl Execution {
    // Search results, their hit targets and the document must be drawn
    // from the same post-input observation. A fixed timer may miss the
    // transition or pair the previous page's pixels with a live link.
    async fn web_scene(
        &self,
        step: &mut forms::Observation<'_>,
        pid: i32,
        quiet: u64,
    ) -> Result<Option<(doudive_macos_sys::AxSnapshot, Option<Arc<RawFrame>>)>> {
        self.check()?;
        let Some(feed) = step.desktop.as_mut() else {
            // The local Safari diagnostic intentionally does not record
            // pixels. It is the only allowed AX-only reader.
            #[cfg(feature = "desktop-check")]
            {
                ensure!(
                    *self.fixture_pid.lock() == Some(pid) && step.jpeg.is_empty(),
                    "需要实时屏幕"
                );
                tokio::time::sleep(Duration::from_millis(quiet)).await;
                let Some((p, name)) = bridge::frontmost_app_info() else {
                    return Ok(None);
                };
                ensure!(p == pid, "网页已变化，未执行");
                let ax = self.ax.clone();
                let geom = step.geom;
                let snap = tokio::task::spawn_blocking(move || {
                    ax.capture_frontmost_with_hint(Some(pid), Some(&name), geom, 164)
                })
                .await?;
                return Ok(Some((snap, None)));
            }
            #[cfg(not(feature = "desktop-check"))]
            anyhow::bail!("需要实时屏幕")
        };
        let scene = feed.on_change(Duration::from_millis(quiet), false).await?;
        self.require_surface().await?;
        let Some(s) = scene
            .controls
            .as_ref()
            .filter(|s| s.app_pid > 0 && s.web.is_some() && s.document.is_some())
        else {
            return Ok(None);
        };
        ensure!(
            s.app_pid == pid
                && scene.surface.as_ref().is_some_and(|w| w.identifies(pid))
                && scene.frame.geometry == step.geom,
            "网页或显示器已变化，已停止操作"
        );
        ensure!(self.ax.adopt(&scene.handles), "链接已过期");
        *self.decision_frame.lock() = Some(scene.frame.clone());
        Ok(Some((s.clone(), Some(scene.frame.clone()))))
    }

    /// Wait for the browser's own results instead of generating repeated
    /// waits. Follow only one exact, visible, same-site document link.
    async fn follow_result(&self, step: &mut forms::Observation<'_>, pid: i32) -> Result<bool> {
        let Some(visit) = step.research else {
            return Ok(false);
        };
        let start = Instant::now();
        let mut followed = false;
        let mut stale = 0;
        let mut changed = Instant::now();
        let doc_title = &visit.document;
        let geom = step.geom;
        while changed.elapsed() < Duration::from_millis(3900)
            && start.elapsed() < Duration::from_secs(7)
        {
            let Some((snap, frame)) = self
                .web_scene(step, pid, if followed { 135 } else { 102 })
                .await?
            else {
                continue;
            };
            let (Some(web), Some(doc)) = (&snap.web, &snap.document) else {
                continue;
            };
            if !doc.public_view(&visit.site) {
                continue;
            }
            if relevance(doc_title, &web.title) >= 75 && snap.elements.len() >= 12 {
                #[cfg(feature = "desktop-check")]
                doudive_macos_sys::control_stamp("site_article");
                return Ok(true);
            }
            if followed {
                continue;
            }
            let mut links = snap.elements.iter().filter(|el| {
                el.role == "AXLink"
                    && el.enabled
                    && web.contains(el.cx as f64, el.cy as f64)
                    && el
                        .title
                        .trim()
                        .strip_prefix(doc_title)
                        .is_some_and(|suffix| {
                            suffix.is_empty()
                                || suffix.starts_with(char::is_whitespace)
                                    && !suffix
                                        .trim_start()
                                        .starts_with(|c: char| c.is_ascii_digit())
                        })
            });
            let Some(link) = links.next().cloned() else {
                continue;
            };
            if links.next().is_some() {
                return Ok(false);
            }
            let (x, y) = (link.cx as f64, link.cy as f64);
            let (lx, ly) = geom.norm_to_logical(x, y);
            let ax = self.ax.clone();
            let site = visit.site.clone();
            let doc = doc.clone();
            let proof =
                tokio::task::spawn_blocking(move || ax.public_link_at(&link, &site, lx, ly, doc))
                    .await?;
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "SITE exact link @({x},{y}) verified={} {}ms",
                proof.is_some(),
                start.elapsed().as_millis()
            );
            let Some(proof) = proof else {
                if stale >= 2 {
                    return Ok(false);
                }
                stale += 1;
                continue;
            };
            let speed = step.settings.model_speed;
            let fresh = frame
                .map(|f| f.jpeg(speed.max_image_width(), speed.jpeg_quality()))
                .transpose()?;
            self.adopt_observation(Some(snap));
            let click = ToolInvocation {
                call_id: String::new(),
                name: "gui_click".into(),
                arguments_raw: String::new(),
                action: AgentAction::Click {
                    x,
                    y,
                    target: doc_title.clone(),
                },
            };
            let result = self
                .execute_bound(
                    (&click, Some(Binding::PublicLink(proof))),
                    geom,
                    fresh.as_ref().map_or(step.jpeg, |v| v.as_ref()),
                    step.audio,
                    step.context,
                    step.settings,
                )
                .await;
            match result {
                // Only an explicitly unposted click can be reconsidered.
                Err(e) if e.is::<doudive_macos_sys::input::StaleClick>() && stale < 2 => {
                    stale += 1;
                    if let Some(feed) = step.desktop.as_mut() {
                        feed.applied();
                    }
                    continue;
                }
                Ok((_, _, true, _)) => {
                    #[cfg(feature = "desktop-check")]
                    doudive_macos_sys::control_stamp("site_link");
                    followed = true;
                }
                Ok(_) => return Ok(false),
                Err(e) => return Err(e),
            }
            if let Some(feed) = step.desktop.as_mut() {
                feed.applied();
            }
            changed = Instant::now();
        }
        Ok(followed)
    }

    pub(super) async fn search_in_page(
        &self,
        x: f64,
        y: f64,
        mut step: forms::Observation<'_>,
    ) -> Result<(String, bool, bool, Option<f64>)> {
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_locate");
        let visit = step.research.context("当前页面未发现站内查询任务")?;
        let located = self
            .frames
            .latest()
            .and_then(|frame| {
                self.observation
                    .lock()
                    .as_ref()
                    .and_then(|s| grounding::header_search(&frame, s))
            })
            .or_else(|| {
                self.observation
                    .lock()
                    .as_ref()
                    .and_then(|s| grounding::rotating_search(s, step.geom))
            });
        let (x, y) = located.unwrap_or((x, y));
        let (pid, web, doc) = self
            .observation
            .lock()
            .as_ref()
            .and_then(|s| Some((s.app_pid, s.web.clone()?, s.document.clone()?)))
            .context("网页内容尚未加载")?;
        ensure!(
            step.settings.operating_mode == OperatingMode::Live
                && step.settings.enable_ax_tree
                && web.contains(x, y)
                && doc.public_view(&visit.site)
                && grounding::public_keywords(&visit.document)
                && grounding::public_request(step.context),
            "网页操作误指向工具栏或其他网站，未执行"
        );
        // Never reinterpret an unrelated navigation item as a search box.
        if self.observation.lock().as_ref().is_some_and(|s| {
            s.elements.iter().any(|e| {
                let title = e.title.trim().to_lowercase();
                let value = e.value.trim().to_lowercase();
                let label = if title.is_empty() { &value } else { &title };
                !label.is_empty()
                    && label.chars().count() <= 28
                    && !["搜", "查询", "search", "查找", "检索", "find"]
                        .iter()
                        .any(|k| label.contains(k))
                    && (e.role == "AXLink"
                        || e.role == "AXButton"
                        || (located.is_none() && e.role == "AXStaticText" && (e.x2 - e.x1) < 100))
                    && ((e.x1 - 3) as f64..=(e.x2 + 3) as f64).contains(&x)
                    && ((e.y1 - 13) as f64..=(e.y2 + 13) as f64).contains(&y)
            })
        }) {
            return Ok((
                "位置上是其他导航项，没有点击。请看新版画面，定位页面内放大镜图标旁的输入框。"
                    .into(),
                false,
                false,
                None,
            ));
        }
        let (lx, ly) = step.geom.norm_to_logical(x, y);
        let proposed =
            tokio::task::spawn_blocking(move || doudive_macos_sys::hit_test(lx, ly)).await?;
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "SITE proposal {:?}",
            proposed.as_ref().map(|h| (&h.role, h.pid == pid))
        );
        if !proposed.is_some_and(|h| {
            h.pid == pid
                && !matches!(
                    h.role.as_str(),
                    "AXWindow" | "AXMenuBarItem" | "AXWebArea" | "AXScrollArea"
                )
                && (!matches!(h.role.as_str(), "AXLink" | "AXButton")
                    || ["搜", "检索", "search"]
                        .iter()
                        .any(|w| h.label.to_lowercase().contains(w)))
        }) {
            return Ok((
                "没有点到输入框，未操作。请查看新的屏幕，找网页里的搜索入口。".into(),
                false,
                false,
                None,
            ));
        }
        let click = ToolInvocation {
            call_id: String::new(),
            name: "gui_click".into(),
            arguments_raw: String::new(),
            action: AgentAction::Click {
                x,
                y,
                target: "网页站内搜索框".into(),
            },
        };
        let (_, _, _, probe) = self
            .execute_invocation(
                &click,
                step.geom,
                step.jpeg,
                step.audio,
                step.context,
                step.settings,
            )
            .await?;
        let query = visit.document.clone();
        let geom = step.geom;
        let (x, y) = geom.norm_to_logical(x, y);
        let field = search::Panel {
            pid,
            geom,
            web,
            doc,
            point: (x, y),
            abort: self.input_token(true).await?,
        };
        let result = self
            .run_blocking_input(
                step.settings.action_speed,
                step.settings.cursor_mode,
                move |ctl, _| field.enter(ctl, &query),
            )
            .await?;
        self.field.lock().take();
        if result {
            bridge::set_status(PillStatusCode::Executing, "查看站内结果");
            #[cfg(feature = "desktop-check")]
            eprintln!("SITE searched {}", visit.document);
            if let Some(feed) = step.desktop.as_mut() {
                feed.applied();
            }
            #[cfg(feature = "desktop-check")]
            doudive_macos_sys::control_stamp("site_submit");
            let opened = self.follow_result(&mut step, pid).await?;
            if opened && self.reveal_listing(&mut step, pid).await? {
                self.remember("在官网完成了站内检索，发布记录已在原网页显示".into());
                if step.settings.completion_tip {
                    self.tip("已打开发布记录");
                }
                return Ok(("已在原网站展示多条记录".into(), true, true, probe));
            }
            Ok((
                if opened {
                    "已在站内搜索并打开相符的网页。请核实内容以及页面位置。"
                } else {
                    "已在网页内部完成检索，请点击对应原始文档。"
                }
                .into(),
                false,
                true,
                probe,
            ))
        } else {
            Ok(("已点击，尚未确认站内检索。观察新画面。若搜索面板已打开，使用其中实际输入框和可见的搜索按钮。".into(),false,true,probe))
        }
    }

    pub(super) async fn visit_public(
        &self,
        call: &ToolInvocation,
        goal: &str,
        settings: &Settings,
    ) -> Result<(Arc<RawFrame>, String)> {
        self.check()?;
        self.wait_for_screen().await?;
        let frame = self.grab_frame().await?.0;
        let AgentAction::OpenUrl { url, .. } = &call.action else {
            anyhow::bail!("无效的导航目标")
        };
        self.execute_invocation(call, frame.geometry, &[], None, goal, settings)
            .await?;
        Ok((frame, url.clone()))
    }

    pub(super) async fn begin_public(
        &self,
        goal: &str,
        settings: &Settings,
        suggestion: Option<Suggestion>,
        voice: Option<&(Vec<i16>, u64)>,
    ) -> Result<Option<(Research, Option<desktop::Desktop>)>> {
        if settings.operating_mode != OperatingMode::Live || !grounding::public_request(goal) {
            return Ok(None);
        }
        let client = self.ark.read().clone();
        let start = Instant::now();
        bridge::set_status(PillStatusCode::Thinking, "定位官网");
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_begin");
        let response = match suggestion.filter(|s| s.matches(&client, settings, goal)) {
            Some(mut s) => {
                #[cfg(feature = "desktop-check")]
                eprintln!("PLAN overlapped_ms={}", s.started.elapsed().as_millis());
                let v = s.task.join_next().await.and_then(Result::ok).flatten();
                ensure!(
                    s.credentials.ptr_eq(&self.ark.read().credential_epoch()),
                    "凭证已变更，未操作旧页面"
                );
                v
            }
            None => client.public_plan(goal).await.ok().flatten(),
        };
        self.check()?;
        let Some(plan) = response else {
            #[cfg(feature = "desktop-check")]
            eprintln!("PLAN no eligible destination");
            ensure!(!viewing_releases(goal), "没有核实官网入口，请提供官网域名");
            return Ok(None);
        };
        #[cfg(feature = "desktop-check")]
        eprintln!("PLAN {plan:?}");
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_plan");
        // A refused public plan must not silently grant ordinary tools.
        let site =
            grounding::public_domain(goal, &plan.url).context("官网域名不明确，未打开网页")?;
        ensure!(
            grounding::public_keywords(&plan.query) && grounding::public_keywords(&plan.document),
            "未能确认站内搜索词，没有打开网页"
        );
        let browser = self
            .choose_browser(goal, &plan.browser, voice, settings)
            .await?;
        self.check()?;
        ensure!(
            client
                .credential_epoch()
                .ptr_eq(&self.ark.read().credential_epoch()),
            "凭证已变更，未打开网页"
        );
        let first = public_navigation(&plan.url, &browser).context("未能确认官网入口，已停止")?;
        let document = document_heading(goal, &plan);
        let direct = self.previous_visit(goal, &site, &document, &browser, settings, &first);
        let entry = direct.as_ref().map_or(&first, |p| &p.direct);
        let (before, url) = self.visit_public(entry, goal, settings).await?;
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_request");
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "OPEN {}ms LOOKUP {site} {} {:?}",
            start.elapsed().as_millis(),
            plan.query,
            plan.document
        );
        // Start the normal observer as soon as the browser is asked to
        // open. The first usable view is also the planning view. Do not
        // walk a second AX tree or rescan a page that was just read.
        let mut desktop = desktop::Desktop::start(self, settings, 168);
        if settings.enable_ax_tree {
            desktop
                .arrive(
                    self,
                    &before,
                    &site,
                    browser.as_deref(),
                    direct.as_ref().map(|d| d.address()),
                )
                .await?;
        } else {
            self.wait_for_navigation(
                &mut desktop,
                &url,
                browser.as_deref(),
                &before.luma_sig,
                false,
            )
            .await?;
        }
        let landing = Some(desktop);
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_ready");
        bridge::append_log(&format!(
            "已打开官网 · {} 毫秒",
            start.elapsed().as_millis()
        ));
        let note=format!("[当前进度] 已在{}打开官网 {site}。只在实际网页上操作。本轮如果有 gui_site_search，就定位网页（不是浏览器）顶栏搜索框，框内可能是放大镜或灰色滚动推荐词，而非“搜索”文字。第一步仅调用 gui_site_search；没有明确搜索框用 gui_wait 等待 200ms 后再通过文档导航，查找类似「{document}」的原始页面，点击对应的结果，滚到用户需要的条目。禁止用模型知识、外部搜索、编造网址或回答代替展示。未能看到相关正文就继续操作。",
             browser.as_deref().unwrap_or("默认浏览器"));
        Ok(Some((
            Research {
                site,
                direct,
                document: document.to_owned(),
                note,
            },
            landing,
        )))
    }
}

// A dated list is sufficient for a simple "show me what's new" task.
// Never short-circuit follow-up operations, summaries, filters or questions.
pub(super) fn viewing_releases(goal: &str) -> bool {
    // "Open the browser, then open the site" is the initial navigation.
    // A second "then" in the actual lookup still requires further work.
    let t = browser::after_launch(goal).unwrap_or(goal).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    !grounding::wants_reply(goal)
        && goal.chars().count() <= 90
        && has(&[
            "最近",
            "最新",
            "近来",
            "近期",
            "latest",
            "recent",
            "新发布",
            "新上线",
            "发布了什么新",
            "发布了哪些新",
            "上线了什么新",
            "上线了哪些新",
        ])
        && has(&["发布", "上线", "推出", "更新", "released", "updates", "new"])
        && !has(&[
            "然后",
            "接着",
            "之后",
            "再",
            "顺便",
            "并",
            "对比",
            "比较",
            "复制",
            "截图",
            "整理",
            "写",
            "总结",
            "提取",
            "下载",
            "列出",
            "输入",
            "翻译",
            "看看第",
            "多少钱",
            "几个",
            "多少",
            "仅",
            "只看",
            "只要",
            "价格",
            "费用",
            "排序",
            "过滤",
            "筛选",
            "保存",
            "打开第",
            " and ",
            "compare",
            "save",
            "type ",
            "copy",
            "filter",
            "summar",
            "export",
            "price",
        ])
}
fn visible_release_ids(text: &str) -> std::collections::HashSet<&str> {
    let mut labels = std::collections::HashSet::new();
    let mut latest = None;
    for line in text.lines().map(str::trim) {
        let tag = line.to_lowercase();
        if [
            "新发布",
            "已发布",
            "新上线",
            "已上线",
            "新增",
            "released",
            "new",
            "new release",
            "launched",
        ]
        .contains(&tag.as_str())
        {
            if let Some(id) = latest.take() {
                labels.insert(id);
            }
        } else if line.is_ascii()
            && (5..=96).contains(&line.len())
            && line.contains(['-', '_', '.'])
            && line.chars().any(|c| c.is_ascii_digit())
            && line.chars().any(|c| c.is_ascii_alphabetic())
            && line
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
        {
            latest = Some(line);
        } else if line.len() > 90 {
            latest = None;
        }
    }
    labels
}
#[cfg(test)]
fn release_rows(text: &str) -> usize {
    visible_release_ids(text).len()
}

impl Execution {
    /// One bounded, observable scroll to expose the first release rows.
    /// Re-read the actual viewport and leave other pages to the planner.
    pub(super) async fn reveal_listing(
        &self,
        step: &mut forms::Observation<'_>,
        pid: i32,
    ) -> Result<bool> {
        let Some(visit) = step.research else {
            return Ok(false);
        };
        if !viewing_releases(step.context) {
            return Ok(false);
        }
        let mut scrolled = false;
        let start = Instant::now();
        let mut attempt = 0;
        let mut evidence: Option<(
            Arc<doudive_macos_sys::ax::Document>,
            std::collections::HashSet<String>,
        )> = None;
        while start.elapsed() < Duration::from_millis(2800) {
            let Some((snap, frame)) = self
                .web_scene(step, pid, if scrolled { 180 } else { 125 })
                .await?
            else {
                continue;
            };
            attempt += 1;
            let geom = step.geom;
            let domain = visit.site.clone();
            let address = visit.direct.as_ref().map(|d| d.address().to_owned());
            let title = visit.document.clone();
            let result = tokio::task::spawn_blocking(move || {
                let web = snap.web.as_ref()?;
                let doc = snap.document.as_ref()?;
                if !doc.public_view(&domain)
                    || address
                        .is_some_and(|link| doc.public_document_address(&domain) != Some(link))
                    || web.in_dialog
                    || relevance(&title, &web.title) < 75
                {
                    return None;
                }
                let text = doc.current_article(&domain);
                let ids = visible_release_ids(&text)
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<std::collections::HashSet<_>>();
                Some((snap, ids, text.chars().count()))
            })
            .await?;
            let Some((snap, ids, size)) = result else {
                continue;
            };
            let rows = ids.len();
            #[cfg(feature = "desktop-check")]
            eprintln!("SITE release rows={rows} chars={size} scrolled={scrolled}");
            let Some([l, t, r, b]) = snap.web.as_ref().map(|w| w.bounds) else {
                continue;
            };
            let doc = snap.document.clone().context("原网页已变化")?;
            self.adopt_observation(Some(snap));
            if rows >= 2 {
                // Dynamic articles may paint then replace their contents.
                // Require two independent reads of the same live document,
                // with at least two of the same entries still in the viewport.
                if !evidence.as_ref().is_some_and(|(before, labels)| {
                    before.same_page(&doc) && ids.intersection(labels).take(2).count() == 2
                }) {
                    #[cfg(feature = "desktop-check")]
                    doudive_macos_sys::control_stamp("site_evidence");
                    evidence = Some((doc, ids));
                    if let Some(feed) = step.desktop.as_mut() {
                        feed.applied();
                    }
                    continue;
                }
                self.require_surface().await?;
                #[cfg(feature = "desktop-check")]
                doudive_macos_sys::control_stamp("site_verified");
                if visit.direct.is_none() && step.desktop.is_some() {
                    self.note_document(step.context, step.settings, visit, &doc);
                }
                bridge::append_log("原文已展示多条发布记录");
                return Ok(true);
            }
            if visit.direct.is_none()
                && evidence.is_none()
                && !scrolled
                && (rows > 0 || (attempt > 1 && size > 120))
            {
                let speed = step.settings.model_speed;
                let fresh = frame
                    .map(|f| f.jpeg(speed.max_image_width(), speed.jpeg_quality()))
                    .transpose()?;
                let x = l as f64 + (r - l) as f64 * 0.56;
                let y = t as f64 + (b - t) as f64 * 0.71;
                let amount = ((b - t) as f64 * geom.logical_height * 0.00046)
                    .round()
                    .clamp(140., 545.) as i64;
                self.execute_invocation(
                    &ToolInvocation {
                        call_id: String::new(),
                        name: "gui_scroll".into(),
                        arguments_raw: String::new(),
                        action: AgentAction::Scroll {
                            x,
                            y,
                            direction: "down".into(),
                            amount,
                        },
                    },
                    geom,
                    fresh.as_ref().map_or(step.jpeg, |v| v.as_ref()),
                    step.audio,
                    step.context,
                    step.settings,
                )
                .await?;
                scrolled = true;
                if let Some(feed) = step.desktop.as_mut() {
                    feed.applied();
                }
            }
        }
        Ok(false)
    }
}

#[cfg(feature = "desktop-check")]
impl DoudiveRuntime {
    /// The Safari probe deliberately supplies no screen pixels or webpage
    /// data to any server. Only the public request is sent to the planner.
    pub async fn verify_safari_listing(
        self: &Arc<Self>,
        goal: &str,
        pid: i32,
        geom: DisplayGeometry,
        plan: doudive_ark::responses::PublicPlan,
    ) -> Result<()> {
        ensure!(
            self.fixture_pid.lock().as_ref() == Some(&pid) && grounding::public_request(goal),
            "no test window"
        );
        let site = grounding::public_domain(goal, &plan.url).context("site is not public")?;
        let browser = requested_browser(goal, &plan.browser).context("browser differs")?;
        ensure!(
            browser.is_some_and(|b| b.eq_ignore_ascii_case("safari"))
                && grounding::public_keywords(&plan.document),
            "invalid public plan"
        );
        let url = validate_url(&plan.url)?;
        let document = document_heading(goal, &plan);
        let visit = Research {
            site,
            document,
            direct: None,
            note: String::new(),
        };
        let job = Execution {
            watch: Default::default(),
            covered: Mutex::default(),
            feed: Default::default(),
            private: Arc::default(),
            audit: Arc::default(),
            controller: Mutex::default(),
            resumed: None,
            scope: Scope::Normal,
            field: Mutex::new(None),
            stream_typer: Mutex::new(None),
            marked: None,
            runtime: self.clone(),
            token: self.interrupt.abort_flag(),
            ax: AxEngine::new(),
            observation: Mutex::new(None),
            decision_frame: Mutex::new(None),
            verified_choices: Mutex::default(),
            voice_origin: None,
            voice_scene: None,
            spoken_end: None,
            voice_resume_prompt: None,
            voice_plan: Mutex::default(),
            layer_history: Mutex::default(),
        };
        let settings = self.settings.read().clone();
        job.bind_surface(super::focus::Surface::capture(settings.enable_ax_tree))?;
        let start = Instant::now();
        loop {
            ensure!(
                bridge::frontmost_bundle_id().as_deref() == Some("com.apple.Safari")
                    && bridge::frontmost_app_info().is_some_and(|(p, _)| p == pid),
                "Safari focus changed"
            );
            let snap = job
                .ax
                .capture_frontmost_with_hint(Some(pid), Some("Safari"), geom, 164);
            if snap
                .document
                .as_ref()
                .is_some_and(|d| d.matches_destination(&url) && d.is_current())
            {
                if let Some((x, y)) = grounding::rotating_search(&snap, geom) {
                    doudive_macos_sys::control_stamp("site_anchor");
                    eprintln!("SAFARI recognized site control ({x},{y})");
                    *job.observation.lock() = Some(snap);
                    let (_, done, _, _) = job
                        .search_in_page(
                            x,
                            y,
                            forms::Observation {
                                desktop: None,
                                geom,
                                jpeg: &[],
                                audio: None,
                                context: goal,
                                settings: &settings,
                                research: Some(&visit),
                                copies: &[],
                            },
                        )
                        .await?;
                    ensure!(done, "Safari did not reach the release list");
                    return Ok(());
                }
                if start.elapsed() > Duration::from_millis(3960) {
                    let header: Vec<_> = snap
                        .elements
                        .iter()
                        .filter(|e| e.cy < 330)
                        .take(30)
                        .map(|e| (&e.role, e.x1, e.cx, e.cy, e.title.chars().count()))
                        .collect();
                    eprintln!("SAFARI header geometry {header:?}");
                }
            }
            ensure!(
                start.elapsed() < Duration::from_secs(4),
                "no unique AX site search target"
            );
            tokio::time::sleep(Duration::from_millis(130)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn speculation_is_limited_to_public_instructions_and_expires_on_changes() {
        let settings = Settings::default();
        let good = "用 Safari 打开厂商官网看看最近发布了哪些新产品";
        assert!(may_prepare(&settings, good));
        let client = ResponsesClient::new(
            "https://example.org",
            doudive_config::SecretKey::new("local"),
        )
        .unwrap();
        let mut idea = Suggestion {
            caption: good.to_owned(),
            started: Instant::now(),
            credentials: client.credential_epoch(),
            task: Default::default(),
        };
        assert!(idea.matches(&client, &settings, &format!("{good}。")));
        assert!(!idea.matches(&client, &settings, &format!("{good}，只看价格")));
        assert!(!idea.matches(
            &client,
            &Settings {
                require_wake_word: true,
                ..settings.clone()
            },
            good
        ));
        assert!(!idea.matches(
            &client,
            &Settings {
                operating_mode: OperatingMode::Guide,
                ..settings.clone()
            },
            good
        ));
        assert!(!may_prepare(
            &settings,
            "在官网输入用户邮箱看看个人中心的订单"
        ));
        assert!(!may_prepare(&settings, "我先接个电话"));
        idea.started -= Duration::from_secs(2);
        assert!(!idea.matches(&client, &settings, good));
    }
    #[test]
    fn showing_a_list_is_not_the_end_of_a_followup() {
        assert!(viewing_releases("打开官网看看近期发布的模型"));
        assert!(viewing_releases(
            "打开 Safari，然后打开火山引擎官方看看发布了什么新模型"
        ));
        for goal in [
            "打开 Safari，然后打开火山引擎官方看看发布了什么新模型，然后点击第一条",
            "打开 Safari，然后打开官网看看最近发布的模型，再打开详情",
            "官网最近发布了多少种",
            "看看最新发布，然后复制到表格",
            "只看最近发布的付费版",
            "帮我总结近期更新",
            "去官网查最近发布的价格，告诉我",
        ] {
            assert!(!viewing_releases(goal), "{goal}");
        }
        let list = "alpha-v1.2\n新上线\nalpha-v1.2\n新上线\nbeta-25\nreleased\nother-1\n已停用";
        assert_eq!(release_rows(list), 2);
        assert_eq!(release_rows("新上线\n其他内容\n新发布\n产品简介"), 0);
    }

    #[test]
    fn preserve_only_the_subject_in_the_users_request() {
        let query = |s: &str| doudive_ark::responses::PublicPlan {
            query: s.into(),
            url: "https://example.org".into(),
            browser: "Safari".into(),
            document: "发布公告".into(),
        };
        assert_eq!(
            document_heading("看看最近发布的新镜头", &query("光学 新镜头 发布公告")),
            "镜头发布公告"
        );
        assert_eq!(
            document_heading("官网最近上线了哪些固件", &query("电器 固件 发布公告")),
            "固件发布公告"
        );
        for q in [
            "电器 电脑 发布公告",
            "电器 固件 驱动 发布公告",
            "自动化 电脑 下载",
        ] {
            assert_eq!(
                document_heading("官网最近上线了哪些固件", &query(q)),
                "发布公告"
            );
        }
    }

    #[test]
    fn allow_only_close_document_headings() {
        assert_eq!(
            aligned_heading("看看最近更新的智能手表", "专业运动智能手表更新日志"),
            "智能手表更新日志"
        );
        assert_eq!(
            aligned_heading("查看最新工业相机", "工业相机发布公告"),
            "工业相机发布公告"
        );
        assert_eq!(
            aligned_heading("查看最新相机", "其他固件更新日志"),
            "其他固件更新日志"
        );
        assert_eq!(
            aligned_heading("看看新债券", "国债券发行公告"),
            "债券发行公告"
        );
        assert_eq!(
            aligned_heading("有什么新机型", "机型发布公告"),
            "机型发布公告"
        );
        assert_eq!(
            aligned_heading("最近发布过什么", "相机发布公告"),
            "相机发布公告"
        );
        assert_eq!(relevance("版本发布记录", "版本发布记录 - 开发者平台"), 100);
        assert!(relevance("软件版本发布记录", "软件发布记录") > 0);
        assert_eq!(relevance("软件发布记录", "软件下线记录"), 0);
        assert_eq!(relevance("产品文档", "产品文档及其他服务"), 0);
        assert_eq!(relevance("Release notes", "Security notice"), 0);
    }
    #[test]
    fn no_unsafe_navigation_or_unrequested_browser() {
        assert!(public_navigation("https://example.org/auth/key", &None).is_none());
        assert!(public_navigation("https://example.org/page?secret=value", &None).is_none());
        assert_eq!(
            requested_browser("用 Safari 看官网", "chrome"),
            Some(Some("Safari".into()))
        );
        assert_eq!(requested_browser("用 Safari 和 Firefox", ""), None);
        assert_eq!(requested_browser("帮忙看官网", "Safari"), None);
    }
}
