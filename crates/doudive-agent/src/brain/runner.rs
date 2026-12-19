use super::*;
use doudive_ark::responses::Role;
use serde_json::json;
use tokio::task::JoinSet;

/// Start independent public reads at once. The desktop observer stays
/// subscribed while the planner, browser, synthesizer and disk work.
fn prefetch(pages: Vec<Page>) -> JoinSet<Option<Extract>> {
    let mut jobs = JoinSet::new();
    if pages.is_empty() {
        return jobs;
    }
    if let Ok(http) = briefing::evidence::public_client() {
        for page in pages {
            let client = http.clone();
            jobs.spawn(async move {
                let e = briefing::evidence::fetch(&client, page.original?)
                    .await
                    .ok()?;
                (e.source.address == page.address).then_some(Extract {
                    address: page.address,
                    label: format!("{} · {}", page.label, e.period),
                    text: e.text,
                })
            });
        }
    }
    jobs
}
impl Journey {
    fn merge(&mut self, new: Extract) {
        if let Some(e) = self.extracts.iter_mut().find(|e| e.address == new.address) {
            if new.text.len() > e.text.len() {
                *e = new;
            }
        } else {
            self.extracts.push(new);
        }
    }
    fn read(&self, address: &str) -> Option<Extract> {
        self.extracts.iter().find(|e| e.address == address).cloned()
    }
    fn pending_reads(&self) -> Vec<Page> {
        self.agenda
            .entries()
            .filter_map(|(g, _, p)| match g {
                Goal::Read(page)
                    if p.is_none()
                        && page.original.is_some()
                        && self.read(&page.address).is_none() =>
                {
                    Some(page.clone())
                }
                _ => None,
            })
            .collect()
    }
    pub(super) fn alternatives(&self) -> Vec<(usize, String)> {
        self.agenda
            .ready()
            .filter_map(|i| match &self.plan.steps[i].criterion {
                Goal::Foreground(name) => Some((i, name.clone())),
                Goal::Visit(page) => Some((i, page.label.clone())),
                _ => None,
            })
            .collect()
    }
    pub(super) fn next(&mut self, rank: Option<usize>) -> Result<Option<(Attempt, Goal)>> {
        let eligible = rank.filter(|&index| {
            self.agenda.ready().any(|i| i == index)
                && matches!(
                    self.plan.steps[index].criterion,
                    Goal::Foreground(_) | Goal::Visit(_)
                )
        });
        // In an unordered set the last issued action may be later in the
        // plan than its unissued siblings. Verify it before any new input.
        let inspect = self
            .agenda
            .entries()
            .enumerate()
            .find_map(|(i, (_, phase, _))| {
                (phase == Phase::Inspect && self.agenda.ready().any(|k| k == i)).then_some(i)
            });
        let reading = self
            .agenda
            .ready()
            .find(|&i| matches!(&self.plan.steps[i].criterion, Goal::Read(_)));
        let Some(i) = inspect
            .or(reading)
            .or(eligible)
            .or_else(|| self.agenda.ready().next())
        else {
            ensure!(self.agenda.complete(), "尚有未核实的任务，不能标记完成");
            return Ok(None);
        };
        Ok(Some((
            self.agenda.begin(i)?,
            self.plan.steps[i].criterion.clone(),
        )))
    }
    fn facts(&self) -> Vec<Extract> {
        self.agenda
            .entries()
            .filter_map(|(_, _, p)| match p {
                Some(Proof::Read(f)) => Some(f.clone()),
                _ => None,
            })
            .collect()
    }
}

impl Execution {
    pub(in crate::orchestrator) async fn run_independent(&self, plan: Plan) -> Result<()> {
        let settings = self.settings.read().clone();
        let goal = self.active_task.lock().goal.clone().context("目标已切换")?;
        ensure!(
            plan.independent()
                && Plan::independent_request(&goal, &settings).as_ref() == Some(&plan),
            "只读请求不能包含桌面操作"
        );
        self.install(Journey::new(plan, &settings, false, false)?)?;
        self.drive_agenda(&goal, &settings, None, true).await
    }

    fn install(&self, mut j: Journey) -> Result<()> {
        let mut slot = self.active_task.lock();
        self.check()?;
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()) && slot.journey.is_none(),
            "任务已更换"
        );
        j.credentials = Some(self.ark.read().credential_epoch());
        slot.journey = Some(j);
        Ok(())
    }

    /// None means that all required outcomes have already been proved.
    /// A screen monitor gates ANY termination of the existing GUI driver.
    pub(in crate::orchestrator) async fn engage(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
        audio: Option<&(Vec<i16>, u64)>,
        opening: &mut Option<desktop::Desktop>,
    ) -> Result<Option<Monitor>> {
        let resume = self.resumed.is_some() && self.active_task.lock().journey.is_some();
        let eligible = self.scope.unrestricted()
            && !self.controller.lock().limited()
            && policy::enabled(settings, goal)
            && (!spoken || !settings.require_wake_word)
            && !self.has_fixture();
        if resume {
            ensure!(eligible, "任务范围发生变化，请重新下达指令");
        }
        if !eligible
            || (self.resumed.is_some() && !resume)
            || (!resume && !compound(goal) && Plan::catalog(goal).is_none())
        {
            return Ok(Some(Monitor::default()));
        }

        let independent = Plan::catalog(goal).is_some_and(|p| p.independent());
        if !independent && !settings.enable_ax_tree {
            ensure!(!resume, "需要恢复界面观察后再继续");
            ensure!(
                !policy::explicit_save(goal),
                "请先启用辅助功能树，以便核对来源和保存结果"
            );
            return Ok(Some(Monitor::default()));
        }
        let watch = if independent {
            None
        } else {
            let desk = opening.get_or_insert_with(|| desktop::Desktop::start(self, settings, 200));
            Some(self.feed.observe(desk, goal, self.token.clone()))
        };
        if resume {
            self.journey(|j| j.agenda.resume())?;
        } else {
            let Some(j) = self.propose(goal, settings, spoken).await? else {
                if policy::explicit_save(goal) {
                    anyhow::bail!("没能核实资料范围或保存要求，未创建文件");
                }
                return Ok(Some(Monitor::fallback(goal)));
            };
            if spoken && j.plan.saves() {
                let samples = &audio.context("请用文字确认要保存的文件")?.0;
                let client = self.ark.read().clone();
                let heard = voice_review::listen(&client, settings, samples.clone(), || {
                    self.check().is_ok()
                })
                .await?;
                let matched = Plan::catalog(&heard).is_some_and(|p| p == j.plan && p.saves())
                    || (policy::explicit_save(&heard)
                        && policy::urls(&heard) == policy::urls(goal)
                        && heard.trim_end_matches('。') == goal.trim_end_matches('。'));
                ensure!(matched, "未能独立核实保存要求，未写入文件");
            }
            for hosts in j.plan.proposed_hosts.chunks(2) {
                // Two complete lines fit the confirmation panel. Nothing
                // is prefetched, opened or written before all are approved.
                self.confirm_input(
                    "允许访问这些候选网站吗？",
                    &hosts.join("\n"),
                    0.0,
                    settings.confirm_countdown_secs,
                )
                .await?;
            }
            self.install(j)?;
        }
        self.check()?;
        let (screen, cached, assisted, (done, total)) =
            self.journey(|j| (j.plan.on_screen(), j.learned, j.assisted, j.status()))?;
        let probe = self.diagnostic();
        measure!(
            probe,
            "goal_plan",
            total = total,
            verified = done,
            cached = cached,
            assisted = assisted,
            screen = screen,
            resume = resume
        );
        let source = if resume {
            "接续"
        } else if cached {
            "复用已验证的步骤"
        } else if assisted {
            "已拆解目标"
        } else {
            "本地计划"
        };
        bridge::append_log(&format!("{source} · 已核实 {done}/{total} 项"));
        self.feed.progress(done, total);
        if screen {
            if self.journey(|j| j.plan.reactive(goal))? {
                self.react(goal, settings, opening.as_mut().context("需要桌面观察")?)
                    .await?;
                return Ok(None);
            }
            return Ok(Some(Monitor::tracked(resume)));
        }
        tokio::select! {
            biased;
            result=self.drive_agenda(goal, settings, opening.as_mut(), spoken) => result?,
            never=self.rank_alternatives(settings,spoken)=>match never {},
        }
        drop(watch);
        Ok(None)
    }

    // The agenda outlives any individual model response. The advisor can
    // rank pending siblings while the owner is waiting for receipts. It
    // never blocks the input path, and has no tool or image access.
    async fn rank_alternatives(
        &self,
        settings: &Settings,
        spoken: bool,
    ) -> std::convert::Infallible {
        let mut last = 0;
        loop {
            let (epoch, request) = self.feed.alternative(last).await;
            last = epoch;
            if self.private.load(Ordering::Acquire) || self.check().is_err() {
                continue;
            }
            let Ok(answer) = self.reason(Role::Rank, settings, request, spoken).await else {
                continue;
            };
            let applied = answer["next"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .is_some_and(|i| self.feed.prefer(epoch, i));
            measure!(self.diagnostic(), "ranking_result", applied = applied);
        }
    }
    pub(super) fn graduate(&self, goal: &str) -> Result<()> {
        let (recipe, complete) = self.journey(|j| (j.recipe.take(), j.agenda.complete()))?;
        ensure!(complete, "还有结果未核实，不能结束");
        if let Some(recipe) = recipe {
            let learned = self.skills.lock().remember(goal, &recipe);
            measure!(self.diagnostic(), "skill_record", stored = learned);
        }
        Ok(())
    }

    async fn drive_agenda(
        &self,
        goal: &str,
        settings: &Settings,
        mut desktop: Option<&mut desktop::Desktop>,
        spoken: bool,
    ) -> Result<()> {
        self.conversation.lock().take();
        let mut reads = prefetch(self.journey(|j| j.pending_reads())?);
        let browser = self.journey(|j| j.plan.browser.clone())?;
        let probe = self.diagnostic();
        loop {
            let rank = if self.journey(|j| {
                j.agenda
                    .ready()
                    .any(|i| matches!(j.plan.steps[i].criterion, Goal::Read(_)))
            })? {
                None
            } else {
                self.feed.take_rank()
            };
            let Some((a, step)) = self.journey(|j| j.next(rank))?? else {
                break;
            };
            let index = a.index();
            if rank.is_some() {
                measure!(
                    probe,
                    "live_rank",
                    applied = rank == Some(index),
                    step = index + 1
                );
            }
            self.feed.offer(self.journey(|j| j.alternatives())?);
            let inspect = a.phase() == Phase::Inspect;
            let repair = a.phase() == Phase::Repair;
            let (done, total) = self.journey(|j| j.status())?;
            let started = Instant::now();
            bridge::set_status(
                PillStatusCode::Thinking,
                &format!("{}/{} · {}", done + 1, total, step.label()),
            );
            let candidate = match &step {
                Goal::Visit(page) => {
                    let desk = desktop.as_deref_mut().context("需要桌面观察")?;
                    if !inspect {
                        self.before_issue(&a).await?;
                    }
                    let (arrived, data) = self
                        .inspect_page(desk, page, &browser, settings, goal, !inspect)
                        .await?;
                    if let Some(e) = data {
                        self.journey(|j| j.merge(e))?;
                    }
                    arrived.then(|| Proof::Visited(page.address.clone()))
                }
                Goal::Foreground(app) => {
                    let desk = desktop.as_deref_mut().context("需要桌面观察")?;
                    self.foreground(&a, app, goal, desk, settings).await?
                }
                Goal::Read(page) => {
                    while self.journey(|j| j.read(&page.address))?.is_none() {
                        let Some(job) = reads.join_next().await else {
                            break;
                        };
                        if let Ok(Some(data)) = job {
                            self.journey(|j| j.merge(data))?;
                        }
                    }
                    if self.journey(|j| j.read(&page.address))?.is_none() && (inspect || repair) {
                        let method = if repair {
                            let methods = match (page.original.is_some(), desktop.is_some()) {
                                (true, true) => vec!["browser", "document", "hold"],
                                (false, _) => vec!["browser", "hold"],
                                _ => vec!["document", "hold"],
                            };
                            let result=self.reason(Role::Repair,settings,
                                json!({"step":index+1,"failure":"未读到可核实的正文","allowed":methods}),spoken).await?;
                            let method = result["method"]
                                .as_str()
                                .filter(|m| methods.contains(m))
                                .unwrap_or("hold");
                            method.to_owned()
                        } else if page.original.is_some() {
                            "document".to_owned()
                        } else {
                            "browser".to_owned()
                        };
                        let data = match method.as_str() {
                            "document" => prefetch(vec![page.clone()])
                                .join_next()
                                .await
                                .and_then(Result::ok)
                                .flatten(),
                            "browser" => {
                                if let Some(desk) = desktop.as_deref_mut() {
                                    self.inspect_page(desk, page, &browser, settings, goal, false)
                                        .await?
                                        .1
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };
                        if let Some(e) = data {
                            self.journey(|j| j.merge(e))?;
                        }
                    }
                    self.journey(|j| j.read(&page.address))?.map(Proof::Read)
                }
                Goal::Describe(_) => {
                    let facts = self.journey(|j| j.facts())?;
                    let request = self.journey(|j| j.writer.request(goal, &facts))?;
                    let result = self.reason(Role::Compose, settings, request, spoken).await;
                    match result {
                        Ok(value) => self
                            .journey(|j| j.writer.merge(value, &facts))?
                            .map(Proof::Draft),
                        Err(e)
                            if e.downcast_ref::<serde_json::Error>().is_some()
                                || doudive_ark::responses::temporarily_unavailable(&e) =>
                        {
                            None
                        }
                        Err(e) => return Err(e),
                    }
                }
                Goal::Publish => self.publish(&a).await?,
                Goal::Screen(_) => anyhow::bail!("界面操作需要实时观察"),
            };
            self.check()?;
            let ok = candidate.is_some();
            measure!(
                probe,
                "goal_check",
                index = index + 1,
                ok = ok,
                inspect = inspect,
                repair = repair,
                elapsed_ms = started.elapsed().as_millis()
            );
            if let Some(proof) = candidate {
                let (done, total) = self.journey(|j| {
                    j.agenda.verify(a, proof)?;
                    Ok::<_, anyhow::Error>(j.status())
                })??;
                self.feed.progress(done, total);
                bridge::append_log(&format!("{done}/{total} · {}已核实", step.label()));
            } else {
                self.skills.lock().forget(goal);
                let phase = self.journey(|j| j.agenda.fail(a, Failure::NoEffect))??;
                if phase == Phase::Held {
                    return self.pause_for_page(&format!(
                        "第 {} 项尚未核实 · {}。已保留前面结果",
                        index + 1,
                        step.label()
                    ));
                }
                bridge::append_log(if phase == Phase::Repair {
                    "只为当前步骤重新选取核对方法"
                } else {
                    "缺少回执，先补读当前结果"
                });
            }
        }
        let result = self.journey(|j| j.result())?.context("无法确认任务结果")?;
        self.graduate(goal)?;
        if !result.is_empty() {
            self.tip(&result);
        } else if settings.completion_tip {
            self.tip("已核实全部目标");
        }
        Ok(())
    }
    pub(super) async fn before_issue(&self, a: &Attempt) -> Result<()> {
        self.before_effect().await?;
        if self.active_task.lock().surface.is_some() {
            self.require_surface().await?;
        }
        self.check()?;
        self.journey(|j| j.agenda.issue(a))??;
        Ok(())
    }
    async fn foreground(
        &self,
        a: &Attempt,
        app: &str,
        goal: &str,
        desk: &mut desktop::Desktop,
        settings: &Settings,
    ) -> Result<Option<Proof>> {
        ensure!(
            planner::app_name(app) && goal.contains(app),
            "应用名未经核实"
        );
        if a.phase() != Phase::Inspect {
            self.before_issue(a).await?;
            let call = ToolInvocation {
                call_id: String::new(),
                name: "gui_open_app".into(),
                arguments_raw: String::new(),
                action: AgentAction::OpenApp {
                    app_name: app.to_owned(),
                },
            };
            let frame = self.grab_frame().await?.0;
            self.execute_invocation(&call, frame.geometry, &[], None, goal, settings)
                .await?;
            desk.applied();
        }
        let end = tokio::time::Instant::now() + Duration::from_millis(2700);
        while let Ok(Ok(view)) =
            tokio::time::timeout_at(end, desk.on_change(Duration::from_millis(95), true)).await
        {
            self.check()?;
            let Some((owner, s)) = view.surface.as_ref().zip(view.controls.as_ref()) else {
                continue;
            };
            if owner.identifies(s.app_pid)
                && s.app_name.eq_ignore_ascii_case(app)
                && owner.current()
            {
                self.observation.lock().take();
                self.bind_surface(Some(owner.clone()))?;
                return Ok(Some(Proof::Foreground(s.app_name.clone())));
            }
        }
        Ok(None)
    }
    async fn publish(&self, a: &Attempt) -> Result<Option<Proof>> {
        let (publication, body) =
            self.journey(|j| (j.published.clone(), j.proof().map(|d| d.markdown.clone())))?;
        let body = body.context("缺少已核实的文稿")?;
        let inspect = a.phase() == Phase::Inspect;
        if !inspect {
            self.before_issue(a).await?;
        }
        let date = doudive_macos_sys::local_date();
        let token = self.token.clone();
        tokio::task::spawn_blocking(move || {
            let mut receipt = publication.lock();
            if let Some(path) = receipt.as_ref() {
                return Ok(doudive_documents::matches_markdown(path, &body)
                    .then(|| Proof::Written(path.clone())));
            }
            if inspect {
                return Ok(None);
            }
            let path = doudive_documents::publish_markdown(&body, &date, || {
                token.load(Ordering::Acquire)
            })?;
            *receipt = Some(path.clone());
            Ok(doudive_documents::matches_markdown(&path, &body).then_some(Proof::Written(path)))
        })
        .await?
    }
}
