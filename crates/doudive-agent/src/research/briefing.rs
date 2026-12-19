//! A public-information request does not depend on the user's old
//! window. This route has no mechanism for replaying a Seed tool, old
//! click, selection or screenshot. Use only complete, admitted goals.
use super::*;
#[path = "briefing/evidence.rs"]
mod evidence;
#[path = "briefing/plan.rs"]
mod plan;
#[path = "briefing/report.rs"]
mod report;
use evidence::Evidence;
pub(in crate::orchestrator) use plan::Brief;
use report::Notes;

impl Brief {
    pub fn independent_request(goal: &str, settings: &Settings) -> Option<Self> {
        if settings.operating_mode != OperatingMode::Live
            || settings.require_wake_word
            || !doudive_ark::verification::standard(&settings.custom_instructions)
        {
            return None;
        }
        Self::read(goal).filter(Self::independent)
    }
}

impl Execution {
    pub(in crate::orchestrator) async fn answer_bulletins(
        &self,
        plan: Brief,
        spoken: bool,
    ) -> Result<()> {
        self.check()?;
        let settings = self.settings.read().clone();
        ensure!(
            self.scope.unrestricted()
                && plan.independent()
                && settings.operating_mode == OperatingMode::Live
                && !self.api_key.read().0.is_empty(),
            "当前设置不允许独立查询"
        );
        self.conversation.lock().take();
        let sources = plan.sources();
        bridge::append_log("正在核对官方公告，不使用原窗口的画面或操作");
        bridge::set_status(PillStatusCode::Thinking, "查阅官方公告");
        let http = evidence::public_client()?;
        let mut workers = tokio::task::JoinSet::new();
        for source in sources.iter().copied() {
            let client = http.clone();
            workers.spawn(async move {
                let data = evidence::fetch(&client, source).await;
                (source, data)
            });
        }
        let mut items = vec![];
        while let Some(job) = workers.join_next().await {
            self.check()?;
            let (source, result) = job?;
            let label = if result.is_ok() {
                "已读取"
            } else {
                "暂未读到"
            };
            bridge::append_log(&format!(
                "{label}{} · {}",
                source.vendor.name(),
                source.topic.label()
            ));
            if let Ok(data) = result {
                items.push(data);
            }
        }
        items.sort_by_key(|e| sources.iter().position(|s| *s == e.source));
        ensure!(
            !items.is_empty(),
            "未读到带日期的官方公告，可指定浏览器查看原页"
        );
        let notes = self.summarize(&plan, &items, spoken, &settings).await?;
        self.check()?;
        self.tip(&notes.answer(&plan));
        Ok(())
    }

    async fn summarize(
        &self,
        plan: &Brief,
        items: &[Evidence],
        spoken: bool,
        settings: &Settings,
    ) -> Result<Notes> {
        let client = self.ark.read().clone();
        let probe = self.diagnostic();
        let mut notes = Notes::default();
        for step in 1..=2 {
            self.check()?;
            ensure!(
                client
                    .credential_epoch()
                    .ptr_eq(&self.ark.read().credential_epoch()),
                "模型凭证已变化，已停止整理资料"
            );
            let data = notes.request(plan, items);
            let began = Instant::now();
            bridge::set_status(
                PillStatusCode::Thinking,
                if step == 1 {
                    "整理公告"
                } else {
                    "重新核对出处"
                },
            );
            measure!(probe, "planner_start", step = step, voice = spoken);
            let result = client
                .summarize_bulletins(&settings.active_model, settings.model_speed, &data)
                .await;
            self.check()?;
            let ok = result.is_ok();
            measure!(
                probe,
                "planner_finish",
                step = step,
                elapsed_ms = began.elapsed().as_millis(),
                ok = ok,
                receipt = ok
            );
            if let Ok(value) = result {
                notes.merge(value, items);
                if notes.complete(plan, items) {
                    break;
                }
            } else if result.as_ref().is_err_and(|e| {
                e.downcast_ref::<reqwest::Error>().is_some_and(|r| {
                    r.is_builder() || r.status().is_some_and(|s| s.is_client_error())
                })
            }) {
                break;
            }
            if step == 1 {
                bridge::append_log("部分结论缺少原文依据，保留已核实内容，重新整理一次");
            }
        }
        ensure!(
            !notes.entries.is_empty(),
            "未能从官方公告核实模型返回的内容"
        );
        Ok(notes)
    }
}
