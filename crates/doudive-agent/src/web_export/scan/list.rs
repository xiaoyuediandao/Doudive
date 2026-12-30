//! One bounded read, a stabilization check, at most one substantiated
//! "next" press and a single local commit. No data rows enter the prompt.
use super::*;
use crate::web_export::{
    extract,
    plan::{Plan, Shop},
    Scope,
};
use doudive_ark::types::WebListKind as Kind;
use doudive_documents::products::{publish_web, WebRows};
use doudive_macos_sys::ax::ListPager;

struct Batch {
    rows: WebRows,
    page: Option<u16>,
    total: Option<u16>,
    pager: Option<ListPager>,
}
enum Landing<'a> {
    Current,
    Results(Shop, &'a str),
    Next(&'a ListPager, &'a Batch),
}
impl Scan {
    async fn observe_list(&self) -> Result<Option<Self>> {
        let scan = self.clone();
        tokio::task::spawn_blocking(move || {
            let (pid, app) = bridge::frontmost_app_info().context("已离开浏览器")?;
            ensure!(
                Some(pid) == scan.ctx.ticket.expected_pid
                    && bridge::frontmost_window_id() == scan.ctx.ticket.expected_window_id,
                "SCENE_CHANGED: 已切换窗口"
            );
            let ax = scan.rt.live_ax.isolated_read().capture_frontmost_bounded(
                Some(pid),
                Some(&app),
                scan.geom,
                18,
                140,
            );
            ensure!(
                !ax.web.as_ref().is_some_and(|w| w.in_dialog)
                    && !ax.elements.iter().any(|v| v.value == "[secure]"),
                "请先处理网页登录、验证或弹窗"
            );
            let (Some(doc), Some(web)) = (ax.document, ax.web) else {
                return Ok(None);
            };
            ensure!(
                scan.doc.same_list_window(&doc),
                "SCENE_CHANGED: 已切换浏览器窗口"
            );
            Ok(Some(Self {
                doc,
                bounds: web.bounds,
                ..scan
            }))
        })
        .await?
    }
    async fn one_batch(&self, kind: Kind) -> Result<Batch> {
        let scan = self.clone();
        tokio::task::spawn_blocking(move || {
            scan.check(CheckStage::AfterWait)?;
            let start = Instant::now();
            let page = scan.doc.list_page(|| scan.cancelled())?;
            let t = start.elapsed();
            let rows = extract::read(&page, kind)?;
            let t2 = start.elapsed();
            scan.check(CheckStage::AfterWait)?;
            bridge::append_log(&format!(
                "[PERF] 网页批读 · {} 节点 · {} 行 · 布局 {}ms · 提取 {}ms",
                page.nodes.len(),
                rows.len(),
                t.as_millis(),
                (t2 - t).as_millis()
            ));
            Ok(Batch {
                rows,
                page: page.page,
                total: page.total,
                pager: page.next,
            })
        })
        .await?
    }

    async fn stable(
        &self,
        kind: Kind,
        landing: Landing<'_>,
        interrupted: &impl Fn() -> bool,
    ) -> Result<(Self, Batch)> {
        let start = Instant::now();
        let mut issue = "网页还没有加载完成".to_string();
        let mut last: Option<(Self, Batch)> = None;
        let current = matches!(landing, Landing::Current);
        let mut skipped = 0;
        for step in 0..26 {
            if start.elapsed() > Duration::from_secs(if current { 4 } else { 9 }) {
                break;
            }
            if step != 0 || !current {
                let delay = if last.is_some() {
                    72
                } else if step < 3 {
                    85
                } else {
                    155
                };
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            ensure!(!interrupted(), "STALE_INTENT: 已停止网页读取");
            ensure!(
                self.ctx.interrupt.takeover_epoch() == self.ctx.ticket.takeover_epoch,
                "HUMAN_TAKEOVER: 读取前用户已接管"
            );
            ensure!(!self.cancelled(), "INTERRUPTED_BY_USER");
            if let Landing::Next(proof, _) = landing {
                if last.is_none()
                    && step < 6
                    && bridge::frontmost_app_info().map(|(pid, _)| pid)
                        == self.ctx.ticket.expected_pid
                    && bridge::frontmost_window_id() == self.ctx.ticket.expected_window_id
                    && proof.still_on_previous_page(&self.doc)
                {
                    skipped += 1;
                    continue;
                }
            }
            let scan = if current {
                self.clone()
            } else {
                // The second confirming read can reuse the exact document
                // handle. Still check the active tab, grant and PID before
                // and after each walk. Never reuse rows across a navigation.
                let scan = if let Some((prior, _)) = &last {
                    prior.clone()
                } else if let Some(live) = self.observe_list().await? {
                    live
                } else {
                    continue;
                };
                let doc = &scan.doc;
                match landing {
                    Landing::Results(site, word) => {
                        if Shop::home(doc).is_some() || !doc.can_read_list() && step < 2 {
                            continue;
                        }
                        ensure!(
                            site.results(doc, Some(word)),
                            "搜索页的商城或关键词与指令不一致，请确认登录或验证提示"
                        );
                    }
                    Landing::Next(proof, _) => {
                        if !proof.permits_landing(&self.doc, doc) {
                            if doc.same_page(&self.doc) {
                                continue;
                            }
                            anyhow::bail!("翻页后来源、搜索词、页码或筛选条件已改变");
                        }
                        if last.is_none() && step < 6 && proof.content_still_present(doc) {
                            skipped += 1;
                            continue;
                        }
                    }
                    Landing::Current => unreachable!(),
                }
                scan
            };
            let batch = match scan.one_batch(kind).await {
                Ok(batch) => batch,
                Err(e) => {
                    issue = e.to_string();
                    if issue.contains("已切换")
                        || issue.contains("来源")
                        || issue.contains("验证")
                        || issue.contains("弹窗")
                        || issue.contains("超限")
                        || issue.contains("登录")
                        || issue.contains("上限")
                        || issue.contains("权限")
                        || issue.contains("停止")
                        || issue.contains("TAKEOVER")
                        || issue.contains("INTERRUPTED")
                        || issue.contains("STALE_INTENT")
                        || current && issue.contains("SCENE_CHANGED")
                    {
                        return Err(e);
                    }
                    last = None;
                    if current && step >= 3 {
                        break;
                    }
                    continue;
                }
            };
            match landing {
                Landing::Next(_, a) => {
                    if batch.page != a.page.and_then(|v| v.checked_add(1))
                        || a.total.zip(batch.total).is_some_and(|(p, q)| p != q)
                    {
                        issue = "下一页的页码还未核实".into();
                        last = None;
                        continue;
                    }
                    // A single-page app can publish a new URL and page
                    // number before replacing the old grid.
                    if let Err(e) = extract::check_next(&a.rows, &batch.rows) {
                        issue = e.to_string();
                        last = None;
                        continue;
                    }
                }
                Landing::Results(..) if batch.page.is_some_and(|v| v != 1) => {
                    issue = "搜索结果尚未回到第一页".into();
                    last = None;
                    continue;
                }
                _ => {}
            }
            if let Some((prior, old)) = last.as_ref() {
                if prior.doc.same_page(&scan.doc)
                    && old.page == batch.page
                    && old.total == batch.total
                    && old.rows == batch.rows
                    && old.pager.is_some() == batch.pager.is_some()
                {
                    ensure!(
                        !interrupted() && !scan.cancelled(),
                        "STALE_INTENT: 已取消导表"
                    );
                    bridge::append_log(&format!(
                        "[PERF] 网页{}复核 · {} 行 · {}ms · 跳过旧页 {skipped} 次",
                        match landing {
                            Landing::Current => "本页",
                            Landing::Results(..) => "搜索后",
                            Landing::Next(..) => "翻页后",
                        },
                        batch.rows.len(),
                        start.elapsed().as_millis()
                    ));
                    return Ok((scan, batch));
                }
                issue = "页面仍在更新，尚未连续两次读取到相同记录".into();
            }
            last = Some((scan, batch));
        }
        anyhow::bail!("{issue}")
    }

    fn begin_search(&self, site: Shop, word: &str, interrupted: &impl Fn() -> bool) -> Result<()> {
        ensure!(
            Shop::home(&self.doc) == Some(site)
                && bridge::frontmost_bundle_id().as_deref() == Some("com.apple.Safari"),
            "未处于指定商城首页"
        );
        let destination = site.url(word).context("没有明确的商品搜索词")?;
        self.check(CheckStage::BeforeCommit)?;
        let ctx = &self.ctx;
        let permit = ctx
            .interrupt
            .input_flag_for_epoch(&ctx.owner_token, false, ctx.ticket.takeover_epoch)
            .context("HUMAN_TAKEOVER: 已取消搜索")?;
        let input = InputController::new(permit, None)
            .with_extra_abort(Some(self.barge.clone()))
            .with_policy_abort(ctx.ticket.input_revoked.clone());
        ensure!(!interrupted(), "STALE_INTENT: 已取消搜索");
        self.check(CheckStage::FinalCommit)?;
        bridge::set_status(bridge::PillStatusCode::Executing, "正在搜索商品");
        input.open_url(destination.as_str(), Some("Safari"))
    }
    fn forward(&self, pager: &mut ListPager, interrupted: &impl Fn() -> bool) -> Result<()> {
        self.check(CheckStage::BeforeCommit)?;
        let ctx = &self.ctx;
        let permit = ctx
            .interrupt
            .input_flag_for_epoch(&ctx.owner_token, true, ctx.ticket.takeover_epoch)
            .context("HUMAN_TAKEOVER: 已取消翻页")?;
        pager.advance(&self.doc, || {
            !interrupted()
                && self.check(CheckStage::FinalCommit).is_ok()
                && !permit.load(Ordering::Acquire)
        })
    }

    pub(in crate::web_export) async fn export_list(
        &self,
        plan: &Plan,
        scope: Scope,
        kind: Kind,
        pages: u8,
        spoken: Option<&str>,
        interrupted: &impl Fn() -> bool,
    ) -> Result<String> {
        let goal = self.ctx.ledger.current_goal();
        ensure!(
            plan.layout.is_none_or(|l| l == kind) && scope.permits(pages) && !interrupted(),
            "网页类型、页数或指令已变化"
        );
        if plan.spoken {
            ensure!(
                scope == Scope::Spoken && Scope::requested(&goal, true) == Some(scope),
                "请按当前语音要求重新核实导出范围"
            );
        } else {
            ensure!(
                spoken.is_none()
                    && Scope::requested(&goal, false) == Some(scope)
                    && Plan::offer(&self.doc, &goal, scope).as_ref() == Some(plan),
                "导出指令已变化"
            );
        }
        let subject = spoken.or(plan.keyword.as_deref());
        let timer = Instant::now();
        let landing = if let Some((site, word)) = plan.home.zip(subject) {
            ensure!(kind == Kind::Products, "只能从商城首页搜索商品");
            self.begin_search(site, word, interrupted)?;
            Landing::Results(site, word)
        } else {
            ensure!(spoken.is_none(), "不允许从当前网页自动搜索");
            Landing::Current
        };
        bridge::set_status(bridge::PillStatusCode::Executing, "正在批量读取网页");
        let (mut scan, mut batch) = self.stable(kind, landing, interrupted).await?;
        let first = batch.page;
        ensure!(
            scope != Scope::FirstTwo || first == Some(1),
            "请先定位到第 1 页"
        );
        if pages == 2 {
            let mut proof = batch
                .pager
                .take()
                .context("没有唯一可验证的下一页，未生成单页残表")?;
            ensure!(
                first.is_some_and(|v| batch.total.is_none_or(|total| v < total)),
                "没有核实相邻页码"
            );
            bridge::set_status(
                bridge::PillStatusCode::Executing,
                &format!("已读 {} 条，正在核对下一页", batch.rows.len()),
            );
            scan.forward(&mut proof, interrupted)?;
            let (next, second) = scan
                .stable(kind, Landing::Next(&proof, &batch), interrupted)
                .await?;
            scan = next;
            batch.rows = extract::combine(batch.rows, second.rows)?;
            batch.pager = second.pager;
        }
        ensure!(
            !interrupted() && !scan.cancelled(),
            "STALE_INTENT: 已取消保存"
        );
        let keyword = subject.map(str::to_owned);
        let market = [Shop::Market, Shop::Mall]
            .into_iter()
            .find(|site| site.results(&scan.doc, None));
        let subject = match (market, subject) {
            (Some(site), Some(query)) => Some(format!("{} · {query}", site.name())),
            (Some(site), None) => Some(site.name().into()),
            (_, word) => word.map(str::to_owned),
        };
        bridge::set_status(bridge::PillStatusCode::Executing, "正在写入并回读 Excel");
        tokio::task::spawn_blocking(move || {
            scan.check(CheckStage::BeforeCommit)?;
            let save = Instant::now();
            let source = scan.doc.list_host().context("缺少网页来源")?;
            let path = publish_web(
                &batch.rows,
                &doudive_macos_sys::local_date(),
                source,
                subject.as_deref(),
                || {
                    scan.check(CheckStage::FinalCommit).is_err()
                        || batch.pager.as_ref().is_some_and(|p| !p.current(&scan.doc))
                },
            )?;
            scan.ctx
                .ledger
                .observe_export_source(&scan.ctx.ticket, &scan.doc, keyword.as_deref());
            let n = batch.rows.len();
            bridge::append_log(&format!(
                "[PERF] 网页批读写入并回读 {n} 行 · {}ms · 导出共 {}ms",
                save.elapsed().as_millis(),
                timer.elapsed().as_millis()
            ));
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let range = match first {
                Some(v) if pages == 2 => format!("第 {v}、{} 页", v + 1),
                Some(v) => format!("第 {v} 页"),
                None => "当前页".to_owned(),
            };
            let mut receipt =
                format!("已保存到「下载/{file}」并回读核验。{range}已加载的 {n} 条记录。");
            if let WebRows::Products { rows, .. } = &batch.rows {
                let absent = rows.iter().filter(|v| v.sales == "未显示").count();
                let shops = rows.iter().filter(|v| v.shop == "未显示").count();
                if absent > 0 {
                    receipt.push_str(&format!("{absent} 条未显示销量。"))
                }
                if shops > 0 {
                    receipt.push_str(&format!("{shops} 条未显示店名。"))
                }
            }
            Ok(receipt)
        })
        .await?
    }
}
