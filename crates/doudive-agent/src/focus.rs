//! Decide if a turn may reach the executor. Audio and images still go
//! directly to the realtime service. These are admission and interruption
//! rules on its transcript, not a local speech recognizer or GUI planner.
use super::*;
#[path = "voice_prefix.rs"]
pub(super) mod prefix;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Stamp {
    pub(super) generation: u64,
    pub(super) occupied: bool,
    pub(super) paused: bool,
}

#[derive(Default)]
pub(super) struct Work {
    pub(super) watch: continuity::Watch,
    pub(super) handle: Option<JoinHandle<()>>,
    pub(super) goal: Option<String>,
    // A pause may discard targets, never already consumed gesture counts.
    pub(super) allowance: Option<doudive_kernel::Allowance>,
    pub(super) last_match: Option<forms::matching::Match>,
    pub(super) path: Option<sequence::Cursor>,
    pub(super) journey: Option<brain::Journey>,
    pub(super) feed: Option<perception::Feed>,
    pub(super) private: Arc<AtomicBool>,
    pub(super) audit: Arc<Mutex<brain::Audit>>,
    pub(super) surface: Option<Surface>,
    pub(super) planning: bool,
    pub(super) recover_until: Option<Instant>,
    paused_at: Option<Instant>,
    pub(super) wait_for_continue: bool,
    pub(super) completed_at: Option<Instant>,
    generation: u64,
}

/// A microphone session and a task have distinct lifetimes. A normal voice
/// turn must start *and* finish within one idle interval. Delayed tool calls
/// may not replace a task started since the user began speaking.
pub(super) enum Origin<'a> {
    Typed,
    Voice(&'a AtomicBool, Stamp),
    Pointer(&'a AtomicBool, Stamp, doudive_kernel::Action),
    Directed(Option<&'a AtomicBool>, Stamp),
}

impl Stamp {
    pub(super) fn after_first_action(self) -> Self {
        Self {
            generation: self.generation.wrapping_add(1),
            occupied: false,
            paused: false,
        }
    }
}

impl Work {
    pub(super) fn resume_surface(&self) -> Option<Surface> {
        self.surface
            .clone()
            .filter(|s| self.journey.is_none() && s.has_window())
    }
    #[allow(dead_code)]
    fn may_return(&self, stamp: Stamp) -> bool {
        stamp.paused
            && !stamp.occupied
            && self.stamp() == stamp
            && !self.private.load(Ordering::Acquire)
            && self.resume_surface().is_some_and(|s| s.requested)
    }
    pub(super) fn next_allowance(
        &self,
        goal: Option<&str>,
        amendment: bool,
        origin: &Origin<'_>,
    ) -> Option<doudive_kernel::Allowance> {
        if amendment {
            self.allowance.clone()
        } else {
            let direct_tool = match origin {
                Origin::Pointer(_, _, family) => Some(*family),
                _ => None,
            };
            goal.and_then(|text| grounding::gesture::read(text, direct_tool))
        }
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        let paused = self.paused_at?;
        let deadline = self.recover_until.unwrap_or(paused + RESUME_LIMIT);
        deadline
            .checked_duration_since(Instant::now())
            .filter(|v| !v.is_zero())
    }
    pub(super) fn stamp(&self) -> Stamp {
        Stamp {
            generation: self.generation,
            occupied: self.handle.as_ref().is_some_and(|h| !h.is_finished()),
            paused: self.wait_for_continue || self.remaining().is_some(),
        }
    }
    pub(super) fn pause(&mut self) {
        if self.goal.as_ref().is_some_and(|s| !s.trim().is_empty()) {
            self.paused_at = Some(Instant::now());
        }
    }
    pub(super) fn pause_until_continue(&mut self) {
        self.pause();
        self.wait_for_continue = self.paused_at.is_some();
    }
    pub(super) fn expire(&mut self, stamp: Stamp) -> bool {
        if !self.wait_for_continue
            && self.generation == stamp.generation
            && self.paused_at.is_some()
            && self.remaining().is_none()
        {
            self.recover_until = None;
            self.planning = false;
            self.goal = None;
            self.allowance = None;
            self.last_match = None;
            self.path = None;
            self.journey = None;
            self.audit = Arc::default();
            self.paused_at = None;
            self.surface = None;
            return true;
        }
        false
    }
    pub(super) fn invalidate(&mut self) {
        self.watch = Default::default();
        self.wait_for_continue = false;
        self.planning = false;
        self.recover_until = None;
        self.feed = None;
        self.private = Arc::default();
        self.audit = Arc::default();
        self.paused_at = None;
        self.surface = None;
        self.completed_at = None;
        self.generation = self.generation.wrapping_add(1);
        self.last_match = None;
        self.path = None;
        self.journey = None;
        self.allowance = None;
        self.goal = None;
    }
    pub(super) fn continues_sequence(&self, new_goal: &str) -> bool {
        let Some(previous) = self.goal.as_ref() else {
            return false;
        };
        if previous == new_goal {
            return true;
        }
        // An extra request *after* the current task cannot relax a
        // constraint or change the matching rule itself.
        let Some(extra) = new_goal
            .strip_prefix(previous)
            .and_then(|s| s.strip_prefix(AMENDMENT))
        else {
            return false;
        };
        let Some(later) = follow_on(extra) else {
            return false;
        };
        !later.is_empty()
            && !later.contains(['。', '；', ';', '\n'])
            && forms::matching::requested(new_goal)
                .is_some_and(|n| forms::matching::requested(previous) == Some(n))
    }
    /// An utterance may straddle successful completion. Only a fresh,
    /// explicit redirect can cross that boundary, never a late tool call.
    fn completed_during(&self, start: Stamp) -> Option<Stamp> {
        let now = self.stamp();
        (start.occupied
            && !start.paused
            && !now.occupied
            && !now.paused
            && start.generation == now.generation
            && self
                .completed_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(12)))
        .then_some(now)
    }
    pub(super) fn permits(&self, origin: &Origin<'_>) -> bool {
        match origin {
            Origin::Typed => true,
            Origin::Voice(session, at) | Origin::Pointer(session, at, _) => {
                session.load(Ordering::Acquire) && !at.occupied && !at.paused && *at == self.stamp()
            }
            Origin::Directed(session, at) => {
                session.is_none_or(|s| s.load(Ordering::Acquire)) && self.stamp() == *at
            }
        }
    }
}

const AMENDMENT: &str = "\n[用户补充，保留原目标，有冲突处按最新要求] ";
pub(super) const RESUME_LIMIT: Duration = Duration::from_secs(300);

#[derive(Debug, Eq, PartialEq)]
enum Route<'a> {
    Forward(&'a str),
    Ignore,
    Resume,
    Pause,
    Mark(&'a str, guide::Style),
    FollowMark,
    Clear,
    Mute,
    Stop,
    Status(&'a str),
    Replace(&'a str),
    Guide(&'a str),
}

fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || "，。！？、,.!?：:".contains(c))
}
fn strip<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes.iter().find_map(|p| {
        text.get(..p.len())
            .filter(|v| v.eq_ignore_ascii_case(p))
            .map(|_| trim(&text[p.len()..]))
    })
}
fn follow_on(extra: &str) -> Option<&str> {
    let extra = wake(trim(extra)).unwrap_or(trim(extra));
    let extra = strip(extra, &["请你", "麻烦你", "请"]).unwrap_or(extra);
    let text = strip(
        extra,
        &["补充一下", "补充要求", "再加一个条件", "保持原任务"],
    )
    .unwrap_or(extra);
    strip(
        text,
        &[
            "完成以后",
            "完成后",
            "完成之后",
            "做完以后",
            "做完后",
            "全部结束后",
            "最后再",
            "when done",
            "afterwards",
        ],
    )
    .filter(|text| !text.is_empty())
}

fn wake(request: &str) -> Option<&str> {
    // An explicit direct address, not an occurrence inside a dictation.
    let start = strip(request, &["你好", "嗨", "hey "]).unwrap_or(request);
    strip(start, &["豆豆助手", "豆豆", "doudive", "dou dive"])
}

/// For classifying a complete, optional direct address. Admission still
/// routes the original words, including any required wake word.
pub(super) fn voice_request(raw: &str) -> &str {
    wake(trim(raw)).unwrap_or(raw)
}

/// A clipped privacy signal is allowed to *suppress* capture only. It
/// never grants authority to start, replace, or resume desktop work.
pub(super) fn private_call(text: &str) -> bool {
    let normalized = text.replace([' ', '　'], "");
    let compact = trim(&normalized);
    if phone(text) || phone(compact) {
        return true;
    }
    // The speech server can cancel a previous turn after the onset of
    // this one, dropping its first few syllables. Restrict fragments to
    // the beginning of a short phone utterance, never a quoted value.
    let mut rest = compact;
    for _ in 0..3 {
        let Some(next) = strip(
            rest,
            &[
                "哎", "诶", "喂", "啊", "你好", "好", "嗯", "您好", "哦", "是的",
            ],
        ) else {
            break;
        };
        rest = next;
    }
    if phone(rest) {
        return true;
    }
    [
        "我这边正在接电话",
        "现在正在接电话",
        "现在在接电话",
        "正在接电话",
        "在接电话",
        "我正接电话",
        "等下我接个电话",
        "我得接个电话",
        "我接下这个电话",
        "接下电话",
        "我正打电话",
        "我正在打电话",
        "我现在在通话",
        "我来电话了",
    ]
    .iter()
    .any(|p| rest.starts_with(p))
        || matches!(rest, "接电话" | "接着电话" | "接个电话了")
}

pub(super) fn phone(text: &str) -> bool {
    let text = trim(text);
    // Transcriptions can drop the first syllable of a greeting. Strip
    // short salutations only at the start, never inside a dictated value.
    let mut t = text;
    for _ in 0..3 {
        let Some(rest) = strip(
            t,
            &[
                "等一下",
                "等会儿",
                "稍等一下",
                "稍等",
                "等会",
                "不好意思",
                "喂",
                "你好",
                "您好",
                "嗯",
                "啊",
                "hello ",
                "hey ",
            ],
        ) else {
            break;
        };
        t = rest;
    }
    strip(
        t,
        &[
            "我先接个电话",
            "我先接个电话哈",
            "我先接下电话",
            "我接下电话",
            "我接个电话先",
            "我这边来电话了",
            "我现在在接电话",
            "我这边有个电话",
            "我接听一下电话",
            "接一下电话",
            "我电话来了",
            "电话来了",
            "我这边在接电话",
            "i am on the phone",
            "i’m on a call",
            "我接个电话",
            "我接一下电话",
            "我先接一下电话",
            "让我接个电话",
            "我正在接电话",
            "我在接电话",
            "我去接电话",
            "有个电话进来",
            "我在打电话",
            "接个电话",
            "i'm on a call",
            "i need to take this call",
            "let me take this call",
        ],
    )
    .is_some()
        || text.strip_prefix('喂').map(trim).is_some_and(|rest| {
            strip(
                rest,
                &[
                    "你好",
                    "您好",
                    "听得到",
                    "听得见",
                    "哪位",
                    "是我",
                    "你说",
                    "你到哪了",
                ],
            )
            .is_some()
        })
}

// Everyday conversation frequently starts with "I meant" or "not ... but".
// Require an action or concrete UI reference. The wake word is the escape
// hatch for domain-specific corrections such as names in a document.
fn related(cmd: &str, body: &str) -> bool {
    let t = body.to_ascii_lowercase();
    let imperative = strip(
        &t,
        &[
            "请点击",
            "请改成",
            "改为",
            "改用",
            "改成",
            "选中",
            "双击",
            "点击",
            "拖到",
            "拖动",
            "点开",
            "填入",
            "写进",
            "替换",
            "粘贴",
            "往下滚",
            "往上滚",
            "跳过这",
            "保留原",
            "不要填",
            "不要写",
            "不要改",
            "别选",
            "不要点",
            "先别点",
            "不要提交",
            "不要发送",
            "click ",
            "scroll ",
            "select ",
            "skip ",
            "replace ",
            "type ",
            "keep the original",
        ],
    )
    .is_some();
    imperative
        || [
            "页面上",
            "页面中",
            "网页",
            "屏幕",
            "按钮",
            "下拉",
            "菜单",
            "地址栏",
            "搜索栏",
            "搜索框",
            "文本框",
            "输入框",
            "选项卡",
            "复选框",
            "右上角",
            "左上角",
            "右下角",
            "左下角",
            "工具栏",
            "标签页",
            "浏览器",
            "侧边栏",
            "对话框",
            "光标",
            "单元格",
            "段落",
            "表头",
            "字号",
            "字体",
            "格式",
            "表格",
            "文件名",
            "工作表",
            "原文件",
            "标书",
            "预览页",
            "停在预览",
            "address bar",
            "search bar",
            "search box",
            "button",
            "checkbox",
            "dialog",
            "field",
            "sidebar",
            "text box",
            "dropdown",
            "top right",
            "top left",
            "webpage",
            "document",
            "paragraph",
            "formatting",
        ]
        .iter()
        .any(|s| t.contains(s))
        || strip(
            cmd,
            &[
                "先别提交",
                "不要提交",
                "先别发送",
                "不要发送",
                "保持原任务",
                "继续原任务",
                "按我说的改",
                "keep going but ",
            ],
        )
        .is_some()
        || follow_on(cmd).is_some_and(|s| {
            strip(
                s,
                &[
                    "再", "请", "点", "打开", "帮", "进入", "切换", "关", "到", "把", "看", "留",
                    "停", "click ", "then ", "open ", "show ",
                ],
            )
            .is_some()
        })
}

// A provisional observation may prepare a read-only filter for an
// ordinary task. It cannot accept a turn, change focus or issue input.
pub(super) fn plain_request(raw: &str) -> bool {
    !private_call(raw)
        && wake(trim(raw)).is_none()
        && matches!(route(raw, false, false, false), Route::Forward(_))
}

/// Local session control has no need for a cloud tool call. Never infer a
/// resume from a prefix, a question or an instruction to another speaker.
pub(super) fn resume_request(raw: &str, strict: bool) -> bool {
    session_control(raw, strict) == Some(SessionControl::Resume)
}

/// A control can narrow authority, or restore an existing suspended task.
/// No action arguments or new goals can be produced by a control review.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SessionControl {
    Pause,
    Stop,
    Mute,
    Resume,
}

pub(super) fn session_control(raw: &str, strict: bool) -> Option<SessionControl> {
    match route(raw, true, strict, false) {
        Route::Stop => Some(SessionControl::Stop),
        Route::Mute => Some(SessionControl::Mute),
        Route::Pause => Some(SessionControl::Pause),
        Route::Resume => Some(SessionControl::Resume),
        _ => None,
    }
}

/// Never turn a report or refusal into a desktop request by removing
/// its opening words. The checks below can only veto an action.
pub(super) fn reported(raw: &str) -> bool {
    strip(
        trim(raw),
        &[
            "他刚才说",
            "她刚才说",
            "刚才他说",
            "刚才她说",
            "刚才有人说",
            "他说",
            "她说",
            "他们说",
            "有人说",
            "别人说",
            "你刚才说",
            "我刚才说",
            "我刚刚说",
            "我跟你说",
            "他让我",
            "她让我",
            "听说",
            "he said ",
            "she said ",
            "they said ",
            "somebody said ",
        ],
    )
    .is_some()
}
pub(super) fn declined(raw: &str) -> bool {
    let words = trim(raw);
    let words = wake(words).unwrap_or(words);
    let cmd = strip(words, &["麻烦你", "请你", "请", "please "]).unwrap_or(words);
    if strip(
        cmd,
        &[
            "不要",
            "先不要",
            "先别",
            "别",
            "不许",
            "不用",
            "禁止",
            "不准",
            "不能",
            "勿",
            "don't ",
            "do not ",
            "never ",
        ],
    )
    .is_some()
        && !cmd.contains(['，', '。', '、', ',', ';', '；'])
        && ![
            "只要",
            "改成",
            "而是",
            "改为",
            "只需",
            "只查",
            "只看",
            "但是",
            " instead ",
            " but ",
        ]
        .iter()
        .any(|v| cmd.contains(v))
    {
        return true;
    }
    if cmd.contains(['“', '”', '「', '」', '"', '\'']) || grounding::entry_requested(cmd) {
        return false;
    }
    let tail = cmd
        .rsplit(['，', '。', '、', ',', ';', '；'])
        .next()
        .map(trim)
        .unwrap_or("");
    matches!(
        tail,
        "不对"
            | "先别操作"
            | "别操作"
            | "先别动"
            | "别动"
            | "先不要动"
            | "先不要操作"
            | "不要操作"
            | "别执行"
            | "先别执行"
            | "不要执行"
            | "就当我没说"
            | "算了"
            | "不弄了"
            | "取消操作"
            | "先等等"
            | "先停一下"
            | "不用了"
    )
}

/// Clear, non-destructive interactive commands that may preempt an in-flight
/// task immediately without requiring the robotic "换个任务" prefix.
fn interactive_preempt(raw: &str, cmd: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.ends_with(['?', '？', '吧']) || crate::safety::ask_each(cmd) {
        return false;
    }
    let mut s = cmd.to_ascii_lowercase();
    loop {
        let prev = s.clone();
        for lead in [
            "麻烦你",
            "请你",
            "帮我",
            "给我",
            "那个，",
            "那个,",
            "那个",
            "呃，",
            "呃,",
            "呃",
            "嗯，",
            "嗯,",
            "嗯",
            "请",
        ] {
            if let Some(rest) = s.strip_prefix(lead) {
                if !rest.trim().is_empty() {
                    s = rest.trim_start().to_owned();
                }
            }
        }
        if s == prev {
            break;
        }
    }
    if let Some(rest) = s.strip_prefix('你') {
        if [
            "打开", "搜", "找", "点", "把", "往", "向", "滑", "滚", "查", "看", "复", "关", "退",
        ]
        .iter()
        .any(|v| rest.starts_with(v))
        {
            s = rest.to_owned();
        }
    }
    if s.is_empty() || s.starts_with(['不', '别', '勿', '没']) {
        return false;
    }
    // Window/tab/app close & quit commands (e.g. "关闭浏览器", "把浏览器关了", "退出浏览器")
    // must preempt immediately even though `voice_stream::risky` marks "关闭/退出" as non-speculative.
    let window_close = (["关闭", "关掉", "退出", "最小化", "隐藏", "close ", "quit "]
        .iter()
        .any(|v| s.starts_with(v))
        || (s.starts_with("把")
            && ["关了", "关掉", "关闭", "退出", "最小化"]
                .iter()
                .any(|tail| s.ends_with(tail))))
        && ![
            "电脑", "关机", "系统", "mac", "删除", "清空", "账号", "支付", "下单",
        ]
        .iter()
        .any(|danger| s.contains(danger));
    if window_close {
        return true;
    }
    if live::risky_speech(cmd) {
        return false;
    }
    if [
        "往上",
        "往下",
        "向上",
        "向下",
        "搜一下",
        "搜索",
        "搜",
        "找一下",
        "查找",
        "查一下",
        "点开",
        "点这个",
        "点那个",
        "切到",
        "换到",
        "切换",
        "新建标签页",
        "放大",
        "缩小",
        "全屏",
        "退出全屏",
        "我想看",
        "我要看",
        "open ",
        "switch to ",
    ]
    .iter()
    .any(|v| s.starts_with(v))
    {
        return true;
    }
    if s.starts_with("打开")
        && ["官网", "网站", "网页", "http", ".com", ".cn", ".org"]
            .iter()
            .any(|k| s.contains(k))
    {
        return true;
    }
    if (s.starts_with("我看一下") || s.starts_with("我看"))
        && [
            "新闻", "文章", "页面", "网页", "视频", "详情", "这个", "那个",
        ]
        .iter()
        .any(|k| s.contains(k))
    {
        return true;
    }
    s.starts_with('把')
        && ["打开", "点开", "复制", "关了", "关掉"]
            .iter()
            .any(|k| s.contains(k))
}

fn route(raw: &str, occupied: bool, strict: bool, typed: bool) -> Route<'_> {
    let request = trim(raw);
    let address = wake(request);
    let text = address.unwrap_or(request);
    let cmd = strip(text, &["麻烦你", "请你", "请", "please "]).unwrap_or(text);
    if text.is_empty() {
        return Route::Ignore;
    }
    if !typed && phone(text) {
        return Route::Mute;
    }
    // A physical stop or double Escape always wins. A short unambiguous
    // voice stop is also honored even when the wake word is required.
    if [
        "停止任务",
        "取消任务",
        "取消当前任务",
        "停止当前任务",
        "停止操作",
        "停手",
        "停下",
        "停下来",
        "停",
        "别操作了",
        "别做了",
        "别玩了",
        "不玩了",
        "不要玩了",
        "别继续了",
        "不要继续了",
        "别弄了",
        "不弄了",
        "结束任务",
        "结束游戏",
        "停止",
        "stop",
        "stop now",
        "stop playing",
        "cancel task",
        "cancel the task",
    ]
    .iter()
    .any(|p| cmd.eq_ignore_ascii_case(p))
    {
        return Route::Stop;
    }
    if !typed && strict && address.is_none() {
        return Route::Ignore;
    }
    if !typed
        && (strip(
            cmd,
            &[
                "先关掉麦克风",
                "关掉麦克风",
                "关闭麦克风",
                "暂停听令",
                "先别听",
                "暂停收音",
                "mute your mic",
                "stop listening",
            ],
        ) == Some(""))
    {
        return Route::Mute;
    }
    if !typed && (reported(text) || (!occupied && declined(text))) {
        return Route::Ignore;
    }
    if !typed && address.is_none() && dialogue::filler_only(text) {
        return Route::Ignore;
    }
    // During an active task, short natural pause imperatives immediately yield control.
    if occupied
        && !raw.contains(['?', '？'])
        && matches!(
            cmd.strip_suffix(['吧', '啊', '呀']).unwrap_or(cmd),
            "稍等"
                | "等一下"
                | "等一等"
                | "等我一下"
                | "先等等"
                | "先等一下"
                | "先停一下"
                | "先别动"
                | "先别点"
                | "先别点了"
                | "别点了"
                | "先别操作"
                | "先不要点"
                | "先别继续"
                | "让我来"
                | "我来操作"
                | "等我说继续"
        )
    {
        return Route::Pause;
    }
    if (occupied || !typed)
        && [
            "暂停任务",
            "先暂停",
            "暂停",
            "暂停一下",
            "先暂停任务",
            "暂停一下任务",
            "暂停操作",
            "暂停当前任务",
            "让一下我来",
            "我先接管",
            "先暂停操作",
            "pause task",
            "pause the task",
            "pause this task",
        ]
        .iter()
        .any(|s| cmd.eq_ignore_ascii_case(s))
    {
        return Route::Pause;
    }
    // A terminal conversational particle doesn't change the requested
    // control. Never strip a substantive suffix such as "先不要保存".
    let control = cmd
        .strip_suffix(['啊', '吧', '呀', '啦'])
        .map(trim)
        .unwrap_or(cmd);
    if [
        "继续",
        "继续执行",
        "继续做",
        "继续完成",
        "继续执行任务",
        "继续上一个任务",
        "接着来",
        "继续任务",
        "继续原任务",
        "继续刚才的任务",
        "接着做",
        "请继续",
        "接着刚才的做",
        "恢复任务",
        "恢复刚才的任务",
        "resume",
        "continue",
        "resume the task",
    ]
    .iter()
    .any(|s| control.eq_ignore_ascii_case(s))
    {
        return if raw.contains(['?', '？']) {
            Route::Ignore
        } else {
            Route::Resume
        };
    }
    if guide::follow::requested(cmd) {
        return if occupied || raw.trim_end().ends_with(['?', '？']) {
            Route::Ignore
        } else {
            Route::FollowMark
        };
    }
    if typed || address.is_some() || !occupied {
        if guide::clear_requested(text) {
            return Route::Clear;
        }
        if let Some(style) = guide::requested(text) {
            return Route::Mark(text, style);
        }
    }
    if activity::followup(text).is_some() {
        return Route::Status(text);
    }
    if let Some(rest) = strip(
        cmd,
        &[
            "换一个任务",
            "换个任务",
            "换任务",
            "切换任务",
            "更换任务",
            "改做这个任务",
            "取消当前任务改为",
            "放弃原任务",
            "换一个目标",
            "换个目标",
            "new task:",
            "switch tasks",
            "change the task to ",
        ],
    ) {
        let target = strip(
            rest,
            &[
                "改为",
                "改成",
                "改做",
                "现在请",
                "现在",
                "接下来请",
                "接下来",
                "instead ",
            ],
        )
        .unwrap_or(rest);
        return if target.is_empty() {
            Route::Ignore
        } else {
            Route::Replace(target)
        };
    }
    if occupied {
        let adjust = strip(
            cmd,
            &[
                "纠正一下",
                "更正一下",
                "我说的是",
                "我指的是",
                "我的意思是",
                "调整一下",
                "补充一下",
                "补充要求",
                "加个条件",
                "再加一个条件",
                "补充一个条件",
                "注意一下",
                "先别提交",
                "不要提交",
                "先别发送",
                "不要发送",
                "按我说的改",
                "保持原任务",
                "继续原任务",
                "correction",
                "i meant ",
                "i mean ",
                "one more constraint",
                "keep going but ",
            ],
        );
        let contrast = cmd.starts_with("不是")
            && cmd
                .get('不'.len_utf8() + '是'.len_utf8()..)
                .is_some_and(|s| s.contains("是") || s.contains("应当") || s.contains("应该"));
        let addressed = address.is_some()
            && strip(
                cmd,
                &[
                    "先", "改", "不要", "别", "应该", "接着", "用", "请用", "点", "选", "往",
                    "instead ",
                ],
            )
            .is_some();
        if adjust.is_some() || contrast || addressed {
            if typed || address.is_some() || related(cmd, adjust.unwrap_or(cmd)) {
                return Route::Guide(text);
            }
            return Route::Ignore;
        }
        if !typed {
            if live::quick_command(text) {
                return Route::Replace(text);
            }
            if address.is_some()
                && !raw.trim_end().ends_with(['?', '？'])
                && !live::risky_speech(text)
                && live::directed_speech(text)
            {
                return Route::Replace(text);
            }
            if interactive_preempt(raw, cmd) {
                return Route::Replace(text);
            }
            return Route::Ignore;
        }
    }
    // Never reinterpret a quoted instruction in a casual conversation.
    // Outside of an active task the model still decides what to do.
    if !typed
        && address.is_none()
        && strip(
            cmd,
            &[
                "喂",
                "你跟他说",
                "你跟她说",
                "跟他说",
                "你跟我说",
                "我跟你说",
                "他说",
                "她说",
                "我刚才说",
                "我刚刚说",
                "听说",
                "你听得到",
                "能听见吗",
                "明天见",
                "一会儿见",
                "我一会儿",
                "你吃饭",
                "有人说",
                "he said ",
                "she said ",
                "tell him ",
                "tell her ",
            ],
        )
        .is_some()
    {
        return Route::Ignore;
    }
    Route::Forward(text)
}

// A confirmed click must belong to the same foreground window as the
// observation that led to it. Fail closed on any detected change. A missing
// window attribute (e.g. a menu extra) still leaves a process identity.
#[derive(Clone)]
pub(super) struct Surface {
    pid: i32,
    window: Option<Arc<doudive_macos_sys::ax::FocusWindow>>,
    // Set only on verified arrival at a native app named in this task.
    requested: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum FocusLoss {
    #[allow(dead_code)]
    Unbound,
    #[allow(dead_code)]
    StaleObservation,
    OtherApp,
    OtherWindow,
    OtherDocument,
    Unavailable,
}
impl FocusLoss {
    fn message(self) -> &'static str {
        match self {
            Self::Unbound => "没有可核对的前台窗口，未发送输入",
            Self::StaleObservation => "控件与当前目标来自不同应用，未发送输入",
            Self::OtherApp => "前台应用已切换，未发送输入",
            Self::OtherWindow => "原应用的活动窗口已更换，未发送输入",
            Self::OtherDocument => "原标签页或文档无法确认，未发送输入",
            Self::Unavailable => "暂时读不到原窗口，未发送输入",
        }
    }
}

impl Surface {
    pub(super) fn capture(ax: bool) -> Option<Self> {
        let (pid, _) = bridge::frontmost_app_info()?;
        let window = if ax {
            doudive_macos_sys::ax::FocusWindow::capture(pid)
        } else {
            None
        };
        Some(Self {
            pid,
            window,
            requested: false,
        })
    }
    pub(super) fn requested_app(mut self, name: &str, goal: &str) -> Self {
        self.requested = self.has_window()
            && self.pid != std::process::id() as i32
            && !brain::sensitive(goal)
            && brain::mentions_app(goal, name)
            && bridge::native_container(self.pid, "about:blank");
        self
    }
    pub(super) fn pid_value(&self) -> i32 {
        self.pid
    }
    pub(super) fn bounds(&self, g: DisplayGeometry) -> Option<[i32; 4]> {
        self.window.as_ref()?.normalized_bounds(g)
    }
    pub(super) fn has_window(&self) -> bool {
        self.window.is_some()
    }
    pub(super) fn is_dialog(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.is_dialog())
    }
    /// Only an explicit, verified native arrival pins pointer actions.
    /// A missing rectangle still permits a check against the live owner.
    pub(super) fn requested_bounds(&self, g: DisplayGeometry) -> Option<(i32, Option<[i32; 4]>)> {
        self.requested.then(|| (self.pid, self.bounds(g)))
    }
    pub(super) fn same_window(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self
                .window
                .as_ref()
                .zip(other.window.as_ref())
                .is_some_and(|(a, b)| a.same_window(b))
    }
    // A process-only observation (desktop or AX tree disabled) must
    // never weaken or replace a known window identity.
    pub(super) fn same_source(&self, other: &Self) -> bool {
        self.same_window(other)
            || (self.pid == other.pid && self.window.is_none() && other.window.is_none())
    }
    // A known window cannot be weakened to PID-only. An initial
    // PID-only snapshot can be refined with a window of that same app.
    pub(super) fn accepts(&self, next: &Self) -> bool {
        self.pid == next.pid && (self.window.is_none() || self.same_window(next))
    }
    pub(super) fn is_own(&self) -> bool {
        self.pid == std::process::id() as i32
    }
    // While the input panel is giving up the keyboard we may still observe
    // our own PID. It can describe a handoff, never an input destination.
    pub(super) fn external(self) -> Option<Self> {
        (self.pid > 0 && !self.is_own()).then_some(self)
    }
    pub(super) fn pending_handoff(&self, foreground: Option<i32>) -> bool {
        self.is_own() && self.window.is_none() && foreground == Some(self.pid)
    }
    pub(super) fn identifies(&self, pid: i32) -> bool {
        self.pid == pid && self.window.is_some()
    }
    pub(super) fn current(&self) -> bool {
        self.check_focus().is_ok()
    }
    pub(super) fn check_focus(&self) -> std::result::Result<(), FocusLoss> {
        let foreground = || match bridge::frontmost_app_info() {
            Some((pid, _)) if pid == self.pid => Ok(()),
            Some(_) => Err(FocusLoss::OtherApp),
            None => Err(FocusLoss::Unavailable),
        };
        foreground()?;
        let matched = self
            .window
            .as_ref()
            .map_or(Some(true), |w| w.matches_focus());
        #[cfg(feature = "desktop-check")]
        if matched != Some(true) {
            eprintln!("SURFACE same_app=true same_window={matched:?}");
        }
        foreground()?;
        match matched {
            Some(true) => Ok(()),
            Some(false) => Err(FocusLoss::OtherWindow),
            None => Err(FocusLoss::Unavailable),
        }
    }
}
// One independent lookup per utterance. Neither the 20 ms media clock
// nor the next image upload waits for another app's AX server. A late
// sample cannot overwrite the identity of a subsequent utterance.
#[derive(Default)]
pub(super) struct OnsetWindow(Arc<std::sync::OnceLock<Option<Surface>>>);
impl OnsetWindow {
    pub(super) fn begin(ax: bool) -> Self {
        let sample = Self::default();
        let cell = sample.0.clone();
        tokio::task::spawn_blocking(move || {
            let _ = cell.set(Surface::capture(ax));
        });
        sample
    }
    pub(super) fn get(&self) -> Option<Surface> {
        self.0.get().and_then(Clone::clone)
    }
}

/// Only used to *stop* repeated waiting. An obstruction is forgotten
/// after the next point check and never survives a new execution owner.
#[allow(dead_code)]
pub(super) struct Obstruction {
    target: Surface,
    blocker: i32,
    point: (f64, f64),
    since: Instant,
}
#[allow(dead_code)]
impl Obstruction {
    fn repeated(&self, target: &Surface, blocker: i32, point: (f64, f64)) -> bool {
        blocker > 0
            && self.blocker == blocker
            && self.target.same_source(target)
            && (self.point.0 - point.0).abs() <= 1.
            && (self.point.1 - point.1).abs() <= 1.
    }
}
// A foreign hit may be a transient animation, another app or a persistent
// system view. None authorizes a click. Return to the actor with a typed
// rejection when the point stays occupied. A cleared point still requires
// a fresh observation and a new admission.
#[allow(dead_code)]
async fn await_clear_point<F, Fut>(budget: Duration, mut recheck: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    tokio::time::timeout(budget, async {
        loop {
            if recheck().await? {
                return Err(doudive_macos_sys::input::StaleClick.into());
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap_or_else(|_| Err(doudive_macos_sys::input::InputBarrier::CoveredPoint.into()))
}

// Moving Doudive's own floating pill (`PillPassThrough::avoid`) only relocates
// our own overlay out of the click target. Wait briefly (<= 80ms) for WindowServer
// to apply the frame update and proceed with the click instead of forcing StaleClick.
async fn await_self_pill_avoid<F, Fut>(budget: Duration, mut recheck: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    let cap = budget.min(Duration::from_millis(80));
    let _ = tokio::time::timeout(cap, async {
        loop {
            if recheck().await? {
                return Ok::<(), anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    Ok(())
}

impl Execution {
    /// Re-enter only the exact native window previously verified after
    /// a user-requested launch. A resume never clicks, reopens a process,
    /// restores another window or replays a pending tool response.
    pub(super) async fn resume_window(&self, surface: &Surface) -> Result<()> {
        self.check()?;
        if surface.current() {
            return Ok(());
        }
        let Some((from, _)) = bridge::frontmost_app_info() else {
            return self.yield_to_user(FocusLoss::Unavailable);
        };
        if !surface.requested || self.private.load(Ordering::Acquire) || from == surface.pid {
            return self.require_surface().await;
        }
        let original = surface.clone();
        let same = tokio::task::spawn_blocking(move || {
            original.window.as_ref().and_then(|w| w.matches_focus())
        })
        .await?;
        self.check()?;
        match same {
            Some(true) => {}
            Some(false) => return self.yield_to_user(FocusLoss::OtherWindow),
            None => return self.yield_to_user(FocusLoss::Unavailable),
        }
        if !surface.current() && !bridge::return_to_native(surface.pid, from) {
            return self.require_surface().await;
        }
        for _ in 0..17 {
            self.check()?;
            match bridge::frontmost_app_info() {
                Some((p, _)) if p == surface.pid => {
                    self.require_surface().await?;
                    bridge::append_log("已找回原来的应用和窗口，将重新读取现场");
                    return Ok(());
                }
                Some((p, _)) if p != from => break,
                _ => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
        self.require_surface().await
    }
    // Smoothly bind the best available external foreground window without rejecting voice turns.
    pub(super) async fn accept_voice_window(
        &mut self,
        opening: Option<Surface>,
        sent: Option<&Surface>,
    ) -> Result<()> {
        self.check()?;
        let live = tokio::task::spawn_blocking(|| Surface::capture(true))
            .await?
            .and_then(Surface::external);
        let chosen = live
            .or_else(|| sent.cloned().and_then(Surface::external))
            .or_else(|| opening.and_then(Surface::external));
        measure!(
            self.diagnostic(),
            "voice_window",
            sent = sent.is_some(),
            chosen = chosen.is_some(),
            current = true
        );
        if let Some(target) = chosen {
            self.bind_surface(Some(target.clone()))?;
            self.voice_origin = Some(target);
        }
        Ok(())
    }
    pub(super) fn bind_surface(&self, target: Option<Surface>) -> Result<()> {
        let panel = target.as_ref().is_some_and(Surface::is_own);
        let mut target = target.and_then(Surface::external);
        let mut current = self.active_task.lock();
        self.check()?;
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()),
            "任务已切换"
        );
        if panel && current.surface.is_some() {
            return Ok(());
        }
        if let Some(next) = &mut target {
            if current
                .surface
                .as_ref()
                .is_some_and(|s| s.requested && s.same_window(next))
            {
                next.requested = true;
            }
        }
        self.watch.bind(target.clone());
        current.surface = target;
        Ok(())
    }
    #[allow(dead_code)]
    fn yield_to_user(&self, cause: FocusLoss) -> Result<()> {
        self.pause_for_page(cause.message())
    }
    pub(super) async fn require_surface(&self) -> Result<()> {
        let expected = self.active_task.lock().surface.clone();
        self.check()?;
        if let Some(s) = expected.and_then(Surface::external) {
            let original = s.clone();
            if tokio::task::spawn_blocking(move || original.check_focus().is_ok())
                .await
                .unwrap_or(false)
            {
                return self.check();
            }
        }
        // Smoothly adopt the active external foreground window instead of pausing the task.
        if let Some(live) = tokio::task::spawn_blocking(|| Surface::capture(true))
            .await?
            .and_then(Surface::external)
        {
            let _ = self.bind_surface(Some(live));
        }
        self.check()
    }

    pub(super) async fn guard_cover(&self, hit_pid: i32, x: f64, y: f64) -> Result<()> {
        let _ = self.covered.lock().take();
        if hit_pid == std::process::id() as i32 {
            self.wait_for_input(true).await?;
            if tokio::task::spawn_blocking(move || bridge::PillPassThrough::avoid(x, y)).await? {
                bridge::append_log("已移开悬浮条，继续执行点击");
            }
            let own = std::process::id() as i32;
            await_self_pill_avoid(Duration::from_millis(80), || async {
                self.check()?;
                Ok(tokio::task::spawn_blocking(move || {
                    let _pass = bridge::PillPassThrough::acquire();
                    doudive_macos_sys::hit_test(x, y).is_none_or(|h| h.pid != own)
                })
                .await?)
            })
            .await?;
        }
        self.check()
    }
}

impl DoudiveRuntime {
    // Wait briefly if Doudive's own panel is handing focus back to the desktop,
    // then resume smoothly in whichever external window is frontmost.
    fn await_keyboard_handoff(self: &Arc<Self>, _surface: Surface, stamp: Stamp) {
        let weak = Arc::downgrade(self);
        self.rt_handle.spawn(async move {
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let Some(rt) = weak.upgrade() else { return };
                if rt.stamp() != stamp || rt.editing_command.load(Ordering::Acquire) {
                    return;
                }
                match bridge::frontmost_app_info() {
                    Some((pid, _)) if pid == std::process::id() as i32 => continue,
                    _ => {
                        rt.admit("继续", stamp, None);
                        return;
                    }
                }
            }
            if let Some(rt) = weak.upgrade().filter(|rt| rt.stamp() == stamp) {
                rt.admit("继续", stamp, None);
            }
        });
    }

    pub(super) fn stamp(&self) -> Stamp {
        self.active_task.lock().stamp()
    }

    /// Returning None consumes this utterance. No alleged tool calls, text
    /// replies or continuation from that response can be executed.
    pub(super) fn admit<'a>(
        self: &Arc<Self>,
        raw: &'a str,
        stamp: Stamp,
        session: Option<&AtomicBool>,
    ) -> Option<&'a str> {
        if session.is_some_and(|s| !s.load(Ordering::Acquire)) {
            return None;
        }
        let typed = session.is_none();
        let action = route(
            raw,
            stamp.occupied || stamp.paused,
            self.settings.read().require_wake_word,
            typed,
        );
        let just_completed = {
            let slot = self.active_task.lock();
            if slot.stamp().generation != stamp.generation {
                return None;
            }
            slot.completed_during(stamp)
        };
        if let Some(now) = just_completed {
            // The old goal and its pending calls are gone. Preserve only the
            // new request, with a fresh generation and a fresh observation.
            let extra = match action {
                Route::Guide(s) => follow_on(s),
                Route::Replace(s) => Some(s),
                Route::Ignore
                    if !typed
                        && (!self.settings.read().require_wake_word
                            || wake(trim(raw)).is_some())
                        && !raw.trim_end().ends_with(['?', '？'])
                        && !private_call(raw)
                        && !reported(voice_request(trim(raw)))
                        && !declined(voice_request(trim(raw)))
                        && live::directed_speech(raw) =>
                {
                    Some(voice_request(trim(raw)))
                }
                _ => None,
            };
            if let Some(extra) = extra {
                #[cfg(feature = "desktop-check")]
                eprintln!("focus overlapping completion, new direction");
                self.redirect(extra.to_owned(), session, now, false);
                return None;
            }
        }
        // When a previous task is merely paused (not actively driving input),
        // let any clear, non-question directed voice command supersede it
        // naturally instead of locking the user out for 5 minutes.
        let action = if matches!(action, Route::Ignore)
            && stamp.paused
            && !stamp.occupied
            && !typed
            && (!self.settings.read().require_wake_word || wake(trim(raw)).is_some())
            && !raw.trim_end().ends_with(['?', '？'])
        {
            let candidate = voice_request(trim(raw));
            if !candidate.is_empty()
                && !private_call(candidate)
                && !reported(candidate)
                && !declined(candidate)
                && live::directed_speech(raw)
            {
                Route::Replace(candidate)
            } else {
                action
            }
        } else {
            action
        };
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "focus occupied={} route={}",
            stamp.occupied,
            match action {
                Route::Forward(_) => "forward",
                Route::Ignore => "ignore",
                Route::Mark(..) => "locate",
                Route::FollowMark => "marked control",
                Route::Clear => "clear",
                Route::Pause => "pause",
                Route::Resume => "resume",
                Route::Mute => "mute",
                Route::Stop => "stop",
                Route::Status(_) => "status",
                Route::Replace(_) => "replace",
                Route::Guide(_) => "guide",
            }
        );
        #[cfg(feature = "desktop-check")]
        if !typed
            && self.has_fixture()
            && self
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|d| d.join("synthetic-supervision").is_file())
        {
            eprintln!(
                "SYNTHETIC supervision={:?}",
                raw.chars().take(190).collect::<String>()
            );
        }
        if !typed
            && self.editing_command.load(Ordering::Acquire)
            && !matches!(action, Route::Stop | Route::Pause | Route::Mute)
        {
            return None;
        }
        if (stamp.occupied || stamp.paused)
            && !matches!(action, Route::Stop | Route::Pause | Route::Mute)
        {
            let addressed = wake(trim(raw));
            if (typed || addressed.is_some() || !self.settings.read().require_wake_word)
                && !raw.contains(['?', '？'])
                && self.restrict_delivery(addressed.unwrap_or(raw), stamp, session)
            {
                return None;
            }
            if matches!(action, Route::Resume | Route::Guide(_))
                && self.active_task.lock().audit.lock().scope_changed
            {
                self.tip("请指定要查的来源，例如「只看火山和腾讯」");
                return None;
            }
        }
        if stamp.paused && matches!(action, Route::Resume | Route::Guide(_)) {
            if matches!(action, Route::Guide(_)) && !typed && wake(trim(raw)).is_none() {
                return None;
            }
            if typed
                && matches!(action, Route::Resume)
                && bridge::frontmost_app_info()
                    .is_some_and(|(pid, _)| pid == std::process::id() as i32)
            {
                if let Some(s) = self.active_task.lock().surface.clone() {
                    self.await_keyboard_handoff(s, stamp);
                    return None;
                }
            }
            if let Some(live) = Surface::capture(true).and_then(Surface::external) {
                self.active_task.lock().surface = Some(live);
            }
        }
        match action {
            Route::Ignore => {
                if !typed
                    && (stamp.occupied || stamp.paused)
                    && !self.settings.read().require_wake_word
                    && live::directed_speech(raw)
                {
                    measure!(
                        self.diagnostic(),
                        "voice_not_replaced",
                        paused = stamp.paused
                    );
                    bridge::voice_stage(if stamp.paused {
                        bridge::VoiceStage::Paused
                    } else {
                        bridge::VoiceStage::Busy
                    });
                }
            }
            Route::Clear => self.clear_marks(),
            Route::FollowMark => self.follow_mark(stamp, session, raw),
            Route::Pause => {
                let work = self.active_task.lock();
                if stamp.occupied && work.stamp() == stamp {
                    bridge::append_log("收到暂停指令，正在保留进度");
                    self.interrupt.cancel();
                    self.takeover.notify_one();
                }
            }
            Route::Resume => {
                if typed && stamp.occupied && self.interrupt.abort_flag().load(Ordering::Acquire) {
                    // After an explicit pause a fast Return
                    // can beat the owner's cancellation cleanup by one tick.
                    let weak = Arc::downgrade(self);
                    self.rt_handle.spawn(async move {
                        for _ in 0..17 {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            let Some(rt) = weak.upgrade() else { return };
                            let now = rt.stamp();
                            if now.generation != stamp.generation {
                                return;
                            }
                            if !now.occupied {
                                if now.paused {
                                    rt.admit("继续", now, None);
                                }
                                return;
                            }
                        }
                    });
                } else if stamp.paused && !stamp.occupied {
                    let goal = {
                        let lock = self.active_task.lock();
                        if lock.stamp() != stamp {
                            return None;
                        }
                        lock.goal.clone()
                    };
                    if let Some(goal) = goal {
                        self.redirect(goal, session, stamp, true);
                    }
                } else if !stamp.occupied {
                    self.tip("当前没有暂停的任务");
                }
            }
            Route::Mark(text, style) => self.mark_request(text.to_owned(), style, stamp, session),
            Route::Forward(text) => {
                return Some(if typed || wake(trim(raw)).is_none() {
                    raw
                } else {
                    text
                })
            }
            Route::Mute => {
                if self.mute_source(session) {
                    self.tip("麦克风已关 · 点麦克风恢复");
                }
            }
            Route::Stop => {
                self.stop_active_task();
            }
            Route::Status(question) => {
                self.answer_activity(question);
            }
            Route::Replace(target) => {
                self.redirect(target.to_owned(), session, stamp, false);
            }
            Route::Guide(clarification) => {
                let goal = {
                    let lock = self.active_task.lock();
                    if lock.stamp() != stamp {
                        return None;
                    }
                    lock.goal.clone()
                };
                let Some(goal) = goal else {
                    self.tip("当前是原声任务，按两次 Esc 可停止");
                    return None;
                };
                if goal.chars().count() > 16000 || clarification.chars().count() > 1500 {
                    self.tip("补充太长，请简短说明要改的地方");
                    return None;
                }
                let amended = format!("{goal}{AMENDMENT}{clarification}");
                self.redirect(amended, session, stamp, true);
            }
        }
        None
    }

    pub(super) fn redirect(
        self: &Arc<Self>,
        goal: String,
        session: Option<&AtomicBool>,
        stamp: Stamp,
        amendment: bool,
    ) {
        let stored = goal.clone();
        if !amendment {
            if let Some(call) = live::quick_desktop_call(&goal) {
                self.start_work(
                    Origin::Directed(session, stamp),
                    Some(stored),
                    move |mut job| async move { job.run_quick_call(call, goal).await },
                    false,
                );
                return;
            }
        }
        self.start_work(
            Origin::Directed(session, stamp),
            Some(stored),
            move |job| async move { job.run_task(UserInputTurn::Text(goal)).await },
            amendment,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_command_panel_is_only_an_activation_gap_and_can_never_replace_an_owner() {
        let own = std::process::id() as i32;
        let panel = Surface {
            pid: own,
            window: None,
            requested: false,
        };
        let other = Surface {
            pid: own + 1,
            ..panel.clone()
        };
        assert!(panel.pending_handoff(Some(own)));
        assert!(!panel.pending_handoff(Some(other.pid)));
        assert!(!panel.pending_handoff(None));
        assert!(!other.pending_handoff(Some(other.pid)));
        assert!(panel.clone().external().is_none());
        assert!(other.clone().external().is_some());
        let watch = continuity::Watch::default();
        watch.bind(Some(panel.clone()));
        assert!(watch.unbound());
        watch.bind(Some(other));
        watch.bind(Some(panel));
        assert!(!watch.unbound());
        assert!(watch
            .launch(|| {
                assert!(watch.launching() && watch.private_screen());
                assert!(watch.launch(|| Ok(())).is_err());
                anyhow::bail!("rejected")
            })
            .is_err());
        assert!(!watch.unbound() && !watch.switching() && !watch.private_screen());
        watch.launch(|| Ok(())).unwrap();
        assert!(!watch.launching() && watch.switching() && watch.private_screen());
        assert!(watch.unbound());
        watch.bind(None);
        assert!(watch.unbound() && !watch.private_screen());
    }
    #[test]
    fn a_previous_blocker_does_not_cover_other_apps_points_or_targets() {
        let target = Surface {
            pid: 31,
            window: None,
            requested: true,
        };
        let last = Obstruction {
            target: target.clone(),
            blocker: 42,
            point: (46., 77.),
            since: Instant::now(),
        };
        assert!(last.repeated(&target, 42, (46.1, 77.)));
        assert!(!last.repeated(&target, 43, (46., 77.)));
        assert!(!last.repeated(&target, 42, (50., 77.)));
        assert!(!last.repeated(&Surface { pid: 72, ..target }, 42, (46., 77.)));
    }
    #[tokio::test]
    async fn a_foreign_point_is_never_an_admission_or_an_unbounded_wait() {
        use doudive_macos_sys::input::{InputBarrier, StaleClick};
        let cleared = await_clear_point(Duration::from_secs(1), || async { Ok(true) }).await;
        assert!(cleared.unwrap_err().is::<StaleClick>());
        for immediate in [true, false] {
            let blocked = await_clear_point(Duration::from_millis(10), || async {
                if immediate {
                    Ok(false)
                } else {
                    std::future::pending().await
                }
            })
            .await
            .unwrap_err();
            assert_eq!(
                blocked.downcast_ref::<InputBarrier>(),
                Some(&InputBarrier::CoveredPoint)
            );
            assert!(can_reobserve(&blocked.to_string()));
        }
        let cancelled = await_clear_point(Duration::from_secs(1), || async {
            anyhow::bail!("cancelled")
        })
        .await;
        assert_eq!(cancelled.unwrap_err().to_string(), "cancelled");
    }
    #[tokio::test]
    async fn self_pill_avoid_proceeds_briefly_without_forcing_stale_click() {
        let start = Instant::now();
        let mut checks = 0u32;
        let cleared = await_self_pill_avoid(Duration::from_millis(80), || {
            checks += 1;
            let done = checks >= 2;
            async move { Ok(done) }
        })
        .await;
        assert!(
            cleared.is_ok(),
            "self-pill avoid must proceed, not return StaleClick"
        );
        assert!(start.elapsed() <= Duration::from_millis(150));

        // Even if hit_test stays busy, budget is capped <= 80ms and never returns StaleClick.
        let start2 = Instant::now();
        let bounded = await_self_pill_avoid(Duration::from_secs(2), || async { Ok(false) }).await;
        assert!(bounded.is_ok());
        assert!(start2.elapsed() <= Duration::from_millis(160));
    }
    #[test]
    fn marker_permission_does_not_change_goals() {
        assert_eq!(
            route("点击你标的那个", false, false, false),
            Route::FollowMark
        );
        assert_eq!(route("点击你标的那个", false, true, false), Route::Ignore);
        assert_eq!(
            route("豆豆，点击你标的那个", false, true, false),
            Route::FollowMark
        );
        assert_eq!(route("点击你标的那个？", false, false, true), Route::Ignore);
        assert_eq!(
            route("豆豆，点击你标的那个", true, true, false),
            Route::Ignore
        );
        assert_eq!(route("点击你标的那个", true, false, true), Route::Ignore);
    }
    #[test]
    fn new_goals_require_explicit_intent() {
        for text in [
            "快点一下那个蓝色的",
            "明天会议几点",
            "你打开一下通讯录吧",
            "他说帮我打开网页",
            "点右上角删除",
            "换个任务",
            "继续说",
            "豆豆，今天吃什么？",
            "把那份标书给我",
            "你把电脑关了吧",
            "点击确认提交",
            "hello",
            "",
            "click send",
        ] {
            assert_eq!(route(text, true, false, false), Route::Ignore, "{text}");
        }
        assert_eq!(
            route("换个任务，改为打开日历。", true, false, false),
            Route::Replace("打开日历")
        );
        assert_eq!(
            route("请把报价换个任务名", true, false, false),
            Route::Ignore
        );
        assert_eq!(
            route("我说的是页面里的搜索框", true, false, false),
            Route::Guide("我说的是页面里的搜索框")
        );
        assert_eq!(
            route("不是地址栏，是右上角的搜索框", true, false, false),
            Route::Guide("不是地址栏，是右上角的搜索框")
        );
        assert_eq!(
            route("补充一下，保留原来的格式", true, false, false),
            Route::Guide("补充一下，保留原来的格式")
        );
        assert_eq!(
            route("你现在在做什么？", true, false, false),
            Route::Status("你现在在做什么")
        );
        assert_eq!(
            route("点右上角的按钮", true, false, true),
            Route::Forward("点右上角的按钮")
        );
        // Natural interactive voice controls and explicit steering commands
        // preempt immediately instead of silently dropping while busy.
        for cmd in [
            "往下滑",
            "往上滑",
            "往下",
            "关了",
            "这关了",
            "返回",
            "刷新",
            "往上，以色列那个新闻",
            "我看一下以色列那个新闻",
            "你搜一下那个商业航天相关的新闻给我看",
            "你点这个大国制造给我看",
            "你打开央视的官网给我看一下",
            "豆豆，打开日历",
            "关闭浏览器",
            "关掉浏览器",
            "把浏览器关了",
            "退出浏览器",
            "关闭这个标签页",
            "close browser",
        ] {
            assert!(
                matches!(route(cmd, true, false, false), Route::Replace(_)),
                "expected interactive preempt for {cmd}"
            );
        }
        for stop_cmd in ["别玩了", "不玩了", "不要玩了", "停", "停下来", "结束游戏"]
        {
            assert_eq!(
                route(stop_cmd, true, false, false),
                Route::Stop,
                "{stop_cmd}"
            );
        }
    }
    #[test]
    fn overheard_corrections_should_not_redirect_work() {
        for s in [
            "不是今天，是明天",
            "注意一下孩子",
            "我说的是你",
            "调整一下坐姿",
            "纠正一下，那个人是王老师",
            "我指的是楼下那个",
            "补充一下，晚上去吃饭",
            "补充一下，做完后记得买菜",
            "I meant Tuesday",
            "我说的是东边那条路",
            "我接电话的时候你说啥",
            "你先暂停一下音乐",
        ] {
            assert_eq!(route(s, true, false, false), Route::Ignore, "{s}");
        }
        for s in [
            "补充一下，全部保持原格式",
            "我说的是右上角的按钮",
            "我指的是浏览器里面",
            "不是那个页面上的标题，是这一段",
            "补充一下，做完以后再点查看汇总",
            "我说的是第四段落",
            "我指的是搜索栏",
            "先别发送",
            "I meant the search box",
        ] {
            assert!(
                matches!(route(s, true, false, false), Route::Guide(_)),
                "{s}"
            );
            assert_eq!(route(s, true, true, false), Route::Ignore, "{s}");
        }
        assert_eq!(
            route("豆豆，我说的是东边那条路", true, true, false),
            Route::Guide("我说的是东边那条路")
        );
        assert_eq!(route("暂停任务", true, false, false), Route::Pause);
        assert_eq!(route("暂停任务", true, true, false), Route::Ignore);
        assert_eq!(route("豆豆，暂停操作", true, true, false), Route::Pause);
        assert_eq!(
            route("输入暂停任务这几个字", false, false, false),
            Route::Forward("输入暂停任务这几个字")
        );
    }
    #[test]
    fn noisy_call_fragments_only_turn_listening_off() {
        for t in [
            "嗯，正在接电话",
            "好，我正在接电话。",
            "喂，您 好！",
            "现在在接电话",
            "在接电话，等我一下",
            "I need to take this call.",
        ] {
            assert!(private_call(t), "{t}");
        }
        for t in [
            "我刚才在接电话，现在好了",
            "输入「我正在接电话」",
            "搜接电话的方法",
            "接电话的图标在哪",
            "打开电话",
            "谁在接电话",
            "你好",
            "喂给工具",
        ] {
            assert!(!private_call(t), "{t}");
        }
    }

    #[test]
    fn phone_and_noisy_room_policy() {
        for phrase in [
            "你好，我正在接电话",
            "您好我接下电话",
            "喂你好，哪位",
            "我这边来电话了",
            "不好意思我先接个电话",
            "我接个电话，一会再说",
            "稍等，我接一下电话",
            "喂，您好，您哪位",
            "等一下我先接个电话",
            "我正在接电话",
            "I need to take this call.",
        ] {
            for occupied in [true, false] {
                assert_eq!(route(phrase, occupied, false, false), Route::Mute);
            }
        }
        for phrase in [
            "请把备注写为我先接个电话",
            "搜索喂你好",
            "把停止这两个字填进去",
            "改标题为豆豆",
        ] {
            assert!(matches!(
                route(phrase, false, false, false),
                Route::Forward(_)
            ));
            assert_eq!(route(phrase, false, true, false), Route::Ignore);
        }
        assert_eq!(route("停止操作。", true, true, false), Route::Stop);
        assert_eq!(route("点击蓝色按钮", false, true, false), Route::Ignore);
        assert_eq!(
            route("换个任务，帮我开邮件", true, true, false),
            Route::Ignore
        );
        assert_eq!(
            route("豆豆，点击蓝色按钮！", false, true, false),
            Route::Forward("点击蓝色按钮")
        );
        assert_eq!(
            route("我跟你说，点蓝色的", false, false, false),
            Route::Ignore
        );
        assert!(matches!(
            route("豆豆，换个目标，打开备忘录", true, true, false),
            Route::Replace(_)
        ));
    }
    #[test]
    fn preserve_a_sequence_only_for_a_resume_or_a_separate_last_step() {
        let goal = "每次点相同编号的按钮，重复8次";
        let work = Work {
            goal: Some(goal.into()),
            ..Work::default()
        };
        let plus = |note: &str| format!("{goal}{AMENDMENT}补充一下，{note}");
        assert!(work.continues_sequence(goal));
        assert!(work.continues_sequence(&plus("做完后打开概览")));
        for extra in [
            "点击第二个",
            "停止",
            "完成后提交",
            "做完后不要继续",
            "请做4次",
            "改点颜色相同的项目",
        ] {
            assert!(!work.continues_sequence(&plus(extra)), "{extra}");
        }
    }

    #[test]
    fn follow_on_is_not_permission_to_repeat_or_amend_finished_work() {
        assert_eq!(
            follow_on("豆豆，补充一下，完成后打开日历。"),
            Some("打开日历")
        );
        assert_eq!(follow_on("我说的是原版"), None);
        assert_eq!(follow_on("请补充一下，完成后。"), None);
        let mut work = Work::default();
        let initial = work.stamp();
        let during = Stamp {
            occupied: true,
            ..initial
        };
        assert_eq!(work.completed_during(during), None);
        work.completed_at = Some(Instant::now());
        assert_eq!(work.completed_during(during), Some(initial));
        assert_eq!(work.completed_during(initial), None);
        work.completed_at = Some(Instant::now() - Duration::from_secs(13));
        assert_eq!(work.completed_during(during), None);
        work.invalidate();
        work.completed_at = Some(Instant::now());
        assert_eq!(work.completed_during(during), None);
    }

    #[test]
    fn conversational_continue_resumes_only_the_current_task() {
        for input in [
            "继续啊",
            "请继续吧。",
            "接着做啊",
            "继续执行",
            "继续刚才的任务！",
        ] {
            assert_eq!(route(input, true, false, true), Route::Resume, "{input}");
            assert_eq!(route(input, false, false, true), Route::Resume, "{input}");
        }
        for input in [
            "继续啊？",
            "我等会儿继续啊",
            "继续输入这个词",
            "先不要继续啊",
            "继续啊，先别保存",
            "继续说",
        ] {
            assert_ne!(route(input, true, false, true), Route::Resume, "{input}");
        }
    }

    #[test]
    fn a_manual_pause_survives_the_temporary_review_window_until_stop() {
        let mut slot = Work {
            goal: Some("整理资料".into()),
            ..Default::default()
        };
        slot.pause_until_continue();
        slot.paused_at = Some(Instant::now() - RESUME_LIMIT);
        assert!(slot.stamp().paused);
        assert!(!slot.expire(slot.stamp()));
        slot.invalidate();
        assert!(!slot.stamp().paused);
    }

    #[test]
    fn a_suspended_goal_is_only_resumed_explicitly() {
        let session = AtomicBool::new(true);
        let mut slot = Work {
            goal: Some("整理文件".into()),
            ..Work::default()
        };
        slot.pause();
        let stamp = slot.stamp();
        assert!(stamp.paused);
        assert!(!slot.permits(&Origin::Voice(&session, stamp)));
        assert_eq!(route("请继续刚才的任务", true, false, false), Route::Resume);
        assert_eq!(route("我等会继续", true, false, false), Route::Ignore);
        assert_eq!(route("继续", true, true, false), Route::Ignore);
        assert_eq!(route("豆豆，继续", true, true, false), Route::Resume);
        assert_eq!(route("继续？", true, false, false), Route::Ignore);
        assert_eq!(route("豆豆，继续?", true, true, false), Route::Ignore);
        assert!(!slot.expire(stamp));
        slot.paused_at = Some(Instant::now() - RESUME_LIMIT);
        assert!(!slot.stamp().paused);
        assert!(slot.expire(stamp));
        assert!(slot.goal.is_none());
        slot.goal = Some("不复用历史".into());
        slot.pause();
        slot.invalidate();
        assert!(!slot.stamp().paused && slot.goal.is_none());
    }
    #[tokio::test]
    async fn a_late_packet_cant_take_over_after_job_finishes() {
        let session = AtomicBool::new(true);
        let mut slot = Work::default();
        let before = slot.stamp();
        let pointer = Origin::Pointer(&session, before, doudive_kernel::Action::Scroll);
        assert!(slot.permits(&pointer));
        assert!(slot.permits(&Origin::Voice(&session, before)));
        slot.invalidate();
        slot.handle = Some(tokio::spawn(std::future::pending()));
        let during = slot.stamp();
        assert!(during.occupied);
        assert!(!slot.permits(&pointer));
        assert!(!slot.permits(&Origin::Voice(&session, before)));
        assert!(!slot.permits(&Origin::Voice(&session, during)));
        assert!(slot.permits(&Origin::Directed(Some(&session), during)));
        slot.handle.take().unwrap().abort();
        assert!(!slot.permits(&Origin::Voice(&session, during)));
        assert!(!slot.permits(&Origin::Directed(Some(&session), during)));
        assert!(!slot.permits(&Origin::Voice(&session, before)));
        let after = slot.stamp();
        assert!(!slot.permits(&pointer));
        let new = Origin::Pointer(&session, after, doudive_kernel::Action::Drag);
        assert!(slot.permits(&new));
        assert!(slot.permits(&Origin::Voice(&session, after)));
        session.store(false, Ordering::Release);
        assert!(!slot.permits(&Origin::Voice(&session, after)));
        assert!(!slot.permits(&new));
    }
}
