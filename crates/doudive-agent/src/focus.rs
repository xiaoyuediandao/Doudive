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
    paused_at: Option<Instant>,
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

    pub(super) fn stamp(&self) -> Stamp {
        Stamp {
            generation: self.generation,
            occupied: self.handle.as_ref().is_some_and(|h| !h.is_finished()),
            paused: self.paused_at.is_some_and(|at| at.elapsed() < RESUME_LIMIT),
        }
    }
    pub(super) fn pause(&mut self) {
        if self.goal.as_ref().is_some_and(|s| !s.trim().is_empty()) {
            self.paused_at = Some(Instant::now());
        }
    }
    pub(super) fn expire(&mut self, stamp: Stamp) -> bool {
        if self.generation == stamp.generation
            && self.paused_at.is_some_and(|t| t.elapsed() >= RESUME_LIMIT)
        {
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
        "别操作了",
        "别做了",
        "停止",
        "stop",
        "stop now",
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
    if occupied
        && [
            "暂停任务",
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
    if [
        "继续",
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
    .any(|s| cmd.eq_ignore_ascii_case(s))
    {
        return if !typed && raw.contains(['?', '？']) {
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
}
impl Surface {
    pub(super) fn capture(ax: bool) -> Option<Self> {
        let (pid, _) = bridge::frontmost_app_info()?;
        let window = if ax {
            doudive_macos_sys::ax::FocusWindow::capture(pid)
        } else {
            None
        };
        Some(Self { pid, window })
    }
    pub(super) fn bounds(&self, g: DisplayGeometry) -> Option<[i32; 4]> {
        self.window.as_ref()?.normalized_bounds(g)
    }
    pub(super) fn has_window(&self) -> bool {
        self.window.is_some()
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
    pub(super) fn identifies(&self, pid: i32) -> bool {
        self.pid == pid && self.window.is_some()
    }
    pub(super) fn current(&self) -> bool {
        let foreground = || bridge::frontmost_app_info().is_some_and(|p| p.0 == self.pid);
        let same_app = foreground();
        let same_window = same_app && self.window.as_ref().is_none_or(|w| w.still_focused());
        #[cfg(feature = "desktop-check")]
        if !same_window {
            eprintln!("SURFACE same_app={same_app} same_window=false");
        }
        same_window && foreground()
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

impl Execution {
    // Bind the foreground from when the user *started speaking*. Do not
    // silently adopt a newer window while the remote reply is in flight.
    pub(super) async fn accept_voice_window(
        &mut self,
        opening: Option<Surface>,
        sent: Option<&Surface>,
    ) -> Result<()> {
        self.check()?;
        let expected = opening.context("没有确认说话时的窗口，请再说一次")?;
        let same = sent.is_some_and(|s| expected.same_source(s));
        let window = expected.clone();
        let current = same && tokio::task::spawn_blocking(move || window.current()).await?;
        measure!(
            self.diagnostic(),
            "voice_window",
            sent = sent.is_some(),
            same_app = sent.is_some_and(|s| expected.pid == s.pid),
            opening_ax = expected.has_window(),
            sent_ax = sent.is_some_and(Surface::has_window),
            same = same,
            current = current
        );
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "VOICE_WINDOW sent_matches={same} accepted={current} at_ms={}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );
        ensure!(current, "说话时的窗口已切换，未操作");
        self.bind_surface(Some(expected.clone()))?;
        self.voice_origin = Some(expected);
        Ok(())
    }
    pub(super) fn bind_surface(&self, target: Option<Surface>) -> Result<()> {
        let mut current = self.active_task.lock();
        self.check()?;
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()),
            "任务已切换"
        );
        current.surface = target;
        Ok(())
    }
    fn yield_to_user(&self) -> Result<()> {
        // Never interrupt a replacement task when a stale callback unwinds.
        self.token.store(true, Ordering::Release);
        self.takeover.notify_one();
        anyhow::bail!("目标窗口已切换，暂停执行")
    }
    pub(super) async fn require_surface(&self) -> Result<()> {
        let expected = self.active_task.lock().surface.clone();
        self.check()?;
        let observed = self
            .observation
            .lock()
            .as_ref()
            .map(|s| s.app_pid)
            .filter(|p| *p > 0);
        if !tokio::task::spawn_blocking(move || {
            #[cfg(feature = "desktop-check")]
            if expected
                .as_ref()
                .is_none_or(|s| observed.is_some_and(|p| p != s.pid))
            {
                eprintln!(
                    "SURFACE missing={} observation_changed=true",
                    expected.is_none()
                );
            }
            expected.is_some_and(|s| observed.is_none_or(|p| s.pid == p) && s.current())
        })
        .await?
        {
            return self.yield_to_user();
        }
        self.check()
    }
    pub(super) fn guard_cover(&self, hit_pid: i32, x: f64, y: f64) -> Result<()> {
        let occluded = self.active_task.lock().surface.as_ref().is_some_and(|s| {
            hit_pid != s.pid && s.window.as_ref().is_some_and(|win| win.contains(x, y))
        });
        if occluded {
            return self.yield_to_user();
        }
        self.check()
    }
}

impl DoudiveRuntime {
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
                _ => None,
            };
            if let Some(extra) = extra {
                #[cfg(feature = "desktop-check")]
                eprintln!("focus overlapping completion, new direction");
                self.redirect(extra.to_owned(), session, now, false);
                return None;
            }
        }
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
        if stamp.paused && matches!(action, Route::Resume | Route::Guide(_)) {
            if matches!(action, Route::Guide(_)) && !typed && wake(trim(raw)).is_none() {
                return None;
            }
            let surface = self.active_task.lock().surface.clone();
            if surface.is_some_and(|s| !s.current()) {
                self.tip("请先回到刚才的窗口，再说「继续」");
                return None;
            }
        }
        match action {
            Route::Ignore => {}
            Route::Clear => self.clear_marks(),
            Route::FollowMark => self.follow_mark(stamp, session, raw),
            Route::Pause => {
                let work = self.active_task.lock();
                if stamp.occupied && work.stamp() == stamp {
                    self.interrupt.abort_flag().store(true, Ordering::Release);
                    self.takeover.notify_one();
                }
            }
            Route::Resume => {
                if stamp.paused && !stamp.occupied {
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

    fn redirect(
        self: &Arc<Self>,
        goal: String,
        session: Option<&AtomicBool>,
        stamp: Stamp,
        amendment: bool,
    ) {
        let stored = goal.clone();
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
