//! Journal outcomes, never a queue of calls. On a new launch the original
//! request is compiled again under today's policy. No task starts on load.
use super::*;
use doudive_config::Checkpoint;
use std::time::{SystemTime, UNIX_EPOCH};

const LIFETIME: Duration = Duration::from_secs(24 * 3600);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Serialize, Deserialize)]
enum Recipe {
    Planning,
    Catalog,
    Literal,
    Queries(Vec<search::Query>),
    Proposal(planner::Proposal),
}
impl Recipe {
    fn from_goal(goal: &str, j: &Journey) -> Option<Self> {
        if j.plan.on_screen() {
            return None;
        }
        if let Some(draft) = &j.recipe {
            return Some(Self::Proposal(draft.clone()));
        }
        let queries = j
            .plan
            .steps
            .iter()
            .filter_map(|step| match &step.criterion {
                Goal::Read(page) => page.query.clone(),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !queries.is_empty() {
            return Some(Self::Queries(queries));
        }
        if Plan::catalog(goal).is_some() {
            return Some(Self::Catalog);
        }
        Some(Self::Literal)
    }
    fn compile(&self, goal: &str) -> Option<Plan> {
        match self {
            Self::Catalog => Plan::catalog(goal),
            Self::Literal => sources::WebRequest::new(goal).ok()?.literal_plan(),
            Self::Queries(q) => search::Request::read(goal).ok()??.expanded_plan(q).ok(),
            Self::Proposal(draft) => Plan::compile(goal, draft),
            Self::Planning => None,
        }
    }
}

/// Typed public research can lose its first request before a plan exists.
/// Do not persist an arbitrary instruction, screen or unconfirmed transcript.
fn public_request(goal: &str) -> bool {
    !policy::sensitive(goal)
        && (Plan::catalog(goal).is_some()
            || search::Request::read(goal).is_ok_and(|q| q.is_some())
            || (policy::explicit_save(goal) && sources::WebRequest::new(goal).is_ok()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    expires: u64,
    goal: String,
    recipe: Recipe,
    receipts: Vec<(usize, Proof)>,
    #[serde(default)]
    pending_read: Option<Extract>,
    #[serde(default)]
    expanded: bool,
    withhold_file: bool,
    issued: Option<usize>,
    candidate: Option<PathBuf>,
}
impl Record {
    fn capture(work: &focus::Work) -> Option<Self> {
        let goal = work.goal.as_deref()?;
        if policy::sensitive(goal) {
            return None;
        }
        let audit = work.audit.lock();
        if audit.scope_changed {
            return None;
        }
        let mut r = Self {
            withhold_file: audit.withhold_file,
            expires: now() + LIFETIME.as_secs(),
            goal: goal.into(),
            recipe: Recipe::Planning,
            receipts: vec![],
            pending_read: None,
            expanded: false,
            issued: None,
            candidate: None,
        };
        if let Some(j) = &work.journey {
            if j.agenda.complete()
                || j.agenda
                    .entries()
                    .any(|(_, phase, _)| phase == Phase::Denied)
            {
                return None;
            }
            r.expanded = j.expanded;
            r.recipe = Recipe::from_goal(goal, j)?;
            let mut compiled = r.recipe.compile(goal)?;
            if audit.withhold_file && compiled.saves() {
                let last = compiled.steps.pop()?;
                if last.criterion != Goal::Publish || compiled.saves() {
                    return None;
                }
            }
            if compiled != j.plan {
                return None;
            }
            r.receipts = j
                .agenda
                .entries()
                .enumerate()
                .filter_map(|(i, (_, _, p))| p.map(|v| (i, v.clone())))
                .collect();
            // A long read may span multiple screens and original articles.
            // Keep it distinct from a completed read receipt.
            r.pending_read = j.agenda.entries().find_map(|(g, _, p)| match g {
                Goal::Read(page) if page.query.is_some() && p.is_none() => j
                    .extracts
                    .iter()
                    .find(|e| e.address == page.address)
                    .cloned(),
                _ => None,
            });
            // Issuing the publish ticket only permits preparing a private
            // temporary file. Only the second journal entry written by
            // the link callback marks an uncertain final publication.
            r.issued = j
                .agenda
                .unverified_effect()
                .filter(|&i| j.plan.steps[i].criterion != Goal::Publish || j.candidate.is_some());
            r.candidate = j.candidate.clone();
        } else if !work.planning || !public_request(goal) {
            return None;
        }
        Some(r)
    }

    fn restore(self, settings: &Settings, epoch: std::sync::Weak<()>) -> Result<focus::Work> {
        let parent = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("目录未知")?
            .join("Downloads");
        self.rebind(settings, epoch, &parent)
    }

    fn rebind(
        self,
        settings: &Settings,
        epoch: std::sync::Weak<()>,
        parent: &std::path::Path,
    ) -> Result<focus::Work> {
        let left = self.expires.saturating_sub(now());
        ensure!(
            (1..=LIFETIME.as_secs()).contains(&left)
                && policy::enabled(settings, &self.goal)
                && !policy::sensitive(&self.goal),
            "恢复记录过期或当前策略不允许"
        );
        let mut work = focus::Work::default();
        work.audit.lock().withhold_file = self.withhold_file;
        if matches!(self.recipe, Recipe::Planning) {
            ensure!(
                public_request(&self.goal)
                    && self.receipts.is_empty()
                    && self.pending_read.is_none()
                    && self.issued.is_none()
                    && self.candidate.is_none(),
                "原任务无法重新规划"
            );
            work.planning = true;
        } else {
            let plan = self
                .recipe
                .compile(&self.goal)
                .context("任务来源发生变化")?;
            ensure!(!plan.on_screen(), "不能恢复临时界面操作");
            let mut j = Journey::new(plan, settings, false, false)?;
            j.apply_delivery(&work.audit.lock())?;
            j.credentials = Some(epoch);
            j.restored = true;
            j.expanded = self.expanded;
            if let Recipe::Proposal(draft) = self.recipe {
                j.recipe = Some(draft)
            }
            for (i, p) in self.receipts {
                ensure!(
                    !matches!(p, Proof::Written(_) | Proof::Screen(_)),
                    "无效恢复信息"
                );
                let a = j.agenda.begin(i)?;
                j.agenda.verify(a, p)?;
            }
            if let Some(partial) = self.pending_read {
                ensure!(
                    j.agenda
                        .ready()
                        .any(|i| matches!(&j.plan.steps[i].criterion, Goal::Read(page)
                    if search::valid_partial(page, &partial))),
                    "未完成的阅读与当前任务不符"
                );
                j.extracts.push(partial);
            }
            ensure!(!j.agenda.complete(), "该任务已完成");
            if let Some(i) = self.issued {
                j.agenda.begin_input(i)?;
                j.agenda.resume();
            }
            if let Some(path) = self.candidate {
                ensure!(
                    path.is_absolute()
                        && path.parent() == Some(parent)
                        && path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| s.starts_with("资料整理-") && s.ends_with(".md"))
                        && self
                            .issued
                            .is_some_and(|i| matches!(j.plan.steps[i].criterion, Goal::Publish)),
                    "保存位置无效"
                );
                j.candidate = Some(path.clone());
                *j.published.lock() = Some(path);
            }
            work.journey = Some(j);
        }
        work.goal = Some(self.goal);
        work.recover_until = Some(Instant::now() + Duration::from_secs(left));
        work.pause();
        Ok(work)
    }
}

pub(in crate::orchestrator) enum PendingRecovery {
    None,
    Clear {
        seq: u64,
    },
    Save {
        seq: u64,
        bytes: Vec<u8>,
        scope: [u8; 32],
    },
}

impl DoudiveRuntime {
    fn recovery_scope(&self, settings: &Settings) -> Result<[u8; 32]> {
        Ok(Checkpoint::scope(
            &self.api_key.read().0,
            &serde_json::to_vec(&policy::ScopeKey::new(settings))?,
        ))
    }

    pub(in crate::orchestrator) fn clear_recovery(&self) {
        let Some(store) = self.recovery.get().cloned() else {
            return;
        };
        let seq = self.recovery_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let seq_ref = self.recovery_seq.clone();
        let io = self.recovery_io.clone();
        self.rt_handle.spawn_blocking(move || {
            let _guard = io.lock();
            if seq != seq_ref.load(Ordering::Acquire) {
                return;
            }
            if store.clear().is_err() {
                bridge::append_log("未能移除本机恢复记录");
            }
        });
    }

    /// Called only by the regular GUI, never CLI, diagnostics or replay.
    pub fn load_unfinished(self: &Arc<Self>) {
        if self.has_fixture() {
            return;
        }
        let Ok(store) = Checkpoint::local() else {
            bridge::append_log("登录钥匙串不可用，未完成的任务仅在本次运行中保留");
            return;
        };
        let store = Arc::new(store);
        // Perform checkpoint disk read BEFORE acquiring active_task.lock().
        let read_result = (|| -> Result<Option<focus::Work>> {
            let settings = self.settings.read().clone();
            let record = store.load::<Record>(&self.recovery_scope(&settings)?)?;
            record
                .map(|r| r.restore(&settings, self.ark.read().credential_epoch()))
                .transpose()
        })();
        let mut tip_msg = None;
        let mut pending = PendingRecovery::None;
        let mut should_clear = false;
        {
            let mut slot = self.active_task.lock();
            if self.recovery.set(store).is_err() {
                return;
            }
            if slot.goal.is_some() || slot.stamp().generation != 0 {
                pending = self.prepare_persist(&mut slot);
            } else {
                match read_result {
                    Ok(Some(work)) => {
                        *slot = work;
                        let progress = slot
                            .journey
                            .as_ref()
                            .and_then(Journey::paused_progress)
                            .unwrap_or_else(|| "尚在规划".into());
                        bridge::set_held(true);
                        bridge::set_task_caption(slot.goal.as_deref().and_then(|goal| {
                            activity::caption(goal, self.settings.read().operating_mode)
                        }));
                        self.expire_paused(&slot);
                        tip_msg = Some(format!(
                            "已找回未完成任务 · {progress} · 输入「继续」接着做"
                        ));
                    }
                    Ok(None) => {}
                    Err(_) => {
                        should_clear = true;
                    }
                }
            }
        }
        if !matches!(pending, PendingRecovery::None) {
            self.flush_recovery(pending);
        }
        if should_clear {
            self.clear_recovery();
            bridge::append_log("恢复记录已过期、损坏或与当前设置不符，未执行任何操作");
        }
        if let Some(msg) = tip_msg {
            self.tip(&msg);
        }
    }

    /// Snapshot and serialize checkpoint payload while holding `active_task.lock()`,
    /// performing ZERO disk I/O. Caller MUST drop `active_task.lock()` and then
    /// pass the returned `PendingRecovery` to `flush_recovery` (or `flush_recovery_blocking`).
    pub(in crate::orchestrator) fn prepare_persist(
        &self,
        slot: &mut focus::Work,
    ) -> PendingRecovery {
        if self.recovery.get().is_none() {
            return PendingRecovery::None;
        }
        let Some(record) = Record::capture(slot) else {
            slot.recover_until = None;
            let seq = self.recovery_seq.fetch_add(1, Ordering::AcqRel) + 1;
            return PendingRecovery::Clear { seq };
        };
        let prepared = (|| -> Result<(Vec<u8>, [u8; 32])> {
            let settings = self.settings.read().clone();
            ensure!(
                slot.journey.as_ref().is_none_or(|j| j.settings
                    == policy::ScopeKey::new(&settings)
                    && j.credentials
                        .as_ref()
                        .is_some_and(|epoch| epoch.ptr_eq(&self.ark.read().credential_epoch()))),
                "任务环境已变化"
            );
            Ok((
                serde_json::to_vec(&record)?,
                self.recovery_scope(&settings)?,
            ))
        })();
        let seq = self.recovery_seq.fetch_add(1, Ordering::AcqRel) + 1;
        match prepared {
            Ok((bytes, scope)) => {
                if !slot.stamp().paused || slot.recover_until.is_none() {
                    slot.recover_until = Some(Instant::now() + LIFETIME);
                }
                PendingRecovery::Save { seq, bytes, scope }
            }
            Err(_) => {
                slot.recover_until = None;
                bridge::append_log("无法安全更新本机记录，本任务仅可在本次运行中继续");
                PendingRecovery::Clear { seq }
            }
        }
    }

    fn execute_recovery_io(
        store: &Checkpoint,
        seq_ref: &std::sync::atomic::AtomicU64,
        io: &Mutex<()>,
        pending: PendingRecovery,
    ) {
        let _guard = io.lock();
        match pending {
            PendingRecovery::None => {}
            PendingRecovery::Clear { seq } => {
                if seq != seq_ref.load(Ordering::Acquire) {
                    return;
                }
                if store.clear().is_err() {
                    bridge::append_log("未能移除本机恢复记录");
                }
            }
            PendingRecovery::Save { seq, bytes, scope } => {
                if seq != seq_ref.load(Ordering::Acquire) {
                    return;
                }
                if store.save(&bytes, &scope).is_err() {
                    let _ = store.clear();
                    bridge::append_log("无法安全更新本机记录，本任务仅可在本次运行中继续");
                }
            }
        }
    }

    /// Flush prepared recovery payload inside `spawn_blocking` (NEVER while holding
    /// `active_task.lock()` and NEVER blocking a Tokio async worker).
    pub(in crate::orchestrator) fn flush_recovery(&self, pending: PendingRecovery) {
        if matches!(pending, PendingRecovery::None) {
            return;
        }
        let Some(store) = self.recovery.get().cloned() else {
            return;
        };
        let seq_ref = self.recovery_seq.clone();
        let io = self.recovery_io.clone();
        self.rt_handle.spawn_blocking(move || {
            Self::execute_recovery_io(&store, &seq_ref, &io, pending);
        });
    }

    /// Flush prepared recovery payload synchronously on an already-blocking worker
    /// (e.g. publish-link durability callback), AFTER `active_task.lock()` is dropped.
    pub(in crate::orchestrator) fn flush_recovery_blocking(&self, pending: PendingRecovery) {
        if matches!(pending, PendingRecovery::None) {
            return;
        }
        let Some(store) = self.recovery.get() else {
            return;
        };
        Self::execute_recovery_io(store, &self.recovery_seq, &self.recovery_io, pending);
    }

    pub(in crate::orchestrator) fn expire_paused(self: &Arc<Self>, slot: &focus::Work) {
        let held = slot.stamp();
        let Some(remaining) = slot.remaining() else {
            return;
        };
        let weak = Arc::downgrade(self);
        self.rt_handle.spawn(async move {
            tokio::time::sleep(remaining).await;
            if let Some(rt) = weak.upgrade() {
                let expired = {
                    let mut slot = rt.active_task.lock();
                    slot.expire(held)
                };
                if expired {
                    rt.clear_recovery();
                    bridge::set_task_caption(None);
                    bridge::set_held(false);
                    bridge::set_waiting(None);
                    rt.nack_context.lock().take();
                }
            }
        });
    }
}

impl Execution {
    pub(super) fn save_progress(&self) -> Result<()> {
        let pending = {
            let mut slot = self.active_task.lock();
            self.check()?;
            ensure!(
                Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()),
                "任务已切换"
            );
            self.prepare_persist(&mut slot)
        };
        self.flush_recovery(pending);
        Ok(())
    }
    pub(super) fn planning(&self, goal: &str, spoken: bool) -> Result<()> {
        if spoken || policy::sensitive(goal) || self.private.load(Ordering::Acquire) {
            return Ok(());
        }
        let persist = public_request(goal);
        let pending = {
            let mut slot = self.active_task.lock();
            self.check()?;
            ensure!(
                Arc::ptr_eq(&self.token, &self.interrupt.abort_flag())
                    && slot.goal.as_deref() == Some(goal),
                "任务已切换"
            );
            slot.planning = true;
            if persist {
                self.prepare_persist(&mut slot)
            } else {
                PendingRecovery::None
            }
        };
        self.flush_recovery(pending);
        Ok(())
    }

    // Proposing a desktop guide ends planning. A later disconnect must
    // reuse the live receipts instead of starting a new decomposition.
    pub(super) fn finish_planning(&self) -> Result<()> {
        let mut slot = self.active_task.lock();
        self.check()?;
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()),
            "任务已切换"
        );
        slot.planning = false;
        Ok(())
    }
}

impl focus::Work {
    /// Keep one unfinished desktop task in this process. Nothing here is
    /// persisted. A stale timeout must not discard an unissued first step
    /// or a window-bound task waiting for a fresh user direction.
    pub(in crate::orchestrator) fn retain_in_session(&self, hold: continuity::Hold) -> bool {
        let Some(goal) = self.goal.as_deref() else {
            return false;
        };
        if !matches!(hold, continuity::Hold::Review | continuity::Hold::Network)
            || self.private.load(Ordering::Acquire)
            || self.journey.is_some()
            || self.recover_until.is_some()
            || goal.trim().is_empty()
            || policy::sensitive(goal)
            || forms::matching::private_context(goal)
        {
            return false;
        }
        let audit = self.audit.lock();
        !audit.scope_changed
            && (audit.may_enter(true)
                || (self.planning && audit.may_enter(false))
                || (self.resume_surface().is_some() && audit.resumable(goal)))
    }

    pub(in crate::orchestrator) fn resumable_after(&self, error: Option<&anyhow::Error>) -> bool {
        if self.journey.as_ref().is_some_and(Journey::can_pause) {
            return true;
        }
        let Some(goal) = self.goal.as_deref() else {
            return false;
        };
        if self.private.load(Ordering::Acquire) || goal.trim().is_empty() || policy::sensitive(goal)
        {
            return false;
        }
        let audit = self.audit.lock();
        let reviewable_pause = error.is_some_and(|e| {
            e.chain().any(|c| {
                c.is::<continuity::Exhausted>()
                    || c.is::<continuity::Attention>()
                    || c.is::<continuity::Ambiguous>()
            })
        });
        (self.surface.is_some() && audit.resumable(goal))
            || (!audit.scope_changed && reviewable_pause)
            // The OS may fail to confirm the first launch before a window
            // can be bound. Offer an explicit, short-lived review only.
            || (self.journey.is_none()
                && !audit.scope_changed
                && error.is_some_and(|e| e.is::<doudive_macos_sys::input::UnconfirmedLaunch>())
                && audit.resumable(goal))
            || (self.journey.is_none()
                && (audit.may_enter(true) || (self.planning && audit.may_enter(false)))
                && error.is_some_and(doudive_ark::responses::transport_interrupted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const READ:&str="用 Safari 阅读 https://www.rust-lang.org/ 和 https://go.dev/doc/ ，对比它们的用途，然后在下载目录生成 Markdown 文件";
    fn slot() -> focus::Work {
        let mut slot = focus::Work::default();
        slot.goal = Some(READ.into());
        let plan = sources::WebRequest::new(READ)
            .unwrap()
            .literal_plan()
            .unwrap();
        slot.journey = Some(Journey::new(plan, &Settings::default(), false, false).unwrap());
        slot
    }
    fn restart(slot: &focus::Work) -> Record {
        serde_json::from_slice(&serde_json::to_vec(&Record::capture(slot).unwrap()).unwrap())
            .unwrap()
    }
    fn advance(j: &mut Journey, stop: usize) {
        for _ in 0..stop {
            let (a, goal) = j.next(None).unwrap().unwrap();
            let proof=match goal {
                Goal::Visit(page)=>{j.agenda.issue(&a).unwrap();Proof::Visited(page.address)}
                Goal::Read(p)=>Proof::Read(p.extract("This example contains enough public material to verify the correct source on resumption.").unwrap()),
                Goal::Describe{sources,..}=>Proof::Draft(Draft{answer:"response".into(),markdown:"# Verified result".into(),cited:sources}),
                _=>panic!("Unexpected task")
            };
            j.agenda.verify(a, proof).unwrap();
        }
    }
    #[test]
    fn only_current_eligible_desktop_work_outlives_a_temporary_timeout() {
        use continuity::Hold;
        let mut w = focus::Work::default();
        w.goal = Some("查看 Alpine ，再检查 Forest 的预览".into());
        assert!(!w.retain_in_session(Hold::Review));
        w.audit.lock().wait_for_entry();
        assert!(w.retain_in_session(Hold::Review));
        assert!(w.retain_in_session(Hold::Network));
        assert!(!w.retain_in_session(Hold::Scope));
        assert!(Record::capture(&w).is_none());
        w.recover_until = Some(Instant::now() + LIFETIME);
        assert!(!w.retain_in_session(Hold::Network));
        w.recover_until = None;
        w.private.store(true, Ordering::Release);
        assert!(!w.retain_in_session(Hold::Review));
        w.private.store(false, Ordering::Release);
        w.goal = Some("核对验证码".into());
        assert!(!w.retain_in_session(Hold::Review));
        w.invalidate();
        assert!(!w.retain_in_session(Hold::Network));
        let public = slot();
        assert!(!public.retain_in_session(Hold::Network));
    }
    #[test]
    fn first_launch_without_a_window_can_be_reviewed_but_not_persisted() {
        use doudive_macos_sys::input::UnconfirmedLaunch;
        let e = anyhow::Error::new(UnconfirmedLaunch::Application).context("action");
        let mut w = focus::Work::default();
        w.goal = Some("调出 Vector Studio 看看配色".into());
        assert!(!w.resumable_after(Some(&e)));
        w.audit
            .lock()
            .begin_feedback(doudive_kernel::Action::Navigate);
        assert!(w.resumable_after(Some(&e)));
        assert!(!w.retain_in_session(continuity::Hold::Review));
        assert!(Record::capture(&w).is_none());
        assert!(!w.resumable_after(Some(&anyhow::anyhow!(e.to_string()))));
        w.private.store(true, Ordering::Release);
        assert!(!w.resumable_after(Some(&e)));
    }
    #[test]
    fn network_hold_includes_planning_and_first_observation_but_never_a_replay() {
        let disconnected =
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        let mut w = focus::Work::default();
        w.goal = Some("在 Arbor 看色板，再去 Grove 查看图例".into());
        let hold = |w: &focus::Work, stopped: bool| {
            let error = Some(&disconnected);
            continuity::Hold::decide(error, stopped, false, false, w.resumable_after(error))
        };
        assert_eq!(hold(&w, false), None);
        w.planning = true;
        assert!(w.resumable_after(Some(&disconnected)));
        assert_eq!(hold(&w, false), Some(continuity::Hold::Network));
        assert_eq!(hold(&w, true), None);
        assert!(!w.resumable_after(Some(&anyhow::anyhow!("bad parameters"))));
        assert!(Record::capture(&w).is_none());
        w.planning = false;
        w.audit.lock().wait_for_entry();
        assert!(w.resumable_after(Some(&disconnected)));
        assert_eq!(hold(&w, false), Some(continuity::Hold::Network));
        w.private.store(true, Ordering::Release);
        assert_eq!(hold(&w, false), None);
        w.private.store(false, Ordering::Release);
        w.audit
            .lock()
            .begin_feedback(doudive_kernel::Action::Navigate);
        assert_eq!(hold(&w, false), None);
        assert!(!w.audit.lock().may_enter(true));
    }

    #[test]
    fn connection_loss_before_the_first_plan_does_not_erase_the_request() {
        let mut w = slot();
        w.journey = None;
        w.planning = true;
        let error = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NetworkDown));
        assert!(w.resumable_after(Some(&error)));
        let r = restart(&w)
            .restore(&Settings::default(), Default::default())
            .unwrap();
        assert!(r.planning && r.stamp().paused && !r.stamp().occupied);
        assert_eq!(r.goal.as_deref(), Some(READ));
        let mut expired = restart(&w);
        expired.expires = now() - 1;
        assert!(expired
            .restore(&Settings::default(), Default::default())
            .is_err());
        w.goal = Some("用 Safari 将我的密码保存到下载目录的 MD 文件".into());
        assert!(!w.resumable_after(Some(&error)));
        assert!(Record::capture(&w).is_none());
    }
    #[test]
    fn cold_start_retains_a_partially_read_feed_but_never_completes_it_early() {
        let goal = "用 Safari 在推特搜一下海洋塑料回收项目，尽量详细地整理";
        let q = search::Query {
            focus: "海洋塑料回收项目".into(),
            terms: "海洋塑料回收".into(),
        };
        let plan = search::Request::read(goal)
            .unwrap()
            .unwrap()
            .plan(&[q])
            .unwrap();
        let mut w = focus::Work::default();
        w.goal = Some(goal.into());
        let mut j = Journey::new(plan, &Settings::default(), false, true).unwrap();
        advance(&mut j, 1);
        let (_, Goal::Read(page)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        let link = url::Url::parse("https://x.com/team/status/123456").unwrap();
        let fact = search::extract(
            &page,
            "We started a new ocean cleanup project across the Pacific.",
            &[(0, link)],
        )
        .unwrap();
        j.extracts.push(fact);
        w.journey = Some(j);
        let mut r = restart(&w)
            .restore(&Settings::default(), Default::default())
            .unwrap();
        assert!(r.stamp().paused);
        let j = r.journey.as_mut().unwrap();
        assert_eq!(j.status(), (1, 3));
        assert_eq!(j.extracts[0].hits.len(), 1);
        assert!(j.facts().is_empty());
        assert!(matches!(j.next(None).unwrap().unwrap().1, Goal::Read(_)));
        let mut altered = restart(&w);
        altered.pending_read.as_mut().unwrap().hits[0].url = "https://example.com/".into();
        assert!(altered
            .restore(&Settings::default(), Default::default())
            .is_err());
    }
    #[test]
    fn an_older_completed_scroll_and_an_open_empty_query_survive_upgrade() {
        let goal =
            "请用 Safari 在推特搜一下海洋塑料回收项目，尽量完整，在下载目录创建 Markdown 文件";
        let request = search::Request::read(goal).unwrap().unwrap();
        let q = |terms: &str| search::Query {
            focus: "海洋塑料回收项目".into(),
            terms: terms.into(),
        };
        let plan = request
            .plan(&[q("海洋塑料回收"), q("海洋 项目进展")])
            .unwrap();
        let mut j = Journey::new(plan, &Settings::default(), false, true).unwrap();
        advance(&mut j, 1);
        let (a, Goal::Read(p)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        let u = url::Url::parse("https://x.com/team/status/12345678").unwrap();
        let mut e = search::extract(
            &p,
            "The project is continuing across the Pacific Ocean.",
            &[(0, u)],
        )
        .unwrap();
        e.survey=serde_json::from_value(serde_json::json!({"initial":1,"scrolls":10,"stagnant":0,"moving":false,"picks":[0],"inspected":1,"issued":null,"finished":true})).unwrap();
        j.agenda.verify(a, Proof::Read(e)).unwrap();
        advance(&mut j, 1);
        let mut w = focus::Work::default();
        w.goal = Some(goal.into());
        w.journey = Some(j);
        let mut old = serde_json::to_value(restart(&w)).unwrap();
        old.as_object_mut().unwrap().remove("expanded");
        old["receipts"][1][1]["Read"]["survey"]
            .as_object_mut()
            .unwrap()
            .remove("retried");
        let record: Record = serde_json::from_value(old).unwrap();
        let mut recovered = record
            .restore(&Settings::default(), Default::default())
            .unwrap();
        let j = recovered.journey.as_mut().unwrap();
        assert_eq!(j.status(), (3, 6));
        let (_, Goal::Read(next)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(next.query.unwrap().terms, "海洋 项目进展");
        assert_eq!(j.facts()[0].hits.len(), 1);
    }
    #[test]
    fn a_lost_navigation_preserves_earlier_readings_and_only_inspects_the_uncertain_step() {
        let mut w = slot();
        let j = w.journey.as_mut().unwrap();
        advance(j, 2);
        let lost = j.agenda.begin_input(2).unwrap();
        let mut resumed = restart(&w)
            .restore(&Settings::default(), Default::default())
            .unwrap();
        assert!(resumed.stamp().paused && !resumed.stamp().occupied);
        assert!(resumed.remaining().unwrap() > focus::RESUME_LIMIT);
        let j = resumed.journey.as_mut().unwrap();
        assert_eq!(j.status(), (2, 6));
        assert_eq!(j.facts().len(), 1);
        assert!(j.agenda.issue(&lost).is_err());
        let (inspect, _) = j.next(None).unwrap().unwrap();
        assert_eq!((inspect.index(), inspect.phase()), (2, Phase::Inspect));
        assert!(j.agenda.issue(&inspect).is_err());
        let mut corrupt = restart(&w);
        corrupt.receipts[0].1 = Proof::Visited("https://example.com/".into());
        assert!(corrupt
            .restore(&Settings::default(), Default::default())
            .is_err());
        resumed.invalidate();
        assert!(Record::capture(&resumed).is_none());
    }
    #[test]
    fn a_withdrawn_save_never_returns_even_if_planning_or_reading_is_interrupted() {
        let mut w = slot();
        w.audit.lock().withhold_file = true;
        w.journey
            .as_mut()
            .unwrap()
            .apply_delivery(&w.audit.lock())
            .unwrap();
        advance(w.journey.as_mut().unwrap(), 2);
        let r = restart(&w)
            .restore(&Settings::default(), Default::default())
            .unwrap();
        assert!(r.audit.lock().withhold_file);
        let j = r.journey.unwrap();
        assert_eq!(j.status(), (2, 5));
        assert!(!j.plan.saves());
        w.journey = None;
        w.planning = true;
        let r = restart(&w)
            .restore(&Settings::default(), Default::default())
            .unwrap();
        assert!(r.audit.lock().withhold_file && r.planning);
        w.audit.lock().scope_changed = true;
        assert!(Record::capture(&w).is_none());
    }
    #[test]
    fn a_crash_before_the_link_callback_keeps_the_unissued_publication_ready() {
        let mut w = slot();
        let j = w.journey.as_mut().unwrap();
        advance(j, 5);
        j.agenda.begin_input(5).unwrap();
        let record = restart(&w);
        assert!(record.issued.is_none());
        let mut r = record
            .restore(&Settings::default(), Default::default())
            .unwrap();
        let (a, target) = r.journey.as_mut().unwrap().next(None).unwrap().unwrap();
        assert_eq!(a.phase(), Phase::Ready);
        assert_eq!(target, Goal::Publish);
    }
    #[test]
    fn a_crash_after_publish_recovers_the_same_file_without_repeating_creation() {
        let mut w = slot();
        let j = w.journey.as_mut().unwrap();
        advance(j, 5);
        j.agenda.begin_input(5).unwrap();
        let root = std::env::temp_dir().join(format!("recovery-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("资料整理-2026-01-01.md");
        j.candidate = Some(path.clone());
        let journal = restart(&w);
        std::fs::write(&path, "# Verified result").unwrap();
        let mut r = journal
            .rebind(&Settings::default(), Default::default(), &root)
            .unwrap();
        let j = r.journey.as_mut().unwrap();
        let (a, g) = j.next(None).unwrap().unwrap();
        assert_eq!(g, Goal::Publish);
        assert_eq!(a.phase(), Phase::Inspect);
        let proof = runner::publish_once(&j.published, &j.proof().unwrap().markdown, true, || {
            panic!("duplicate")
        })
        .unwrap()
        .unwrap();
        j.agenda.verify(a, proof).unwrap();
        assert!(j.result().unwrap().contains("资料整理"));
        assert!(Record::capture(&r).is_none());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
