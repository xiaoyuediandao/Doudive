//! Bounded in-memory conversation history and semantic triage for natural,
//! multi-turn desktop voice interaction. Never stores coordinates, raw tools,
//! screenshots, or sensitive/private content; old turns clarify pronouns and
//! ellipsis but never authorize new input on their own.
use super::*;
use doudive_ark::DialogueReply;
use std::collections::VecDeque;

const WINDOW: usize = 12;
const HISTORY_BYTES: usize = 48 * 1024;
const IDLE: Duration = Duration::from_secs(15 * 60);
const ENGAGED_WINDOW: Duration = Duration::from_secs(3 * 60);

#[derive(Clone)]
struct Turn {
    user: String,
    assistant: String,
}

#[derive(Default)]
pub(super) struct Session {
    touched: Option<Instant>,
    turns: VecDeque<Turn>,
}

impl Session {
    pub(super) fn clear(&mut self) {
        self.touched = None;
        self.turns.clear();
    }

    fn expired(&self) -> bool {
        self.touched.is_some_and(|t| t.elapsed() >= IDLE)
    }

    fn prune_if_expired(&mut self) {
        if self.expired() {
            self.clear();
        }
    }

    pub(super) fn engaged(&self) -> bool {
        !self.turns.is_empty() && self.touched.is_some_and(|t| t.elapsed() < ENGAGED_WINDOW)
    }

    pub(super) fn history(&self) -> Vec<[String; 2]> {
        if self.expired() {
            return Vec::new();
        }
        self.turns
            .iter()
            .map(|t| [t.user.clone(), t.assistant.clone()])
            .collect()
    }

    pub(super) fn last_user(&self) -> Option<&str> {
        if self.expired() {
            return None;
        }
        self.turns.back().map(|t| t.user.as_str())
    }

    pub(super) fn record_answer(&mut self, user: &str, answer: &str) {
        self.push_turn(user, answer);
    }

    pub(super) fn record_task(&mut self, goal: &str, outcome: &str) {
        self.push_turn(goal, outcome);
    }

    fn push_turn(&mut self, user: &str, assistant: &str) {
        self.prune_if_expired();
        let user = user.trim();
        let assistant = assistant.trim();
        if !suitable(user) || !suitable(assistant) {
            return;
        }
        self.touched = Some(Instant::now());
        self.turns.push_back(Turn {
            user: user.chars().take(600).collect(),
            assistant: assistant.chars().take(800).collect(),
        });
        let mut total: usize = self
            .turns
            .iter()
            .map(|t| t.user.len() + t.assistant.len())
            .sum();
        while self.turns.len() > WINDOW || total > HISTORY_BYTES {
            if let Some(old) = self.turns.pop_front() {
                total = total.saturating_sub(old.user.len() + old.assistant.len());
            }
        }
    }

    /// Format recent turns as read-only background context when the current
    /// utterance relies on prior conversation references or active follow-up.
    pub(super) fn format_related_goal(&self, current_goal: &str) -> String {
        if self.expired() || self.turns.is_empty() {
            return current_goal.to_owned();
        }
        let mut lines =
            String::from("[对话上文（仅供理解代词、省略和纠错，严禁重复已完成的动作）]\n");
        let skip = self.turns.len().saturating_sub(6);
        for (i, turn) in self.turns.iter().skip(skip).enumerate() {
            let u: String = turn.user.chars().take(120).collect();
            let a: String = turn.assistant.chars().take(160).collect();
            lines.push_str(&format!("{}. 用户：{} -> 结果：{}\n", i + 1, u, a));
        }
        lines.push_str("[本轮指令]\n");
        lines.push_str(current_goal.trim());
        lines
    }

    /// 0ms local context enrichment: prepends up to 6 recent turns directly
    /// onto the main planner's goal when the session is engaged or the user
    /// refers back to prior context, avoiding any extra blocking triage LLM RTT.
    pub(super) fn enrich_goal(&self, current_goal: &str) -> String {
        let trimmed = current_goal.trim();
        if self.expired()
            || self.turns.is_empty()
            || trimmed.is_empty()
            || trimmed.starts_with("[对话上文")
            || live::quick_call(trimmed).is_some()
            || crate::desktop_goal::Target::parse(trimmed).is_some()
        {
            return current_goal.to_owned();
        }
        if self.engaged() || refers_back(trimmed) {
            self.format_related_goal(trimmed)
        } else {
            current_goal.to_owned()
        }
    }
}

fn suitable(text: &str) -> bool {
    if text.trim().is_empty() || text.chars().count() > 8000 {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    let has_hidden = text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || matches!(
                c,
                '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    });
    if has_hidden {
        return false;
    }
    ![
        "[secure]",
        "密码",
        "验证码",
        "银行卡",
        "身份证",
        "付款",
        "支付",
        "转账",
        "授权码",
        "password",
        "secret",
        "token",
        "api key",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

/// Pure standalone vocal fillers with no action, question, or confirmation
/// meaning. Never waste a remote turn or pop an answer box on these.
pub(super) fn filler_only(text: &str) -> bool {
    let trimmed = text
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || "，。！？、,.!?：:…~".contains(c));
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "呃" | "嗯"
            | "嗯嗯"
            | "啊"
            | "哦"
            | "噢"
            | "哎"
            | "诶"
            | "额"
            | "那个"
            | "就是"
            | "哈"
            | "哈哈"
            | "哈哈哈"
            | "uh"
            | "um"
            | "hmm"
            | "ah"
            | "oh"
    )
}

pub(super) fn refers_back(goal: &str) -> bool {
    let s = goal.trim().to_ascii_lowercase();
    [
        "刚才",
        "刚刚",
        "上一个",
        "上一条",
        "上一步",
        "上一轮",
        "上次",
        "之前的",
        "前面那个",
        "旁边那个",
        "左边那个",
        "右边那个",
        "下面那个",
        "上面那个",
        "不是这个",
        "不是那个",
        "换一个",
        "换一条",
        "再换一个",
        "照刚才",
        "同样",
        "一样的",
        "还有呢",
        "还有别的",
        "刚打开",
        "刚找到",
        "刚看的",
        "刚说",
        "刚查",
        "上面提到",
        "它们",
        "其中",
        "the previous",
        "that one",
        "not this",
        "another one",
        "what about",
        "same as before",
    ]
    .iter()
    .any(|m| s.contains(m))
        || [
            "然后",
            "那",
            "把它",
            "再",
            "接着",
            "第",
            "最后一个",
            "and then ",
            "next ",
        ]
        .iter()
        .any(|lead| s.starts_with(lead))
}

pub(super) fn advice_only(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    [
        "先别替我动",
        "先别动手",
        "先别操作",
        "不要替我操作",
        "先不要操作",
        "先别点",
        "只给建议",
        "只给我建议",
        "不要动电脑",
        "别替我点",
        "不要替我点",
        "只回答",
        "光说别动",
        "don't operate",
        "do not operate",
        "advice only",
        "don't click",
        "do not click",
    ]
    .iter()
    .any(|term| t.contains(term))
}

pub(super) fn looks_like_question(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    t.contains(['?', '？'])
        || [
            "讲了什么",
            "讲了啥",
            "写了什么",
            "写了啥",
            "说了什么",
            "说了啥",
            "什么意思",
            "是什么意思",
            "干嘛的",
            "做什么的",
            "有什么用",
            "怎么回事",
            "咋回事",
            "为什么",
            "为啥",
            "怎么操作",
            "怎么做",
            "怎么填",
            "合理吗",
            "怎么样",
            "什么区别",
            "有哪些",
            "有几个",
            "多少",
            "总结一下",
            "概括一下",
            "解释一下",
            "翻译一下",
            "翻译成",
            "帮我分析",
            "分析一下",
            "what does",
            "what is",
            "why is",
            "how do",
            "summarize",
            "explain",
            "translate",
        ]
        .iter()
        .any(|q| t.contains(q))
        || t.trim_end_matches(['。', '！', '!'])
            .ends_with(['吗', '么', '呢', '啥'])
}

fn has_desktop_action_intent(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    [
        "打开",
        "启动",
        "点一下",
        "点击",
        "点开",
        "点这",
        "点那",
        "点旁边",
        "点上面",
        "点下面",
        "点左边",
        "点右边",
        "双击",
        "右键",
        "搜一下",
        "搜索",
        "搜一搜",
        "查一下",
        "查一查",
        "找一下",
        "找出",
        "筛选",
        "切到",
        "切换到",
        "换到",
        "换一个",
        "换一条",
        "关掉",
        "关闭",
        "关了",
        "删除",
        "删掉",
        "复制",
        "粘贴",
        "保存",
        "存到",
        "存起来",
        "修改",
        "改成",
        "改为",
        "润色",
        "写入",
        "写进",
        "输入",
        "填写",
        "拖动",
        "拖到",
        "滚动",
        "往下",
        "往上",
        "向下",
        "向上",
        "下滑",
        "上滑",
        "翻页",
        "翻到",
        "放大",
        "缩小",
        "全屏",
        "返回",
        "后退",
        "前进",
        "刷新",
        "提交",
        "发送",
        "发给",
        "下载",
        "上传",
        "我想看",
        "我要看",
        "给我看",
        "帮我找",
        "帮我搜",
        "帮我查",
        "帮我点",
        "帮我改",
        "帮我填",
        "open ",
        "click ",
        "search ",
        "scroll ",
        "type ",
        "fill ",
        "switch to ",
        "close ",
        "save ",
        "copy ",
        "paste ",
        "edit ",
        "delete ",
        "submit ",
    ]
    .iter()
    .any(|w| t.contains(w))
}

/// Decide whether an utterance should enter the read-only `understand_desktop()`
/// Q&A path. Strictly restricted to pure read-only Q&A and explicit `advice_only`
/// requests ("先别动手/只看看") so actionable colloquial/referential commands go
/// directly to the main GUI planner with 0ms local history enrichment.
pub(super) fn should_understand(text: &str, _engaged: bool) -> bool {
    let text = text.trim();
    if text.is_empty()
        || focus::private_call(text)
        || brain::sensitive(text)
        || grounding::entry_requested(text)
        || live::quick_call(text).is_some()
    {
        return false;
    }
    if advice_only(text) {
        return true;
    }
    if has_desktop_action_intent(text) {
        return false;
    }
    looks_like_question(text) || grounding::wants_reply(text)
}

impl Execution {
    /// 0ms local context enrichment from in-memory conversation history.
    pub(super) fn enrich_with_history(&self, goal: &str) -> String {
        self.dialogue.lock().enrich_goal(goal)
    }

    /// Handle pure read-only Q&A / `advice_only` utterances via `understand_desktop()`.
    /// All actionable commands bypass the extra LLM call (0ms) and receive local
    /// history enrichment before hitting the main visual planner.
    pub(super) async fn understand_if_needed(
        &self,
        goal: String,
        spoken: bool,
    ) -> Result<Option<String>> {
        let settings = self.settings.read().clone();
        if self.has_fixture()
            || !self.has_active_model_key(&settings)
            || settings.live_backend == LiveBackendKind::GeminiLive
            || settings.live_backend == LiveBackendKind::OpenAi
            || goal.starts_with("[当前正执行：")
        {
            return Ok(Some(goal));
        }
        // Exact, page-scoped aggregate questions can be answered locally.
        // Let the live runner bind the foreground document first. Do not
        // send an unrelated screenshot to the dialogue model while waiting.
        if !spoken
            && settings.enable_ax_tree
            && settings.operating_mode == doudive_config::OperatingMode::Live
            && crate::web_export::query::parse(&goal).is_some()
            && bridge::frontmost_bundle_id()
                .as_deref()
                .is_some_and(crate::page_read::browser)
        {
            return Ok(Some(goal));
        }
        let engaged = self.dialogue.lock().engaged();
        if !should_understand(&goal, engaged) {
            return Ok(Some(self.enrich_with_history(&goal)));
        }
        // This path can transmit both a captured frame and contextual
        // history before the main planner starts. It owns a separate read
        // turn, with the original display grant and no write permission.
        let (task, revision) =
            self.task_ledger
                .begin_execution(&goal, OperatingMode::Guide, &self.token)?;
        let share = self.task_ledger.share_epoch();
        let captured = self.grab_frame().await.ok().map(|(frame, _)| frame);
        self.check()?;
        let view = crate::openai_live_runner::ReadSurface::bind(
            self,
            captured.as_ref().map(|f| f.geometry),
            share,
        )?;
        let validate = || -> Result<()> {
            self.check()?;
            let ids = self.task_ledger.current_ids();
            ensure!(
                (ids.0, ids.1) == (task, revision)
                    && !self.task_ledger.is_speech_frozen()
                    && !self.task_ledger.is_paused(),
                "问答已被打断，未继续使用旧画面"
            );
            view.validate(self)
        };
        let history = self.dialogue.lock().history();
        let width = settings.model_speed.max_image_width();
        let quality = settings.model_speed.jpeg_quality();
        let jpeg = match captured {
            Some(frame) => {
                let scan = settings.enable_ax_tree;
                tokio::task::spawn_blocking(move || -> Option<Arc<Vec<u8>>> {
                    if scan {
                        if doudive_macos_sys::focused_text().is_some_and(|el| el.secure) {
                            return None;
                        }
                        if let Some((pid, app)) = bridge::frontmost_app_info() {
                            let ax =
                                AxEngine::new().with_native_container(bridge::native_container);
                            let controls = ax.observe_frontmost_with_hint(
                                Some(pid),
                                Some(&app),
                                frame.geometry,
                                80,
                            );
                            if brain::handoff(&controls) {
                                return None;
                            }
                        }
                    }
                    frame.jpeg(width, quality).ok()
                })
                .await
                .ok()
                .flatten()
            }
            None => None,
        };
        validate()?;
        let client = self.ark.read().clone();
        let result = client
            .understand_desktop(
                &settings,
                &history,
                &goal,
                jpeg.as_deref().map(Vec::as_slice),
                spoken,
            )
            .await;
        validate()?;
        let reply = match result {
            Ok(reply) => reply,
            Err(err) => {
                warn!("understand_desktop fallback to executor: {err}");
                return Ok(Some(self.enrich_with_history(&goal)));
            }
        };
        let answer = |text: &str| -> Result<Option<String>> {
            let proof = self
                .task_ledger
                .evaluate_completion()
                .map_err(anyhow::Error::msg)?;
            ensure!(
                (proof.task_id, proof.intent_rev, proof.share_epoch) == (task, revision, share)
                    && proof.takeover_epoch == self.interrupt.takeover_epoch(),
                "问答场景已变化，未使用旧回答"
            );
            self.task_ledger
                .commit_response_proof(&proof, self.token.load(Ordering::Acquire), true)
                .map_err(anyhow::Error::msg)?;
            self.check()?;
            self.dialogue.lock().record_answer(&goal, text);
            self.reply(text);
            Ok(None)
        };
        match reply {
            DialogueReply::Answer { text } | DialogueReply::Clarify { text } => answer(&text),
            DialogueReply::Ignore => {
                bridge::append_log("识别为环境人声或无关对话，未执行操作");
                Ok(None)
            }
            DialogueReply::Task { .. } if advice_only(&goal) => {
                let msg = "这次只看不操作。还需要我说明哪一部分？";
                answer(msg)
            }
            DialogueReply::Task { related, .. } => {
                let next_goal = if related {
                    self.dialogue.lock().format_related_goal(&goal)
                } else {
                    goal
                };
                Ok(Some(next_goal))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actionable_commands_bypass_dialogue_triage_while_pure_qa_and_advice_enter() {
        for fast in [
            "往下滑",
            "往上滑",
            "关了",
            "返回",
            "刷新",
            "打开计算器",
            "打开央视的官网，我看一下新闻",
            "我想看商业航天的新闻",
            "把刚才那条点开",
            "不是这个，点旁边那个",
            "帮我找一下公告，告诉我有几条",
            "界面字太小了看不清",
        ] {
            assert!(!should_understand(fast, true), "{fast}");
        }
        for pure_qa in [
            "帮我看看这个新闻讲了什么",
            "先别动手，帮我看看怎么填",
            "先别点，打开那个页面会发生什么",
            "这个页面上有哪些栏目",
            "这是干嘛的",
            "翻译一下这段",
            "总结一下这页内容",
            "最近商业航天有啥新动态",
        ] {
            assert!(should_understand(pure_qa, false), "{pure_qa}");
        }
    }

    #[test]
    fn enrich_goal_prepends_history_locally_at_zero_latency_and_skips_quick_nav() {
        let mut s = Session::default();
        s.record_task("打开央视官网", "已打开 www.cctv.com");
        // Engaged referential action receives history prefix locally without extra LLM call.
        let enriched = s.enrich_goal("把刚才那条点开");
        assert!(enriched.starts_with("[对话上文"));
        assert!(enriched.contains("打开央视官网"));
        assert!(enriched.contains("[本轮指令]\n把刚才那条点开"));
        // Calling twice does not double-wrap.
        assert_eq!(s.enrich_goal(&enriched), enriched);
        // Trivial quick nav commands stay clean.
        assert_eq!(s.enrich_goal("往下滑"), "往下滑");
        assert_eq!(s.enrich_goal("刷新"), "刷新");
        let specific = "打开计算器，计算 123 × 456，不修改文件或系统设置";
        assert_eq!(s.enrich_goal(specific), specific);
    }

    #[test]
    fn pure_fillers_are_ignored_without_blocking_real_short_commands() {
        for filler in ["呃", "嗯。", "那个…", "啊", "um", "hmm"] {
            assert!(filler_only(filler), "{filler}");
        }
        for real in ["关了", "返回", "往下", "继续", "是的", "好", "打开"] {
            assert!(!filler_only(real), "{real}");
        }
    }

    #[test]
    fn session_keeps_bounded_history_and_filters_private_turns() {
        let mut s = Session::default();
        s.record_task("打开央视官网", "已打开 www.cctv.com");
        s.record_answer("密码是多少", "这是机密");
        assert_eq!(s.history().len(), 1);
        let ctx = s.format_related_goal("把刚才那条点开");
        assert!(ctx.contains("打开央视官网"));
        assert!(ctx.contains("[本轮指令]\n把刚才那条点开"));
        s.clear();
        assert!(s.history().is_empty());
    }
}
