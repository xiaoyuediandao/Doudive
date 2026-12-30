//! Prefer the complete rendered grid. The only automatic page change is
//! a single guarded press of its verified pager. OCR never selects a target.
mod list;
use super::{grid, Collected, Grid, Page};
use crate::live_runner::{LiveConfirmGate, WriteDispatchContext};
use crate::orchestrator::DoudiveRuntime;
use crate::task_ledger::{CheckStage, WriteDecision};
use anyhow::{ensure, Context, Result};
use doudive_bridge as bridge;
use doudive_config::{CursorMode, OperatingMode};
use doudive_macos_sys::{
    ax::{Document, JdAdvance, JdPager},
    AxSnapshot, InputController,
};
use doudive_vision::{luma_diff_ratio, DisplayGeometry, RawFrame};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

enum Destination<'a> {
    Search { term: &'a str, pages: u8 },
    Next(&'a Collected),
}

#[derive(Clone)]
pub(super) struct Scan {
    rt: Arc<DoudiveRuntime>,
    ctx: WriteDispatchContext,
    barge: Arc<AtomicBool>,
    pub doc: Arc<Document>,
    epoch: u64,
    bounds: [i32; 4],
    geom: DisplayGeometry,
    general: bool,
}

impl Scan {
    pub fn bind(
        rt: Arc<DoudiveRuntime>,
        gate: &LiveConfirmGate,
        observed: &AxSnapshot,
        epoch: u64,
        home: Option<bool>,
    ) -> Result<Self> {
        let ctx = gate.dispatch_ctx.clone().context("缺少本次执行许可")?;
        let barge = gate.barge_abort.clone().context("无法响应语音暂停")?;
        let doc = observed
            .document
            .clone()
            .filter(|d| match home {
                Some(true) => d.is_jd_home(),
                Some(false) => d.is_jd_search(),
                None => d.can_read_list(),
            })
            .context("请定位到已核实的网页")?;
        let bounds = observed
            .web
            .as_ref()
            .filter(|w| !w.in_dialog)
            .context("请先处理网页弹窗")?
            .bounds;
        let [l, t, r, b] = bounds;
        ensure!(
            l >= 0
                && r <= 1000
                && t >= 0
                && b <= 1000
                && r - l >= 220
                && b - t >= 220
                && Some(observed.app_pid) == ctx.ticket.expected_pid,
            "搜索结果视口或进程不匹配"
        );
        let geom = rt.frames.latest().context("画面采集已停止")?.geometry;
        Ok(Self {
            rt,
            ctx,
            barge,
            doc,
            epoch,
            bounds,
            geom,
            general: home.is_none(),
        })
    }

    fn check(&self, stage: CheckStage) -> Result<()> {
        let ctx = &self.ctx;
        ensure!(
            !self.barge.load(Ordering::Acquire) && !self.rt.user_speaking.load(Ordering::Acquire),
            "SPEECH_FREEZE_ACTIVE: 正在接收新指令"
        );
        ensure!(
            ctx.interrupt.is_owner_active(&ctx.owner_token)
                && ctx.interrupt.takeover_epoch() == ctx.ticket.takeover_epoch,
            "HUMAN_TAKEOVER: 用户已接管"
        );
        let pid = bridge::frontmost_app_info().map(|(p, _)| p);
        let window = bridge::frontmost_window_id();
        ensure!(
            pid.is_some()
                && pid == ctx.ticket.expected_pid
                && window.is_some()
                && window == ctx.ticket.expected_window_id
                && self
                    .rt
                    .frames
                    .latest()
                    .is_some_and(|f| f.geometry == self.geom)
                && self.epoch == ctx.ledger.share_epoch()
                && if self.general {
                    self.doc.list_tab()
                } else {
                    self.doc.original_tab()
                },
            "SCENE_CHANGED: 已离开原网页"
        );
        let settings = self.rt.settings.read();
        ensure!(
            settings.enable_ax_tree
                && settings.enable_document_edits
                && settings.operating_mode == OperatingMode::Live,
            "已关闭页面读取或文件写入"
        );
        drop(settings);
        ensure!(
            ctx.ledger
                .authorize_write_full(&ctx.ticket, stage, pid, window, &ctx.owner_token)?
                == WriteDecision::Proceed,
            "当前导出已完成"
        );
        Ok(())
    }

    fn read(&self, first: bool) -> Result<(Arc<RawFrame>, Grid)> {
        self.check(CheckStage::AfterWait)?;
        let (pid, app) = bridge::frontmost_app_info().context("无法确认前台浏览器")?;
        let ax = self.rt.live_ax.isolated_read().capture_frontmost_bounded(
            Some(pid),
            Some(&app),
            self.geom,
            480,
            400,
        );
        ensure!(
            ax.app_pid == pid
                && ax.document.as_ref().is_some_and(|d| self.doc.same_page(d))
                && ax
                    .web
                    .as_ref()
                    .is_some_and(|w| !w.in_dialog && w.bounds == self.bounds)
                && !ax.elements.iter().any(|e| e.value == "[secure]"),
            "SCENE_CHANGED: 网页切换、位置变化或出现对话框"
        );
        let frame = self.rt.frames.latest().context("未收到当前画面")?;
        let aspect = f64::from(frame.width) / f64::from(frame.height);
        let mut grid = grid::from_ax(&ax, aspect);
        ensure!(!grid.blocked, "网页正在请求登录或验证");
        // Avoid sending or retaining the dense AX tree or recognized lines.
        // Vision is only used if the accessible page is missing evidence.
        let capped = ax
            .elements
            .iter()
            .filter(|e| e.role == "AXStaticText")
            .count()
            >= 168;
        if ax.incomplete
            || ax.elapsed_ms >= 380.0
            || capped
            || !grid.missing.is_empty()
            || grid.cards.is_empty()
            || (first && grid.page.is_none())
            || grid.cards.iter().any(|c| c.item.shop == "未读到")
        {
            ensure!(
                !bridge::screen_has_sensitive_window(),
                "敏感窗口遮挡，无法补读商品"
            );
            let mut lines =
                bridge::product_text(&frame, self.bounds).context("商品区域无法识别")?;
            super::labels::review(&frame, self.bounds, &mut lines);
            grid.supplement(grid::from_pixels(&lines, self.bounds, aspect));
        }
        self.check(CheckStage::AfterWait)?;
        Ok((frame, grid))
    }

    fn wheel(&self, frame: &RawFrame, distance: Option<i64>) -> Result<()> {
        let [l, t, r, b] = self.bounds;
        let (x, y) = self.geom.norm_to_logical(
            f64::from(l) + f64::from(r - l) * 0.53,
            f64::from(t) + f64::from(b - t) * 0.62,
        );
        let amount = distance.map_or_else(
            || {
                (self.geom.logical_height * f64::from(b - t) / 1000. * 0.55).clamp(90., 1000.)
                    as i64
            },
            |d| (d + 240).clamp(240, 1080),
        );
        self.check(CheckStage::BeforeCommit)?;
        let ctx = &self.ctx;
        let permit = ctx
            .interrupt
            .input_flag_for_epoch(&ctx.owner_token, true, ctx.ticket.takeover_epoch)
            .context("HUMAN_TAKEOVER: 无滚动许可")?;
        let cursor: Option<doudive_macos_sys::CursorSyncFn> = match ctx.cursor_mode {
            CursorMode::Secondary => Some(Arc::new(|x, y| bridge::overlay_move_cursor(x, y, true))),
            CursorMode::System => None,
        };
        let input = InputController::new(permit, cursor)
            .with_extra_abort(Some(self.barge.clone()))
            .with_policy_abort(ctx.ticket.input_revoked.clone());
        let _pass = bridge::PillPassThrough::acquire();
        let speed = self.rt.settings.read().action_speed;
        input.scroll_if((x, y), "down", amount, speed, || {
            self.doc.jd_grid_hit(x, y)
                && self.check(CheckStage::FinalCommit).is_ok()
                && self.still_visible(frame)
        })
    }

    fn still_visible(&self, frame: &RawFrame) -> bool {
        // Allow an animated badge or a hover affordance, never another grid.
        self.rt.frames.latest().is_some_and(|now| {
            now.geometry == frame.geometry && luma_diff_ratio(&frame.luma_sig, &now.luma_sig) < 0.06
        })
    }

    async fn observe(
        &self,
        first: bool,
        interrupted: &impl Fn() -> bool,
    ) -> Result<(Arc<RawFrame>, Grid)> {
        // Vision is synchronous and may compile a model on first use.
        // A detached observer is read-only and has its own AX handle map.
        // Input and publication always stay in the cancellable caller.
        let reader = self.clone();
        let mut work = tokio::task::spawn_blocking(move || reader.read(first));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            tokio::select! {
                result=&mut work=>return result?,
                _=tokio::time::sleep(Duration::from_millis(50))=>{
                    ensure!(!self.barge.load(Ordering::Acquire) && !self.rt.user_speaking.load(Ordering::Acquire),
                        "SPEECH_FREEZE_ACTIVE: 已暂停采集");
                    ensure!(!interrupted() && !self.ctx.owner_token.load(Ordering::Acquire)
                        && self.ctx.interrupt.takeover_epoch()==self.ctx.ticket.takeover_epoch,
                        "INTERRUPTED_BY_USER");
                    ensure!(Instant::now()<deadline, "本机文字识别超时，未滚动或保存本屏");
                }
            }
        }
    }

    fn cancelled(&self) -> bool {
        self.ctx.owner_token.load(Ordering::Acquire)
            || self.barge.load(Ordering::Acquire)
            || self.rt.user_speaking.load(Ordering::Acquire)
            || self.ctx.interrupt.takeover_epoch() != self.ctx.ticket.takeover_epoch
    }

    async fn structured(&self) -> Result<Option<(Collected, JdPager)>> {
        let scan = self.clone();
        tokio::task::spawn_blocking(move || {
            scan.check(CheckStage::AfterWait)?;
            let start = Instant::now();
            let Some(snapshot) = scan.doc.jd_grid(|| scan.cancelled())? else {
                return Ok(None);
            };
            let data = super::structured::collect(snapshot.page, &snapshot.elements)?;
            scan.check(CheckStage::AfterWait)?;
            let n = data.number;
            let rows = data.items.len();
            bridge::append_log(&format!(
                "[PERF] 京东第 {n} 页 · 当前 {rows} 条 · 整页读取 {}ms",
                start.elapsed().as_millis()
            ));
            Ok(Some((data, snapshot.pager)))
        })
        .await?
    }

    fn reveal_footer(&self, pager: &JdPager, interrupted: &impl Fn() -> bool) -> Result<bool> {
        self.check(CheckStage::BeforeCommit)?;
        let ctx = &self.ctx;
        let permit = ctx
            .interrupt
            .input_flag_for_epoch(&ctx.owner_token, true, ctx.ticket.takeover_epoch)
            .context("HUMAN_TAKEOVER: 已取消滚动")?;
        pager.reveal(&self.doc, || {
            !interrupted()
                && self.check(CheckStage::FinalCommit).is_ok()
                && !permit.load(Ordering::Acquire)
        })
    }

    // The same grid can initially contain both a valid pager and just
    // half its products. Reveal the actual pager, follow it if it moves,
    // and re-read the settled grid. Do not stitch two partial snapshots.
    async fn complete(
        &self,
        mut page: Collected,
        mut pager: JdPager,
        interrupted: &impl Fn() -> bool,
    ) -> Result<(Collected, JdPager)> {
        let started = Instant::now();
        let initial = page.items.len();
        let mut direct = true;
        let mut at_end = None;
        let mut attempts = 0;
        loop {
            ensure!(
                !interrupted() && !self.cancelled(),
                "STALE_INTENT: 已停止读取"
            );
            ensure!(
                started.elapsed() < Duration::from_secs(6) && attempts < 12,
                "未能确认商品已全部加载，已停止导出"
            );
            let distance = pager
                .distance_to_view(&self.doc)
                .context("无法核对页尾位置")?;
            let n = page.number;
            if distance == 0 {
                let end = at_end.get_or_insert_with(Instant::now);
                if !pager.provisional()
                    && (initial < page.items.len() || end.elapsed() >= Duration::from_millis(150))
                {
                    let rows = page.items.len();
                    bridge::append_log(&format!(
                        "[ACT] 已核实京东第 {n} 页 · {initial} → {rows} 件 · 加载及复核 {}ms",
                        started.elapsed().as_millis()
                    ));
                    return Ok((page, pager));
                }
            } else {
                at_end = None;
                bridge::set_status(
                    bridge::PillStatusCode::Executing,
                    &format!("核对第 {n} 页 · 已读 {} 件", page.items.len()),
                );
                let mut revealed = false;
                if direct {
                    revealed = self.reveal_footer(&pager, interrupted)?;
                    direct = revealed;
                }
                if !revealed {
                    self.check(CheckStage::BeforeCommit)?;
                    let scan = self.clone();
                    let frame = self.rt.frames.latest().context("画面采集已停止")?;
                    tokio::task::spawn_blocking(move || scan.wheel(&frame, Some(distance)))
                        .await??;
                }
            }
            attempts += 1;
            if pager.provisional() && (direct || distance == 0) {
                // Wait on the actual layout change instead of submitting a
                // second scan to the model or timing a fixed page load.
                let until = Instant::now() + Duration::from_millis(1100);
                while Instant::now() < until {
                    tokio::time::sleep(Duration::from_millis(65)).await;
                    ensure!(
                        !interrupted() && !self.cancelled(),
                        "STALE_INTENT: 已停止读取"
                    );
                    match pager.distance_to_view(&self.doc) {
                        Some(0..=60) => continue,
                        Some(_) if direct && pager.still_current(&self.doc) => {
                            // The same live pager moved below the viewport.
                            // Follow it now, then take one complete snapshot
                            // at rest instead of reading a moving grid twice.
                            bridge::append_log(&format!(
                                "[PERF] 京东第 {n} 页 · 页尾下移 · 等待加载 {}ms",
                                started.elapsed().as_millis()
                            ));
                            direct = self.reveal_footer(&pager, interrupted)?;
                            if direct {
                                tokio::time::sleep(Duration::from_millis(90)).await;
                            }
                        }
                        _ => {}
                    }
                    break;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(if distance == 0 { 155 } else { 90 }))
                    .await;
            }
            ensure!(!interrupted(), "STALE_INTENT: 已收到新指令");
            if pager.provisional() {
                bridge::append_log(&format!(
                    "[PERF] 京东第 {n} 页 · 复查分批加载 · {}ms",
                    started.elapsed().as_millis()
                ));
            }
            // During lazy load WebKit can remove both the toolbar and
            // photos, even after we already saw a valid first batch.
            // Wait in place. Never reissue a scroll or press to recover
            // a temporarily empty accessibility tree.
            let mut misses = 0u64;
            let (new, proof) = loop {
                ensure!(
                    !interrupted() && !self.cancelled(),
                    "STALE_INTENT: 已停止读取"
                );
                let result = self.structured().await;
                match result {
                    Ok(Some(data)) => break data,
                    Err(e)
                        if !retryable(&e) || (misses > 0 && e.to_string().starts_with("第 ")) =>
                    {
                        return Err(e)
                    }
                    Err(_) | Ok(None) => {}
                }
                misses += 1;
                ensure!(
                    misses <= 7 && started.elapsed() < Duration::from_secs(5),
                    "京东列表未完整加载，已停止导出"
                );
                if misses == 1 {
                    bridge::append_log("[PERF] 京东正在重建商品列表，原地等待完整内容");
                }
                tokio::time::sleep(Duration::from_millis((misses * 100).min(400))).await;
            };
            ensure!(
                new.number == n && new.total == page.total && new.items.len() >= page.items.len(),
                "加载过程中页码或商品列表已变化"
            );
            if new.items.len() != page.items.len() {
                at_end = None
            }
            if distance != 0
                && proof
                    .distance_to_view(&self.doc)
                    .is_some_and(|d| d >= distance)
                && new.items.len() == page.items.len()
            {
                direct = false;
            }
            page = new;
            pager = proof;
        }
    }

    pub async fn collect(
        &self,
        expected: Option<(u16, u16)>,
        pages: u8,
        from_first: bool,
        interrupted: impl Fn() -> bool,
    ) -> Result<(Collected, Option<JdPager>)> {
        for attempt in 0..2 {
            ensure!(
                !interrupted() && !self.cancelled(),
                "STALE_INTENT: 已收到新指令"
            );
            match self.structured().await {
                Ok(Some((data, pager))) => {
                    ensure!(
                        expected.is_none_or(|n| n == (data.number, data.total)),
                        "请核对翻页结果"
                    );
                    ensure!(
                        !from_first || expected.is_some() || data.number == 1,
                        "用户要求前两页，请定位到第 1 页"
                    );
                    ensure!(
                        pages == 1 || expected.is_some() || data.number < data.total,
                        "已到最后一页，无法导出下一页"
                    );
                    let (data, pager) = self.complete(data, pager, &interrupted).await?;
                    return Ok((data, Some(pager)));
                }
                Ok(None) if attempt == 1 => break,
                Err(e)
                    if attempt == 1
                        || self.cancelled()
                        || !(retryable(&e) || e.to_string() == "请先处理网页弹窗或登录提示") =>
                {
                    return Err(e)
                }
                _ => tokio::time::sleep(Duration::from_millis(160)).await,
            }
        }
        let data = self
            .collect_visible(expected, pages, from_first, interrupted)
            .await?;
        Ok((data, None))
    }

    pub async fn search(
        &self,
        term: &str,
        pages: u8,
        interrupted: &impl Fn() -> bool,
    ) -> Result<(Self, Collected, JdPager)> {
        ensure!(
            self.doc.is_jd_home()
                && bridge::frontmost_bundle_id().as_deref() == Some("com.apple.Safari"),
            "请定位到 Safari 的京东首页"
        );
        let mut destination = url::Url::parse("https://search.jd.com/Search")?;
        destination
            .query_pairs_mut()
            .append_pair("keyword", term)
            .append_pair("enc", "utf-8");
        self.check(CheckStage::BeforeCommit)?;
        let ctx = &self.ctx;
        let permit = ctx
            .interrupt
            .input_flag_for_epoch(&ctx.owner_token, false, ctx.ticket.takeover_epoch)
            .context("HUMAN_TAKEOVER: 已取消搜索")?;
        let input = InputController::new(permit, None)
            .with_extra_abort(Some(self.barge.clone()))
            .with_policy_abort(ctx.ticket.input_revoked.clone());
        ensure!(!interrupted(), "STALE_INTENT: 已停止搜索");
        self.check(CheckStage::FinalCommit)?;
        let timer = Instant::now();
        bridge::set_status(bridge::PillStatusCode::Executing, "正在京东搜索商品");
        bridge::append_log("[ACT] 在 Safari 打开用户指定的京东搜索结果");
        input.open_url(destination.as_str(), Some("Safari"))?;
        self.await_page(timer, Destination::Search { term, pages }, interrupted)
            .await
    }

    pub async fn next_page(
        &self,
        pager: JdPager,
        first: &Collected,
        interrupted: impl Fn() -> bool,
    ) -> Result<(Self, Collected, JdPager)> {
        self.check(CheckStage::BeforeCommit)?;
        let ctx = &self.ctx;
        let permit = ctx
            .interrupt
            .input_flag_for_epoch(&ctx.owner_token, true, ctx.ticket.takeover_epoch)
            .context("HUMAN_TAKEOVER: 已取消翻页")?;
        let timer = Instant::now();
        let authorized = || {
            !interrupted()
                && self.check(CheckStage::FinalCommit).is_ok()
                && !permit.load(Ordering::Acquire)
        };
        if pager.advance(&self.doc, authorized)? == JdAdvance::StaleBeforePress {
            // WebKit can replace the footer after appending cards. One
            // local read is safe only if no press was ever attempted and
            // the complete first page, tab and user intent still agree.
            ensure!(authorized(), "SCENE_CHANGED: 已取消翻页");
            let (fresh, proof) = self.structured().await?.context("无法核实新分页栏")?;
            first.verify_refresh(&fresh)?;
            ensure!(
                !proof.provisional() && proof.distance_to_view(&self.doc) == Some(0),
                "页面仍在加载，已取消翻页"
            );
            self.check(CheckStage::BeforeCommit)?;
            bridge::append_log("[PERF] 京东分页栏已更新，已在本机复核同页全部商品");
            ensure!(
                proof.advance(&self.doc, authorized)? == JdAdvance::Pressed,
                "分页栏再次变化，已取消翻页"
            );
        }
        bridge::set_status(bridge::PillStatusCode::Executing, "等待京东加载下一页");
        self.await_page(timer, Destination::Next(first), &interrupted)
            .await
    }

    async fn await_page(
        &self,
        timer: Instant,
        destination: Destination<'_>,
        interrupted: &impl Fn() -> bool,
    ) -> Result<(Self, Collected, JdPager)> {
        let label = match destination {
            Destination::Search { .. } => "搜索",
            Destination::Next(_) => "翻页",
        };
        let mut issue = String::from("暂未读到目标页");
        for attempt in 0..14 {
            if timer.elapsed() >= Duration::from_secs(7) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(if attempt == 0 { 120 } else { 170 })).await;
            ensure!(
                !interrupted() && !self.cancelled(),
                "STALE_INTENT: 已停止读取"
            );
            let scan = self.clone();
            let observed = tokio::task::spawn_blocking(move || {
                let (pid, app) = bridge::frontmost_app_info().context("前台浏览器已改变")?;
                ensure!(
                    Some(pid) == scan.ctx.ticket.expected_pid
                        && bridge::frontmost_window_id() == scan.ctx.ticket.expected_window_id,
                    "SCENE_CHANGED: 已离开原浏览器"
                );
                let ax = scan.rt.live_ax.isolated_read().capture_frontmost_bounded(
                    Some(pid),
                    Some(&app),
                    scan.geom,
                    64,
                    200,
                );
                ensure!(
                    !ax.web.as_ref().is_some_and(|w| w.in_dialog)
                        && !ax.elements.iter().any(|x| x.value == "[secure]"),
                    "请先处理京东登录或验证提示"
                );
                Ok::<_, anyhow::Error>(ax)
            })
            .await??;
            let (Some(doc), Some(web)) = (observed.document, &observed.web) else {
                continue;
            };
            match destination {
                Destination::Search { term, .. } => {
                    if doc.is_jd_home() {
                        continue;
                    }
                    ensure!(
                        doc.jd_keyword_matches(term),
                        "未能核对京东搜索词，请先确认登录或验证提示"
                    );
                }
                Destination::Next(_) => ensure!(
                    self.doc.same_jd_search(&doc),
                    "京东搜索词、窗口或筛选条件已改变"
                ),
            }
            let next = Self {
                doc,
                bounds: web.bounds,
                ..self.clone()
            };
            let wait = timer.elapsed().as_millis();
            match next.structured().await {
                Ok(Some((data, proof))) => {
                    match destination {
                        Destination::Search { pages, .. } => {
                            ensure!(
                                data.number == 1 && data.total >= pages.into(),
                                "未到达所需的京东搜索首页"
                            );
                        }
                        Destination::Next(first) => {
                            if data.number == first.number {
                                continue;
                            }
                            ensure!(
                                data.number == first.number + 1 && data.total == first.total,
                                "京东页码不连续"
                            );
                            if let Err(e) = first.verify_next(&data) {
                                issue = e.to_string();
                                continue;
                            }
                        }
                    }
                    bridge::append_log(&format!(
                        "[PERF] 京东{label}等待 {wait}ms · 观察 {} 次",
                        attempt + 1
                    ));
                    let (data, proof) = next.complete(data, proof, interrupted).await?;
                    return Ok((next, data, proof));
                }
                Ok(None) => {}
                Err(e)
                    if retryable(&e)
                        || (attempt < 4 && e.to_string() == "请先处理网页弹窗或登录提示") =>
                {
                    issue = e.to_string()
                }
                Err(e) => return Err(e),
            }
        }
        anyhow::bail!("已尝试{label}，{issue}，未保存不完整数据")
    }

    async fn collect_visible(
        &self,
        expected: Option<(u16, u16)>,
        pages: u8,
        from_first: bool,
        interrupted: impl Fn() -> bool,
    ) -> Result<Collected> {
        let start = Instant::now();
        let mut page = Page::default();
        for index in 0..24 {
            ensure!(!interrupted(), "STALE_INTENT: 已收到新指令");
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "采集超时，尚未核实页尾"
            );
            let (mut frame, mut grid) = self.observe(index == 0, &interrupted).await?;
            if !grid.blocked
                && (!self.still_visible(&frame)
                    || !grid.missing.is_empty()
                    || (grid.cards.is_empty() && !grid.footer)
                    || (index == 0 && grid.page.is_none()))
            {
                // Late prices / lazy-loaded cards get one fresh read at
                // the same position. Never advance through a blank view.
                self.rt
                    .frames
                    .wait_for_settle(&frame.luma_sig, 120, 120, 420)
                    .await
                    .context("画面采集已停止")?;
                (frame, grid) = self.observe(index == 0, &interrupted).await?;
            }
            ensure!(!grid.blocked, "请先处理京东登录或验证提示");
            ensure!(
                self.still_visible(&frame),
                "商品列表在读取时发生变化，请等待加载完毕"
            );
            ensure!(
                !grid.cards.is_empty() || grid.footer || (index == 0 && grid.page.is_some()),
                "本屏没有读到完整商品，已暂停以免跳过整行"
            );
            if index == 0 {
                let n = grid.page.context("请先定位到页首并等待京东结果页码加载")?;
                if let Some(next) = expected {
                    ensure!(
                        n == next,
                        "尚未到达同一搜索的第 {} 页，请核对翻页结果",
                        next.0
                    );
                } else {
                    ensure!(!from_first || n.0 == 1, "用户要求前两页，请先定位到第 1 页");
                    ensure!(pages == 1 || n.0 < n.1, "已到最后一页，无法导出下一页");
                }
            }
            page.add(grid)?;
            let n = page.number.context("缺少当前页码")?.0;
            bridge::set_status(
                bridge::PillStatusCode::Executing,
                &format!("整理京东商品 · 第 {n} 页 · {} 条", page.len()),
            );
            if page.footer {
                bridge::append_log(&format!(
                    "[ACT] 京东第 {n} 页 · {} 条 · {} 屏 · {}ms",
                    page.len(),
                    index + 1,
                    start.elapsed().as_millis()
                ));
                return page.finish();
            }
            ensure!(!interrupted(), "STALE_INTENT: 已收到新指令");
            let scroll = self.clone();
            let before = frame.clone();
            tokio::task::spawn_blocking(move || scroll.wheel(&before, None)).await??;
            let settled = self
                .rt
                .frames
                .wait_for_settle(&frame.luma_sig, 100, 100, 850)
                .await
                .context("画面采集已停止")?;
            ensure!(!settled.stalled, "页面未滚动，未核实页尾，尚未导出");
        }
        anyhow::bail!("未找到分页栏，已停止滚动")
    }

    pub async fn save(
        self,
        rows: Vec<super::Product>,
        pager: Option<JdPager>,
        spoken_keyword: Option<String>,
    ) -> Result<String> {
        tokio::task::spawn_blocking(move || {
            self.check(CheckStage::BeforeCommit)?;
            let start = Instant::now();
            let date = doudive_macos_sys::local_date();
            let goal = self.ctx.ledger.current_goal();
            let subject = spoken_keyword
                .as_deref()
                .or_else(|| super::search_term(&goal))
                .filter(|s| self.doc.jd_keyword_matches(s));
            let path = doudive_documents::products::publish(&rows, &date, subject, || {
                self.check(CheckStage::FinalCommit).is_err()
                    || pager.as_ref().is_some_and(|p| !p.still_current(&self.doc))
            })?;
            self.ctx
                .ledger
                .observe_export_source(&self.ctx.ticket, &self.doc, subject);
            bridge::append_log(&format!(
                "[PERF] 京东写入并回读 {} 条 · {}ms",
                rows.len(),
                start.elapsed().as_millis()
            ));
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let reviews = rows
                .iter()
                .filter(|r| r.note.contains("待核") || r.note.contains("省略"))
                .count();
            let absent = rows.iter().filter(|r| r.sales == "未显示").count();
            let pages = rows
                .first()
                .zip(rows.last())
                .map_or(String::new(), |(a, b)| {
                    if a.page == b.page {
                        format!("第 {} 页", a.page)
                    } else {
                        format!("第 {}、{} 页", a.page, b.page)
                    }
                });
            let mut message = format!(
                "已保存到「下载/{file}」并回读核验。{pages}共 {} 条商品。",
                rows.len()
            );
            if absent > 0 {
                message.push_str(&format!("{absent} 条未显示销量。"))
            }
            if reviews > 0 {
                message.push_str(&format!("{reviews} 条有省略或待核字段。"))
            }
            Ok(message)
        })
        .await?
    }
}

fn retryable(error: &anyhow::Error) -> bool {
    let reason = error.to_string();
    [
        "正在刷新",
        "尚未加载",
        "加载不全",
        "商品列表已更新",
        "京东页码已变化",
        "第 ",
    ]
    .iter()
    .any(|t| reason.contains(t))
}
