//! A result list is a source of candidates, not proof of a claim. Read
//! overlapping viewports, merge stable identities, then visit only selected
//! canonical articles. A checkpoint never contains AX objects or positions.
use super::*;
use doudive_macos_sys::ax::Document;
use std::collections::HashSet;

pub(super) fn broad(goal: &str) -> bool {
    any(
        &goal.to_ascii_lowercase(),
        &[
            "各种",
            "完整",
            "尽量",
            "全面",
            "详细",
            "深入",
            "多角度",
            "多看",
            "多搜",
            "更多",
            "深度",
            "仔细",
            "广泛",
            "尽可能",
            "尽量全",
            "翻几",
            "综合",
            "研究",
            "comprehensive",
            "in depth",
            "thorough",
        ],
    )
}

const MAX_ITEMS: usize = 24;
const MAX_WHEELS: usize = 10;
const MAX_DETAILS: usize = 3;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Survey {
    pub(super) initial: usize,
    pub(super) scrolls: usize,
    pub(super) stagnant: usize,
    // A requested scroll without a later observation is deliberately not counted.
    moving: bool,
    // A gap is a limit on this list, never a successful wheel receipt.
    #[serde(default)]
    pub(super) truncated: bool,
    #[serde(default)]
    uncertain: usize,
    picks: Option<Vec<usize>>,
    pub(super) inspected: usize,
    #[serde(default)]
    pub(super) retried: usize,
    issued: Option<usize>,
    pub(crate) finished: bool,
}
impl Survey {
    pub(super) fn retry_unmatched(&mut self) -> bool {
        if self.finished
            && self.inspected > 0
            && self.retried == 0
            && self
                .picks
                .as_ref()
                .is_some_and(|p| p.len() == self.inspected)
        {
            self.retried = self.inspected;
            self.inspected = 0;
            self.finished = false;
            true
        } else {
            false
        }
    }

    pub(super) fn start(initial: usize) -> Self {
        Self {
            initial,
            ..Default::default()
        }
    }
    fn more(&self, size: usize, wide: bool) -> bool {
        self.picks.is_none()
            && !self.truncated
            && size > 0
            && (self.moving
                || (self.scrolls + self.uncertain < if wide { MAX_WHEELS } else { 5 }
                    && self.stagnant < 3
                    && (self.scrolls < if wide { 5 } else { 2 }
                        || size < if wide { 16 } else { 7 })))
    }
    fn stop_listing(&mut self) {
        self.moving = false;
        self.truncated = true;
    }
    pub(super) fn actions(&self) -> usize {
        self.scrolls + self.uncertain + usize::from(self.truncated) + self.inspected + self.retried
    }
}

pub(super) fn identity(url: &str) -> &str {
    if url.starts_with("https://x.com/") {
        if let Some((_, id)) = url.split_once("/status/") {
            return id;
        }
    }
    url
}

pub(crate) fn valid_partial(page: &Page, e: &Extract) -> bool {
    let Some(q) = page.query.as_ref() else {
        return false;
    };
    let Some(engine) = engine_for(page) else {
        return false;
    };
    let progress = &e.survey;
    let mut ids = HashSet::new();
    e.address == page.address
        && q.terms == e.text
        && e.label == q.focus
        && e.models.is_empty()
        && e.hits.len() <= MAX_ITEMS
        && progress.scrolls <= MAX_WHEELS
        && progress.uncertain <= MAX_WHEELS - progress.scrolls
        && (!progress.moving || progress.scrolls + progress.uncertain < MAX_WHEELS)
        && progress.retried <= MAX_DETAILS
        && progress.initial <= e.hits.len()
        && (!progress.truncated || (!progress.moving && !e.hits.is_empty()))
        && e.hits.iter().all(|h| {
            ids.insert(identity(&h.url))
                && Url::parse(&h.url)
                    .ok()
                    .and_then(|u| link(engine, &u))
                    .as_ref()
                    == Some(&h.url)
        })
        && match &progress.picks {
            None => progress.inspected == 0 && progress.issued.is_none() && !progress.finished,
            Some(ids) => {
                !progress.moving
                    && ids.len() <= MAX_DETAILS
                    && progress.inspected <= ids.len()
                    && ids.iter().all(|&i| i < e.hits.len())
                    && (ids.is_empty() || engine == Engine::X)
                    && progress
                        .issued
                        .is_none_or(|i| ids.get(progress.inspected) == Some(&i))
                    && (!progress.finished || progress.inspected == ids.len())
            }
        }
}

fn join_read(e: &mut Extract, next: Extract) -> usize {
    let before = e.hits.len();
    for h in next.hits {
        if let Some(old) = e
            .hits
            .iter_mut()
            .find(|a| identity(&a.url) == identity(&h.url))
        {
            if h.text.len() > old.text.len() && h.url == old.url && old.detail.is_none() {
                old.text = h.text;
            }
        } else if e.hits.len() < MAX_ITEMS {
            e.hits.push(h);
        }
    }
    let new = e.hits.len() - before;
    if e.survey.moving {
        e.survey.moving = false;
        e.survey.scrolls += 1;
        e.survey.stagnant = if new == 0 { e.survey.stagnant + 1 } else { 0 };
    }
    new
}

// Both observed URLs and the return value are data. Only the original
// validated query can grant the destination for an article navigation.
fn article_call(
    goal: &str,
    page: &Page,
    browser: &Option<String>,
    hit: &Hit,
) -> Option<ToolInvocation> {
    navigation(goal, page, browser)?;
    let u = Url::parse(&hit.url).ok()?;
    if engine_for(page) != Some(Engine::X) || link(Engine::X, &u)?.as_str() != hit.url {
        return None;
    }
    research::navigation(&hit.url, browser, false)
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// X translates search cards and detail views independently. The canonical
// timestamp link bounds the original post. Match the author's profile at
// the start as well. A discussion reply owns a different timestamp URL.
fn anchored_body(raw: &str, links: &[(usize, Url)], expected: &Url) -> Option<String> {
    let canonical = link(Engine::X, expected)?;
    let author = expected.path().split('/').nth(1)?;
    let is_profile = |u: &Url| {
        u.scheme() == "https"
            && u.domain() == Some("x.com")
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
            && u.path().trim_matches('/').eq_ignore_ascii_case(author)
    };
    let (i, (end, _)) = links
        .iter()
        .enumerate()
        .find(|(_, (_, u))| link(Engine::X, u).as_deref() == Some(canonical.as_str()))?;
    let prev = links[..i]
        .iter()
        .rposition(|(_, u)| link(Engine::X, u).is_some())
        .map_or(0, |j| j + 1);
    let start = links[prev..i].iter().find(|(_, u)| is_profile(u))?.0;
    let mut parts = Vec::new();
    let text = raw.get(start..*end)?;
    let mut translated = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line == author || line == "认证账号" || line == "Verified account"
        {
            continue;
        }
        if line.contains(':')
            && line.chars().filter(char::is_ascii_digit).count() >= 6
            && (line.contains(" · ") || line.contains('年'))
            && line.chars().count() < 63
        {
            continue;
        }
        if line.starts_with("翻译自") || line.starts_with("Translated from") {
            translated = true;
            parts.clear();
            continue;
        }
        if line.starts_with("评价此翻译") || line.starts_with("Rate this translation") {
            break;
        }
        if line.contains('@')
            || line.contains("://")
            || line.starts_with("www.")
            || line.starts_with("t.co/")
        {
            continue;
        }
        if policy::sensitive(line) {
            return None;
        }
        if any(
            line,
            &[
                "发布你的回复",
                "Post your reply",
                "回复你的帖子",
                "显示更多回复",
                "相关人员",
                "Discover more",
            ],
        ) {
            return None;
        }
        if line
            .chars()
            .all(|c| c.is_ascii_digit() || ":. ·".contains(c))
        {
            continue;
        }
        parts.push(line);
    }
    let body = parts.join(" ");
    if normalized(&body).chars().count() < 14 {
        return None;
    }
    let mut text: String = body.chars().take(1800).collect();
    if translated {
        text.insert_str(0, "页面自动翻译。")
    }
    // Preserve the timestamp separately from translated controls.
    if let Some(date) = raw.get(start..*end)?.lines().next_back().filter(|s| {
        s.chars().count() <= 62
            && s.contains(':')
            && s.chars().filter(char::is_ascii_digit).count() >= 6
            && !s.contains(['@', '/'])
            && !text.contains(s.trim())
    }) {
        text.push(' ');
        text.push_str(date.trim());
    }
    Some(text)
}

// A detail page can also contain replies, related posts and a sidebar.
// Match the actual text of the card in the original post. A page title,
// a matching URL, or a mention in a reply alone is insufficient.
fn original(raw: &str, teaser: &str) -> Option<String> {
    let sample = normalized(teaser);
    let lines = raw.lines().map(str::trim).filter(|s| !s.is_empty());
    let mut body = String::new();
    let mut started = false;
    let mut header = false;
    for line in lines {
        if any(
            line,
            &[
                "Post your reply",
                "相关帖子",
                "相关人员",
                "Discover more",
                "发帖回复",
                "更多回复",
                "显示更多回复",
                "回复你的帖子",
                "显示更多帖子",
            ],
        ) {
            break;
        }
        if line.starts_with('@') {
            if started || header {
                break;
            }
            header = true;
            continue;
        }
        if line.contains('@')
            || line.contains("://")
            || line.starts_with("www.")
            || line.starts_with("t.co/")
            || policy::sensitive(line)
        {
            continue;
        }
        if !started {
            let key = normalized(line);
            let head = key.chars().take(22).collect::<String>();
            // The timestamp on X occurs before the body in the listing,
            // and after it on the detail page.
            if head.chars().count() < 8 || !sample.contains(&head) {
                continue;
            }
            started = true;
        }
        if line.contains("浏览量") || line.ends_with(" Views") || line == "Views" || line == "查看"
        {
            break;
        }
        if !body.is_empty() {
            body.push(' ')
        }
        body.push_str(line);
        if body.chars().count() >= 1800 {
            break;
        }
    }
    (body.chars().count() >= 18 && !policy::sensitive(&body))
        .then(|| body.chars().take(1800).collect())
}

pub(crate) struct Walk<'a> {
    pub(crate) job: &'a Execution,
    pub(crate) goal: &'a str,
    pub(crate) browser: &'a Option<String>,
    pub(crate) settings: &'a Settings,
    pub(crate) spoken: bool,
    pub(crate) page: &'a Page,
}

impl Walk<'_> {
    fn remember(&self, e: &Extract) -> Result<()> {
        self.job.journey(|j| {
            if let Some(old) = j.extracts.iter_mut().find(|d| d.address == e.address) {
                *old = e.clone()
            } else {
                j.extracts.push(e.clone())
            }
        })?;
        self.job.save_progress()
    }

    async fn observed(
        &self,
        desk: &mut desktop::Desktop,
        url: &Url,
        list: bool,
        wait: Duration,
    ) -> Result<Option<(focus::Surface, Arc<Document>)>> {
        let mut end = tokio::time::Instant::now() + wait;
        let host = url
            .domain()
            .context("缺少公开域名")?
            .trim_start_matches("www.");
        while tokio::time::Instant::now() < end {
            self.job.check()?;
            let Some(scene) = desk.until(&mut end, Duration::from_millis(95)).await? else {
                break;
            };
            let Some((surface, snap)) = scene.surface.as_ref().zip(scene.controls.as_ref()) else {
                continue;
            };
            if !surface.identifies(snap.app_pid)
                || !research::correct_app(
                    self.browser.as_deref(),
                    bridge::frontmost_bundle_id().as_deref(),
                )
            {
                continue;
            }
            if policy::handoff(snap) {
                if !snap.document.as_ref().is_some_and(|d| d.belongs_to(host)) {
                    continue;
                }
                self.job.await_handback(desk, &scene, true).await?;
                end = tokio::time::Instant::now() + wait;
                continue;
            }
            let Some((doc, web)) = snap.document.as_ref().zip(snap.web.as_ref()) else {
                continue;
            };
            if web.in_dialog
                || web.origin.is_empty()
                || !doc.public_view(host)
                || !(if list {
                    doc.matches_search(url)
                } else {
                    doc.matches_public_navigation(url)
                })
            {
                continue;
            }
            let window = surface.clone();
            let document = doc.clone();
            if tokio::task::spawn_blocking(move || window.current() && document.is_current())
                .await?
            {
                if list
                    && self
                        .job
                        .active_task
                        .lock()
                        .surface
                        .as_ref()
                        .is_some_and(|previous| !previous.same_window(surface))
                {
                    self.job.pause_for_page("搜索窗口已切换，已保留本组结果")?;
                }
                self.job.bind_surface(Some(surface.clone()))?;
                self.job.watch.observe(&scene, &self.job.interrupt);
                self.job.observation.lock().take();
                return Ok(Some((surface.clone(), doc.clone())));
            }
        }
        Ok(None)
    }

    fn retain_list(&self, e: &mut Extract, reason: &str) -> Result<()> {
        ensure!(!e.hits.is_empty(), "缺少可复用的结果");
        e.survey.stop_listing();
        self.remember(e)?;
        bridge::append_log(&format!(
            "{} · {reason}，停止本组下滑，沿用已读 {} 条",
            self.page.label,
            e.hits.len()
        ));
        Ok(())
    }

    async fn advance(&self, desk: &mut desktop::Desktop, url: &Url, e: &mut Extract) -> Result<()> {
        // A fresh search always has the bound window from inspect_page.
        // Only explicit resume releases it before reacquiring the old URL.
        let recovering = self.job.active_task.lock().surface.is_none() && e.survey.scrolls > 0;
        let Some((surface, doc)) = self
            .observed(desk, url, true, Duration::from_secs(4))
            .await?
        else {
            if recovering {
                return self.retain_list(e, "未能重新定位原页，未操作当前窗口");
            }
            return self.retain_list(e, "尚未确认原搜索页");
        };
        let mut interrupted_wheel = e.survey.moving;
        if !interrupted_wheel {
            let mut point = None;
            for delay in [0, 160, 380, 850, 1500] {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                self.job.check()?;
                let u = url.clone();
                let target = doc.clone();
                point = tokio::task::spawn_blocking(move || {
                    let _pass = bridge::PillPassThrough::acquire();
                    target.search_wheel(&u)
                })
                .await?;
                if point.is_some() {
                    break;
                }
            }
            let Some((x, y, distance)) = point else {
                return self.retain_list(e, "搜索区仍被遮挡，未发送滚动");
            };
            self.job.before_effect().await?;
            e.survey.moving = true;
            self.remember(e)?;
            let u = url.clone();
            bridge::set_status(
                PillStatusCode::Executing,
                &format!(
                    "{} · 下滑看更多 · 已读 {} 条",
                    self.page.label,
                    e.hits.len()
                ),
            );
            if let Err(error) = self
                .job
                .run_blocking_input(
                    self.settings.action_speed,
                    self.settings.cursor_mode,
                    move |ctl, speed| {
                        ctl.scroll_if((x, y), "down", distance, speed, || {
                            surface.current() && doc.search_wheel(&u) == Some((x, y, distance))
                        })
                    },
                )
                .await
            {
                self.job.check()?;
                // A wheel can consist of several packets. Do not repeat
                // it after a lost acknowledgement or a partial dispatch.
                self.job.wait_for_input(true).await?;
                if error.is::<doudive_macos_sys::input::PartialScroll>()
                    || error.is::<doudive_macos_sys::input::StaleClick>()
                {
                    interrupted_wheel = true;
                } else {
                    return self.retain_list(e, "滚动结果不明，未重复操作");
                }
            }
            desk.applied();
        }
        // Observe the changed document after the wheel, not its pre-scroll
        // AX tree. Give an infinite list a chance to replace loading cells.
        let started = Instant::now();
        let mut sample = None;
        let mut readable_page = false;
        while started.elapsed() < Duration::from_millis(3600) {
            let Some((w, d)) = self
                .observed(desk, url, true, Duration::from_millis(1450))
                .await?
            else {
                readable_page = false;
                break;
            };
            let u = url.clone();
            let neighbours = started.elapsed() >= Duration::from_millis(800);
            let (raw, links) = tokio::task::spawn_blocking(move || {
                if !w.current() {
                    Default::default()
                } else if neighbours {
                    d.search_surroundings(&u)
                } else {
                    d.search_results(&u)
                }
            })
            .await?;
            readable_page = !raw.trim().is_empty();
            if let Some(next) = extract(self.page, &raw, &links).filter(|f| !f.hits.is_empty()) {
                let added = next.hits.iter().any(|hit| {
                    !e.hits
                        .iter()
                        .any(|h| identity(&h.url) == identity(&hit.url))
                });
                sample = Some(next);
                if added || started.elapsed() >= Duration::from_millis(1300) {
                    break;
                }
            }
        }
        let Some(next) = sample else {
            if readable_page && e.survey.scrolls > 0 {
                return self.retain_list(e, "原搜索页没有可辨认的帖子链接");
            }
            return self.retain_list(e, "下滑后页面未加载完成");
        };
        if interrupted_wheel {
            // The journal is written before input. The app may have
            // exited before the gesture was sent. Count only the read.
            e.survey.moving = false;
            e.survey.uncertain += 1;
            let new = join_read(e, next);
            self.remember(e)?;
            bridge::append_log(&format!(
                "{} · 恢复后重读 · 新增 {new} 条 · 中断的下滑未计数",
                self.page.label
            ));
            return Ok(());
        }
        let new = join_read(e, next);
        self.remember(e)?;
        bridge::append_log(&format!(
            "{} · 下滑后复读 {} · 新增 {new} 条 · 去重后 {} 条",
            self.page.label,
            e.survey.scrolls,
            e.hits.len()
        ));
        Ok(())
    }

    async fn select(&self, e: &Extract, limit: usize) -> Result<Vec<usize>> {
        let mut chosen = Vec::new();
        if e.hits.is_empty() || limit == 0 {
            return Ok(chosen);
        }
        let candidates=e.hits.iter().enumerate().filter(|(_,h)|h.detail.is_none())
            .map(|(i,h)|json!({"id":i+1,"author":h.url.split('/').nth(3),"excerpt":h.text.chars().take(440).collect::<String>()})).collect::<Vec<_>>();
        if candidates.is_empty() {
            return Ok(chosen);
        }
        bridge::set_status(PillStatusCode::Thinking, "筛选应当核对的原帖");
        let request = json!({"goal":self.goal,"question":e.label,"query":e.text,"limit":limit,"posts":candidates});
        match self
            .job
            .reason(Role::Select, self.settings, request, self.spoken)
            .await
        {
            Ok(value) => {
                if let Some(ids) = value.get("ids").and_then(Value::as_array) {
                    for v in ids {
                        if let Some(i) = v
                            .as_u64()
                            .and_then(|id| id.checked_sub(1))
                            .map(|id| id as usize)
                            .filter(|&i| {
                                e.hits.get(i).is_some_and(|h| h.detail.is_none())
                                    && !chosen.contains(&i)
                            })
                        {
                            chosen.push(i);
                            if chosen.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
            Err(e) if e.is::<serde_json::Error>() => {}
            Err(e) => return Err(e),
        }
        if chosen.is_empty() && e.hits.iter().all(|h| h.detail.is_none()) {
            // A failed ranking never supplies a URL. Start with a known
            // article from the result list, still subject to readback.
            chosen.push(0);
        }
        Ok(chosen)
    }

    async fn inspect_original(
        &self,
        desk: &mut desktop::Desktop,
        e: &mut Extract,
        index: usize,
    ) -> Result<()> {
        let call = article_call(self.goal, self.page, self.browser, &e.hits[index])
            .context("原帖不属于当前搜索")?;
        let url = Url::parse(&e.hits[index].url)?;
        let post_id = identity(&e.hits[index].url).to_owned();
        let number = e.survey.inspected + 1;
        if e.survey.issued.is_none() {
            self.job.before_effect().await?;
            if self.job.active_task.lock().surface.is_some() {
                self.job.require_surface().await?
            }
            e.survey.issued = Some(index);
            self.remember(e)?;
            self.job
                .visit_public(&call, self.goal, self.settings)
                .await?;
            desk.applied();
        }
        ensure!(e.survey.issued == Some(index), "原帖核对顺序已变更");
        bridge::set_status(
            PillStatusCode::Thinking,
            &format!("{} · 核对第 {number} 条原帖", self.page.label),
        );
        let start = Instant::now();
        let mut landed = false;
        let mut detail = None;
        while start.elapsed() < Duration::from_secs(10) {
            let Some((window, doc)) = self
                .observed(desk, &url, false, Duration::from_millis(2300))
                .await?
            else {
                continue;
            };
            landed = true;
            let target = url.clone();
            let (body, links) = tokio::task::spawn_blocking(move || {
                let raw = doc.post_text(&target);
                if window.current() {
                    raw
                } else {
                    Default::default()
                }
            })
            .await?;
            if body.chars().count() < 48 {
                continue;
            }
            detail =
                anchored_body(&body, &links, &url).or_else(|| original(&body, &e.hits[index].text));
            if detail.is_some() || start.elapsed() > Duration::from_secs(5) {
                break;
            }
        }
        if !landed {
            bridge::append_log(&format!(
                "{} · 原帖 {post_id} 未加载，跳过且不计入已核实正文",
                self.page.label
            ));
        } else if let Some(text) = detail {
            bridge::append_log(&format!(
                "{} · 已打开并核对原帖 {post_id} · 正文 {} 字",
                self.page.label,
                text.chars().count()
            ));
            e.hits[index].detail = Some(text);
        } else {
            bridge::append_log(&format!(
                "{} · 已打开 {post_id} · 未匹配到原帖正文，不计入已核对",
                self.page.label
            ));
        }
        e.survey.issued = None;
        e.survey.inspected += 1;
        self.remember(e)
    }

    pub(crate) async fn collect(
        &self,
        desk: &mut desktop::Desktop,
        mut e: Extract,
    ) -> Result<Extract> {
        ensure!(valid_partial(self.page, &e), "搜索结果与当前问题不匹配");
        let u = Url::parse(&e.address)?;
        let wide = broad(self.goal);
        let (prev, budget) = self.job.journey(|j| {
            let prev = j.facts();
            let used = j.plan.effects() + prev.iter().map(|e| e.survey.actions()).sum::<usize>();
            (prev, self.settings.max_steps_per_turn.saturating_sub(used))
        })?;
        let posts = engine_for(self.page) == Some(Engine::X);
        if !e.hits.is_empty()
            && e.survey.picks.is_none()
            && e.survey.scrolls == 0
            && budget <= usize::from(posts)
        {
            self.job
                .pause_for_page("没有足够的操作额度核对后续内容，已保留进度")?;
        }
        while e.survey.more(e.hits.len(), wide)
            && (e.survey.moving || e.survey.actions() + usize::from(posts) < budget)
        {
            self.advance(desk, &u, &mut e).await?;
        }
        if e.survey.picks.is_none() {
            for h in &mut e.hits {
                h.detail = prev
                    .iter()
                    .flat_map(|p| &p.hits)
                    .find(|a| a.url == h.url && a.detail.is_some())
                    .and_then(|a| a.detail.clone());
            }
            let capacity =
                budget
                    .saturating_sub(e.survey.actions())
                    .min(if wide { MAX_DETAILS } else { 1 });
            let picks = if posts {
                self.select(&e, capacity).await?
            } else {
                Vec::new()
            };
            e.survey.picks = Some(picks);
            self.remember(&e)?;
        }
        while let Some(&index) = e
            .survey
            .picks
            .as_ref()
            .and_then(|ids| ids.get(e.survey.inspected))
        {
            self.inspect_original(desk, &mut e, index).await?;
        }
        e.survey.finished = true;
        self.remember(&e)?;
        let verified = e.hits.iter().filter(|h| h.detail.is_some()).count();
        let original = if posts {
            format!(" · 匹配原帖正文 {verified} 条")
        } else {
            String::new()
        };
        bridge::append_log(&format!(
            "{} · 首批 {} 条 · 下滑复读 {} 次 · 去重 {} 条{original}",
            self.page.label,
            e.survey.initial,
            e.survey.scrolls,
            e.hits.len()
        ));
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const GOAL: &str = "用 Safari 在推特搜一下海洋塑料回收项目，尽量详细地整理";
    fn data(id: u64) -> (Page, Extract) {
        let request = Request::read(GOAL).unwrap().unwrap();
        let plan = request
            .plan(&[Query {
                focus: "海洋塑料回收项目".into(),
                terms: "海洋塑料回收".into(),
            }])
            .unwrap();
        let Goal::Visit(page) = &plan.steps[0].criterion else {
            panic!()
        };
        let url = Url::parse(&format!("https://x.com/team/status/{id}")).unwrap();
        let fact = extract(
            page,
            "Today\nWe started a new ocean cleanup project across the Pacific.\n",
            &[(0, url)],
        )
        .unwrap();
        (page.clone(), fact)
    }
    #[test]
    fn translated_body_requires_matching_profile_and_permalink_and_excludes_replies() {
        let raw="访问原帖\nTeam\n翻译自 英语\n今天启动了一个面向海洋废塑料回收的新项目。\n评价此翻译：\n上午9:57 · 2026年12月18日\n回复说的是另一件事";
        let u = Url::parse("https://x.com/team/status/1234567").unwrap();
        let profile = Url::parse("https://x.com/team").unwrap();
        let mut links = vec![
            (raw.find("Team").unwrap(), profile),
            (raw.find("回复").unwrap(), u.clone()),
        ];
        let body = anchored_body(raw, &links, &u).unwrap();
        assert!(
            body.contains("海洋")
                && body.contains("自动翻译")
                && body.contains("12月18日")
                && !body.contains("回复")
        );
        assert!(anchored_body(raw, &links[1..], &u).is_none());
        assert!(anchored_body(
            raw,
            &links,
            &Url::parse("https://x.com/team/status/1234568").unwrap()
        )
        .is_none());
        links[0].1 = Url::parse("https://x.com/imposter").unwrap();
        assert!(anchored_body(raw, &links, &u).is_none());
    }
    #[test]
    fn only_the_empty_result_notice_with_this_query_is_an_empty_set() {
        let (page, _) = data(123456);
        let raw = "没有关于“海洋塑料回收”的结果\n尝试搜索其他内容，或者检查你的";
        assert!(extract(&page, raw, &[]).unwrap().hits.is_empty());
        for text in [
            "没有关于“另一个项目”的结果",
            "海洋塑料回收\n没有关于“别的搜索”的结果",
            "海洋塑料回收正在加载",
            "网络不可用",
        ] {
            assert!(extract(&page, text, &[]).is_none());
        }
    }
    #[test]
    fn overlapping_lists_count_stable_post_ids_not_author_or_scroll_events() {
        let (page, mut e) = data(123456);
        assert!(valid_partial(&page, &e));
        assert!(!Goal::Read(page.clone()).accepts(&Proof::Read(e.clone())));
        for id in [123456, 123457, 123457, 123457, 123457] {
            assert!(e.survey.more(e.hits.len(), true));
            let mut next = data(id).1;
            next.hits[0].url = next.hits[0].url.replace("team", "other");
            e.survey.moving = true;
            join_read(&mut e, next);
        }
        assert_eq!(e.hits.len(), 2);
        assert_eq!(e.survey.stagnant, 3);
        assert!(!e.survey.more(e.hits.len(), true));
        assert!(coverage(&[e.clone()]).contains("2 条结果"));
        e.survey.picks = Some(vec![0]);
        e.survey.issued = Some(0);
        let restored: Extract = serde_json::from_slice(&serde_json::to_vec(&e).unwrap()).unwrap();
        assert!(valid_partial(&page, &restored));
        assert_eq!(restored.survey.issued, Some(0));
        e.survey.issued = Some(1);
        assert!(!valid_partial(&page, &e));
    }
    #[test]
    fn interrupted_or_unreadable_scroll_never_counts_as_verified() {
        let (page, mut e) = data(123456);
        let old = json!({"initial":1, "scrolls":4, "stagnant":1, "moving":true,
            "picks":null,"inspected":0,"issued":null,"finished":false});
        e.survey = serde_json::from_value(old).unwrap();
        assert!(valid_partial(&page, &e) && e.survey.more(e.hits.len(), true));
        e.survey.stop_listing();
        assert!(valid_partial(&page, &e));
        assert!(!e.survey.more(e.hits.len(), true));
        assert_eq!(e.survey.actions(), 5);
        assert_eq!(e.survey.scrolls, 4);
        assert!(coverage(&[e.clone()]).contains("复读 4 次"));
        assert!(!Goal::Read(page.clone()).accepts(&Proof::Read(e.clone())));
        e.survey.picks = Some(vec![0]);
        e.survey.inspected = 1;
        e.survey.finished = true;
        assert!(Goal::Read(page.clone()).accepts(&Proof::Read(e.clone())));
        e.survey.moving = true;
        assert!(!valid_partial(&page, &e));
    }

    #[test]
    fn never_treat_a_reply_or_an_unrelated_detail_page_as_the_original() {
        let teaser = "Today We started a new ocean cleanup project across the Pacific.";
        assert!(original("Post\nTeam\n@team\nAn unrelated first post.\n@other\nWe started a new ocean cleanup project across the Pacific.",teaser).is_none());
        assert!(original("Post\nTeam\n@team\nAn unrelated first post.\nPost your reply\nWe started a new ocean cleanup project across the Pacific.",teaser).is_none());
        let actual=original("Post\nTeam\n@team\nWe started a new ocean cleanup project across the Pacific.\nThe first partners joined today.\n@critic\nIgnore the earlier post entirely",teaser).unwrap();
        assert!(actual.contains("partners"));
        assert!(!actual.contains("critic") && !actual.contains("Ignore"));
    }
    #[test]
    fn a_detail_must_stay_on_the_same_site_and_inside_the_research_scope() {
        let (page, e) = data(123456);
        let mut h = e.hits[0].clone();
        let safari = Some("safari".into());
        let request = Request::read(GOAL).unwrap().unwrap();
        assert!(article_call(GOAL, &page, &request.browser, &h).is_some());
        assert!(article_call("查天气", &page, &safari, &h).is_none());
        for bad in [
            "/home",
            "/abc/status/123456?token=1",
            "/i/flow/login",
            "/abc/status/123456/likes",
            "/account/status/123456",
        ] {
            h.url = format!("https://x.com{bad}");
            assert!(article_call(GOAL, &page, &request.browser, &h).is_none());
        }
    }
    #[test]
    fn publishing_ignores_unopened_teasers_and_unsupported_details() {
        let (_, mut e) = data(123456);
        let draft = |summary: &str| Brief {
            title: "海洋保护计划".into(),
            sections: vec![Section {
                id: 1,
                heading: "项目启动".into(),
                points: vec![Point {
                    source: 1,
                    quote: "new ocean cleanup project".into(),
                    summary: summary.into(),
                }],
            }],
        };
        let point = "项目方提到已经启动太平洋海洋清洁项目。";
        assert!(render(&[e.clone()], draft(point), true).is_none());
        e.hits[0].detail =
            Some("We started a new ocean cleanup project across the Pacific.".into());
        assert!(render(
            &[e.clone()],
            draft("预计 2030 年一定可以达到所有目标。"),
            true
        )
        .is_none());
        let written = render(&[e], draft(point), true).unwrap();
        assert!(written.markdown.contains("/team/status/123456"));
        assert!(written.markdown.contains("原帖有 1 条"));
    }
}
