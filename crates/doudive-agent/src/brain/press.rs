//! A named press in the general GUI driver uses the same issue/receipt
//! discipline as a native transition. No input is produced by this module.
use super::screen::Signal;
use super::*;
use doudive_macos_sys::AxSnapshot;

pub(in crate::orchestrator) struct Press {
    a: Attempt,
    name: String,
    before: u64,
}

impl Journey {
    fn reserve(
        &mut self,
        action: &AgentAction,
        view: &AxSnapshot,
        before: u64,
    ) -> Result<Option<Press>> {
        let mut candidate = None;
        for (i, g) in self.plan.steps.iter().enumerate() {
            let Goal::Screen(Signal::Press(name)) = &g.criterion else {
                continue;
            };
            let mut hits = view.elements.iter().filter(|e| {
                e.title == *name
                    && e.enabled
                    && !e.occluded
                    && matches!(
                        e.role.as_str(),
                        "AXButton" | "AXTab" | "AXLink" | "AXMenuItem"
                    )
            });
            let Some(first) = hits.next() else { continue };
            let matches = |e: &doudive_macos_sys::ReadableElement| match action {
                AgentAction::Click { x, y, .. } => e.covers(*x, *y),
                AgentAction::AxPress { element_id, .. } => {
                    !element_id.is_empty() && e.id == *element_id
                }
                _ => false,
            };
            if let Some(other) = hits.next() {
                ensure!(
                    !matches(first) && !matches(other) && !hits.any(matches),
                    continuity::Ambiguous(name.clone())
                );
                continue;
            }
            if matches(first) {
                ensure!(candidate.is_none(), continuity::Ambiguous(name.clone()));
                candidate = Some((i, name.clone()));
            }
        }
        let Some((i, name)) = candidate else {
            return Ok(None);
        };
        ensure!(
            !view.incomplete && !policy::handoff(view),
            "无法确认点击对象"
        );
        ensure!(
            self.agenda.ready().any(|k| k == i),
            "该控件已操作或尚未满足前置条件，未点击"
        );
        let a = self.agenda.begin_input(i)?;
        self.awaiting = self.plan.steps.get(i + 1).and_then(|next| {
            let Goal::Screen(s @ Signal::Visible(_)) = &next.criterion else {
                return None;
            };
            (next.after.contains(&i) && !s.read(view)).then(|| (i + 1, s.clone()))
        });
        Ok(Some(Press { a, name, before }))
    }

    /// A dropped operation future cannot supply a receipt. Continuing
    /// requires a previously absent, user-named consequence on the same
    /// surface. A failed check cannot replay the interrupted click.
    pub(super) fn reconcile(&mut self, s: &AxSnapshot) -> Result<bool> {
        let pending = self
            .agenda
            .entries()
            .enumerate()
            .find_map(|(i, (g, p, _))| match g {
                Goal::Screen(Signal::Press(n)) if p == Phase::Inspect => Some((i, n.clone())),
                _ => None,
            });
        let Some((i, name)) = pending else {
            return Ok(true);
        };
        if !self
            .awaiting
            .as_ref()
            .is_some_and(|(n, signal)| *n == i + 1 && signal.read(s))
        {
            return Ok(false);
        }
        let a = self.agenda.begin(i)?;
        self.agenda.verify(a, Proof::Screen(Signal::Press(name)))?;
        self.awaiting = None;
        Ok(true)
    }
}

impl Monitor {
    pub(in crate::orchestrator) fn prepare_press(
        &self,
        job: &Execution,
        action: &AgentAction,
        scene: &desktop::Scene,
    ) -> Result<Option<Press>> {
        if !self.active
            || !matches!(
                action,
                AgentAction::Click { .. } | AgentAction::AxPress { .. }
            )
        {
            return Ok(None);
        }
        let Some(view) = &scene.controls else {
            return Ok(None);
        };
        let started = job.feed.started();
        let press = job.journey(|j| j.reserve(action, view, started))??;
        if press.is_some() {
            if let Some((i, signal)) = job.journey(|j| j.awaiting.clone())? {
                job.feed.events().anticipate(scene, i, signal);
            }
        }
        Ok(press)
    }
}
impl Press {
    pub(in crate::orchestrator) async fn settle(
        self,
        job: &Execution,
        outcome: &mut Result<(String, bool, bool, Option<f64>)>,
        desktop: &mut desktop::Desktop,
        original: &desktop::Scene,
        origin: doudive_kernel::Proposal,
    ) -> Result<()> {
        let attempted = job.feed.started() != self.before;
        if matches!(outcome, Ok((_, _, true, _))) {
            return job
                .journey(|j| {
                    j.awaiting = None;
                    j.agenda
                        .verify(self.a, Proof::Screen(Signal::Press(self.name)))
                })?
                .map_err(Into::into);
        }
        job.feed.events().clear();
        if !attempted
            || outcome
                .as_ref()
                .is_err_and(|e| e.is::<doudive_macos_sys::input::StaleClick>())
        {
            job.journey(|j| {
                j.awaiting = None;
                j.agenda.rejected_before_input(self.a)
            })??;
            return Ok(());
        }
        job.journey(|j| j.agenda.fail(self.a, Failure::Uncertain))??;
        bridge::append_log("点击结果不明，正在原窗口回读，不重复点击");
        for delay in [90, 180, 380, 760, 1200] {
            job.check()?;
            tokio::time::sleep(Duration::from_millis(delay)).await;
            desktop.applied();
            let scene = desktop.next().await?;
            if !same_view(original, &scene) {
                continue;
            }
            let Some(s) = scene
                .controls
                .as_ref()
                .filter(|s| !s.incomplete && !policy::handoff(s))
            else {
                continue;
            };
            if job.journey(|j| j.reconcile(s))?? {
                job.controller.lock().confirm_press(origin)?;
                *outcome = Ok((
                    "已在原窗口核对点击后的预期结果，未重发".into(),
                    false,
                    true,
                    None,
                ));
                return Ok(());
            }
        }
        job.pause_for_page("尚未看到点击后的预期结果，已保留回执，不会重复点击")
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        planner::{Proposal, Step},
        tests::fixture,
    };
    use super::*;
    #[test]
    fn both_direct_and_accessibility_proposals_need_a_new_result_after_an_interruption() {
        let task = "点击「更新列表」，然后找到「成功刷新」";
        let plan = Plan::compile(
            task,
            &Proposal {
                steps: vec![
                    Step::Press {
                        target: "更新列表".into(),
                    },
                    Step::Visible {
                        target: "成功刷新".into(),
                    },
                ],
            },
        )
        .unwrap();
        let before = fixture(&[("AXButton", "更新列表", "")]);
        let after = fixture(&[("AXStaticText", "成功刷新", "")]);
        for proposal in [
            AgentAction::Click {
                x: 150.,
                y: 100.,
                target: "更新列表".into(),
            },
            AgentAction::AxPress {
                element_id: "e1".into(),
                target: "更新列表".into(),
                fallback_x: None,
                fallback_y: None,
            },
        ] {
            let mut job = Journey::new(plan.clone(), &Settings::default(), false, true).unwrap();
            let a = job.reserve(&proposal, &before, 0).unwrap().unwrap();
            job.agenda.rejected_before_input(a.a).unwrap();
            let issued = job.reserve(&proposal, &before, 0).unwrap().unwrap();
            job.agenda.resume();
            assert!(job.agenda.rejected_before_input(issued.a).is_err());
            assert!(!job.reconcile(&before).unwrap());
            assert!(job.reserve(&proposal, &before, 1).is_err());
            assert!(job.reconcile(&after).unwrap());
            assert_eq!(job.sample(&after).unwrap(), 1);
            assert!(job.agenda.complete());
            assert!(job.reserve(&proposal, &before, 1).is_err());
        }
    }
}
