//! Wait for live evidence of the requested public site in the same
//! observer used for execution. The controller consumes the view only
//! after admission. Missing browser state must never release a desktop
//! planner into the previous window.
use super::*;

/// Pin a running native process before requesting a switch. A second
/// application with the same display name cannot supply its receipt.
pub(in crate::orchestrator) fn launch_pid(name: &str) -> Option<i32> {
    let canonical = bridge::system_app_name(name);
    bridge::running_native_pid(canonical.as_deref().unwrap_or(name))
}

fn matches_target(s: &AxSnapshot, name: &str, prior: Option<i32>) -> bool {
    prior.is_none_or(|pid| pid == s.app_pid) && names_app(s, name)
}

/// A localized display name and the installed bundle name may differ.
/// A name is only evidence together with the frontmost PID and window.
pub(in crate::orchestrator) fn names_app(s: &AxSnapshot, name: &str) -> bool {
    s.app_pid > 0
        && !name.is_empty()
        && (s.app_name.eq_ignore_ascii_case(name)
            || doudive_macos_sys::input::app_bundle_named(s.app_pid, name)
            || bridge::system_app_name(name).is_some_and(|canonical| {
                !canonical.eq_ignore_ascii_case(name)
                    && doudive_macos_sys::input::app_bundle_named(s.app_pid, &canonical)
            }))
}

impl Desktop {
    /// Opening an app is asynchronous. Do not send the old window, or a
    /// different foreground app, to the planner as the result of that open.
    pub(in crate::orchestrator) async fn arrive_app(
        &mut self,
        task: &Execution,
        name: &str,
        prior: Option<i32>,
    ) -> Result<Option<focus::Surface>> {
        let started = Instant::now();
        let mut end = tokio::time::Instant::now() + Duration::from_secs(15);
        while tokio::time::Instant::now() < end {
            let quiet = Duration::from_millis(if started.elapsed() < Duration::from_millis(4500) {
                95
            } else {
                480
            });
            let Some(view) = self.until(&mut end, quiet).await? else {
                break;
            };
            task.check()?;
            let Some((owner, s)) = view.surface.as_ref().zip(view.controls.as_ref()) else {
                continue;
            };
            if !owner.identifies(s.app_pid) || !matches_target(s, name, prior) || !owner.current() {
                continue;
            }
            let goal = task.active_task.lock().goal.clone().unwrap_or_default();
            let origin = owner.clone().requested_app(name, &goal);
            task.observation.lock().take();
            task.bind_surface(Some(origin.clone()))?;
            return Ok(Some(origin));
        }
        task.check()?;
        Ok(None)
    }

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
            task.bind_surface(Some(surface.clone()))?;
            task.watch.observe(&scene, &task.interrupt);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_receipt_rejects_same_title_from_a_different_process() {
        let mut s: AxSnapshot = serde_json::from_value(serde_json::json!({
            "app_name":"Nimbus","app_pid":123,"elements":[],"elapsed_ms":1.
        }))
        .unwrap();
        assert!(matches_target(&s, "Nimbus", Some(123)));
        assert!(matches_target(&s, "Nimbus", None));
        assert!(!matches_target(&s, "Nimbus", Some(124)));
        s.app_pid = 0;
        assert!(!matches_target(&s, "Nimbus", None));
    }
}
