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
    failures: u8,
    use_legacy_stt: bool,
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
        let onset = vad.onset_audio();
        let stream = if self.use_legacy_stt {
            SpeechStream::start(key, &onset)
        } else {
            SpeechStream::start_low_latency(key, &onset)
        };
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
        if !self.use_legacy_stt {
            // Fall back cleanly to legacy streaming ASR if SeedASR 2.0 is unavailable.
            self.use_legacy_stt = true;
            self.retry = Some(Instant::now() + Duration::from_secs(2));
            measure!(probe, "parallel_fallback_legacy");
            bridge::append_log("SeedASR 2.0 暂不可用，下一句将回退兼容流式识别");
            return;
        }
        self.failures = self.failures.saturating_add(1);
        let backoff_secs = match self.failures {
            1 => 2,
            2 => 5,
            _ => 15,
        };
        self.retry = Some(Instant::now() + Duration::from_secs(backoff_secs));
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
                    self.failures = 0;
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
    loop {
        let prev = s;
        for word in [
            "麻烦你",
            "请你",
            "帮我",
            "给我",
            "那个，",
            "那个,",
            "呃，",
            "呃,",
            "嗯，",
            "嗯,",
            "呃",
            "嗯",
            "请",
            "please ",
        ] {
            s = s.strip_prefix(word).unwrap_or(s).trim_start();
        }
        if s == prev {
            break;
        }
    }
    s
}

fn strip_wheel_echo(s: &str) -> &str {
    // Strip 1-2 repeated trailing CJK echo characters (e.g. "往下滑滑" -> "往下滑").
    let mut trimmed = s;
    for _ in 0..2 {
        let mut chars = trimmed.chars();
        let Some(last) = chars.next_back() else {
            break;
        };
        let Some(prev) = chars.next_back() else {
            break;
        };
        if last == prev && !last.is_ascii() && last.is_alphabetic() {
            trimmed = &trimmed[..trimmed.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    trimmed
}

pub(crate) fn scroll(text: &str) -> Option<(&'static str, i64)> {
    let s = lower(text);
    let mut s = request(&s);
    for lead in ["你", "再", "继续", "稍微"] {
        if let Some(rest) = s.strip_prefix(lead) {
            if !rest.is_empty() {
                s = rest.trim_start();
            }
        }
    }
    let s = s.strip_suffix('吧').unwrap_or(s).trim_end();
    let (s, amount) = if let Some(rest) = s
        .strip_suffix("一点点")
        .or_else(|| s.strip_suffix("一点"))
        .or_else(|| s.strip_suffix("一些"))
    {
        (rest.trim_end(), 260)
    } else if let Some(rest) = s.strip_suffix("一下") {
        (rest.trim_end(), 520)
    } else {
        (s, 520)
    };
    let s = strip_wheel_echo(s);
    match s {
        "往下" | "往下滑" | "往下滚" | "往下滚动" | "向下滑" | "向下滚" | "向下滚动" | "下滑"
        | "向下翻" | "往下翻" | "往下拉" | "scroll down" => Some(("down", amount)),
        "往下翻页" | "向下翻页" | "往下翻一页" | "向下翻一页" | "翻页" | "翻一页" | "page down" => {
            Some(("down", 780))
        }
        "往上" | "往上滑" | "往上滚" | "往上滚动" | "向上滑" | "向上滚" | "向上滚动" | "上滑"
        | "向上翻" | "往上翻" | "往上拉" | "scroll up" => Some(("up", amount)),
        "往上翻页" | "向上翻页" | "往上翻一页" | "向上翻一页" | "page up" => {
            Some(("up", 780))
        }
        "往左滑" | "向左滑" | "向左滚动" | "往左滚" | "左滑" | "scroll left" => {
            Some(("left", amount))
        }
        "往右滑" | "向右滑" | "向右滚动" | "往右滚" | "右滑" | "scroll right" => {
            Some(("right", amount))
        }
        _ => None,
    }
}

pub(crate) fn hotkey(text: &str) -> Option<&'static str> {
    let s = lower(text);
    let mut s = request(&s);
    if let Some(rest) = s.strip_prefix('你') {
        if !rest.is_empty() {
            s = rest.trim_start();
        }
    }
    let s = s.strip_suffix('吧').unwrap_or(s).trim_end();
    let s = s.strip_suffix("一下").unwrap_or(s).trim_end();
    match s {
        "关了"
        | "这关了"
        | "这个关了"
        | "把这个关了"
        | "把这关了"
        | "关掉这个"
        | "关掉标签页"
        | "关闭标签页"
        | "关掉当前页"
        | "关闭当前页"
        | "关掉当前标签页"
        | "关闭当前标签页"
        | "关掉这个标签页"
        | "关闭这个标签页"
        | "关掉这个网页"
        | "关闭这个网页"
        | "关掉页面"
        | "关闭页面"
        | "close tab"
        | "close this tab" => Some("cmd w"),
        "返回" | "后退" | "返回上一页" | "退回上一页" | "go back" => Some("cmd ["),
        "前进" | "go forward" => Some("cmd ]"),
        "刷新" | "刷新页面" | "刷新网页" | "重新加载" | "refresh" | "reload" => {
            Some("cmd r")
        }
        "新建标签页" | "开个新标签" | "开个新标签页" | "新标签页" | "打开新标签页" | "new tab" => {
            Some("cmd t")
        }
        "复制" | "拷贝" | "copy" => Some("cmd c"),
        "粘贴" | "粘上去" | "paste" => Some("cmd v"),
        "撤销" | "撤回" | "撤销一步" | "撤销上一步" | "undo" => Some("cmd z"),
        "全选" | "全部选中" | "选中全部" | "select all" => Some("cmd a"),
        "放大" | "放大一点" | "放大一点点" | "放大画面" | "放大网页" | "字体放大"
        | "字放大一点" | "zoom in" => Some("cmd ="),
        "缩小" | "缩小一点" | "缩小一点点" | "缩小画面" | "缩小网页" | "字体缩小"
        | "字缩小一点" | "zoom out" => Some("cmd -"),
        "最小化" | "窗口最小化" | "最小化窗口" | "把这个最小化" | "minimize" => {
            Some("cmd m")
        }
        "回到顶部" | "滚到顶部" | "滑到顶部" | "返回顶部" | "scroll to top" => {
            Some("cmd up")
        }
        "滑到底" | "滚到底" | "滑到底部" | "滚到底部" | "拉到底" | "scroll to bottom" => {
            Some("cmd down")
        }
        _ => None,
    }
}

pub(in crate::orchestrator) fn quick_nav(text: &str) -> bool {
    brain::positive(text) && (scroll(text).is_some() || hotkey(text).is_some())
}

pub(super) fn brief(text: &str) -> bool {
    scroll(text).is_some() || hotkey(text).is_some() || launch(text).is_some()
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
    let n = if let Some(name) = s.strip_prefix('把').and_then(|v| v.strip_suffix("打开")) {
        name.trim()
    } else {
        let rest = s
            .strip_prefix("打开")
            .or_else(|| s.strip_prefix("启动"))
            .or_else(|| s.strip_prefix("切到"))
            .or_else(|| s.strip_prefix("切换到"))
            .or_else(|| s.strip_prefix("切回"))
            .or_else(|| s.strip_prefix("切换回"))
            .or_else(|| s.strip_prefix("换到"))
            .or_else(|| s.strip_prefix("open "))?
            .trim();
        rest.strip_prefix("一下").unwrap_or(rest).trim()
    };
    Some(match n {
        "日历" | "calendar" => "Calendar",
        "计算器" | "calculator" => "Calculator",
        "备忘录" | "notes" => "Notes",
        "地图" | "maps" => "Maps",
        "提醒事项" | "reminders" => "Reminders",
        "访达" | "finder" => "Finder",
        "浏览器" | "默认浏览器" | "browser" => "浏览器",
        "safari" | "safari浏览器" | "safari 浏览器" => "Safari",
        "谷歌浏览器" | "chrome" | "google chrome" | "chrome浏览器" | "chrome 浏览器" => {
            "Google Chrome"
        }
        "edge" | "microsoft edge" | "edge浏览器" | "edge 浏览器" => "Microsoft Edge",
        "firefox" | "火狐" | "火狐浏览器" => "Firefox",
        "系统设置" | "system settings" => "System Settings",
        "文本编辑" | "textedit" => "TextEdit",
        "终端" | "terminal" => "Terminal",
        "音乐" | "music" => "Music",
        "邮件" | "mail" => "Mail",
        "信息" | "短信" | "messages" => "Messages",
        "照片" | "相册" | "photos" => "Photos",
        "微信" | "wechat" => "WeChat",
        "活动监视器" | "activity monitor" => "Activity Monitor",
        "时钟" | "clock" => "Clock",
        "天气" | "weather" => "Weather",
        "播客" | "podcasts" => "Podcasts",
        "图书" | "books" => "Books",
        "vscode" | "vs code" | "visual studio code" => "Visual Studio Code",
        _ => return None,
    })
}

fn is_browser_bundle(bundle_id: &str) -> bool {
    let b = bundle_id.to_ascii_lowercase();
    [
        "com.apple.safari",
        "com.google.chrome",
        "com.microsoft.edgemac",
        "org.mozilla.firefox",
        "company.thebrowser.browser",
        "company.thebrowser.dia",
        "com.brave.browser",
        "com.operasoftware.opera",
        "com.kagi.kagimacos",
        "com.vivaldi.vivaldi",
    ]
    .iter()
    .any(|prefix| b.starts_with(prefix))
}

fn hotkey_allowed_for_bundle(keys: &str, bundle_id: Option<&str>) -> bool {
    if matches!(keys, "cmd [" | "cmd ]" | "cmd r" | "cmd t") {
        // Avoid blindly sending browser back/forward/reload/new-tab shortcuts into
        // non-browser apps like Terminal or TextEdit; let the visual planner handle it.
        return bundle_id.is_some_and(is_browser_bundle);
    }
    true
}

/// Extract a clean visible target label from an unambiguous single-click voice
/// utterance (e.g., "点一下设置" -> Some("设置"), "点击站内搜索" -> Some("站内搜索"),
/// "点开商业航天" -> Some("商业航天")). Rejects multi-step, compound, risky,
/// negated, referential/pronoun-only, or question utterances.
pub(crate) fn simple_click_label(text: &str) -> Option<String> {
    let raw = text.trim();
    if raw.is_empty()
        || !brain::positive(raw)
        || quick(raw).is_some()
        || risky(raw)
        || withdrawn(raw)
        || unfinished_clause(raw)
        || dialogue::advice_only(raw)
        || dialogue::looks_like_question(raw)
        || raw.contains(['?', '？', '，', ',', '；', ';', '\n', '\r'])
    {
        return None;
    }
    let trimmed = raw.trim_end_matches(['。', '！', '!', '.']).trim();
    if trimmed.contains('。') {
        return None;
    }
    if contains_any(
        &trimmed.to_ascii_lowercase(),
        &[
            "然后", "接着", "并且", "而且", "再点", "之后", "后再", "输入", "填入", "填写", "写入",
            "写进", "复制", "粘贴", "保存", "发送", "提交", "删除", "清空", "支付", "付款", "下单",
            "购买", "转账", "授权", "确认", "确定", "注销", "退出", "允许", "同意", " and ",
            " then ",
        ],
    ) {
        return None;
    }
    // Strip polite prefixes while preserving original casing for English UI labels.
    let mut s = trimmed;
    loop {
        let prev = s;
        for word in [
            "麻烦你",
            "请你",
            "你帮我",
            "你给我",
            "帮我",
            "给我",
            "那个，",
            "那个,",
            "呃，",
            "呃,",
            "嗯，",
            "嗯,",
            "呃",
            "嗯",
            "请",
            "你",
            "先",
        ] {
            if let Some(rest) = s.strip_prefix(word) {
                s = rest.trim_start();
            }
        }
        if s.len() >= 7 && s.is_char_boundary(7) && s[..7].eq_ignore_ascii_case("please ") {
            s = s[7..].trim_start();
        }
        if s == prev {
            break;
        }
    }
    // Strip soft trailing particles (e.g. "吧", "我看一下", "给我看").
    for tail in [
        "给我看一下",
        "给我看",
        "我看一下",
        "看一下",
        "看看",
        "一下吧",
        "一下",
        "吧",
        "呗",
        "啊",
        "呀",
    ] {
        if let Some(head) = s.strip_suffix(tail) {
            if !head.trim().is_empty() {
                s = head.trim_end();
            }
        }
    }
    // Extract label from either "把<label>点开/点一下/点击" or "<click verb><label>".
    let label = if let Some(rest) = s.strip_prefix('把') {
        let inner = rest
            .strip_suffix("点一下")
            .or_else(|| rest.strip_suffix("点开"))
            .or_else(|| rest.strip_suffix("点击"))
            .or_else(|| rest.strip_suffix("按一下"))
            .or_else(|| rest.strip_suffix('点'))?
            .trim();
        inner
    } else if let Some(rest) = s
        .strip_prefix("点击一下")
        .or_else(|| s.strip_prefix("点一下"))
        .or_else(|| s.strip_prefix("点击"))
        .or_else(|| s.strip_prefix("点开"))
        .or_else(|| s.strip_prefix("点进"))
        .or_else(|| s.strip_prefix("点入"))
        .or_else(|| s.strip_prefix("按一下"))
        .or_else(|| s.strip_prefix("按下"))
        .or_else(|| s.strip_prefix('点'))
    {
        rest.trim()
    } else {
        let lower = s.to_ascii_lowercase();
        if lower.starts_with("click on ") {
            s[9..].trim()
        } else if lower.starts_with("click ") {
            s[6..].trim()
        } else if lower.starts_with("tap ") {
            s[4..].trim()
        } else {
            return None;
        }
    };
    let mut label = label
        .trim_matches(['"', '“', '”', '「', '」', '『', '』', '\''])
        .trim();
    // Strip optional demonstrative prefix ("这个"/"那个") only if followed by a concrete label.
    for prefix in ["一下", "这个", "那个"] {
        if let Some(rest) = label.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                label = rest;
            }
        }
    }
    // Strip generic UI kind suffix ("按钮"/"链接"/"图标") if a concrete label remains.
    for suffix in ["按钮", "链接", "图标", "选项", "菜单"] {
        if let Some(head) = label.strip_suffix(suffix) {
            let head = head.trim();
            if !head.is_empty() {
                label = head;
            }
        }
    }
    let char_len = label.chars().count();
    if !(1..=24).contains(&char_len) {
        return None;
    }
    let label_lower = label.to_ascii_lowercase();
    if matches!(
        label_lower.as_str(),
        "这" | "那"
            | "这个"
            | "那个"
            | "这里"
            | "那里"
            | "它"
            | "他"
            | "她"
            | "旁边"
            | "旁边那个"
            | "上面"
            | "上面那个"
            | "下面"
            | "下面那个"
            | "左边"
            | "左边那个"
            | "右边"
            | "右边那个"
            | "上一个"
            | "上一条"
            | "下一个"
            | "下一条"
            | "第一个"
            | "第二个"
            | "第三个"
            | "最后一个"
            | "this"
            | "that"
            | "it"
            | "here"
            | "there"
    ) || contains_any(
        &label_lower,
        &[
            "刚才",
            "刚刚",
            "上一个",
            "上一条",
            "旁边",
            "左边",
            "右边",
            "上面",
            "下面",
        ],
    ) {
        return None;
    }
    Some(label.to_owned())
}

pub(in crate::orchestrator) fn quick_for_desktop(text: &str) -> Option<RealtimeCall> {
    let call = quick(text)?;
    if call.name == "gui_hotkey" {
        if let Some(keys) = hotkey(text) {
            let front = bridge::frontmost_bundle_id();
            if !hotkey_allowed_for_bundle(keys, front.as_deref()) {
                return None;
            }
        }
    }
    Some(call)
}

pub(in crate::orchestrator) fn quick(text: &str) -> Option<RealtimeCall> {
    if !brain::positive(text) {
        return None;
    }
    let (name, arguments) = if let Some((direction, amount)) = scroll(text) {
        (
            "gui_scroll",
            serde_json::json!({"direction": direction, "amount": amount}),
        )
    } else if let Some(keys) = hotkey(text) {
        ("gui_hotkey", serde_json::json!({"keys": keys}))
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
    for filler in [
        "那个，",
        "那个",
        "嗯，",
        "你现在",
        "现在",
        "你先",
        "你帮我",
        "你给我",
        "帮我",
    ] {
        cmd = cmd.strip_prefix(filler).unwrap_or(cmd).trim_start();
    }
    if let Some(rest) = cmd.strip_prefix('你') {
        if [
            "打开", "搜", "找", "点", "把", "滑", "滚", "关", "退", "刷", "查", "看", "复", "切",
            "往", "向",
        ]
        .iter()
        .any(|v| rest.starts_with(v))
        {
            cmd = rest;
        }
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
            "搜",
            "查看",
            "找一下",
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
            "看一下",
            "我看一下",
            "算一下",
            "点一下",
            "点开",
            "点这个",
            "点那个",
            "点击",
            "双击",
            "复制",
            "粘贴",
            "切到",
            "换到",
            "切换",
            "进一下",
            "放大",
            "缩小",
            "全屏",
            "退出全屏",
            "新建标签页",
            "回车",
            "翻译",
            "解释",
            "分析",
            "关了",
            "这关了",
            "关掉",
            "关闭",
            "返回",
            "后退",
            "刷新",
            "回到顶部",
            "滑到底",
            "滚到底",
            "往下",
            "往上",
            "向下",
            "向上",
            "下滑",
            "上滑",
            "我想看",
            "我要看",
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
                    "算", "点", "切换", "搜索", "总结", "生成", "完成", "收集", "检查", "复制",
                    "粘贴", "保存", "存", "翻译", "解释", "写", "回",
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
                    "找一下",
                    "搜一下",
                    "列出",
                    "排序",
                    "找出",
                    "比较",
                    "对比",
                    "筛选",
                    "整理",
                    "点击",
                    "点开",
                    "复制",
                    "关了",
                    "关掉",
                    "保存",
                    "存起来",
                    "总结",
                    "选出",
                ],
            ))
        || contains_any(cmd, &["点开我看", "点开给我看", "给我看一下"])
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

pub(in crate::orchestrator) fn is_risky(text: &str) -> bool {
    risky(text)
}

fn risky(text: &str) -> bool {
    if hotkey(text).is_some() {
        return false;
    }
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
        && (hotkey(text).is_some()
            || !contains_any(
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
            ))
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
        let literal = quick(words).is_some() || simple_click_label(words).is_some();
        let complex = brain::compound(words)
            || brain::Plan::catalog(words).is_some()
            || outcome(words)
            || grounding::needs_observation(words);
        let secondary_fallback = !primary_ready && full.is_some();
        if !literal && !complex && !secondary_fallback {
            return Original;
        }
        let min_quiet = if primary_ready {
            // Local VAD silence and primary ASR finalization already elapsed.
            120
        } else if brief(words) {
            160
        } else if launch(words).is_some() {
            200
        } else {
            220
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
        let call = quick_for_desktop(&text);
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
                let window_free = call
                    .as_ref()
                    .is_some_and(|c| is_window_independent(std::slice::from_ref(c)));
                if !window_free && opening.is_some() && surface.is_some() {
                    job.accept_voice_window(opening, surface.as_ref()).await?;
                }
                if let (Some(call), Some(frame)) = (call, frame.as_ref()) {
                    job.run_batch(&[call], frame, &text, audio, prime).await
                } else {
                    if ax
                        && job.settings.read().operating_mode == OperatingMode::Live
                        && !job.has_fixture()
                    {
                        if let (Some(label), Some(frame)) =
                            (simple_click_label(&text), frame.as_ref())
                        {
                            if job.try_instant_ax_click(&label, frame, &text).await? {
                                return Ok(());
                            }
                        }
                    }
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
    fn browser_hotkeys_require_browser_bundle() {
        assert!(hotkey_allowed_for_bundle("cmd r", Some("com.apple.Safari")));
        assert!(hotkey_allowed_for_bundle("cmd t", Some("com.apple.Safari")));
        assert!(hotkey_allowed_for_bundle(
            "cmd [",
            Some("com.apple.Safari.SandboxBroker")
        ));
        assert!(!hotkey_allowed_for_bundle(
            "cmd r",
            Some("com.apple.Terminal")
        ));
        assert!(!hotkey_allowed_for_bundle(
            "cmd t",
            Some("com.apple.Terminal")
        ));
        assert!(!hotkey_allowed_for_bundle(
            "cmd [",
            Some("com.apple.TextEdit")
        ));
        assert!(hotkey_allowed_for_bundle(
            "cmd w",
            Some("com.apple.TextEdit")
        ));
        assert!(hotkey_allowed_for_bundle(
            "cmd c",
            Some("com.apple.TextEdit")
        ));
        assert!(hotkey_allowed_for_bundle(
            "cmd v",
            Some("com.apple.TextEdit")
        ));
        assert!(hotkey_allowed_for_bundle(
            "cmd z",
            Some("com.apple.TextEdit")
        ));
        assert!(hotkey_allowed_for_bundle(
            "cmd =",
            Some("com.apple.TextEdit")
        ));
        assert!(hotkey_allowed_for_bundle(
            "cmd m",
            Some("com.apple.TextEdit")
        ));
    }

    #[test]
    fn quick_commands_run_directly_without_confirmation_bars() {
        for text in [
            "打开日历",
            "打开地图",
            "把计算器打开",
            "切到Safari",
            "切回微信",
            "打开终端",
            "往下滑",
            "往下滑滑",
            "往上滑",
            "往上滑滑",
            "往左滑",
            "往右滑",
            "往下",
            "往上",
            "往下滑一点",
            "往下翻页",
            "往上翻页",
            "关了",
            "这关了",
            "关掉这个标签页",
            "新建标签页",
            "返回",
            "后退",
            "前进",
            "刷新",
            "复制",
            "复制一下",
            "粘贴",
            "撤销",
            "全选",
            "放大",
            "放大一点",
            "缩小",
            "最小化",
            "回到顶部",
            "滑到底",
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
    fn simple_click_label_extracts_clean_single_targets_and_rejects_ambiguous_or_risky() {
        for (input, expected) in [
            ("点一下设置", "设置"),
            ("点击站内搜索", "站内搜索"),
            ("点开商业航天", "商业航天"),
            ("帮我点一下收藏", "收藏"),
            ("把商业航天点开", "商业航天"),
            ("点一下设置按钮", "设置"),
            ("点这个新闻频道", "新闻频道"),
            ("click Settings", "Settings"),
            ("tap History", "History"),
        ] {
            assert_eq!(
                simple_click_label(input).as_deref(),
                Some(expected),
                "{input}"
            );
        }
        for rejected in [
            "点一下这个",
            "点旁边那个",
            "把刚才那条点开",
            "点击第一个",
            "点击标题然后输入你好",
            "点一下提交",
            "点一下删除",
            "点一下发送",
            "点一下确定",
            "先别点设置",
            "点一下设置吗？",
            "往下滑",
            "刷新",
            "打开计算器",
            "帮我点一下，然后看看",
        ] {
            assert!(simple_click_label(rejected).is_none(), "{rejected}");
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
