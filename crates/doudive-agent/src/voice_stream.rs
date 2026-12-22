//! Streaming speech helper. Trusts the primary ASR / Seed-Realtime transcript
//! directly, never emitting paranoid confirmation bars or "识别结果有冲突，请重说"
//! rejections, while keeping fast local dispatch for unambiguous quick commands.
use super::*;
use doudive_ark::realtime::{SpeechEvent, SpeechStream};

#[derive(Default)]
struct Part {
    stream: Option<SpeechStream>,
    words: String,
    ended: Option<Instant>,
    ms: u64,
}

#[derive(Default)]
pub(super) struct Parallel {
    parts: Vec<Part>,
    retry: Option<Instant>,
    planning: Option<brain::VoicePlan>,
    attempted: bool,
}

impl Parallel {
    pub fn clear(&mut self) {
        self.parts.clear();
        self.planning = None;
        self.attempted = false;
    }

    pub fn prepare(&mut self, rt: &DoudiveRuntime, stamp: focus::Stamp, primary: &str) {
        if self.attempted
            || self.parts.len() != 1
            || stamp.occupied
            || stamp.paused
            || self.partial().chars().count() < 12
            || !low_risk(self.partial())
            || rt.stamp() != stamp
        {
            return;
        }
        if !consistent(primary, self.partial()) && !self.partial().ends_with(['。', '！']) {
            return;
        }
        if !self.partial().ends_with(['。', '！'])
            && self.parts[0].ended.is_none()
            && !contains_any(
                self.partial(),
                &[
                    "就行",
                    "即可",
                    "给我看",
                    "留在屏幕上",
                    "告诉我",
                    "不要下单",
                    "保留来源",
                ],
            )
        {
            return;
        }
        self.attempted = true;
        self.planning = brain::VoicePlan::start(rt, self.partial());
    }

    pub fn revoke(&mut self) {
        self.planning = None;
    }

    pub fn claim(&mut self, goal: &str) -> Option<brain::VoicePlan> {
        self.planning.take().filter(|plan| plan.applies(goal))
    }

    pub fn active(&self) -> bool {
        !self.parts.is_empty()
    }

    pub fn pending(&self) -> bool {
        self.parts.iter().any(|p| p.stream.is_some())
    }

    pub fn partial(&self) -> &str {
        self.parts.last().map_or("", |p| p.words.as_str())
    }

    pub fn pause(&self, primary: &str) -> usize {
        if !self.active() {
            return 0;
        }
        let words = if self.partial().len() >= primary.len() {
            self.partial()
        } else {
            primary
        };
        pause(words)
    }

    pub fn start(&mut self, rt: &DoudiveRuntime, vad: &AudioPipeline, continued: bool) {
        self.revoke();
        if !continued {
            self.clear();
        }
        if !rt.settings.read().parallel_speech
            || self.retry.is_some_and(|deadline| deadline > Instant::now())
            || self.parts.len() >= 12
            || (continued && !self.active())
        {
            self.clear();
            return;
        }
        let key = rt.realtime_key.read().0.clone();
        let stream = SpeechStream::start(key, &vad.onset_audio());
        if stream.is_none() {
            self.clear();
            return;
        }
        self.parts.push(Part {
            stream,
            ..Part::default()
        });
        measure!(rt.diagnostic(), "parallel_start", parts = self.parts.len());
    }

    fn failed(&mut self, probe: &voice_report::Probe) {
        self.clear();
        self.retry = Some(Instant::now() + Duration::from_secs(15));
        measure!(probe, "parallel_unavailable");
        bridge::append_log("第二路识别未完成，继续使用 Seed-Realtime");
        bridge::voice_stage(bridge::VoiceStage::Single);
    }

    pub fn feed(&mut self, pcm: &[u8; PACKET_SAMPLES * 2], probe: &voice_report::Probe) {
        if let Some(p) = self.parts.last_mut() {
            if p.ended.is_none() && p.stream.as_mut().is_some_and(|s| !s.push(pcm)) {
                self.failed(probe);
            }
        }
    }

    pub fn end(&mut self, ms: u64, probe: &voice_report::Probe) {
        if let Some(p) = self.parts.last_mut() {
            p.ms = ms;
            p.ended = Some(Instant::now());
            if p.stream.as_mut().is_none_or(|s| !s.finish()) {
                self.failed(probe);
            }
        }
    }

    /// Returns an update, including private-call vetoes, never an action.
    pub fn poll(&mut self, probe: &voice_report::Probe) -> Option<(usize, bool)> {
        let mut changed = false;
        let mut mute = false;
        for part in &mut self.parts {
            let Some(stream) = part.stream.as_mut() else {
                continue;
            };
            match stream.poll() {
                Some(SpeechEvent::Partial(words)) => part.words = words,
                Some(SpeechEvent::Final(words)) if part.ended.is_some() => {
                    measure!(
                        probe,
                        "parallel_final",
                        chars = recognized_chars(&words),
                        elapsed_ms = part.ended.map_or(0, |t| t.elapsed().as_millis()),
                        duration_ms = part.ms
                    );
                    probe.text("parallel_final", &words);
                    part.stream = None;
                    part.words = words;
                }
                None if part
                    .ended
                    .is_none_or(|t| t.elapsed() < Duration::from_millis(1250)) =>
                {
                    continue
                }
                _ => {
                    self.failed(probe);
                    return mute.then_some((0, true));
                }
            }
            mute |= focus::private_call(&part.words);
            changed = true;
        }
        changed.then(|| {
            (
                self.parts.iter().map(|p| recognized_chars(&p.words)).sum(),
                mute,
            )
        })
    }

    pub fn full(&self) -> Option<String> {
        if self.parts.is_empty() || self.pending() {
            return None;
        }
        let mut result = String::new();
        for part in &self.parts {
            let words = part.words.trim();
            if part.ended.is_none() || words.is_empty() {
                return None;
            }
            if !result.is_empty()
                && !result.ends_with(['，', '。', '！', '？', '、', '；', ',', '.', '!', '?', ';'])
            {
                result.push('，');
            }
            result.push_str(words);
        }
        (result.chars().count() <= 1100).then_some(result)
    }
}

fn lower(s: &str) -> String {
    s.trim()
        .trim_end_matches(['。', '！', '!', '.'])
        .trim()
        .to_ascii_lowercase()
}

fn request(text: &str) -> &str {
    let mut s = text;
    for word in ["麻烦你", "请你", "请", "帮我", "please "] {
        s = s.strip_prefix(word).unwrap_or(s).trim_start();
    }
    s
}

fn scroll(text: &str) -> Option<&'static str> {
    let s = lower(text);
    let s = request(&s);
    let s = s.strip_suffix("一下").unwrap_or(s);
    match s {
        "往下滑" | "往下滚" | "往下滚动" | "向下滑" | "向下滚" | "向下滚动" | "下滑" | "向下翻"
        | "scroll down" => Some("down"),
        "往上滑" | "往上滚" | "往上滚动" | "向上滑" | "向上滚" | "向上滚动" | "上滑" | "向上翻"
        | "scroll up" => Some("up"),
        "往左滑" | "向左滑" | "向左滚动" | "scroll left" => Some("left"),
        "往右滑" | "向右滑" | "向右滚动" | "scroll right" => Some("right"),
        _ => None,
    }
}

pub(super) fn brief(text: &str) -> bool {
    scroll(text).is_some()
}

fn pause(text: &str) -> usize {
    if text.is_empty() || brief(text) {
        return 0;
    }
    let words = text.trim_end_matches(['。', '！', '，', ',', ' ']);
    if unfinished_clause(words) {
        260
    } else {
        0
    }
}

/// Only a whole, unqualified one-step launch. No inferred URLs, paths,
/// arguments, shortcuts, clicks or user-provided text enter this path.
fn launch(text: &str) -> Option<&'static str> {
    let s = lower(text);
    let s = request(&s);
    let n = s
        .strip_prefix("打开")
        .or_else(|| s.strip_prefix("启动"))
        .or_else(|| s.strip_prefix("open "))?
        .trim();
    Some(match n {
        "日历" | "calendar" => "Calendar",
        "计算器" | "calculator" => "Calculator",
        "备忘录" | "notes" => "Notes",
        "地图" | "maps" => "Maps",
        "提醒事项" | "reminders" => "Reminders",
        "访达" | "finder" => "Finder",
        "浏览器" | "默认浏览器" | "browser" => "浏览器",
        "safari" | "safari浏览器" => "Safari",
        "谷歌浏览器" | "chrome" | "google chrome" => "Google Chrome",
        "系统设置" | "system settings" => "System Settings",
        _ => return None,
    })
}

pub(super) fn quick(text: &str) -> Option<RealtimeCall> {
    if !brain::positive(text) {
        return None;
    }
    let (name, arguments) = if let Some(direction) = scroll(text) {
        ("gui_scroll", serde_json::json!({"direction": direction}))
    } else {
        (
            "gui_open_app",
            serde_json::json!({"app_name": launch(text)?}),
        )
    };
    Some(RealtimeCall {
        call_id: "local-voice".to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_string(),
    })
}

fn contains_any(text: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|s| text.contains(s))
}

pub(in crate::orchestrator) fn directed(text: &str) -> bool {
    let text = focus::voice_request(text);
    if !focus::plain_request(text)
        || brain::sensitive(text)
        || text.chars().count() > 1100
        || text.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return false;
    }
    let s = lower(text);
    let mut cmd = request(&s);
    for filler in ["那个，", "嗯，", "你现在", "现在", "你先", "你帮我", "帮我"] {
        cmd = cmd.strip_prefix(filler).unwrap_or(cmd).trim_start();
    }
    if cmd.is_empty()
        || cmd.starts_with(['不', '别', '勿', '没'])
        || contains_any(
            &s,
            &[
                "他说",
                "她说",
                "他们说",
                "有人说",
                "我说过",
                "刚才说",
                "是什么命令",
                "举例",
                "假如",
                "如果我说",
                "比如",
                "你觉得",
                "怎么办",
                "你能不能听",
                "他说过",
                "he said",
                "she said",
                "for example",
            ],
        )
    {
        return false;
    }
    brief(&s)
        || [
            "先打开",
            "打开",
            "启动",
            "先帮我",
            "请用",
            "查一下",
            "查查",
            "查找",
            "帮忙查",
            "搜索",
            "搜一下",
            "查看",
            "找到",
            "找出",
            "筛选",
            "筛出",
            "选出",
            "比较",
            "对比",
            "总结",
            "整理",
            "梳理",
            "调研",
            "搜集",
            "收集",
            "汇总",
            "统计",
            "列出",
            "列个",
            "看看",
            "算一下",
            "点一下",
            "点击",
            "双击",
            "往下",
            "往上",
            "open ",
            "compare ",
            "search ",
            "find ",
            "show ",
            "summarize ",
            "look up ",
        ]
        .iter()
        .any(|v| cmd.starts_with(v))
        || ([
            "帮我",
            "请你",
            "请在",
            "请把",
            "请用",
            "麻烦你",
            "我需要你",
            "please ",
        ]
        .iter()
        .any(|v| s.starts_with(v))
            && contains_any(
                &s,
                &[
                    "打", "查", "找", "比", "看", "选", "列", "整理", "排序", "操作", "分析", "弄",
                    "算", "点", "切换", "搜索", "总结", "生成", "完成", "收集", "检查",
                ],
            ))
        || ([
            "我想",
            "我要",
            "我需要",
            "我准备",
            "我打算",
            "我现在",
            "我周",
            "今天",
            "明天",
            "这个页面",
            "这个网页",
        ]
        .iter()
        .any(|v| s.starts_with(v))
            && contains_any(
                &s,
                &[
                    "请帮我",
                    "麻烦你",
                    "请你",
                    "让你帮我",
                    "你帮我",
                    "需要你",
                    "，帮我",
                    "。帮我",
                ],
            ))
        || (["在", "用", "把", "先", "去"]
            .iter()
            .any(|v| cmd.starts_with(v))
            && contains_any(
                cmd,
                &[
                    "打开",
                    "查一下",
                    "查找",
                    "列出",
                    "排序",
                    "找出",
                    "比较",
                    "对比",
                    "筛选",
                    "整理",
                    "点击",
                    "总结",
                    "选出",
                ],
            ))
}

pub(in crate::orchestrator) fn outcome(text: &str) -> bool {
    let s = text.to_ascii_lowercase();
    contains_any(
        &s,
        &[
            "找出",
            "筛选",
            "选出",
            "搜集",
            "收集",
            "梳理",
            "调研",
            "汇总",
            "整理出",
            "统计",
            "列出",
            "做成",
            "生成一份",
            "帮我完成",
            "帮我规划",
            "规划一下",
            "归纳",
            "做一份",
            "排个序",
            "排序",
            "从低到高",
            "从高到低",
            "按价格",
            "算一下",
            "算出",
            "查清楚",
            "符合要求",
            "最便宜",
            "最合适",
            "性价比",
            "最划算",
            "不超过",
            "至少",
            "前五",
            "前三",
            "分别",
            "筛出",
            "总结一下",
            "find the ",
            "cheapest ",
            "sort by ",
            "rank the ",
            "make a list",
            "put together ",
        ],
    )
}

fn compact(text: &str) -> String {
    tail::comparison(text)
        .chars()
        .filter(|c| !",;!！".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase()
}

pub(super) fn consistent(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if grounding::entry_requested(a)
        || grounding::entry_requested(b)
        || a.contains(['"', '“', '「', '@', '/'])
        || b.contains(['"', '“', '「', '@', '/'])
    {
        return a.trim().trim_end_matches('。') == b.trim().trim_end_matches('。');
    }
    compact(a) == compact(b)
}

fn risky(text: &str) -> bool {
    let s = text.to_ascii_lowercase();
    if grounding::entry_requested(&s)
        || s.contains(['"', '“', '「', '@', '/'])
        || crate::safety::ask_each(text)
    {
        return true;
    }
    const NEGATIVE: &[&str] = &[
        "不要",
        "别",
        "不允许",
        "禁止",
        "无需",
        "不必",
        "不能",
        "不得",
        "勿",
        "do not ",
        "don't ",
        "never ",
    ];
    const EFFECT: &[&str] = &[
        "发给",
        "发到",
        "发出",
        "发送",
        "发布到",
        "提交",
        "保存",
        "下单",
        "购买",
        "买票",
        "付款",
        "转账",
        "支付",
        "授权",
        "密码",
        "删除",
        "清空",
        "关闭",
        "上传",
        "下载",
        "安装",
        "输入",
        "填写",
        "粘贴",
        "确认订单",
        "回复",
        "退出",
        "执行命令",
        "submit",
        "pay ",
        "send ",
        "delete ",
        "buy ",
    ];
    EFFECT.iter().any(|verb| {
        s.match_indices(verb)
            .any(|(i, _)| !NEGATIVE.iter().any(|negation| s[..i].ends_with(negation)))
    })
}

fn cancellation(text: &str) -> bool {
    text.match_indices("取消").any(|(i, word)| {
        let (before, after) = (&text[..i], &text[i + word.len()..]);
        !([
            "可免费",
            "可以免费",
            "能免费",
            "支持免费",
            "可随时免费",
            "可以随时免费",
        ]
        .iter()
        .any(|prefix| before.ends_with(prefix))
            && (after.is_empty() || after.starts_with(['，', '。', '、', '；', ',', ';', '的'])))
    })
}

pub(super) fn low_risk(text: &str) -> bool {
    directed(text)
        && !risky(text)
        && !unfinished_clause(text)
        && !cancellation(text)
        && !contains_any(
            text,
            &[
                "算了",
                "不对",
                "等一下",
                "等一等",
                "别动",
                "先停",
                "停止",
                "撤销",
                "暂停",
                "不要操作",
                "不要打开",
                "先别",
                "改成",
                "改为",
                "换个任务",
                "重新来",
                "cancel ",
                "stop ",
            ],
        )
        && !text.ends_with(['?', '？'])
}

#[derive(Debug, PartialEq)]
pub(super) enum Choice {
    Wait,
    Original,
    Run(String),
    Withdrawn,
    Ignored,
}

pub(super) fn withdrawn(text: &str) -> bool {
    if focus::session_control(text, false) == Some(focus::SessionControl::Mute) {
        return false;
    }
    if focus::declined(text) {
        return true;
    }
    if grounding::entry_requested(text) || text.contains(['"', '“', '「', '@', '/']) {
        return false;
    }
    let base = lower(text);
    let tail = base
        .rsplit(['，', '。', '；', ',', ';'])
        .next()
        .unwrap_or("")
        .trim();
    matches!(
        tail,
        "等一下"
            | "先别动"
            | "别动"
            | "取消"
            | "不对"
            | "算了"
            | "算了吧"
            | "先别"
            | "先停一下"
            | "不要操作"
            | "不要了"
            | "不用了"
            | "停"
            | "停下"
            | "别操作"
            | "取消操作"
            | "别打开"
            | "先别打开"
            | "不要打开"
            | "不打开了"
            | "cancel"
            | "never mind"
    ) || focus::session_control(tail, false) == Some(focus::SessionControl::Stop)
}

pub(super) struct Reading<'a> {
    pub primary: &'a str,
    pub primary_final: bool,
    pub multiple: bool,
    pub quiet: Duration,
    pub elapsed: Duration,
}

impl Parallel {
    /// Trust the primary ASR / Seed-Realtime transcript directly. Never reject
    /// on minor secondary mismatch or block behind a confirmation bar.
    pub fn decide(&self, r: Reading<'_>) -> Choice {
        use Choice::*;
        let full = self.full();
        let primary = r.primary.trim();
        if r.multiple {
            if let Some(joined) = full.as_deref() {
                if focus::reported(focus::voice_request(joined)) {
                    return Ignored;
                }
                if withdrawn(joined) {
                    return Withdrawn;
                }
                if low_risk(joined) && r.quiet >= Duration::from_millis(250) {
                    return Run(joined.to_owned());
                }
            }
            return Original;
        }
        let primary_ready = r.primary_final && !primary.is_empty();
        if !primary_ready && full.is_none() {
            if self.pending() && r.elapsed < Duration::from_millis(500) {
                return Wait;
            }
            return Original;
        }
        // Prefer the primary ASR transcript whenever it is finalized and non-empty.
        let words = if primary_ready {
            primary
        } else if let Some(sec) = full.as_deref() {
            sec
        } else {
            return Original;
        };
        if focus::reported(focus::voice_request(words)) {
            return Ignored;
        }
        if withdrawn(words) {
            return Withdrawn;
        }
        if !low_risk(words) {
            return Original;
        }
        let literal = quick(words).is_some();
        let complex = brain::compound(words)
            || brain::Plan::catalog(words).is_some()
            || outcome(words)
            || grounding::needs_observation(words);
        let secondary_fallback = !primary_ready && full.is_some();
        if !literal && !complex && !secondary_fallback {
            return Original;
        }
        let min_quiet = if brief(words) {
            160
        } else if launch(words).is_some() {
            280
        } else {
            250
        };
        if r.quiet < Duration::from_millis(min_quiet) {
            return Wait;
        }
        Run(words.to_owned())
    }
}

pub(super) struct Handoff {
    pub words: String,
    pub stamp: focus::Stamp,
    pub audio: Option<(Vec<i16>, u64)>,
    pub original: Option<focus::Surface>,
    pub frame: Option<Observation>,
    pub latest: tokio::sync::watch::Receiver<Option<Observation>>,
    pub prime: Option<desktop::Prime>,
    pub plan: Option<brain::VoicePlan>,
}

impl Handoff {
    pub fn start(self, rt: &Arc<DoudiveRuntime>, active: &AtomicBool) -> bool {
        let Self {
            words,
            stamp,
            audio,
            original,
            frame,
            mut latest,
            prime,
            plan,
        } = self;
        if rt.stamp() != stamp || !active.load(Ordering::Acquire) {
            return false;
        }
        let Some(accepted) = rt.admit(&words, stamp, Some(active)) else {
            return false;
        };
        let text = accepted.to_owned();
        let call = quick(&text);
        let origin = call.as_ref().map_or(Origin::Voice(active, stamp), |c| {
            tool_origin(active, stamp, &c.name)
        });
        let ax = rt.settings.read().enable_ax_tree;
        let frames = rt.frames.clone();
        bridge::voice_stage(if call.is_some() {
            bridge::VoiceStage::Accepted
        } else {
            bridge::VoiceStage::Planning
        });
        rt.start_work(
            origin,
            Some(text.clone()),
            move |mut job| async move {
                if call.is_none() {
                    *job.voice_plan.get_mut() = plan;
                    let independent = brain::Plan::independent_request(&text, &job.settings.read());
                    if let Some(plan) = independent {
                        return job.run_independent(plan).await;
                    }
                }
                let frame = match frame {
                    Some(obs) => Some(obs),
                    None => {
                        wait_for_observation(&mut latest, &frames, ax, Duration::from_millis(450))
                            .await
                    }
                };
                let (opening, surface) = resolve_voice_surfaces(
                    original,
                    frame.as_ref().and_then(|f| f.surface.clone()),
                    ax,
                )
                .await;
                if opening.is_some() && surface.is_some() {
                    job.accept_voice_window(opening, surface.as_ref()).await?;
                }
                if let (Some(call), Some(frame)) = (call, frame) {
                    job.run_batch(&[call], &frame, &text, audio, prime).await
                } else {
                    job.start_caption(text, audio, prime).await
                }
            },
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(words: &[&str]) -> Parallel {
        Parallel {
            parts: words
                .iter()
                .map(|text| Part {
                    stream: None,
                    words: text.to_string(),
                    ended: Some(Instant::now()),
                    ms: 1300,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn read(primary: &str) -> Reading<'_> {
        Reading {
            primary,
            primary_final: !primary.is_empty(),
            multiple: false,
            quiet: Duration::from_millis(400),
            elapsed: Duration::from_millis(400),
        }
    }

    #[test]
    fn quick_commands_run_directly_without_confirmation_bars() {
        for text in [
            "往下滑",
            "请帮我往上滚动一下",
            "打开浏览器。",
            "启动日历",
            "Open Notes.",
        ] {
            let call = quick(text).unwrap();
            assert!(call.decode((0.5, 0.5)).is_ok(), "{text}");
            let r = Reading {
                quiet: Duration::from_millis(100),
                ..read(text)
            };
            assert_eq!(Parallel::default().decide(r), Choice::Wait);
            assert_eq!(
                Parallel::default().decide(read(text)),
                Choice::Run(text.into())
            );
        }
        for text in [
            "打开浏览器然后查一下天气",
            "打开日历再打开地图",
            "打开浏览器？",
            "打开 ~/日历",
            "先别打开地图",
            "往下滑两次",
            "请往下滑然后点击",
            "他刚才说往下滑",
            "打开 calculator.app",
        ] {
            assert!(quick(text).is_none(), "{text}");
        }
    }

    #[test]
    fn primary_asr_is_trusted_directly_even_if_secondary_differs() {
        // Primary ASR wins immediately with zero conflict/confirmation rejection.
        let decision = heard(&["打开地图"]).decide(read("打开日历"));
        assert_eq!(decision, Choice::Run("打开日历".into()));

        let decision = heard(&["帮我算一下45乘以13"]).decide(read("帮我算一下45乘以12"));
        assert_eq!(decision, Choice::Run("帮我算一下45乘以12".into()));
    }

    #[test]
    fn slow_speech_is_not_dropped_by_parallel_full() {
        let mut p = heard(&["打开浏览器", "然后查一下天气"]);
        p.parts[0].ms = 23_000;
        assert_eq!(p.full().as_deref(), Some("打开浏览器，然后查一下天气"));
    }

    #[test]
    fn split_utterance_uses_full_joined_text() {
        let p = heard(&["打开计算器。", "然后算一下45乘以12，把结果留在屏幕上。"]);
        let r = Reading {
            multiple: true,
            ..read("5乘以12，把结果留在屏幕上。")
        };
        assert_eq!(
            p.decide(r),
            Choice::Run("打开计算器。然后算一下45乘以12，把结果留在屏幕上。".into())
        );
    }

    #[test]
    fn withdrawals_and_third_person_reports_stay_ignored() {
        for negative in [
            "别打开浏览器。",
            "不要发送。",
            "往下滑，不，先别动。",
            "打开日历。算了，取消。",
            "打开日历，先别操作。",
        ] {
            assert_eq!(
                heard(&[negative]).decide(read(negative)),
                Choice::Withdrawn,
                "{negative}"
            );
        }
        for report in ["他刚才说打开浏览器，然后查一下天气。", "她说打开日历。"]
        {
            assert_eq!(heard(&[report]).decide(read(report)), Choice::Ignored);
        }
        assert!(!withdrawn("先别听"));
        assert!(!withdrawn("在这里输入“先别动”"));
        assert!(!withdrawn("请先查票价，先不要买票。"));
    }

    #[test]
    fn mutating_goals_pass_through_to_normal_safety_path() {
        for text in [
            "请帮我发送给小王",
            "请帮我输入密码",
            "请打开浏览器，然后购买车票。",
            "请帮我打开日历，然后",
            "打开备忘录，输入“往下滑”。",
            "帮我查一下，然后提交",
            "帮我打开地图？",
            "请帮我删除文件",
            "打开日历\u{202e}关闭",
            "请帮我找出价格最低的，改成最高的",
        ] {
            assert!(!low_risk(text), "{text}");
            assert!(
                !matches!(heard(&[text]).decide(read(text)), Choice::Run(_)),
                "{text}"
            );
        }
    }

    #[test]
    fn background_before_a_direct_request_stays_in_the_plan() {
        for text in [
            "我打算周六去杭州，你帮我找出三家离车站近的酒店，按房价排序，先不要下单。",
            "这个页面有好几件商品，帮我找出最便宜的三款，列出名字和价格。",
            "豆豆，帮我筛选一万元以内的电脑，最后比较续航。",
            "你现在帮我查一下周末的天气，然后比较哪天适合出门。",
        ] {
            assert!(directed(text), "{text}");
            assert_eq!(
                heard(&[text]).decide(read(text)),
                Choice::Run(text.to_owned())
            );
        }
        for text in [
            "我想去杭州。",
            "今天他刚才说你帮我打开浏览器。",
            "如果我说你帮我打开地图。",
            "今天我在外面吃饭。",
        ] {
            assert!(!directed(text), "{text}");
        }
    }

    #[test]
    fn cancellation_policy_is_a_filter_and_cannot_suppress_a_later_stop() {
        let query = "我打算去杭州，你帮我找出三家酒店，能免费取消，按价格排序，先不要下单。";
        assert!(low_risk(query));
        assert_eq!(
            heard(&[query]).decide(read(query)),
            Choice::Run(query.into())
        );
        assert!(low_risk("请帮我找出三家可以免费取消的酒店。"));
        for s in [
            "帮我免费取消这个订单",
            "帮我查找可以免费取消的酒店，再取消这个订单。",
            "查一下酒店，取消。",
            "帮我看看，能免费取消订单吗？",
        ] {
            assert!(cancellation(s), "{s}");
            assert!(!low_risk(s));
        }
    }
}
