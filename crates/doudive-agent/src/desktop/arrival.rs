//! Wait for live evidence of the requested public site in the same
//! observer used for execution. The controller consumes the view only
//! after admission. Missing browser state must never release a desktop
//! planner into the previous window.
use super::*;

impl Desktop {
    pub(in crate::orchestrator) async fn arrive(
        &mut self,
        task: &Execution,
        before: &RawFrame,
        site: &str,
        browser: Option<&str>,
        direct: Option<&str>,
    ) -> Result<()> {
        let mut updates = self.subscribe();
        let mut seen = 0;
        let since = Instant::now();
        let mut switched = false;
        while since.elapsed() < Duration::from_millis(5900) {
            task.check()?;
            let wait = updates.wait_for(|candidate| {
                candidate.as_ref().is_some_and(|s| {
                    s.number > seen && s.began >= self.barrier && s.ready.elapsed() <= MAX_AGE
                })
            });
            let scene = match tokio::time::timeout(Duration::from_millis(135), wait).await {
                Ok(result) => result
                    .context("浏览器观察已中断")?
                    .clone()
                    .context("未收到窗口画面")?,
                Err(_) => {
                    self.request.notify_one();
                    continue;
                }
            };
            seen = scene.number;
            ensure!(
                scene.frame.geometry == before.geometry,
                "显示器已变化，未继续操作"
            );
            switched |= scene.frame.seq != before.seq
                && doudive_vision::luma_diff_ratio(&before.luma_sig, &scene.frame.luma_sig) > 0.006;
            if !switched || since.elapsed() < Duration::from_millis(110) {
                continue;
            }
            let Some((surface, snapshot)) = scene.surface.as_ref().zip(scene.controls.as_ref())
            else {
                continue;
            };
            let Some((doc, page)) = snapshot.document.as_ref().zip(snapshot.web.as_ref()) else {
                continue;
            };
            if !doc.public_view(site)
                || page.origin.is_empty()
                || snapshot.elements.len() < 4
                || !surface.identifies(snapshot.app_pid)
                || direct.is_some_and(|target| {
                    doc.public_document_address(site).as_deref() != Some(target)
                })
            {
                continue;
            }
            // Automated WebKit checks use an isolated, network-restricted
            // renderer. The signed harness checks the browser argument.
            #[cfg(feature = "desktop-check")]
            let browser = if task
                .fixture_pid
                .lock()
                .is_some_and(|pid| pid == snapshot.app_pid)
                && task.fixture_navigation.lock().is_some()
            {
                None
            } else {
                browser
            };
            let browser = browser.map(str::to_owned);
            let window = surface.clone();
            let page = doc.clone();
            let current = tokio::task::spawn_blocking(move || {
                window.current()
                    && research::correct_app(
                        browser.as_deref(),
                        bridge::frontmost_bundle_id().as_deref(),
                    )
                    && page.is_current()
            })
            .await?;
            if !current {
                continue;
            }
            task.check()?;
            self.opening = Some(prime::Opening::from_landing(surface.clone(), doc.clone()));
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "SITE arrival observations={seen} ms={} direct={}",
                since.elapsed().as_millis(),
                direct.is_some()
            );
            return Ok(());
        }
        anyhow::bail!("未能核实指定浏览器和官网页面，已停止操作")
    }
}
