use super::*;
use doudive_ark::responses::Role;
use std::collections::HashSet;
use tokio::task::JoinSet;

/// A failed request still has an address. It must unblock its own reader
/// without waiting for unrelated slow sites. Drop cancels all pending jobs.
#[derive(Default)]
struct Reads {
    jobs: JoinSet<(String, Option<Extract>)>,
    pending: HashSet<String>,
}

impl Reads {
    fn start(pages: Vec<Page>) -> Self {
        let mut reads = Self::default();
        if pages.is_empty() {
            return reads;
        }
        let Ok(http) = briefing::evidence::public_client() else {
            return reads;
        };
        for page in pages {
            let Some(source) = page.original else {
                continue;
            };
            if !reads.pending.insert(page.address.clone()) {
                continue;
            }
            let client = http.clone();
            reads.jobs.spawn(async move {
                let result = briefing::evidence::fetch(&client, source)
                    .await
                    .ok()
                    .and_then(|e| page.notice(e));
                (page.address, result)
            });
        }
        reads
    }

    async fn finish(&mut self) -> Vec<Extract> {
        let mut results = Vec::new();
        while let Some(item) = self.jobs.join_next().await {
            if let Ok((address, data)) = item {
                self.pending.remove(&address);
                results.extend(data);
            }
        }
        results
    }

    async fn collect(&mut self, wait_for: Option<&str>) -> Vec<Extract> {
        let mut results = Vec::new();
        loop {
            let next = if wait_for.is_some_and(|url| self.pending.contains(url)) {
                self.jobs.join_next().await
            } else {
                self.jobs.try_join_next()
            };
            let Some(result) = next else { break };
            if let Ok((address, data)) = result {
                self.pending.remove(&address);
                results.extend(data);
            }
        }
        results
    }
}

impl Journey {
    fn needs_host(&self, name: &str) -> bool {
        self.plan.proposed_hosts.iter().any(|s| s == name)
            && !self.approved_hosts.iter().any(|s| s == name)
    }

    fn resume_checked(&mut self) -> Result<()> {
        if self.restored {
            self.approved_hosts.clear();
        }
        self.restored = false;
        // The prior owner's token has already been revoked. Its callback
        // cannot publish a scratch file after this point.
        if self.candidate.is_none()
            && self
                .agenda
                .unverified_effect()
                .is_some_and(|i| self.plan.steps[i].criterion == Goal::Publish)
        {
            let mut rebuilt = Agenda::new(self.plan.steps.clone(), 0)?;
            for (i, (_, _, receipt)) in self.agenda.entries().enumerate() {
                if let Some(value) = receipt {
                    let a = rebuilt.begin(i)?;
                    rebuilt.verify(a, value.clone())?;
                }
            }
            self.agenda = rebuilt;
        }
        self.agenda.resume();
        Ok(())
    }
    fn merge(&mut self, new: Extract) {
        if let Some(e) = self.extracts.iter_mut().find(|e| e.address == new.address) {
            if (new.models.len(), new.text.len()) > (e.models.len(), e.text.len()) {
                *e = new;
            }
        } else {
            self.extracts.push(new);
        }
    }
    fn read(&self, address: &str) -> Option<&Extract> {
        self.extracts.iter().find(|e| e.address == address)
    }
    pub(super) fn pending_reads(&self) -> Vec<Page> {
        self.agenda
            .entries()
            .filter_map(|(g, _, p)| match g {
                Goal::Read(page)
                    if p.is_none()
                        && page.original.is_some()
                        && !self.needs_host(&page.label)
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
        let pending = self.agenda.unverified_effect();
        let reading = reading.filter(|&i| {
            pending.is_none()
                || matches!(
                    self.plan.steps[i].criterion,
                    Goal::Read(Page { query: None, .. })
                )
        });
        if pending.is_some() && inspect.is_none() && reading.is_none() {
            return Ok(None);
        }
        let Some(i) = inspect
            .or(reading)
            .or(eligible)
            .or_else(|| self.agenda.ready().next())
        else {
            return Ok(None);
        };
        Ok(Some((
            self.agenda.begin(i)?,
            self.plan.steps[i].criterion.clone(),
        )))
    }
    pub(super) fn facts(&self) -> Vec<Extract> {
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
        let pending = {
            let mut slot = self.active_task.lock();
            self.check()?;
            ensure!(
                Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()) && slot.journey.is_none(),
                "任务已更换"
            );
            j.apply_delivery(&slot.audit.lock())?;
            j.credentials = Some(self.ark.read().credential_epoch());
            slot.planning = false;
            slot.journey = Some(j);
            self.prepare_persist(&mut slot)
        };
        self.flush_recovery(pending);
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
        if !eligible {
            return Ok(Some(Monitor::default()));
        }
        if !spoken
            && self.resumed.is_none()
            && !policy::sensitive(goal)
            && !self.private.load(Ordering::Acquire)
        {
            self.audit.lock().wait_for_entry();
        }
        // Resolve once, outside the audio callback. A task spanning two
        // independently identified applications needs a checklist even
        // when its wording is short and contains no sequencing verb.
        let mentions = if !resume && settings.enable_ax_tree && !policy::sensitive(goal) {
            flow::hints(goal)
        } else {
            Vec::new()
        };
        let mut fallback = Monitor::for_speed(goal, &mentions, settings.model_speed);
        if self.resumed.is_some() && !resume && !self.active_task.lock().planning {
            // Keep the original baseline only when the first new frame
            // proves it is the same window. inspect drops it otherwise.
            fallback.observed_window = self.active_task.lock().resume_surface();
            if fallback.observed_window.is_some() {
                if let Some(note) = self.audit.lock().failure_note.clone() {
                    fallback.watch.resume(note);
                }
            } else if !spoken && self.active_task.lock().surface.is_none() {
                // No verified working window. Restore only a rejected
                // checklist, never compile steps or reissue an effect.
                self.repair_entry_guide(goal, settings, &mentions).await?;
            }
            return Ok(Some(fallback));
        }
        let local = (!resume).then(|| Plan::catalog(goal)).flatten();
        // In Fastest mode, do NOT run mandatory non-streaming Role::Plan before
        // ordinary interactive commands — go straight to the streaming VLM actor.
        // Still allow explicit local catalog / multi-source search / file-save journeys.
        if !resume && settings.model_speed == ModelSpeed::Fastest {
            let needs_journey = local.is_some()
                || policy::explicit_save(goal)
                || search::Request::read(goal).ok().flatten().is_some();
            if !needs_journey {
                return Ok(Some(if settings.enable_ax_tree {
                    fallback
                } else {
                    Monitor::default()
                }));
            }
        }
        if !resume && local.is_none() && !fallback.planning() && !compound(goal) {
            return Ok(Some(if settings.enable_ax_tree {
                fallback
            } else {
                Monitor::default()
            }));
        }
        let independent = if resume {
            self.journey(|j| j.plan.independent())?
        } else {
            local.as_ref().is_some_and(Plan::independent)
        };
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
            let reselect = self.journey(|j| {
                j.resume_checked()?;
                let pending = j.agenda.ready().any(|i| match &j.plan.steps[i].criterion {
                    Goal::Visit(_) => j.agenda.unverified_effect() == Some(i),
                    Goal::Read(page) => {
                        page.original.is_none()
                            && (page.query.is_some() || j.read(&page.address).is_none())
                    }
                    _ => false,
                });
                Ok::<_, anyhow::Error>((j.public_read() && pending).then(|| j.plan.browser.clone()))
            })??;
            if let Some(browser) = reselect {
                self.before_effect().await?;
                let bundle = browser
                    .as_deref()
                    .map(|name| research::browser_id(name).context("恢复时无法确认浏览器"))
                    .transpose()?;
                self.check()?;
                // Public research must acquire a fresh, URL-bound window.
                // A stale window never authorizes a new wheel event.
                self.bind_surface(None)?;
                self.observation.lock().take();
                if bridge::resume_browser(bundle) {
                    bridge::append_log("已请求前置浏览器，正在核对原页");
                    if let Some(desktop) = opening.as_mut() {
                        desktop.applied();
                    }
                } else {
                    bridge::append_log("请让原浏览器窗口保持可见，正在核对原页");
                }
            }
        } else {
            self.planning(goal, spoken)?;
            let Some(j) = self
                .propose(goal, settings, spoken, local, mentions)
                .await?
            else {
                self.finish_planning()?;
                return Ok(Some(fallback));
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
        let (recipe, complete) = self.journey(|j| {
            (
                j.recipe.take().filter(|_| j.plan.proposed_hosts.is_empty()),
                j.agenda.complete(),
            )
        })?;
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
        let mut reads = Reads::start(self.journey(|j| j.pending_reads())?);
        let browser = self.journey(|j| j.plan.browser.clone())?;
        let mut problems = Vec::new();
        let mut stale_opens = 0;
        let probe = self.diagnostic();
        loop {
            if self.journey(|j| j.research_ready())? {
                self.refine_search(goal, settings, spoken).await?;
            }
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
            let label = step.label();
            bridge::set_status(
                PillStatusCode::Thinking,
                &format!("{}/{} · {label}", done + 1, total),
            );
            // Keep the attempt and the other read jobs alive across a
            // recoverable local refusal. Never turn a failed step into proof.
            let candidate: Result<Option<Proof>> = async {
                // Ask at the first actual use of this exact host. Other
                // authorized readers are already in flight, and a refusal
                // cannot grant this site to a subsequent read or resume.
                if let Goal::Visit(page) | Goal::Read(page) = &step {
                    let needs_approval = self.journey(|j| j.needs_host(&page.label))?;
                    if needs_approval {
                        self.confirm_input(
                            "允许访问这个候选网站吗？",
                            &page.label,
                            0.0,
                            settings.confirm_countdown_secs,
                        )
                        .await?;
                        self.journey(|j| j.approved_hosts.push(page.label.clone()))?;
                    }
                }
                Ok(match &step {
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
                        let wait = self.journey(|j| {
                            j.read(&page.address).is_none_or(|e| {
                                page.original
                                    .is_some_and(|s| s.topic == briefing::Topic::Models)
                                    && e.models.is_empty()
                            })
                        })?;
                        let finished = reads.collect(wait.then_some(&page.address)).await;
                        let mut available = self.journey(|j| {
                            for data in finished {
                                j.merge(data);
                            }
                            j.read(&page.address).cloned()
                        })?;
                        if available.is_none() && (inspect || repair) {
                            // Re-read only this source. Never navigate again or ask
                            // a model to guess whether a browser or HTTP read worked.
                            let retry = if page.original.is_some() && (inspect || desktop.is_none())
                            {
                                Reads::start(vec![page.clone()])
                                    .collect(Some(&page.address))
                                    .await
                                    .pop()
                            } else if let Some(desk) = desktop.as_deref_mut() {
                                self.inspect_page(desk, page, &browser, settings, goal, false)
                                    .await?
                                    .1
                            } else {
                                None
                            };
                            if let Some(data) = retry {
                                available = self.journey(|j| {
                                    j.merge(data);
                                    j.read(&page.address).cloned()
                                })?;
                            }
                        }
                        if let (Some(_), Some(seed)) = (&page.query, &available) {
                            let desk = desktop.as_deref_mut().context("缺少浏览器画面")?;
                            let walk = search::Walk {
                                job: self,
                                goal,
                                browser: &browser,
                                settings,
                                spoken,
                                page,
                            };
                            available = Some(walk.collect(desk, seed.clone()).await?);
                        }
                        available.map(Proof::Read)
                    }
                    Goal::Describe { format, .. } => {
                        self.describe(goal, *format, settings, spoken).await?
                    }
                    Goal::Publish => self.publish(&a).await?,
                    Goal::Screen(_) => anyhow::bail!("界面操作需要实时观察"),
                })
            }
            .await;
            let candidate = match candidate {
                Ok(p) => p,
                Err(e)
                    if e.is::<doudive_kernel::agenda::AgendaError>()
                        && self.journey(|j| j.withdrawn(&a))? =>
                {
                    continue
                }
                Err(e)
                    if e.is::<doudive_macos_sys::input::StaleClick>()
                        && !inspect
                        && matches!(step, Goal::Visit(_) | Goal::Foreground(_))
                        && self.journey(|j| j.agenda.unverified_effect() == Some(index))? =>
                {
                    // A single open was refused before dispatch. Discard
                    // its ticket and get an independent view, never reuse
                    // this path for unknown outcomes, search or publishing.
                    self.journey(|j| j.agenda.rejected_before_input(a))??;
                    self.save_progress()?;
                    stale_opens += 1;
                    if stale_opens > 3 {
                        let retry = self.journey(|j| j.agenda.begin(index))??;
                        self.journey(|j| j.agenda.fail(retry, Failure::Human))??;
                        problems.push(format!("{label} · 等待确认原窗口，未发送打开请求"));
                        stale_opens = 0;
                        continue;
                    }
                    self.wait_for_input(false).await?;
                    if let Some(desk) = desktop.as_deref_mut() {
                        desk.applied();
                        desk.next().await?;
                    }
                    continue;
                }
                Err(e)
                    if e.is::<continuity::Attention>()
                        || doudive_ark::responses::transport_interrupted(&e) =>
                {
                    self.check()?;
                    self.journey(|j| j.agenda.fail(a, Failure::Human))??;
                    self.save_progress()?;
                    problems.push(format!("{label} · {e}"));
                    bridge::append_log("本项待核对，继续处理独立步骤");
                    continue;
                }
                Err(e) => return Err(e),
            };
            self.check()?;
            stale_opens = 0;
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
                self.save_progress()?;
                self.feed.progress(done, total);
                bridge::append_log(&format!(
                    "{done}/{total} · 已核实 · {label} · {} ms",
                    started.elapsed().as_millis()
                ));
            } else {
                self.skills.lock().forget(goal);
                let phase = self.journey(|j| j.agenda.fail(a, Failure::NoEffect))??;
                if phase == Phase::Held {
                    problems.push(format!("第 {} 项未核实 · {label}", index + 1));
                    self.save_progress()?;
                    continue;
                }
                bridge::append_log(if phase == Phase::Repair {
                    "只为当前步骤重新选取核对方法"
                } else {
                    "缺少回执，先补读当前结果"
                });
            }
        }
        if !self.journey(|j| j.agenda.complete())? {
            // All of these addresses came from the accepted original plan.
            // A downloaded extract cannot prove that a required visit happened.
            for data in reads.finish().await {
                self.journey(|j| j.merge(data))?;
            }
            self.save_progress()?;
            let reason = problems.first().map_or("尚有未核实的步骤", String::as_str);
            return self.pause_for_page(reason);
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
    async fn describe(
        &self,
        goal: &str,
        format: report::Format,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Option<Proof>> {
        let facts = self.journey(|j| j.facts())?;
        if format == report::Format::Research {
            return search::describe(self, goal, settings, spoken, &facts)
                .await
                .map(|d| d.map(Proof::Draft));
        }
        if format == report::Format::ModelList {
            if let Some(list) = writer::model_list(&facts) {
                return Ok(Some(Proof::Draft(list)));
            }
        }
        let compare = format == report::Format::Comparison;
        let request = self.journey(|j| j.writer.request(goal, &facts, compare))?;
        let result = self.reason(Role::Compose, settings, request, spoken).await;
        match result {
            Ok(value) => Ok(self
                .journey(|j| j.writer.merge(value, &facts, compare))?
                .map(Proof::Draft)),
            Err(e) if e.is::<serde_json::Error>() => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) async fn before_issue(&self, a: &Attempt) -> Result<()> {
        loop {
            self.before_effect().await?;
            let desktop = self.journey(|j| {
                !matches!(
                    j.plan.steps.get(a.index()).map(|s| &s.criterion),
                    Some(Goal::Publish) | None
                )
            })?;
            if desktop {
                self.wait_for_screen().await?;
                self.wait_for_input(false).await?;
                if self.active_task.lock().surface.is_some() {
                    self.require_surface().await?;
                }
            }
            if self.journey(|j| self.feed.try_issue(&mut j.agenda, a))?? {
                break;
            }
        }
        self.save_progress()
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
        let prior = desktop::launch_pid(app);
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
        Ok(desk
            .arrive_app(self, app, prior)
            .await?
            .map(|_| Proof::Foreground(app.to_owned())))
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
        let runtime = self.runtime.clone();
        tokio::task::spawn_blocking(move || {
            publish_once(&publication, &body, inspect, || {
                doudive_documents::publish_markdown_recording(
                    &body,
                    &date,
                    || token.load(Ordering::Acquire),
                    |path| {
                        let pending = {
                            let mut slot = runtime.active_task.lock();
                            ensure!(
                                !token.load(Ordering::Acquire)
                                    && Arc::ptr_eq(&token, &runtime.interrupt.abort_flag()),
                                "任务已切换"
                            );
                            slot.journey.as_mut().context("计划已失效")?.candidate =
                                Some(path.into());
                            runtime.prepare_persist(&mut slot)
                        };
                        runtime.flush_recovery_blocking(pending);
                        Ok(())
                    },
                )
            })
        })
        .await?
    }
}

/// A publication may have completed just as the user took control. On
/// resume, read the recorded path without ever invoking the creator twice.
pub(super) fn publish_once(
    publication: &Mutex<Option<PathBuf>>,
    body: &str,
    inspect: bool,
    create: impl FnOnce() -> Result<PathBuf>,
) -> Result<Option<Proof>> {
    let mut receipt = publication.lock();
    if receipt.is_none() {
        if inspect {
            return Ok(None);
        }
        *receipt = Some(create()?);
    }
    Ok(receipt
        .as_ref()
        .filter(|path| doudive_documents::matches_markdown(path, body))
        .map(|path| Proof::Written(path.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_host_approval_is_exact_and_does_not_survive_restore() {
        let goal = "请比较腾讯云和阿里最新上架了哪些模型";
        let mut plan = Plan::catalog(goal).unwrap();
        let name = plan
            .steps
            .iter()
            .find_map(|s| match &s.criterion {
                Goal::Read(page) => Some(page.label.clone()),
                _ => None,
            })
            .unwrap();
        plan.proposed_hosts = vec![name.clone(), "second.example".into()];
        let mut j = Journey::new(plan, &Settings::default(), false, false).unwrap();
        assert!(j.needs_host(&name));
        assert!(j.pending_reads().iter().all(|page| page.label != name));
        j.approved_hosts.push(name.clone());
        assert!(j.pending_reads().iter().any(|page| page.label == name));
        assert!(j.needs_host("second.example"));
        j.restored = true;
        j.resume_checked().unwrap();
        assert!(j.needs_host(&name));
        assert!(j.pending_reads().iter().all(|page| page.label != name));
    }

    #[tokio::test]
    async fn a_missing_source_does_not_wait_for_an_unrelated_download() {
        let mut reads = Reads::default();
        reads.pending.extend(["fast".into(), "slow".into()]);
        reads.jobs.spawn(std::future::pending());
        reads.jobs.spawn(async { ("fast".into(), None) });
        let result =
            tokio::time::timeout(Duration::from_secs(1), reads.collect(Some("fast"))).await;
        assert!(result.unwrap().is_empty());
        assert!(reads.pending.contains("slow") && !reads.pending.contains("fast"));
    }
}
