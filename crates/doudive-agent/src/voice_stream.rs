//! One local utterance owns both inputs. Only a full, terminal reading
//! can be used. Early captions are hints for timing, UI and read-only
//! preparation. A new task, a gap or a cancelled session revokes them.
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
        pause(words, self.parts.len() > 1)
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
            if part.ended.is_none() || words.is_empty() || coverage::sparse(words, part.ms) {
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

fn pause(text: &str, multiple: bool) -> usize {
    if text.is_empty() || brief(text) {
        return 0;
    }
    let words = text.trim_end_matches(['。', '！', '，', ',', ' ']);
    if (contains_any(
        words,
        &[
            "符合要求",
            "满足要求",
            "符合条件",
            "以下条件",
            "有几个要求",
            "要求如下",
            "我的要求",
        ],
    ) && !contains_any(words, &["最后", "排序", "列出", "整理", "不要", "就行"]))
        || unfinished_clause(words)
    {
        return 980;
    }
    if multiple && !contains_any(words, &["最后", "就行", "即可", "告诉我", "给我看", "不要"])
    {
        return 780;
    }
    if words.starts_with("然后") || words.starts_with("接下来") {
        return 680;
    }
    0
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
    let (name, arguments) = if let Some(direction) = scroll(text) {
        ("gui_scroll", serde_json::json!({"direction":direction}))
    } else {
        (
            "gui_open_app",
            serde_json::json!({"app_name":launch(text)?}),
        )
    };
    Some(RealtimeCall {
        call_id: "local-voice".to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_string(),
    })
}
pub(super) fn can_continue(text: &str) -> bool {
    launch(text).is_some() || text.starts_with("请先") || text.starts_with("先打开")
}

fn contains_any(text: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|s| text.contains(s))
}

pub(in crate::orchestrator) fn directed(text: &str) -> bool {
    let text = focus::voice_request(text);
    if !focus::plain_request(text) || brain::sensitive(text) || text.chars().count()>1100
        || text.chars().any(|c| c.is_control() || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {return false;}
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
    // Ordinary punctuation may disappear in a caption. Preserve a
    // numeric boundary ("1、2" vs "12") except for a thousands group.
    // The internal separator never becomes part of an executable goal.
    let mut marked = String::new();
    let mut start = 0;
    for (i, ch) in text.match_indices(['、', '，', '。', '；', ',', ';', ' ']) {
        if !text[..i].ends_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let after = &text[i + ch.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || (ch == "," && digits == 3) {
            continue;
        }
        marked.push_str(&text[start..i]);
        marked.push('\u{1f}');
        start = i + ch.len();
    }
    let text = if start == 0 {
        text
    } else {
        marked.push_str(&text[start..]);
        &marked
    };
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

/// A second independent imperative appearing after a complete sentence
/// in already quiet audio is disputed, even if a later delta repeats it.
pub(super) fn appended(previous: &str, next: &str) -> bool {
    let before = previous.trim();
    if recognized_chars(before) < 6 || !before.ends_with(['。', '！', '!', '.', '？', '?']) {
        return false;
    }
    let Some(extra) = next.trim().strip_prefix(before) else {
        return false;
    };
    let extra = extra.trim();
    recognized_chars(extra) >= 4
        && (directed(extra)
            || contains_any(
                extra,
                &[
                    "导航", "付款", "提交", "购买", "发送", "删除", "转账", "下单", "立即",
                    "confirm ", "delete ",
                ],
            ))
}

fn risky(text: &str) -> bool {
    let s = text.to_ascii_lowercase();
    if grounding::entry_requested(&s)
        || s.contains(['"', '“', '「', '@', '/'])
        || crate::safety::ask_each(text)
    {
        return true;
    }
    // Punctuation is optional in streaming captions. Check the words
    // immediately before each verb so a negative cannot license the
    // next verb, or lose its scope because a comma was omitted.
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
/// A cancellation policy can be a filter. Keep the filter verbatim.
/// A bare cancellation, a named booking or a later withdrawal still
/// vetoes this path even if free cancellation was also mentioned.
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
        && !tail::clipped(text)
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
    Check(String),
    Withdrawn,
    Ignored,
    Unclear,
}

fn withdrawn(text: &str) -> bool {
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

/// A hard stop *inside* an unfinished phrase is evidence of a bad
/// segmentation. Prefer one whole reading, never a synthesized hybrid.
fn broken_clause(text: &str) -> bool {
    text.split_inclusive('。').any(|s| {
        let Some(prefix) = s.strip_suffix('。') else {
            return false;
        };
        [
            "然后把",
            "接着把",
            "最后把",
            "最后按",
            "先按",
            "按照",
            "不能超过",
            "至少要",
            "分别是",
            "要求是",
            "停留在",
            "总共要",
        ]
        .iter()
        .any(|end| prefix.ends_with(end))
    })
}

/// A complete second reading must account for every word. Allow only
/// a few grammatical particles at the questionable boundaries and one
/// audible stutter. Names, numerals, conditions and actions must remain.
fn covers_breaks(complete: &str, broken: &str) -> bool {
    let full = compact(complete);
    let fragments = broken.split('。').map(compact).collect::<Vec<_>>();
    let mut spoken = full.chars().peekable();
    let mut extra = 0;
    let mut repeated = false;
    let mut previous = None;
    for part in fragments {
        for (index, expected) in part.chars().enumerate() {
            if let Some(&c) = spoken.peek().filter(|&&c| c != expected) {
                if index == 0 && extra < 3 && "的和与于在离费".contains(c) {
                    extra += 1;
                } else if !repeated
                    && previous == Some(c)
                    && matches!(c, '\u{4e00}'..='\u{9fff}')
                    && !"不别勿无先只第零一二三四五六七八九十两百千万".contains(c)
                {
                    repeated = true;
                } else {
                    return false;
                }
                spoken.next();
            }
            if spoken.next() != Some(expected) {
                return false;
            }
            previous = Some(expected);
        }
    }
    spoken.next().is_none()
}

/// The same digits can mean different things. Include spoken quantities,
/// weekdays and units in addition to the original digit check. These
/// slices are only for vetoing a choice, never for rewriting what was said.
fn limits(text: &str) -> Vec<&str> {
    let number = |c: char| c.is_numeric() || "零〇一二三四五六七八九十百千万亿两".contains(c);
    let mut values = Vec::new();
    let mut skip = 0;
    for (i, c) in text.char_indices() {
        if i < skip {
            continue;
        }
        let here = &text[i..];
        if "一二三四五六日天".contains(c)
            && ["周", "星期", "礼拜"]
                .iter()
                .any(|day| text[..i].ends_with(day))
        {
            values.push(&here[..c.len_utf8()]);
            continue;
        }
        if !number(c) {
            continue;
        }
        let after = here.trim_start_matches(number);
        let unit = after.strip_prefix('个').unwrap_or(after);
        let end = if unit.starts_with(|c: char| c.is_ascii_alphabetic()) {
            unit.trim_start_matches(|c: char| c.is_ascii_alphabetic())
        } else if let Some(suffix) = [
            "公里", "分钟", "小时", "美元", "公斤", "元", "米", "分", "秒", "天", "月", "年", "号",
            "点", "倍", "人", "家", "台", "款", "趟", "名", "张", "次", "项", "件", "个", "%",
            "％",
        ]
        .iter()
        .find_map(|u| after.strip_prefix(u))
        {
            suffix
        } else if c.is_numeric() || after.len() + c.len_utf8() < here.len() {
            after
        } else {
            // A single Chinese numeral in an ordinary word (一下, 一起).
            continue;
        };
        skip = text.len() - end.len();
        values.push(&text[i..skip]);
    }
    values
}

/// A non-empty complete disagreement involving operands must be
/// resolved by the user. Never splice words from one reading into the other.
fn conflict(primary: &str, independent: &str, final_seen: bool, multiple: bool) -> bool {
    if primary.trim().is_empty() || consistent(primary, independent) {
        return false;
    }
    let a = compact(primary);
    let b = compact(independent);
    let prohibition = |s: &str| {
        contains_any(
            s,
            &[
                "不", "别", "拒绝", "取消", "无须", "无需", "禁止", "仅限", "勿", "never ",
                "don't ", "do not ",
            ],
        )
    };
    if prohibition(primary) && !prohibition(independent) {
        return true;
    }
    // A rolling prefix or a truncated item can be part of the complete
    // reading. Check that real operands agree *before* accepting any
    // other provisional reading, including a revised price or date.
    if multiple && b.ends_with(&a) {
        return false;
    }
    if b.starts_with(&a) && !final_seen {
        return a.ends_with(|c: char| c.is_ascii_digit())
            && b[a.len()..].starts_with(|c: char| c.is_ascii_digit());
    }
    if let Some(goal) = scroll(primary) {
        return scroll(independent) != Some(goal);
    }
    if let Some(app) = launch(primary) {
        return !multiple && launch(independent) != Some(app);
    }
    if a.starts_with(&b) && a.len() > b.len() {
        return true;
    }
    let numbers = |s: &str| {
        s.split(|c: char| !c.is_ascii_digit())
            .filter(|chunk| !chunk.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (x, y) = (numbers(&a), numbers(&b));
    if x != y && (final_seen || !x.is_empty()) && (!multiple || !b.contains(&a)) {
        return true;
    }
    // The primary service can send just the last item of a long turn.
    // A partial primary can also be missing the end of a complete list.
    if !final_seen || multiple {
        let heard = limits(&a);
        if !heard.is_empty() {
            let all = limits(&b);
            let matches = if multiple {
                all.ends_with(&heard)
            } else {
                all.starts_with(&heard)
            };
            if !matches {
                return true;
            }
        }
    }
    if !final_seen {
        return risky(primary) && !risky(independent);
    }
    if quick(independent).is_some() || risky(primary) || risky(independent) {
        return true;
    }
    if multiple && !directed(primary) {
        return false;
    }
    // Remove only formatting. Never merge a changed name or a different
    // qualification, even when the two messages have the same length.
    !b.contains(&a) || prohibition(primary) != prohibition(independent)
}

pub(super) struct Reading<'a> {
    pub primary: &'a str,
    pub primary_final: bool,
    pub multiple: bool,
    pub suspect: bool,
    pub quiet: Duration,
    pub elapsed: Duration,
    pub ms: u64,
}

impl Parallel {
    pub fn decide(&self, r: Reading<'_>) -> Choice {
        use Choice::*;
        let full = self.full();
        if full.is_none() && self.pending() && r.elapsed < Duration::from_millis(620) {
            return Wait;
        }
        let secondary = full.is_some();
        let words = full.as_deref().unwrap_or(r.primary);
        if r.suspect && !secondary {
            return Unclear;
        }
        if !secondary && (!r.primary_final || r.multiple) {
            return Original;
        }
        if focus::reported(focus::voice_request(words))
            || focus::reported(focus::voice_request(r.primary))
        {
            return Ignored;
        }
        if withdrawn(words) || (r.primary_final && withdrawn(r.primary)) {
            return Withdrawn;
        }
        if r.suspect && (!low_risk(words) || consistent(words, r.primary)) {
            return Unclear;
        }
        if secondary
            && r.primary_final
            && !r.multiple
            && brief(r.primary)
            && !brief(words)
            && lower(words).chars().count() == lower(r.primary).chars().count()
            && bridge::same_mandarin_reading(&lower(r.primary), &lower(words))
        {
            // Only the exact scroll phrase from the audio/video channel,
            // with a matching terminal pronunciation from the second input.
            return Run(r.primary.to_owned());
        }
        if secondary && !r.multiple && !r.suspect && broken_clause(words) && low_risk(words) {
            if !r.primary_final && r.elapsed < Duration::from_millis(850) {
                return Wait;
            }
            if r.primary_final
                && low_risk(r.primary)
                && !broken_clause(r.primary)
                && covers_breaks(r.primary, words)
                && !coverage::sparse(r.primary, r.ms)
            {
                return Run(r.primary.to_owned());
            }
            return Check(words.to_owned());
        }
        if secondary && fragmented_tail(words) {
            if !r.primary_final && r.elapsed < Duration::from_millis(1750) {
                return Wait;
            }
            if r.primary_final
                && !r.multiple
                && !r.suspect
                && !fragmented_tail(r.primary)
                && low_risk(r.primary)
                && compact(words)
                    .chars()
                    .count()
                    .abs_diff(compact(r.primary).chars().count())
                    < 3
            {
                return Check(r.primary.to_owned());
            }
            return if directed(words) && !risky(words) {
                Check(words.to_owned())
            } else {
                Original
            };
        }
        if !low_risk(words) || coverage::sparse(words, r.ms) {
            return Original;
        }
        let literal = quick(words).is_some();
        let complex = brain::compound(words)
            || brain::Plan::catalog(words).is_some()
            || outcome(words)
            || grounding::needs_observation(words);
        if !literal && !complex && !(secondary && r.elapsed >= Duration::from_millis(650)) {
            return Original;
        }
        let min_quiet = if brief(words) {
            200
        } else if words.contains("符合要求") && !r.multiple {
            980
        } else if launch(words).is_some() {
            700
        } else if complex {
            520
        } else {
            430
        };
        if r.quiet < Duration::from_millis(min_quiet) {
            return Wait;
        }
        if r.suspect || (secondary && conflict(r.primary, words, r.primary_final, r.multiple)) {
            if !r.primary_final && r.elapsed < Duration::from_millis(700) {
                return Wait;
            }
            return Check(words.to_owned());
        }
        if !secondary && !literal && r.elapsed < Duration::from_millis(100) {
            return Wait;
        }
        Run(words.to_owned())
    }
}

fn fragmented_tail(words: &str) -> bool {
    let Some((prefix, tail)) = words
        .trim_end_matches(['。', '！', '!', ' '])
        .rsplit_once(['。', '！'])
    else {
        return false;
    };
    recognized_chars(prefix) >= 12
        && recognized_chars(tail) == 1
        && contains_any(
            prefix.rsplit(['。', '，', ',']).next().unwrap_or(""),
            &["不要", "不能", "别", "只", "禁止", "不许"],
        )
}

pub(super) struct Handoff {
    pub words: String,
    pub stamp: focus::Stamp,
    pub audio: Option<(Vec<i16>, u64)>,
    pub original: Option<focus::Surface>,
    pub frame: Observation,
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
                job.accept_voice_window(original, frame.surface.as_ref())
                    .await?;
                if let Some(call) = call {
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
            suspect: false,
            quiet: Duration::from_millis(1000),
            elapsed: Duration::from_millis(820),
            ms: 1800,
        }
    }

    #[test]
    fn commands_wait_for_an_endpoint_and_only_literally_named_apps_or_scroll_are_local() {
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
                ..read("")
            };
            assert_eq!(heard(&[text]).decide(r), Choice::Wait);
            assert_eq!(heard(&[text]).decide(read("")), Choice::Run(text.into()));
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
        assert_eq!(
            heard(&["打开日历"]).decide(Reading {
                quiet: Duration::from_millis(520),
                ..read("")
            }),
            Choice::Wait
        );
        assert_eq!(
            heard(&["往下滑"]).decide(Reading {
                quiet: Duration::from_millis(220),
                ..read("")
            }),
            Choice::Run("往下滑".into())
        );
    }

    #[test]
    fn no_truncated_or_partial_reading_can_issue_a_command() {
        let mut p = heard(&["打开浏览器", "然后查一下天气"]);
        p.parts[0].ended = None;
        assert!(p.full().is_none());
        assert_eq!(p.decide(read("")), Choice::Original);
        p.parts[0].ended = Some(Instant::now());
        p.parts[0].ms = 23000;
        assert!(p.full().is_none());
        p.clear();
        let mut delta = read("打开浏览器");
        delta.primary_final = false;
        assert_eq!(p.decide(delta), Choice::Original);
        assert_eq!(
            p.decide(Reading {
                multiple: true,
                ..read("打开浏览器")
            }),
            Choice::Original
        );
        assert_eq!(
            p.decide(read("打开浏览器")),
            Choice::Run("打开浏览器".into())
        );
    }

    #[test]
    fn stay_on_one_goal_when_the_user_pauses_and_the_first_service_heard_only_the_tail() {
        let p = heard(&["打开计算器。", "然后算一下45乘以12，把结果留在屏幕上。"]);
        let r = Reading {
            multiple: true,
            ..read("5乘以12，把结果留在屏幕上。")
        };
        assert_eq!(
            p.decide(r),
            Choice::Run("打开计算器。然后算一下45乘以12，把结果留在屏幕上。".into())
        );
        let p = heard(&[
            "请在当前页面找出三家符合要求的酒店",
            "我需要周六入住，价格每晚不能超过600元。",
            "按价格从低到高列出名称、距离和房价，不要下单。",
        ]);
        let expected="请在当前页面找出三家符合要求的酒店，我需要周六入住，价格每晚不能超过600元。按价格从低到高列出名称、距离和房价，不要下单。";
        assert_eq!(
            p.decide(Reading {
                multiple: true,
                ..read("")
            }),
            Choice::Run(expected.into())
        );
        assert_eq!(pause("请在当前页面找出三家符合要求的酒店。", false), 980);
        assert!(pause("然后还有", true) >= 680);
        assert_eq!(pause("往下滑", false), 0);
    }

    #[test]
    fn operand_disagreement_never_selects_a_winner_by_arrival_time() {
        for (a, b) in [
            ("打开地图", "打开日历"),
            ("往上滚动", "往下滑"),
            ("帮我算一下45乘以12", "帮我算一下45乘以13"),
            ("找出价格低于900元的酒店", "找出价格低于600元的酒店"),
            ("查一下北京天气，不要分享", "查一下北京天气"),
            ("打开日历然后打开计算器", "打开日历"),
        ] {
            for final_seen in [false, true] {
                assert!(conflict(a, b, final_seen, false), "{a} → {b}");
                let decision = heard(&[b]).decide(Reading {
                    primary_final: final_seen,
                    ..read(a)
                });
                assert!(!matches!(decision, Choice::Run(_)), "{a} → {b}");
            }
        }
        assert!(!conflict(
            "请帮我找出",
            "请帮我找出最适合的酒店",
            false,
            false
        ));
        assert!(conflict(
            "查找机票预算600",
            "查找机票预算6000元",
            false,
            false
        ));
        assert!(consistent("找出三家酒店。", "找出3家酒店"));
        assert!(!consistent("输入“ABC”", "输入“abc”"));
    }

    #[test]
    fn appended_tasks_withdrawals_and_reports_have_no_effects() {
        let extra = "请先帮我打开日历。帮我导航到大湾公园。";
        assert!(appended("请先帮我打开日历。", extra));
        assert!(!appended("请先帮我打开日历", "请先帮我打开日历。"));
        assert_eq!(
            Parallel::default().decide(Reading {
                suspect: true,
                ..read(extra)
            }),
            Choice::Unclear
        );
        assert_eq!(
            heard(&["打开日历"]).decide(Reading {
                suspect: true,
                ..read(extra)
            }),
            Choice::Check("打开日历".into())
        );
        for negative in [
            "别打开浏览器。",
            "不要发送。",
            "往下滑，不，先别动。",
            "打开日历。算了，取消。",
            "打开日历，先别操作。",
        ] {
            assert_eq!(
                heard(&[negative]).decide(read("")),
                Choice::Withdrawn,
                "{negative}"
            );
        }
        for report in ["他刚才说打开浏览器，然后查一下天气。", "她说打开日历。"]
        {
            assert_eq!(heard(&[report]).decide(read("")), Choice::Ignored);
        }
        assert!(!withdrawn("先别听"));
        assert!(!withdrawn("在这里输入“先别动”"));
        assert!(!withdrawn("请先查票价，先不要买票。"));
        assert!(fragmented_tail(
            "请在浏览器里找出上海到杭州的高铁，先不要买。跳。"
        ));
        assert!(!fragmented_tail(
            "请在浏览器里找出上海到杭州的高铁，先不要买票。"
        ));
    }

    #[test]
    fn ordinary_path_still_owns_sensitive_quoted_incomplete_and_mutating_goals() {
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
                !matches!(heard(&[text]).decide(read("")), Choice::Run(_)),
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
                heard(&[text]).decide(read("")),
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
        assert_eq!(heard(&[query]).decide(read("")), Choice::Run(query.into()));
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

    #[test]
    fn missing_commas_cannot_move_a_prohibition_to_a_different_verb() {
        assert!(!risky("查一下高铁找三趟上午出发的先不要买票。"));
        assert!(!risky("帮我选几家酒店，先不要下单。"));
        assert!(risky("不要跳过确认直接付款"));
        assert!(risky("不要下单但帮我发送消息"));
        assert!(risky("不要下单然后下单"));
    }
    #[test]
    fn a_sentence_split_inside_a_modifier_requires_grounded_whole_readings() {
        let broken =
            "请帮我找出三家酒店，房。加上税不超过600元，最后按。车站的距离排序，先不要下单。";
        let whole =
            "请帮我找出3家酒店，房费加上税不超过600元。最后按离车站的距离排序，先不要下单。";
        let p = heard(&[broken]);
        assert!(broken_clause(broken));
        assert!(!broken_clause(whole));
        assert_eq!(p.decide(read(whole)), Choice::Run(whole.into()));
        assert_eq!(p.decide(read("")), Choice::Wait);
        for changed in [
            whole.replace("600", "900"),
            whole.replace("车站", "机场"),
            whole.replace("元。", "元，保存。"),
            whole.replace("最后按离", "最后不按离"),
        ] {
            assert!(!covers_breaks(&changed, broken));
            assert!(!matches!(p.decide(read(&changed)), Choice::Run(_)));
        }
    }

    #[test]
    fn failures_are_bound_to_the_current_item_and_never_grant_an_action() {
        let mut gate = TurnGate::default();
        gate.new_speech(focus::Stamp::default());
        assert!(gate.observe("old"));
        assert!(gate.observe("current"));
        assert!(!gate.fail_input("old", false));
        assert!(!gate.fail_input("", false));
        assert!(gate.fail_input("current", false));
        assert!(gate.missing_final(Some(Instant::now()), "打开日历"));
        assert!(!gate.claim_completed());
        gate.update_final("current", true);
        assert!(!gate.fail_input("current", false));
        assert!(!gate.missing_final(Some(Instant::now()), "打开日历"));
        gate.discard();
        assert!(!gate.fail_input("current", false));
        assert!(!gate.claim_completed());
    }
    #[test]
    fn spoken_limits_and_units_must_match_even_on_an_unfinished_primary() {
        for (a, b) in [
            (
                "请帮我找出三台合适的电脑，内存至少32个 g，硬盘至少一个 g，预算是",
                "请帮我找出3台合适的电脑，内存至少32个 g，硬盘至少一个 t，预算是一万元以内。",
            ),
            ("请帮我找出三家酒店", "请帮我找出4家酒店。"),
            (
                "找出三款价格在一千元以内的耳机",
                "找出三款价格在五千元以内的耳机。",
            ),
            ("查一下记录1、2", "查一下记录12。"),
            ("查一下第1、2次的记录", "查一下第12次的记录。"),
            ("找出20公里以内的车站", "找出20米以内的车站。"),
            ("找出预算不超过3万元的电脑", "找出预算不超过3千元的电脑。"),
            ("请选择周五下午出发的车次", "请选择周日下午出发的车次。"),
            ("查一下1.5倍", "查一下15倍。"),
        ] {
            for final_seen in [false, true] {
                assert!(conflict(a, b, final_seen, false), "{a} → {b}");
                let r = Reading {
                    primary_final: final_seen,
                    ..read(a)
                };
                assert!(
                    !matches!(heard(&[b]).decide(r), Choice::Run(_)),
                    "{a} → {b}"
                );
            }
        }
        assert!(consistent(
            "请帮我找3款不超过2,000元的耳机。",
            "请帮我找三款不超过2000元的耳机"
        ));
        let primary = "然后看看近一个月的评价，最后按离车站的距离列出3家酒店";
        let full = "请帮我找出5家酒店，步行15分钟以内。然后看看近一个月的评价，最后按。车站的距离列出三家酒店。";
        assert!(!conflict(primary, full, false, true));
        assert!(conflict(&primary.replace("3家", "4家"), full, false, true));
    }
}
