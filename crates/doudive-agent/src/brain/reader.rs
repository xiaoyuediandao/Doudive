use super::*;
use doudive_macos_sys::input::validate_url;

impl Page {
    pub(super) fn extract(&self, text: &str) -> Option<Extract> {
        let (text, label) = if let Some(source) = self.original {
            let evidence = briefing::evidence::evidence(source, text)?;
            (
                evidence.text,
                format!("{} · {}", self.label, evidence.period),
            )
        } else {
            let t = text
                .split_whitespace()
                .take(1000)
                .collect::<Vec<_>>()
                .join(" ");
            if t.chars().count() < 48 || policy::sensitive(&t) || t.contains('@') {
                return None;
            }
            (t.chars().take(2100).collect(), self.label.clone())
        };
        Some(Extract {
            label,
            address: self.address.clone(),
            text,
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
            let call = research::navigation(&page.address, browser, page.original.is_some())
                .context("公开地址未通过检查")?;
            self.visit_public(&call, goal, settings).await?;
            desktop.applied();
        }
        let mut seen = None;
        let mut verified = false;
        let mut landed = None::<focus::Surface>;
        let mut article = None;
        let end =
            tokio::time::Instant::now() + Duration::from_millis(if issue { 5100 } else { 1800 });
        while tokio::time::Instant::now() < end {
            self.check()?;
            let Ok(Ok(view)) =
                tokio::time::timeout_at(end, desktop.on_change(Duration::from_millis(95), true))
                    .await
            else {
                break;
            };
            // A busy renderer may expose only the address bar between two
            // good samples. Wait through that gap, but never let the earlier
            // receipt certify an unreadable or positively different target.
            verified = false;
            let Some((window, snapshot)) = view.surface.as_ref().zip(view.controls.as_ref()) else {
                continue;
            };
            if !window.identifies(snapshot.app_pid) {
                continue;
            }
            if landed.as_ref().is_some_and(|w| !w.same_window(window)) {
                return self
                    .pause_for_page("已离开刚才的浏览器窗口，已保留进度")
                    .map(|_| (false, None));
            }
            if policy::handoff(snapshot) {
                self.private.store(true, Ordering::Release);
                return self
                    .pause_for_page("请先完成页面上的验证，再说或输入「继续」")
                    .map(|_| (false, None));
            }
            let Some((doc, web)) = snapshot.document.as_ref().zip(snapshot.web.as_ref()) else {
                continue;
            };
            if web.origin.is_empty() || snapshot.elements.len() < 2 {
                continue;
            }
            if !doc.public_view(&site) || !doc.matches_public_navigation(&url) || web.in_dialog {
                if landed.is_some() {
                    return self
                        .pause_for_page("页面已离开核实过的地址或出现弹窗，已保留进度")
                        .map(|_| (false, None));
                }
                continue;
            }
            let browser = browser.clone();
            let site = site.clone();
            let current = window.clone();
            let document = doc.clone();
            let address = url.clone();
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
                let text = document.public_page_text(&address, &site);
                (document.is_current() && current.current()).then_some(text)
            })
            .await?;
            if let Some(text) = result {
                self.check()?;
                landed.get_or_insert_with(|| window.clone());
                self.bind_surface(Some(window.clone()))?;
                // No previous document or control may be adopted for input.
                self.observation.lock().take();
                verified = true;
                if let Some(e) = page.extract(&text) {
                    article = Some(e);
                    break;
                }
                if seen.get_or_insert_with(Instant::now).elapsed() >= Duration::from_millis(1350) {
                    break;
                }
            }
        }
        Ok((verified, article))
    }
}
