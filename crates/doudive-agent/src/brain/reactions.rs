//! Interpret a checked plan as a set of guarded transitions. The observer
//! runs during consent, OS input and dwell. The owner consumes a signal or
//! resolves the current control; it never asks a vision model for "next".
use super::screen::Signal;
use super::*;
use doudive_macos_sys::AxSnapshot;

fn connector(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !"。,.，；;「」“”\"".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase()
}
fn strip<'a>(text: &'a str, choices: &[&str]) -> &'a str {
    choices
        .iter()
        .find_map(|s| text.strip_prefix(s))
        .unwrap_or(text)
}

impl Plan {
    // The proposal supplies the labels, never authority. Check complete
    // coverage of user text, order, and one observable postcondition per
    // click. A richer instruction stays with the regular guarded driver.
    pub(super) fn reactive(&self, goal: &str) -> bool {
        if !policy::positive(goal) || self.steps.len() < 2 {
            return false;
        }
        let mut rest = goal;
        let mut was_press = false;
        let mut presses = 0;
        for (i, step) in self.steps.iter().enumerate() {
            let (press, name) = match &step.criterion {
                Goal::Screen(Signal::Press(n)) if sequence::safe(n) => (true, n),
                Goal::Screen(Signal::Visible(n)) if n.chars().count() >= 2 => (false, n),
                _ => return false,
            };
            if i > 0 && (press == was_press || !step.after.contains(&(i - 1))) {
                return false;
            }
            let Some((before, after)) = rest.split_once(name) else {
                return false;
            };
            let words = connector(before);
            let leads: &[&str] = if i == 0 {
                &["请帮我", "请", "帮我", "please", "先"]
            } else {
                &["出现后", "出现时", "之后", "后", "时", "appears"]
            };
            let left = strip(&words, leads);
            let token = strip(
                left,
                &["然后", "再", "并", "接着", "andthen", "then", "and"],
            );
            let matches = if press {
                presses += 1;
                matches!(token, "点击" | "按下" | "点一下" | "click" | "press")
            } else {
                matches!(
                    token,
                    "等待"
                        | "等到"
                        | "看到"
                        | "直到"
                        | "等到出现"
                        | "等待出现"
                        | "直到出现"
                        | "waitfor"
                        | "waituntil"
                )
            };
            if !matches {
                return false;
            }
            was_press = press;
            rest = after;
        }
        presses > 0
            && !was_press
            && matches!(
                connector(rest).as_str(),
                "" | "出现" | "appears" | "toappear"
            )
    }
}

enum Decision {
    Wait,
    Click {
        x: f64,
        y: f64,
        title: String,
        then: Signal,
        index: usize,
    },
    Complete,
}

impl Journey {
    fn react_to(&mut self, s: &AxSnapshot) -> Result<Decision> {
        if s.incomplete || s.web.as_ref().is_some_and(|p| p.in_dialog) || policy::handoff(s) {
            return Ok(Decision::Wait);
        }
        self.sample(s)?;
        let Some(i) = self.agenda.ready().next() else {
            ensure!(self.agenda.complete(), "未能确认下一个步骤");
            return Ok(Decision::Complete);
        };
        let Goal::Screen(Signal::Press(name)) = &self.plan.steps[i].criterion else {
            return Ok(Decision::Wait);
        };
        let Some(Goal::Screen(then @ Signal::Visible(_))) =
            self.plan.steps.get(i + 1).map(|g| &g.criterion)
        else {
            anyhow::bail!("缺少点击后的验收条件");
        };
        let inspect = self
            .agenda
            .entries()
            .nth(i)
            .is_some_and(|(_, p, _)| p == Phase::Inspect);
        if inspect {
            // The call might already have taken effect. The promised result
            // was absent at dispatch. Only a new observation can reconcile it.
            if !then.read(s) {
                return Ok(Decision::Wait);
            }
            let a = self.agenda.begin(i)?;
            self.agenda
                .verify(a, Proof::Screen(Signal::Press(name.clone())))?;
            self.sample(s)?;
            return Ok(if self.agenda.complete() {
                Decision::Complete
            } else {
                Decision::Wait
            });
        }
        let Some(e) = sequence::unique(s, &name.to_lowercase())? else {
            return Ok(Decision::Wait);
        };
        if e.occluded || e.role != "AXButton" || e.title != *name || !sequence::safe(&e.title) {
            return Ok(Decision::Wait);
        }
        ensure!(!then.read(s), "操作前已看到预期结果，未点击");
        Ok(Decision::Click {
            x: e.cx as f64,
            y: e.cy as f64,
            title: name.clone(),
            then: then.clone(),
            index: i,
        })
    }
}

impl Execution {
    pub(super) async fn react(
        &self,
        goal: &str,
        settings: &Settings,
        desk: &mut desktop::Desktop,
    ) -> Result<()> {
        self.conversation.lock().take();
        let events = self.feed.events();
        let mut progress = self.journey(|j| j.status().0)?;
        let mut since = Instant::now();
        let mut scene = desk.next().await?;
        let mut conflicts = 0;
        let mut awaiting_press = None;
        loop {
            self.check()?;
            if self.interrupt.changed_since(since) {
                since = Instant::now();
            }
            if since.elapsed() >= Duration::from_secs(15) {
                return self.pause_for_page(
                    "仍未看到预期的界面结果，请核对当前步骤。已发出的操作不会重复执行",
                );
            }
            if let Some(s) = scene.controls.as_ref() {
                if policy::handoff(s) || s.web.as_ref().is_some_and(|w| w.in_dialog) {
                    self.await_handback(desk, &scene, false).await?;
                    scene = desk.next().await?;
                    since = Instant::now();
                    continue;
                }
                let bound = self.journey(|j| {
                    if j.screen_origin.is_none() {
                        j.screen_origin = events.opening().or_else(|| events::Bound::from(&scene));
                    }
                    j.screen_origin
                        .as_ref()
                        .is_some_and(|origin| origin.contains(&scene))
                })?;
                if !bound {
                    return self.pause_for_page("原窗口或文档已切换，未继续点击");
                }
                self.bind_surface(scene.surface.clone())?;
                let (decision, captured, (done, total)) = self.journey(|j| {
                    let captured = events.drain(j, &scene)?;
                    let decision = j.react_to(s);
                    if decision.is_ok() {
                        events.arm(j, &scene);
                    }
                    Ok::<_, anyhow::Error>((decision, captured, j.status()))
                })??;
                let decision = match decision {
                    Err(e) if e.is::<continuity::Ambiguous>() => {
                        if conflicts >= 2 {
                            return self.pause_for_page(&e.to_string());
                        }
                        conflicts += 1;
                        tokio::time::sleep(Duration::from_millis(200 * conflicts)).await;
                        desk.applied();
                        scene = desk.next().await?;
                        continue;
                    }
                    result => result?,
                };
                if let Some((index, origin)) = awaiting_press {
                    if self.journey(|j| {
                        j.agenda
                            .entries()
                            .nth(index)
                            .is_some_and(|(_, p, _)| p == Phase::Verified)
                    })? {
                        self.controller.lock().confirm_press(origin)?;
                        awaiting_press = None;
                    }
                }
                if captured > 0 {
                    measure!(self.diagnostic(), "observed_outcome", count = captured);
                }
                if done != progress {
                    progress = done;
                    since = Instant::now();
                    self.feed.progress(done, total);
                    bridge::append_log(&format!("已从界面核实 {done}/{total} 项"));
                }
                match decision {
                    Decision::Complete => {
                        self.require_surface().await?;
                        self.graduate(goal)?;
                        if settings.completion_tip {
                            self.tip("已核实全部界面结果");
                        }
                        return Ok(());
                    }
                    Decision::Wait => {}
                    Decision::Click {
                        x,
                        y,
                        title,
                        then,
                        index,
                    } => {
                        self.before_effect().await?;
                        if scene.ready.elapsed() > Duration::from_millis(300) {
                            scene = desk.next().await?;
                            continue;
                        }
                        ensure!(
                            valid_point(x, y) && self.ax.adopt(&scene.handles),
                            "界面控件已失效"
                        );
                        self.adopt_observation(Some(s.clone()));
                        *self.decision_frame.lock() = Some(scene.frame.clone());
                        if !desktop::revision::Commit::prepare(self, x, y)
                            .is_some_and(|c| c.names(&title))
                        {
                            if conflicts < 2 {
                                conflicts += 1;
                                tokio::time::sleep(Duration::from_millis(200 * conflicts)).await;
                                desk.applied();
                                scene = desk.next().await?;
                                continue;
                            }
                            return self.pause_for_page(&format!(
                                "无法唯一定位「{title}」，请选择要操作的控件"
                            ));
                        }
                        let call = ToolInvocation {
                            call_id: String::new(),
                            name: "sequence_press".into(),
                            arguments_raw: String::new(),
                            action: AgentAction::Click {
                                x,
                                y,
                                target: title.clone(),
                            },
                        };
                        let speed = settings.model_speed;
                        let frame_for_jpeg = scene.frame.clone();
                        let jpeg = tokio::task::spawn_blocking(move || {
                            frame_for_jpeg.jpeg(speed.max_image_width(), speed.jpeg_quality())
                        })
                        .await??;
                        let attempt = self.journey(|j| j.agenda.begin(index))??;
                        self.before_issue(&attempt).await?;
                        events.anticipate(&scene, index + 1, then);
                        let origin = self.controller.lock().source();
                        let before = self.feed.started();
                        let result = self
                            .execute_invocation(
                                &call,
                                scene.frame.geometry,
                                &jpeg,
                                None,
                                goal,
                                settings,
                            )
                            .await;
                        if result
                            .as_ref()
                            .is_err_and(|e| e.is::<doudive_macos_sys::input::StaleClick>())
                        {
                            events.clear();
                            self.journey(|j| j.agenda.rejected_before_input(attempt))??;
                            self.wait_for_input(true).await?;
                            desk.applied();
                            scene = desk.next().await?;
                            since = Instant::now();
                            continue;
                        }
                        if result.is_err() && self.feed.started() == before {
                            events.clear();
                            self.journey(|j| j.agenda.rejected_before_input(attempt))??;
                            return result.map(|_| ());
                        }
                        if !matches!(result, Ok((_, _, true, _))) {
                            self.check()?;
                            awaiting_press = Some((index, origin));
                            self.journey(|j| j.agenda.fail(attempt, Failure::Uncertain))??;
                            bridge::append_log("等待点击回执，只读回结果，不重复点击");
                            desk.applied();
                            scene = desk.next().await?;
                            continue;
                        }
                        conflicts = 0;
                        self.journey(|j| {
                            j.agenda
                                .verify(attempt, Proof::Screen(Signal::Press(title)))
                        })??;
                        desk.applied();
                    }
                }
            }
            bridge::set_status(
                PillStatusCode::Thinking,
                &format!("等待界面变化 · 已核实 {progress} 项"),
            );
            // Consume the live subscription, with a sparse AX-only refresh
            // for pixel-identical updates. No new screenshot request.
            scene = desk.on_change(Duration::from_millis(420), true).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        planner::{Proposal, Step},
        tests::fixture,
    };
    use super::*;
    fn proposal() -> Proposal {
        Proposal {
            steps: vec![
                Step::Visible {
                    target: "就绪状态".into(),
                },
                Step::Press {
                    target: "预览".into(),
                },
                Step::Visible {
                    target: "预览完成".into(),
                },
                Step::Press {
                    target: "折叠".into(),
                },
                Step::Visible {
                    target: "概览".into(),
                },
            ],
        }
    }
    const TASK:&str="请等待「就绪状态」出现后点击「预览」，然后等待「预览完成」出现后点击「折叠」，等待「概览」出现。";
    fn start() -> Journey {
        let plan = Plan::compile(TASK, &proposal()).unwrap();
        assert!(plan.reactive(TASK));
        Journey::new(plan, &Settings::default(), false, true).unwrap()
    }
    #[test]
    fn only_full_instructions_with_postconditions_are_eligible() {
        let p = start();
        for text in [
            format!("不要{TASK}"),
            format!("{TASK}并发送给王明"),
            TASK.replace("点击「预览」", "问我后点击「预览」"),
            TASK.replace("点击「预览」", "双击「预览」"),
            TASK.replace("预览完成", "另一个窗口"),
            TASK.replace("等待「概览」出现。", ""),
        ] {
            assert!(!p.plan.reactive(&text), "{text}");
        }
        let mut bad = proposal();
        bad.steps.drain(1..3);
        assert!(!Plan::compile(TASK, &bad).unwrap().reactive(TASK));
        let task = "Wait until Ready appears, click Expand then wait for Details to appear.";
        let rules = Proposal {
            steps: vec![
                Step::Visible {
                    target: "Ready".into(),
                },
                Step::Press {
                    target: "Expand".into(),
                },
                Step::Visible {
                    target: "Details".into(),
                },
            ],
        };
        assert!(Plan::compile(task, &rules).unwrap().reactive(task));
    }

    #[test]
    fn new_control_can_arrive_late_and_interrupted_click_is_never_replayed() {
        let mut j = start();
        let early = fixture(&[("AXButton", "预览", "")]);
        assert!(matches!(j.react_to(&early).unwrap(), Decision::Wait));
        let ready = fixture(&[("AXStaticText", "就绪状态", "")]);
        assert!(matches!(j.react_to(&ready).unwrap(), Decision::Wait));
        assert_eq!(j.status(), (1, 5));
        let mut latest = early.clone();
        latest.elements[0].cx = 180;
        latest.elements[0].occluded = true;
        assert!(matches!(j.react_to(&latest).unwrap(), Decision::Wait));
        latest.elements[0].occluded = false;
        let Decision::Click {
            index, x, title, ..
        } = j.react_to(&latest).unwrap()
        else {
            panic!()
        };
        assert_eq!((index, x, title.as_str()), (1, 180., "预览"));
        let a = j.agenda.begin(index).unwrap();
        j.agenda.issue(&a).unwrap();
        j.agenda.resume();
        assert!(j
            .agenda
            .verify(a, Proof::Screen(Signal::Press(title)))
            .is_err());
        // Hundreds of pre-receipt frames must not cause a second input.
        for _ in 0..240 {
            assert!(matches!(j.react_to(&latest).unwrap(), Decision::Wait));
        }
        let after = fixture(&[("AXStaticText", "预览完成", ""), ("AXButton", "折叠", "")]);
        assert!(matches!(j.react_to(&after).unwrap(), Decision::Wait));
        assert_eq!(j.status(), (3, 5));
        let Decision::Click { index, title, .. } = j.react_to(&after).unwrap() else {
            panic!()
        };
        assert_eq!(index, 3);
        let b = j.agenda.begin(index).unwrap();
        j.agenda.issue(&b).unwrap();
        j.agenda
            .verify(b, Proof::Screen(Signal::Press(title)))
            .unwrap();
        assert!(matches!(j.react_to(&after).unwrap(), Decision::Wait));
        let last = fixture(&[("AXStaticText", "", "概览")]);
        assert!(matches!(j.react_to(&last).unwrap(), Decision::Complete));
        assert!(j.agenda.complete());
    }

    #[test]
    fn duplicate_controls_and_preexisting_result_never_authorize_clicks() {
        for other in [("AXButton", "预览", ""), ("AXStaticText", "预览完成", "")] {
            let s = fixture(&[
                ("AXStaticText", "就绪状态", ""),
                ("AXButton", "预览", ""),
                other,
            ]);
            assert!(start().react_to(&s).is_err());
        }
    }
}
