//! Structured long-horizon working memory persisted across chain rebases, mid-task voice
//! interruptions, model handoffs (Eco 6.3 -> 6.2-Sol, Ark Fast -> Evolving), and >56K compactions.
//!
//! Keeps the model grounded on:
//! - Full primary objective & user amendments (never truncated to 30 chars)
//! - Explicit constraints / prohibitions ("先别发", "不提交", "只看文档")
//! - Distinct visited pages / apps / window titles
//! - Verified factual findings observed during the task
//! - Failed or no-progress actions so the agent immediately pivots instead of blind-clicking

use std::collections::VecDeque;

const MAX_OBJECTIVE_CHARS: usize = 420;
const MAX_AMENDMENTS: usize = 8;
const MAX_CONSTRAINTS: usize = 8;
const MAX_LOCATIONS: usize = 12;
const MAX_FINDINGS: usize = 16;
const MAX_FINDING_CHARS: usize = 260;
const MAX_SLOW_PLAN_CHARS: usize = 260;
const SLOW_PLAN_TTL_STEPS: usize = 5;
const MAX_FAILURES: usize = 8;
const MAX_VISITED_TARGETS: usize = 12;
const MAX_RECENT_STEPS: usize = 12;

fn clip_chars(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max).collect();
        out.push('…');
        out
    }
}

fn extract_constraint_clauses(text: &str) -> Vec<String> {
    let markers = [
        "不要",
        "别",
        "先不",
        "不用",
        "勿",
        "不能",
        "禁止",
        "不要提交",
        "先别",
        "只看",
        "别发",
        "别点",
        "不提交",
        "don't",
        "do not",
        "never ",
    ];
    let mut found = Vec::new();
    for seg in text.split(['，', ',', '。', ';', '；', '\n']) {
        let s = seg.trim();
        if s.chars().count() < 2 {
            continue;
        }
        let low = s.to_ascii_lowercase();
        if markers.iter().any(|m| low.contains(m)) {
            found.push(clip_chars(s, 80));
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlowPlan {
    pub text: String,
    pub set_at_step: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TaskWorkingMemory {
    pub primary_objective: String,
    pub amendments: Vec<String>,
    pub constraints: Vec<String>,
    pub visited_locations: Vec<String>,
    /// System/tool-verified receipts & conclusions (never populated by raw model self-notes).
    pub verified_findings: Vec<String>,
    /// Model-authored cross-page / cross-app observation notes (clearly labeled as notes, not
    /// system-verified completion proof).
    pub observation_notes: Vec<String>,
    /// Latest bounded tactical handoff emitted by a slow/strong recovery model for subsequent fast
    /// steps (`Remaining / Subgoal / Next / Finish only when`). Expires automatically after TTL
    /// steps or on any user amendment.
    pub active_slow_plan: Option<SlowPlan>,
    /// `(action_summary, count)` for failed or no-effect operations.
    pub failed_actions: Vec<(String, u32)>,
    /// `(normalized_target, visit_count)` for clicked cards/controls so chain compactions never
    /// suffer Groundhog-Day amnesia and re-open already-inspected items.
    pub visited_targets: Vec<(String, u32)>,
    pub recent_steps: VecDeque<String>,
}

impl TaskWorkingMemory {
    pub(crate) fn new(initial_goal: &str) -> Self {
        let mut mem = Self::default();
        mem.set_objective(initial_goal);
        mem
    }

    pub(crate) fn set_objective(&mut self, goal: &str) {
        let trimmed = goal.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('[')
            || trimmed.starts_with("原声语音指令")
            || trimmed.starts_with("原声回复")
        {
            return;
        }
        self.primary_objective = clip_chars(trimmed, MAX_OBJECTIVE_CHARS);
        for c in extract_constraint_clauses(trimmed) {
            self.record_constraint(&c);
        }
    }

    /// Eco handoff may contain only the latest clause ("整理好一点").
    /// Keep the initial object, scope and earlier restrictions available.
    pub(crate) fn record_spoken_goal(&mut self, goal: &str) {
        if self.primary_objective.is_empty() {
            self.set_objective(goal);
        } else if self.primary_objective != goal.trim() {
            self.record_amendment(goal);
        }
    }

    pub(crate) fn record_amendment(&mut self, update: &str) {
        let clean = clip_chars(update, 180);
        if clean.is_empty() {
            return;
        }
        if self.primary_objective.is_empty() {
            self.primary_objective = clip_chars(&clean, MAX_OBJECTIVE_CHARS);
        } else if self.amendments.last().map(String::as_str) != Some(clean.as_str()) {
            self.amendments.push(clean.clone());
            if self.amendments.len() > MAX_AMENDMENTS {
                self.amendments.remove(0);
            }
        }
        for c in extract_constraint_clauses(&clean) {
            self.record_constraint(&c);
        }
        // Any mid-task user amendment supersedes an earlier slow tactical plan.
        self.clear_slow_plan();
    }

    pub(crate) fn record_slow_plan(&mut self, plan: &str, step: usize) {
        let clean = clip_chars(plan, MAX_SLOW_PLAN_CHARS);
        if clean.is_empty() {
            return;
        }
        self.active_slow_plan = Some(SlowPlan {
            text: clean,
            set_at_step: step,
        });
    }

    pub(crate) fn prune_slow_plan(&mut self, current_step: usize) {
        if self
            .active_slow_plan
            .as_ref()
            .is_some_and(|p| current_step.saturating_sub(p.set_at_step) > SLOW_PLAN_TTL_STEPS)
        {
            self.active_slow_plan = None;
        }
    }

    pub(crate) fn clear_slow_plan(&mut self) {
        self.active_slow_plan = None;
    }

    pub(crate) fn record_constraint(&mut self, constraint: &str) {
        let clean = clip_chars(constraint, 80);
        if clean.is_empty() || self.constraints.iter().any(|c| c == &clean) {
            return;
        }
        if self.constraints.len() >= MAX_CONSTRAINTS {
            self.constraints.remove(0);
        }
        self.constraints.push(clean);
    }

    pub(crate) fn record_location(&mut self, app_or_title: &str) {
        let clean = clip_chars(app_or_title, 96);
        if clean.is_empty() {
            return;
        }
        if self.visited_locations.last().map(String::as_str) == Some(clean.as_str()) {
            return;
        }
        if let Some(pos) = self.visited_locations.iter().position(|x| x == &clean) {
            self.visited_locations.remove(pos);
        }
        if self.visited_locations.len() >= MAX_LOCATIONS {
            self.visited_locations.remove(0);
        }
        self.visited_locations.push(clean);
    }

    pub(crate) fn record_finding(&mut self, finding: &str) {
        let clean = clip_chars(finding, MAX_FINDING_CHARS);
        if clean.is_empty() || self.verified_findings.iter().any(|f| f == &clean) {
            return;
        }
        if self.verified_findings.len() >= MAX_FINDINGS {
            self.verified_findings.remove(0);
        }
        self.verified_findings.push(clean);
    }

    pub(crate) fn record_observation_note(&mut self, note: &str) {
        let clean = clip_chars(note, MAX_FINDING_CHARS);
        if clean.is_empty() || self.observation_notes.iter().any(|f| f == &clean) {
            return;
        }
        if self.observation_notes.len() >= MAX_FINDINGS {
            self.observation_notes.remove(0);
        }
        self.observation_notes.push(clean);
    }

    pub(crate) fn record_step(&mut self, step_desc: &str) {
        let clean = clip_chars(step_desc, 90);
        if clean.is_empty() {
            return;
        }
        if self.recent_steps.len() >= MAX_RECENT_STEPS {
            self.recent_steps.pop_front();
        }
        self.recent_steps.push_back(clean);
    }

    pub(crate) fn record_failure(&mut self, desc: &str, reason: &str) {
        let key = format!("{} ({})", clip_chars(desc, 64), clip_chars(reason, 64));
        if let Some(entry) = self.failed_actions.iter_mut().find(|(k, _)| k == &key) {
            entry.1 = entry.1.saturating_add(1);
            return;
        }
        if self.failed_actions.len() >= MAX_FAILURES {
            self.failed_actions.remove(0);
        }
        self.failed_actions.push((key, 1));
    }

    pub(crate) fn record_visited_target(&mut self, raw_target: &str) {
        let trimmed = raw_target.trim();
        let stripped = if let Some(rest) = trimmed.strip_prefix('e') {
            let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 {
                let after = rest[digits..].trim_start();
                if !after.is_empty() {
                    after
                } else {
                    trimmed
                }
            } else {
                trimmed
            }
        } else {
            trimmed
        };
        let clean = clip_chars(stripped, 42);
        if clean.chars().count() < 2 {
            return;
        }
        if let Some(entry) = self.visited_targets.iter_mut().find(|(k, _)| k == &clean) {
            entry.1 = entry.1.saturating_add(1);
            return;
        }
        if self.visited_targets.len() >= MAX_VISITED_TARGETS {
            self.visited_targets.remove(0);
        }
        self.visited_targets.push((clean, 1));
    }

    /// Renders a focused cross-app handoff block when the foreground application changes on an
    /// unbroken chain (e.g. after exploring Books pages and switching to Antigravity IDE), so the
    /// model arrives with its complete multi-phase objective and accumulated learning notes instead
    /// of arriving empty-handed and asking the user what to do.
    pub(crate) fn render_cross_app_handoff(&self) -> String {
        if self.primary_objective.is_empty()
            && self.observation_notes.is_empty()
            && self.verified_findings.is_empty()
        {
            return String::new();
        }
        let mut lines = Vec::new();
        if !self.primary_objective.is_empty() {
            lines.push(format!("- 多阶段总目标：{}", self.primary_objective));
        }
        if !self.amendments.is_empty() {
            lines.push(format!("- 中途补充/更正：{}", self.amendments.join(" → ")));
        }
        if !self.constraints.is_empty() {
            lines.push(format!(
                "- 必须遵守的约束/禁忌：{}",
                self.constraints.join("；")
            ));
        }
        if let Some(plan) = &self.active_slow_plan {
            lines.push(format!(
                "- 强模型破局交接计划（请沿此战术连续推进，达到验收依据再结束）：{}",
                plan.text
            ));
        }
        if !self.visited_locations.is_empty() {
            lines.push(format!(
                "- 已探索的应用/页面：{}",
                self.visited_locations.join(" → ")
            ));
        }
        if !self.observation_notes.is_empty() {
            lines.push("- 已记录的跨页学习/观察笔记（模型笔记，非完成回执）：".to_owned());
            for (idx, note) in self.observation_notes.iter().enumerate() {
                lines.push(format!("  {}. {note}", idx + 1));
            }
        }
        if !self.verified_findings.is_empty() {
            lines.push(format!(
                "- 已核实工具回执：{}",
                self.verified_findings.join("；")
            ));
        }
        if let Some(plan) = &self.active_slow_plan {
            lines.push(format!(
                "- 强模型破局交接计划（请沿此战术推进，达到验收依据再结束）：{}",
                plan.text
            ));
        }
        format!(
            "[跨应用任务交接备忘（已切换前台应用：请基于上述目标与累计观察笔记直接推进交付，严禁空手反问用户或提前 done）]\n{}\n",
            lines.join("\n")
        )
    }

    /// Renders working memory for prompt injection:
    /// - When `chain_broken == true` (reconnect, Eco handoff, >56K compaction): emits the full
    ///   structured long-horizon summary so the model never suffers amnesia.
    /// - When `chain_broken == false` (unbroken chain): emits only a compact failure-avoidance
    ///   reminder if repeated failures occurred.
    pub(crate) fn render_for_prompt(&self, chain_broken: bool) -> String {
        if !chain_broken {
            let mut out = String::new();
            if !self.failed_actions.is_empty() {
                let recent_fails: Vec<String> = self
                    .failed_actions
                    .iter()
                    .rev()
                    .take(3)
                    .rev()
                    .map(|(k, n)| {
                        if *n > 1 {
                            format!("{k} ×{n}")
                        } else {
                            k.clone()
                        }
                    })
                    .collect();
                out.push_str(&format!(
                    "[避坑提醒：以下尝试已失败或无进展，请勿重复，直接换路径] {}\n",
                    recent_fails.join("；")
                ));
            }
            let repeated: Vec<String> = self
                .visited_targets
                .iter()
                .filter(|(_, n)| *n >= 2)
                .map(|(k, n)| format!("{k} ×{n}"))
                .collect();
            if !repeated.is_empty() {
                out.push_str(&format!(
                    "[防循环提醒：以下目标已重复点开过，严禁再进同一循环，请换搜索/换路径或直接汇总结果] {}\n",
                    repeated.join("；")
                ));
            }
            return out;
        }

        let mut lines = Vec::new();
        if !self.primary_objective.is_empty() {
            lines.push(format!("- 总目标：{}", self.primary_objective));
        }
        if !self.amendments.is_empty() {
            lines.push(format!("- 中途补充/更正：{}", self.amendments.join(" → ")));
        }
        if !self.constraints.is_empty() {
            lines.push(format!(
                "- 必须遵守的约束/禁忌：{}",
                self.constraints.join("；")
            ));
        }
        if let Some(plan) = &self.active_slow_plan {
            lines.push(format!(
                "- 强模型破局交接计划（请沿此战术连续推进，达到验收依据再结束）：{}",
                plan.text
            ));
        }
        if !self.visited_locations.is_empty() {
            lines.push(format!(
                "- 已查看的应用/页面：{}",
                self.visited_locations.join(" → ")
            ));
        }
        if !self.observation_notes.is_empty() {
            lines.push(format!(
                "- 跨页观察笔记（模型自记，待核实/参考）：{}",
                self.observation_notes.join("；")
            ));
        }
        if !self.verified_findings.is_empty() {
            lines.push(format!(
                "- 已核实结论/证据：{}",
                self.verified_findings.join("；")
            ));
        }
        if !self.failed_actions.is_empty() {
            let fails: Vec<String> = self
                .failed_actions
                .iter()
                .map(|(k, n)| {
                    if *n > 1 {
                        format!("{k} ×{n}")
                    } else {
                        k.clone()
                    }
                })
                .collect();
            lines.push(format!("- 失败/无效路径（勿重复）：{}", fails.join("；")));
        }
        if !self.visited_targets.is_empty() {
            let visited: Vec<String> = self
                .visited_targets
                .iter()
                .map(|(k, n)| {
                    if *n > 1 {
                        format!("{k} ×{n}")
                    } else {
                        k.clone()
                    }
                })
                .collect();
            lines.push(format!(
                "- 已点开/查看过的目标（若已看清请勿重复点击，继续找其他目标或用搜索框）：{}",
                visited.join("；")
            ));
        }
        if !self.recent_steps.is_empty() {
            let steps: Vec<&str> = self.recent_steps.iter().map(String::as_str).collect();
            lines.push(format!("- 最近已执行动作：{}", steps.join(" → ")));
        }

        if lines.is_empty() {
            String::new()
        } else {
            format!(
                "[长程工作记忆（跨重连/换模型持续保留，严禁丢弃前期进度与约束）]\n{}\n",
                lines.join("\n")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_step1_goal_constraints_step10_findings_and_failures_across_rebase() {
        let mut mem = TaskWorkingMemory::new(
            "帮我在火山方舟控制台查一下 Seed3D 3.0 的调用方法，先别提交生成任务",
        );
        for i in 1..=15 {
            mem.record_step(&format!("第{i}步 点击页面元素"));
        }
        mem.record_location("Safari · 火山方舟 模型广场");
        mem.record_location("Safari · Seed3D Studio");
        mem.record_finding("Seed3D Studio 提示暂未开通体验权限，CLI 支持 3d submit");
        mem.record_failure("点击 doubao-seed-evolving", "页面未跳转");
        mem.record_failure("点击 doubao-seed-evolving", "页面未跳转");
        mem.record_amendment("顺便看一下有没有直接的 API 调用文档");

        // Unbroken chain: compact reminder only (no token bloat).
        let unbroken = mem.render_for_prompt(false);
        assert!(unbroken.contains("避坑提醒"));
        assert!(unbroken.contains("×2"));
        assert!(!unbroken.contains("总目标"));

        // Rebased / reconnected chain: full structured long-horizon memory intact!
        let rebased = mem.render_for_prompt(true);
        assert!(rebased.contains("Seed3D 3.0"));
        assert!(rebased.contains("先别提交生成任务"));
        assert!(rebased.contains("Safari · Seed3D Studio"));
        assert!(rebased.contains("暂未开通体验权限"));
        assert!(rebased.contains("×2"));
        assert!(rebased.contains("直接的 API 调用文档"));
        // Recent steps capped at 12 (steps 4..=15 preserved).
        assert_eq!(mem.recent_steps.len(), 12);
        assert!(rebased.contains("第15步"));
    }

    #[test]
    fn ignores_native_audio_placeholder_labels_in_primary_objective() {
        let mut mem = TaskWorkingMemory::new("原声语音指令（1520ms）");
        assert!(mem.primary_objective.is_empty());
        mem.set_objective("原声回复（980ms）");
        assert!(mem.primary_objective.is_empty());
        mem.record_location("Chrome · 商品详情");
        mem.record_finding("支付成功");
        let rendered = mem.render_for_prompt(true);
        assert!(!rendered.contains("原声语音指令"));
        assert!(rendered.contains("Chrome · 商品详情"));
        assert!(rendered.contains("支付成功"));
    }

    #[test]
    fn renders_cross_app_handoff_with_multi_page_learning_notes() {
        let mut mem = TaskWorkingMemory::new("原声语音指令（6420ms）");
        assert!(mem.render_cross_app_handoff().is_empty());

        mem.record_spoken_goal(
            "打开本地图书App，点击并学习各个页面交互与结构，然后把学到的需求整理输入给Antigravity做开发",
        );
        mem.record_location("图书");
        mem.record_observation_note(
            "书库页：左侧固定导航栏含正在阅读/书库/合集/书店，右侧网格展示书籍封面与阅读进度条",
        );
        mem.record_observation_note("阅读页：顶部浮动工具栏含目录、Aa字体主题(浅色/深色/护眼)、搜索与书签，支持选中文本高亮批注");
        mem.record_location("Antigravity");

        let handoff = mem.render_cross_app_handoff();
        assert!(handoff.contains("跨应用任务交接备忘"));
        assert!(handoff.contains("Antigravity做开发"));
        assert!(handoff.contains("1. 书库页"));
        assert!(handoff.contains("2. 阅读页"));
        assert!(handoff.contains("图书 → Antigravity"));

        // Rebased full prompt must keep model observation notes separate from verified receipts!
        let rebased = mem.render_for_prompt(true);
        assert!(rebased.contains("跨页观察笔记（模型自记，待核实/参考）"));
        assert!(!rebased.contains("已核实结论/证据"));
    }

    #[test]
    fn tracks_visited_targets_stripping_ax_ids_and_warns_on_repeats() {
        let mut mem = TaskWorkingMemory::new("查看火山方舟最新模型");
        mem.record_visited_target("Doubao-Seed-Realtime-1.0");
        mem.record_visited_target("e2509 返回模型广场");
        mem.record_visited_target("e2785 返回模型广场");
        mem.record_visited_target("Doubao-Seed-Realtime-1.0");

        let unbroken = mem.render_for_prompt(false);
        assert!(unbroken.contains("防循环提醒"));
        assert!(unbroken.contains("Doubao-Seed-Realtime-1.0 ×2"));
        assert!(unbroken.contains("返回模型广场 ×2"));
        assert!(!unbroken.contains("e2509"));

        let rebased = mem.render_for_prompt(true);
        assert!(rebased.contains("已点开/查看过的目标"));
        assert!(rebased.contains("Doubao-Seed-Realtime-1.0 ×2"));
    }

    #[test]
    fn slow_plan_survives_rebase_expires_after_ttl_and_clears_on_amendment() {
        let mut mem = TaskWorkingMemory::new("整理商品列表并导出");
        mem.record_slow_plan(
            "Remaining: 打开筛选并导出 | Subgoal: 点击筛选菜单 | Next: 点击右上角筛选 | Finish only when: 表格文件生成",
            3,
        );
        // Hot unbroken chain stays lean (does not repeat full tactical plan every turn).
        assert!(!mem.render_for_prompt(false).contains("强模型破局交接计划"));
        // Broken-chain rebase right after escalation carries the tactical plan.
        let rebased = mem.render_for_prompt(true);
        assert!(rebased.contains("强模型破局交接计划"));
        assert!(rebased.contains("Finish only when: 表格文件生成"));

        // Still valid within TTL (step 8 - step 3 == 5).
        mem.prune_slow_plan(8);
        assert!(mem.active_slow_plan.is_some());
        // Expires once past TTL (step 9 - step 3 == 6 > 5).
        mem.prune_slow_plan(9);
        assert!(mem.active_slow_plan.is_none());

        // Mid-task user amendment immediately clears any stale slow plan.
        mem.record_slow_plan("Remaining: 导出第二页", 9);
        assert!(mem.active_slow_plan.is_some());
        mem.record_amendment("算了先别导出，直接告诉我最低价");
        assert!(mem.active_slow_plan.is_none());
    }
}
