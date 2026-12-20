//! The controller waits for *evidence*, not for a capture/sleep cycle.
//!
//! A view transition is normally detected by the producer. A timed nudge
//! handles AX-only changes (e.g. a popover appearing in WebKit's AX tree
//! after its pixels have already settled). It never performs input.
use super::*;

pub(in crate::orchestrator) struct Expectation<'a> {
    pub step: usize,
    pub visit: Option<&'a research::Research>,
    pub web_pid: Option<i32>,
    pub previous: Option<&'a forms::matching::Match>,
    pub progress: Option<handbook::receipt::Progress>,
    pub preview: Option<(&'a forms::confirmation::Evidence, &'a str)>,
    pub program: Option<&'a sequence::Sequence>,
    pub choices: bool,
    pub scan: Option<&'a list::Track>,
    pub selected: Option<&'a forms::option::Choice>,
}

pub(in crate::orchestrator) struct Observed {
    pub view: Arc<Scene>,
    pub excerpt: String,
    pub resampled: bool,
}

// A web page cannot become the address bar or an empty window merely
// because its renderer timed out. A separate native sheet with actual
// controls remains a valid observation.
fn missing_web_content(s: &AxSnapshot, pid: Option<i32>) -> bool {
    pid == Some(s.app_pid)
        && s.web.is_none()
        && (s.elements.is_empty()
            || (s.elements.len() <= 2
                && s.elements.iter().any(|e| {
                    matches!(
                        e.role.as_str(),
                        "AXTextField" | "AXComboBox" | "AXSearchField"
                    ) && grounding::address_name(&e.title)
                })))
}

impl Expectation<'_> {
    fn opening(&self) -> bool {
        self.step == 1 && self.visit.is_some()
    }

    async fn reading(&self, view: &Scene) -> Result<(String, bool)> {
        let Some(visit) = self.visit else {
            return Ok((String::new(), false));
        };
        let Some(s) = view.controls.as_ref() else {
            return Ok((String::new(), false));
        };
        let Some((doc, page)) = s.document.as_ref().zip(s.web.as_ref()) else {
            return Ok((String::new(), self.opening()));
        };
        if !doc.public_view(&visit.site) {
            return Ok((String::new(), self.opening()));
        }
        if research::relevance(&visit.document, &page.title) >= 75 {
            let doc = doc.clone();
            let site = visit.site.clone();
            let text = tokio::task::spawn_blocking(move || doc.current_article(&site)).await?;
            let loading = text.chars().count() < 96;
            return Ok((text, loading));
        }
        Ok((
            String::new(),
            self.opening()
                && (page.origin.is_empty() || grounding::header_search(&view.frame, s).is_none()),
        ))
    }

    fn pending(
        &self,
        s: &AxSnapshot,
        elapsed: Duration,
        attempt: usize,
        loading: bool,
    ) -> Option<(Duration, bool)> {
        let partial = (s.incomplete && attempt == 0 && s.elements.len() <= 64)
            || (s.elements.len() < 4 && s.elapsed_ms >= 115.)
            || (s.web.is_some() && s.elements.len() < 32 && s.elapsed_ms >= 175.);
        // A fast but empty first IPC reply can precede publication of a
        // WebKit accessibility tree. Give that tree one more observation
        // before asking the planner to operate on an unlabelled page.
        let first_empty = self.step == 1
            && attempt == 0
            && s.app_pid > 0
            && (s.elements.is_empty()
                || s.incomplete && s.elements.len() <= 64
                || s.web.is_some() && s.elements.len() < 3 && s.document.is_none());
        let restoring = self.web_pid == Some(s.app_pid)
            && ((s.web.is_none() || s.elements.is_empty()) && elapsed < Duration::from_millis(960)
                || missing_web_content(s, self.web_pid)
                || s.incomplete && s.elapsed_ms >= 180. && attempt < 2);
        let sequence = self.previous.is_some_and(|m| m.in_transition(s))
            || self.progress.as_ref().is_some_and(|p| p.waiting(s));
        let updating = sequence
            || (self.web_pid == Some(s.app_pid)
                && elapsed < Duration::from_millis(740)
                && forms::matching::updating(s));
        let choices = self.choices
            && attempt < 2
            && elapsed < Duration::from_millis(490)
            && decision::awaiting_choices(s);
        let picker = elapsed < Duration::from_millis(720) && forms::pending_options(s);
        let budget = Duration::from_millis(if sequence {
            1970
        } else if self.opening() {
            1740
        } else {
            1450
        });
        if elapsed >= budget
            || !(loading
                || updating
                || restoring
                || first_empty
                || choices
                || picker
                || (self.step > 1
                    && partial
                    && (attempt == 0 || (attempt == 1 && s.elements.is_empty())))
                || (attempt < 2 && grounding::address_only(s)))
        {
            return None;
        }
        #[cfg(feature = "desktop-check")]
        if attempt == 0 {
            if restoring {
                eprintln!("Restoring web view step={}", self.step);
            }
            if picker {
                eprintln!("Waiting for live picker results step={}", self.step);
            }
            if choices {
                eprintln!(
                    "DECISION retry AX doc={} count={}",
                    s.document.is_some(),
                    s.elements.len()
                );
            }
        }
        let silent = if updating {
            110
        } else if picker {
            120
        } else if loading {
            135
        } else {
            85
        };
        Some((
            Duration::from_millis(silent).min(budget - elapsed),
            partial || restoring || choices || first_empty,
        ))
    }
}

impl Desktop {
    pub(in crate::orchestrator) async fn observe(
        &mut self,
        expect: Expectation<'_>,
    ) -> Result<Observed> {
        let mut view = self.next().await?;
        let start = Instant::now();
        let first_seq = view.frame.seq;
        let mut attempt = 0;
        loop {
            // There is no target to OCR or poll for readiness yet.
            if view.command_panel() && self.opening.is_none() && expect.visit.is_none() {
                return Ok(Observed {
                    view,
                    excerpt: String::new(),
                    resampled: attempt > 0,
                });
            }
            let (excerpt, loading) = expect.reading(&view).await?;
            // For an explicitly requested final preview after a bound
            // copy, wait on the existing stream. Never press again just
            // because the renderer is late or treat "done" as a receipt.
            let awaiting_preview = expect.preview.is_some_and(|(e, goal)| {
                !view
                    .controls
                    .as_ref()
                    .is_some_and(|s| e.verified(goal, s, &[]))
            });
            let waiting_for_rows = attempt < 2
                && start.elapsed() < Duration::from_millis(320)
                && expect
                    .scan
                    .is_some_and(|scan| scan.refresh_needed(view.controls.as_ref(), &view.handles));
            // The menu can disappear from the AX tree before the new
            // value reaches the compositor. Do not OCR the old button.
            // Wait on the existing stream for *one* post-paint sample
            // only for custom popups with no accessible value.
            let waiting_for_value = attempt < 4
                && view.frame.seq == first_seq
                && start.elapsed() < Duration::from_millis(180)
                && expect.selected.is_some_and(|note| {
                    view.controls
                        .as_ref()
                        .is_some_and(|s| note.needs_paint(s, &view.handles))
                });
            let pending = if waiting_for_value {
                Some((Duration::from_millis(82), false))
            } else if waiting_for_rows {
                Some((Duration::from_millis(42), false))
            } else if awaiting_preview {
                ensure!(
                    start.elapsed() < Duration::from_millis(1650),
                    "未在预览中核对到全部内容，已停止，未重复点击"
                );
                Some((Duration::from_millis(115), true))
            } else if attempt < 2
                && start.elapsed() < Duration::from_millis(380)
                && expect.program.is_some_and(|p| !p.ready(&view))
            {
                Some((Duration::from_millis(64), true))
            } else {
                view.controls
                    .as_ref()
                    .and_then(|s| expect.pending(s, start.elapsed(), attempt, loading))
            };
            let Some((quiet, retry)) = pending else {
                ensure!(
                    !view
                        .controls
                        .as_ref()
                        .is_some_and(|s| missing_web_content(s, expect.web_pid)),
                    "尚未恢复原网页，已暂停，未操作地址栏"
                );
                if let Some(anchor) = self.opening.take() {
                    ensure!(anchor.matches(&view), "发出指令后窗口或页面已变，暂停执行");
                }
                return Ok(Observed {
                    view,
                    excerpt,
                    resampled: attempt > 0,
                });
            };
            let next = self.on_change(quiet, retry).await?;
            ensure!(
                same_display(&view.frame, &next.frame),
                "显示器已切换，已停止本次操作"
            );
            // Do not migrate a half-read form/record into another app.
            if let (Some(a), Some(b)) = (&view.controls, &next.controls) {
                ensure!(
                    a.app_pid <= 0 || b.app_pid <= 0 || a.app_pid == b.app_pid,
                    "读取期间应用已切换，本次操作已暂停"
                );
            }
            attempt += 1;
            view = next;
        }
    }
}

#[cfg(test)]
#[test]
fn require_page_evidence_after_editing_a_web_form() {
    use super::super::forms::tests::{control, view};
    let mut s = view(vec![control(
        "AXTextField",
        "智能搜索栏或输入网址",
        580,
        31,
    )]);
    assert!(!missing_web_content(&s, Some(s.app_pid)));
    s.web = None;
    s.app_name = "Safari".into();
    assert!(missing_web_content(&s, Some(s.app_pid)));
    assert!(!missing_web_content(&s, None));
    s.elements.clear();
    assert!(missing_web_content(&s, Some(s.app_pid)));
    assert!(!missing_web_content(&s, Some(s.app_pid + 1)));
    s.elements.push(control("AXButton", "返回编辑", 460, 420));
    assert!(!missing_web_content(&s, Some(s.app_pid)));
}
