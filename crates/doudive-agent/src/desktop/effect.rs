//! Observe effects of a committed action while the planner may still be
//! generating more tools for the old screen. This barrier only discards
//! obsolete proposals. It never treats a changed screen as task success.
use super::*;

pub(in crate::orchestrator) struct Effects {
    events: watch::Receiver<Option<Arc<Scene>>>,
    nudge: Arc<Notify>,
    barrier: Option<Instant>,
    requested: bool,
    scanned: u64,
}

impl Effects {
    pub fn new(views: &Desktop) -> Self {
        Self {
            events: views.subscribe(),
            nudge: views.request.clone(),
            barrier: None,
            requested: false,
            scanned: 0,
        }
    }
    pub fn arm(&mut self, views: &Desktop, action: &AgentAction) {
        // A click that focuses an unchanged text field must not by itself
        // invalidate a pending type. Only a material change can do so.
        self.barrier = matches!(
            action,
            AgentAction::Click { .. }
                | AgentAction::AxPress { .. }
                | AgentAction::DoubleClick { .. }
                | AgentAction::RightClick { .. }
                | AgentAction::SiteSearch { .. }
                | AgentAction::Scroll { .. }
                | AgentAction::Drag { .. }
                | AgentAction::Form { .. }
                | AgentAction::Select { .. }
                | AgentAction::TypeText { submit: true, .. }
        )
        .then_some(views.barrier);
        self.requested = false;
    }
    // A wait proposed by the planner should wake up on a real page
    // transition, including a change while the wait was being generated.
    // Delays explicitly requested by the user still use the timer.
    pub async fn wait_for_change(views: &Desktop, before: &Scene, ms: u64) -> Result<bool> {
        let mut watch = Self::new(views);
        watch.barrier = Some(views.barrier);
        match tokio::time::timeout(Duration::from_millis(ms.min(4000)), watch.observed(before))
            .await
        {
            Ok(status) => status.map(|()| true),
            Err(_) => Ok(false),
        }
    }

    pub fn armed(&self) -> bool {
        self.barrier.is_some()
    }
    pub async fn observed(&mut self, before: &Scene) -> Result<()> {
        let after = self.barrier.context("缺少输入时序")?;
        loop {
            let scanned = self.scanned.max(before.number);
            let current = tokio::select! {
                biased;
                next=self.events.wait_for(|v| v.as_ref().is_some_and(|s|
                    s.began>=after && s.number>scanned && s.ready.elapsed()<=MAX_AGE

                ))=>next.context("桌面观察已中断")?.clone(),
                // An AX tree can change without a visible redraw, or
                // mouse-up can race the first capture of the changed UI.
                _=tokio::time::sleep_until((after+Duration::from_millis(85)).into()),if !self.requested=>{
                    self.requested=true;
                    self.nudge.notify_one();continue;
                }
            };
            let view = current.context("桌面观察已中断")?;
            self.scanned = view.number;
            if !material_change(before, &view) {
                continue;
            }
            self.barrier = None;
            ensure!(
                same_display(&before.frame, &view.frame),
                "显示器已切换，请重新指定目标"
            );
            return Ok(());
        }
    }
}

fn material_change(before: &Scene, now: &Scene) -> bool {
    if !same_display(&before.frame, &now.frame) {
        return true;
    }
    if let (Some(a), Some(b)) = (&before.controls, &now.controls) {
        if a.app_pid != b.app_pid && b.app_pid > 0 {
            return true;
        }
        if !b.elements.is_empty() && revision::compare(a, b).is_some() {
            return true;
        }
        return visual::new_pixels(&before.frame, now);
    }
    // AX is optional. A large visual transition can still revoke stale
    // proposals, but never authorizes a change of target window.
    doudive_vision::luma_diff_ratio(&before.frame.luma_sig, &now.frame.luma_sig) > 0.16
}

pub(in crate::orchestrator) fn clock_requested(goal: &str) -> bool {
    let goal = goal.to_ascii_lowercase();
    goal.contains(['秒', '分', '时'])
        && (goal.contains(['等', '隔', '停', '后', '延']) || goal.contains('秒'))
        || [
            "wait ",
            "pause ",
            "seconds",
            "minutes",
            "delay ",
            "after ",
            "interval ",
            " ms",
        ]
        .iter()
        .any(|k| goal.contains(k))
        || [
            "等会",
            "等一会",
            "稍等",
            "等等",
            "等一下",
            "停顿",
            "延时",
            "倒计时",
        ]
        .iter()
        .any(|k| goal.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn planner_wait_does_not_replace_an_explicit_delay() {
        for goal in [
            "等五秒再点",
            "2分钟后刷新",
            "每隔一小时",
            "稍等再点",
            "Wait 3 seconds",
            "pause 500 ms",
        ] {
            assert!(clock_requested(goal), "{goal}")
        }
        for goal in [
            "等左边的数据加载出来就点开",
            "复制到表格",
            "Open the newest article",
        ] {
            assert!(!clock_requested(goal), "{goal}")
        }
    }
}
