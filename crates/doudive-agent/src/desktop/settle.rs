//! Revoke a prediction immediately, coalesce the following render burst,
//! then bind the *next* observation before making a new prediction. No
//! input or old field identity may cross a document boundary.
use super::*;
use doudive_macos_sys::ax::Document;

pub(in crate::orchestrator) enum Recovery {
    Refresh,
    Settled(Binding),
    Pause,
}

pub(in crate::orchestrator) struct Binding {
    window: focus::Surface,
    document: Option<Arc<Document>>,
    pub replaced: bool,
}

impl Binding {
    pub(in crate::orchestrator) fn unchanged(scene: &Scene) -> Option<Self> {
        Some(Self {
            window: scene.surface.clone()?,
            document: Some(scene.controls.as_ref()?.document.clone()?),
            replaced: false,
        })
    }
    pub fn matches(&self, next: &Scene) -> bool {
        next.surface
            .as_ref()
            .is_some_and(|w| self.window.same_window(w))
            && next.controls.as_ref().is_some_and(|s| {
                self.window.identifies(s.app_pid)
                    && match (&self.document, &s.document) {
                        (Some(a), Some(b)) => a.same_page(b),
                        (None, None) => s.web.is_none(),
                        _ => false,
                    }
            })
    }
}

#[derive(Default)]
struct Quiet {
    since: Option<Instant>,
}

impl Quiet {
    fn ready(&mut self, now: Instant, changed: bool) -> bool {
        if changed {
            self.since = Some(now);
        }
        now.saturating_duration_since(*self.since.get_or_insert(now)) >= Duration::from_millis(145)
    }
}

impl Desktop {
    // A burst of native layout changes invalidates a prediction once.
    // Wait only after revocation and never carry an old proposal to a
    // different window, renderer or process.
    async fn settle_native(
        &mut self,
        task: &Execution,
        old: &Scene,
        window: &focus::Surface,
    ) -> Result<Recovery> {
        let binding = Binding {
            window: window.clone(),
            document: None,
            replaced: false,
        };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(850);
        let mut quiet = Quiet::default();
        let mut previous = None::<Arc<Scene>>;
        loop {
            task.check()?;
            let Ok(next) =
                tokio::time::timeout_at(deadline, self.on_change(Duration::from_millis(75), false))
                    .await
            else {
                return Ok(if previous.is_some() {
                    Recovery::Settled(binding)
                } else {
                    Recovery::Pause
                });
            };
            let next = next?;
            if !same_display(&old.frame, &next.frame)
                || next
                    .surface
                    .as_ref()
                    .is_some_and(|w| !window.same_window(w))
            {
                return Ok(Recovery::Pause);
            }
            let Some(now) = next
                .controls
                .as_ref()
                .filter(|s| !s.incomplete && !s.elements.is_empty())
            else {
                previous = None;
                continue;
            };
            if !binding.matches(&next) {
                // A native host can acquire a web document while loading.
                // Re-enter normal observation, with no retained action.
                return Ok(
                    if now.web.is_some()
                        && window.identifies(now.app_pid)
                        && next.surface.as_ref().is_some_and(|w| window.same_window(w))
                    {
                        Recovery::Refresh
                    } else {
                        Recovery::Pause
                    },
                );
            }
            let changed = previous.as_ref().is_none_or(|p| {
                p.controls
                    .as_ref()
                    .is_none_or(|v| revision::compare(v, now).is_some())
                    || visual::new_pixels(&p.frame, &next)
            });
            if quiet.ready(Instant::now(), changed) {
                task.check()?;
                return Ok(Recovery::Settled(binding));
            }
            previous = Some(next);
        }
    }

    pub(in crate::orchestrator) async fn settle_revision(
        &mut self,
        task: &Execution,
        old: &Scene,
        change: revision::Change,
        last: Option<&AgentAction>,
    ) -> Result<Recovery> {
        let mut result = self.settle_once(task, old, change, last).await?;
        // Each pass validates against the original identity. Neither a
        // delayed render nor absence of evidence permits a new destination.
        for delay in [200, 450, 950] {
            if !matches!(result, Recovery::Pause) {
                break;
            }
            task.check()?;
            task.wait_for_screen().await?;
            task.wait_for_input(false).await?;
            tokio::time::sleep(Duration::from_millis(delay)).await;
            self.applied();
            self.retry.store(true, Ordering::Release);
            result = self.settle_once(task, old, change, last).await?;
        }
        Ok(result)
    }

    async fn settle_once(
        &mut self,
        task: &Execution,
        old: &Scene,
        change: revision::Change,
        last: Option<&AgentAction>,
    ) -> Result<Recovery> {
        let mut replaced = change == revision::Change::Replaced;
        let Some((window, snapshot)) = old
            .surface
            .as_ref()
            .zip(old.controls.as_ref())
            .filter(|(w, s)| w.identifies(s.app_pid))
        else {
            return Ok(if replaced {
                Recovery::Pause
            } else {
                Recovery::Refresh
            });
        };
        if snapshot.web.is_none() {
            return if replaced || snapshot.document.is_some() {
                Ok(Recovery::Pause)
            } else {
                self.settle_native(task, old, window).await
            };
        }
        let expected = match last {
            Some(AgentAction::OpenUrl { url, .. }) if task.scope.unrestricted() => {
                doudive_macos_sys::input::validate_url(url).ok()
            }
            _ => None,
        };
        let deadline = tokio::time::Instant::now()
            + Duration::from_millis(if expected.is_some() { 1750 } else { 850 });
        let mut quiet = Quiet::default();
        let mut previous = None::<Arc<Scene>>;
        loop {
            task.check()?;
            let Ok(sample) = tokio::time::timeout_at(deadline, self.next()).await else {
                // A busy page can still be refreshed. It cannot justify
                // taking a different target without a verified landing.
                return Ok(if replaced || previous.is_none() {
                    Recovery::Pause
                } else {
                    Recovery::Refresh
                });
            };
            let sample = sample?;
            if !same_display(&old.frame, &sample.frame)
                || sample
                    .surface
                    .as_ref()
                    .is_some_and(|s| !s.same_source(window))
            {
                return Ok(Recovery::Pause);
            }
            let Some((owner, new)) = sample.surface.as_ref().zip(sample.controls.as_ref()) else {
                continue;
            };
            if !window.same_window(owner) || !owner.identifies(new.app_pid) {
                return Ok(Recovery::Pause);
            }
            let Some(doc) = new.document.as_ref() else {
                continue;
            };
            let same = snapshot.document.as_ref().is_some_and(|d| d.same_page(doc));
            replaced |= !same;
            if replaced {
                // Only a public reload of the same location or the exact
                // expected destination of our own OpenUrl can be adopted.
                let known = match expected.as_ref() {
                    Some(url) => doc.matches_public_navigation(url),
                    None => snapshot
                        .document
                        .as_ref()
                        .is_some_and(|d| d.same_public_location(doc)),
                };
                if !task.scope.unrestricted()
                    || !known
                    || new.web.as_ref().is_none_or(|p| p.in_dialog)
                {
                    return Ok(Recovery::Pause);
                }
            }
            let changed = previous
                .as_ref()
                .and_then(|v| v.controls.as_ref())
                .is_none_or(|p| revision::compare(p, new).is_some());
            let ready = quiet.ready(Instant::now(), changed);
            if ready
                || (!changed
                    && tokio::time::Instant::now() + Duration::from_millis(110) >= deadline)
            {
                let current = owner.clone();
                let page = doc.clone();
                if tokio::task::spawn_blocking(move || current.current() && page.is_current())
                    .await?
                {
                    task.check()?;
                    return Ok(Recovery::Settled(Binding {
                        window: owner.clone(),
                        document: Some(doc.clone()),
                        replaced,
                    }));
                }
            }
            previous = Some(sample);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_render_burst_consumes_one_retry_after_it_stops() {
        let mut quiet = Quiet::default();
        let t = Instant::now();
        for ms in [0, 110, 200, 310, 450] {
            assert!(!quiet.ready(t + Duration::from_millis(ms), true));
        }
        assert!(!quiet.ready(t + Duration::from_millis(540), false));
        assert!(quiet.ready(t + Duration::from_millis(610), false));
    }
}
