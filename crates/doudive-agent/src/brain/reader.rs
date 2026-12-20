use super::*;
use doudive_macos_sys::input::validate_url;

impl Page {
    pub(super) fn notice(&self, e: briefing::evidence::Evidence) -> Option<Extract> {
        if self.original != Some(e.source) || e.source.address != self.address {
            return None;
        }
        Some(Extract {
            survey: Default::default(),
            hits: Vec::new(),
            label: format!("{} · {}", self.label, e.period),
            address: self.address.clone(),
            models: e.source.models(&e.text),
            text: e.text,
        })
    }

    pub(super) fn extract(&self, text: &str) -> Option<Extract> {
        if let Some(source) = self.original {
            return self.notice(briefing::evidence::evidence(source, text)?);
        }
        // Skip lines containing addresses or handles rather than
        // invalidating an entire document for a package@version example.
        let t = text
            .lines()
            .filter(|line| !line.contains('@'))
            .flat_map(str::split_whitespace)
            .take(1000)
            .collect::<Vec<_>>()
            .join(" ");
        if t.chars().count() < 48 || policy::sensitive(&t) || t.contains('@') {
            return None;
        }
        Some(Extract {
            survey: Default::default(),
            hits: Vec::new(),
            label: self.label.clone(),
            address: self.address.clone(),
            models: Vec::new(),
            text: t.chars().take(2100).collect(),
        })
    }
}

impl Execution {
    pub(super) async fn inspect_page(
        &self,
        desktop: &mut desktop::Desktop,
        page: &Page,
        browser: &Option<String>,
        settings: &Settings,
        goal: &str,
        issue: bool,
    ) -> Result<(bool, Option<Extract>)> {
        self.check()?;
        let url = validate_url(&page.address)?;
        ensure!(
            url.scheme() == "https" && doudive_macos_sys::ax::public_route(&url),
            "无效的公开地址"
        );
        let host = url.domain().context("缺少公开域名")?;
        let site = host.strip_prefix("www.").unwrap_or(host).to_owned();
        if issue {
            let call = if page.query.is_some() {
                search::navigation(goal, page, browser)
            } else {
                research::navigation(&page.address, browser, page.original.is_some())
            }
            .context("公开地址未通过检查")?;
            self.visit_public(&call, goal, settings).await?;
            desktop.applied();
        }
        let searching = page.query.is_some();
        let mut seen = None::<Instant>;
        let mut verified = false;
        let mut problem = "未观察到浏览器窗口";
        let mut landed = None::<focus::Surface>;
        let mut article = None;
        let mut end = tokio::time::Instant::now()
            + Duration::from_millis(if searching && issue {
                10200
            } else if issue {
                5100
            } else {
                2600
            });
        while tokio::time::Instant::now() < end {
            self.check()?;
            let Some(view) = desktop.until(&mut end, Duration::from_millis(95)).await? else {
                break;
            };
            // A busy renderer may expose only the address bar between two
            // good samples. Wait through that gap, but never let the earlier
            // receipt certify an unreadable or positively different target.
            verified = false;
            let Some((window, snapshot)) = view.surface.as_ref().zip(view.controls.as_ref()) else {
                continue;
            };
            problem = "前台进程与原窗口不一致";
            if !window.identifies(snapshot.app_pid) {
                continue;
            }
            if landed.as_ref().is_some_and(|w| !w.same_window(window)) {
                return self
                    .pause_for_page("已离开刚才的浏览器窗口，已保留进度")
                    .map(|_| (false, None));
            }
            if policy::handoff(snapshot) {
                if !snapshot
                    .document
                    .as_ref()
                    .is_some_and(|d| d.belongs_to(&site))
                    || !research::correct_app(
                        browser.as_deref(),
                        bridge::frontmost_bundle_id().as_deref(),
                    )
                {
                    continue;
                }
                self.await_handback(desktop, &view, true).await?;
                end = tokio::time::Instant::now() + Duration::from_secs(6);
                continue;
            }
            problem = "浏览器尚未提供可读取的文档";
            let Some((doc, web)) = snapshot.document.as_ref().zip(snapshot.web.as_ref()) else {
                continue;
            };
            if web.origin.is_empty() || snapshot.elements.len() < 2 {
                continue;
            }
            let matches = if searching {
                doc.matches_search(&url)
            } else {
                doc.matches_public_navigation(&url)
            };
            problem = "当前页面地址、搜索词或对话框状态不匹配";
            if !doc.public_view(&site) || !matches || web.in_dialog {
                if landed.is_some() {
                    return self
                        .pause_for_page("页面已离开核实过的地址或出现弹窗，已保留进度")
                        .map(|_| (false, None));
                }
                continue;
            }
            problem = "原浏览器或页面不在前台";
            let browser = browser.clone();
            let site = site.clone();
            let current = window.clone();
            let document = doc.clone();
            let address = url.clone();
            let neighbours = seen.is_some_and(|s| s.elapsed() >= Duration::from_millis(950));
            let result = tokio::task::spawn_blocking(move || {
                if !current.current()
                    || !research::correct_app(
                        browser.as_deref(),
                        bridge::frontmost_bundle_id().as_deref(),
                    )
                    || !document.is_current()
                {
                    return None;
                }
                let text = if searching && neighbours {
                    document.search_surroundings(&address)
                } else if searching {
                    document.search_results(&address)
                } else {
                    (document.public_page_text(&address, &site), Vec::new())
                };
                (document.is_current() && current.current()).then_some(text)
            })
            .await?;
            if let Some((text, links)) = result {
                self.check()?;
                landed.get_or_insert_with(|| window.clone());
                self.bind_surface(Some(window.clone()))?;
                self.watch.observe(&view, &self.interrupt);
                // No previous document or control may be adopted for input.
                self.observation.lock().take();
                verified = true;
                let extract = if searching {
                    search::extract(page, &text, &links)
                } else {
                    page.extract(&text)
                };
                if let Some(e) = extract {
                    if searching {
                        bridge::append_log(&format!(
                            "当前页面首批读取 {} 条带链接的结果",
                            e.hits.len()
                        ));
                    }
                    article = Some(e);
                    break;
                }
                if seen.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(if searching { 5900 } else { 1350 })
                {
                    break;
                }
            }
        }
        if !verified && !issue {
            bridge::append_log(&format!("原页核对 · {problem}"));
        }
        Ok((verified, article))
    }
}
