//! On-device streaming hints for native audio and Live.
//! Acoustic silence closes a candidate; only complete reversible commands,
//! read-only work or an explicit stop can beat the Live transcript. Partial
//! words, ambiguous targets, typing and consequential actions stay on Live.
use crate::{
    native_launch,
    orchestrator::is_streaming_stop,
    presentation::Presentation,
    task_ledger::{derive_turn_capability, TurnCapability},
    DoudiveRuntime,
};
use doudive_bridge::{LocalPreview, PreviewResult};
use doudive_config::OperatingMode;
use std::{
    collections::VecDeque,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

const RATE: i64 = 16_000;
const ENDPOINT: Duration = Duration::from_millis(125);
const QUIET_AFTER_WORD: Duration = Duration::from_millis(32);
const ECHO_LIMIT: Duration = Duration::from_secs(12);

pub(crate) fn key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn leading_filler(s: &str) -> &str {
    let mut text = s;
    for filler in ["麻烦你", "请你", "请", "麻烦", "你", "帮我", "给我"] {
        if let Some(rest) = text.strip_prefix(filler) {
            text = rest;
        }
    }
    text
}

fn compatible(a: &str, b: &str) -> bool {
    let (a, b) = (leading_filler(a), leading_filler(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b
        || a.strip_prefix(b)
            .or_else(|| b.strip_prefix(a))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "吧" | "一下" | "的位置" | "位置" | "在哪" | "在哪里" | "在哪儿"
                )
            })
}

fn same_action(a: &str, b: &str) -> bool {
    if compatible(a, b) {
        return true;
    }
    if native_launch::same_target(a, b) {
        return true;
    }
    if let Some(label) = crate::native_action::simple_label(a) {
        return crate::native_action::simple_label(b).as_deref() == Some(label.as_str());
    }
    false
}

fn stop(text: &str) -> bool {
    is_streaming_stop(text)
        || matches!(
            text,
            "暂停"
                | "先暂停"
                | "暂停任务"
                | "暂停操作"
                | "先别动"
                | "别动"
                | "别发"
                | "先别发"
                | "先别发送"
                | "别发送"
                | "不要发"
                | "不要发送"
                | "停止操作"
                | "关麦"
                | "关闭麦克风"
        )
}

fn preview_text(input: &str) -> String {
    let text = input.trim().trim_end_matches(['。', '！', '!', '.']).trim();
    if let Some(question) = text.strip_suffix(['?', '？']) {
        // Some zh-CN results contain an extra space before the punctuation.
        // Retain question modality; never turn a question into a shortcut.
        return format!("{}？", question.trim_end());
    }
    text.to_owned()
}

fn question_end(text: &str) -> bool {
    [
        "吗",
        "呢",
        "多久",
        "多长",
        "什么",
        "为什么",
        "多少",
        "怎么回事",
        "区别",
        "哪天",
        "什么时候",
        "是什么意思",
        "？",
        "?",
    ]
    .iter()
    .any(|end| text.ends_with(end))
}

fn safe_early(text: &str, active: bool) -> bool {
    if stop(text) {
        return true;
    }
    if active
        || text.chars().count() > 90
        || text.contains(['，', ',', '；', ';', '。', '、', '\n'])
    {
        return false;
    }
    if native_launch::eligible(text) {
        return !text.ends_with(['?', '？'])
            && derive_turn_capability(OperatingMode::Live, text)
                == TurnCapability::ExecuteAuthorized;
    }
    if crate::native_action::reversible_navigation(text) {
        return true;
    }
    if [
        "别",
        "不要",
        "不用",
        "不许",
        "先不",
        "然后",
        "发送",
        "提交",
        "购买",
        "转账",
        "删除",
        "确认支付",
        "发给",
        "输入",
        "点击",
        "代号",
        "密码",
        "验证码",
    ]
    .iter()
    .any(|word| text.contains(word))
        || derive_turn_capability(OperatingMode::Live, text) != TurnCapability::ReadOnlyPage
    {
        return false;
    }
    if Presentation::for_goal(text).single_point(text) {
        return text.chars().count() >= 4
            && [
                "位置",
                "在哪",
                "在哪儿",
                "在哪里",
                "在哪呢",
                "在哪边",
                "在哪个地方",
                "按钮",
                "图标",
                "菜单",
                "入口",
                "选项",
                "标签",
                "控件",
                "圈出来",
                "圈起来",
                "画个圈",
                "圈一下",
                "框起来",
                "框出来",
                "框一下",
                "指给我看",
                "标出来",
                "标一下",
                "指一下",
                "指出来",
                "方块",
                "方形",
                "正方形",
                "长方形",
                "矩形",
                "圆点",
                "圆形",
            ]
            .iter()
            .any(|end| text.trim_end_matches(['?', '？']).trim_end().ends_with(end));
    }
    text.chars().count() >= 4 && (question_end(text) || crate::page_read::complete_query(text))
}

pub(crate) fn local_marker(text: &str) -> bool {
    safe_early(text, false) && Presentation::for_goal(text).single_point(text)
}

// Live packets can be 200–500 ms apart. Only shorten the network hold
// for complete suffixes, and only after the microphone itself is quiet.
#[allow(dead_code)]
pub(crate) fn clear_end(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty() && safe_early(t, false)
        || matches!(
            t,
            "继续" | "继续执行" | "往下翻一页" | "向下滚动" | "向上滚动" | "下一页" | "上一页"
        )
}

/// Mandarin dictation often omits the comma between an app and the next
/// imperative. Keep both the verb and the *whole* app name constrained.
/// "搜索" on its own could be part of "搜索引擎的网址".
fn app_followup(text: &str) -> Option<(&str, &str)> {
    for verb in [
        "算一下",
        "计算一下",
        "搜索一下",
        "搜一下",
        "查一下",
        "搜一搜",
    ] {
        let Some((prefix, rest)) = text.split_once(verb) else {
            continue;
        };
        if !rest.trim_start().starts_with(char::is_alphanumeric) {
            continue;
        }
        let head = prefix.trim_end();
        let head = head
            .strip_suffix("帮我")
            .or_else(|| head.strip_suffix("给我"))
            .unwrap_or(head)
            .trim_end_matches(['，', ',', ' ']);
        let Some(name) = native_launch::target(head) else {
            continue;
        };
        let id = doudive_macos_sys::input::known_bundle_id(name);
        let appropriate = if matches!(verb, "算一下" | "计算一下") {
            id == Some("com.apple.calculator")
        } else {
            matches!(name, "浏览器" | "默认浏览器") || id.is_some_and(crate::page_read::browser)
        };
        if appropriate {
            return Some((
                head,
                text[head.len()..].trim_start_matches(['，', ',', ' ']),
            ));
        }
    }
    None
}

/// Split only an explicit, sequential utterance. Do not act on a naked
/// "open X" prefix: X can still turn into "X's website" or a question.
fn ordered(text: &str) -> Option<(&str, &str)> {
    const SEPARATORS: [char; 7] = ['，', ',', '。', '、', ';', '；', '\n'];
    let explicit = [
        "然后",
        "接着",
        "接下来",
        "随后",
        "再帮我",
        "再给我",
        "再把",
        "再打开",
        "再点",
        "再查",
        "再搜",
        "再切换",
        "再看",
    ]
    .into_iter()
    .filter_map(|k| text.find(k).map(|pos| (pos, k)))
    .min_by_key(|v| v.0)
    .map(|(pos, link)| {
        let skip = if link.starts_with('再') {
            '再'.len_utf8()
        } else {
            link.len()
        };
        (&text[..pos], &text[pos + skip..])
    });
    // Dictation may insert a comma instead of a sequencing word. Require
    // an independent imperative, never punctuation by itself.
    let spoken = text.split_once(SEPARATORS).filter(|(_, tail)| {
        let verb = leading_filler(tail.trim_start()).trim_start();
        [
            "搜索",
            "搜一下",
            "查一下",
            "打开",
            "切换到",
            "找到",
            "看看",
            "看一下",
        ]
        .iter()
        .any(|prefix| verb.starts_with(prefix))
    });
    let (head, tail) = spoken
        .or(explicit)
        .or_else(|| app_followup(text.trim_start()))?;
    let head = head.trim().trim_end_matches(SEPARATORS).trim();
    if head.ends_with(['?', '？', '吗', '呢']) {
        return None;
    }
    native_launch::target(head)?;
    Some((
        head,
        tail.trim_start()
            .trim_start_matches(SEPARATORS)
            .trim_start(),
    ))
}

struct Started {
    head: String,
    before: u64,
}

impl Started {
    fn verified(&self, rt: &DoudiveRuntime) -> bool {
        rt.task_ledger
            .verified_launch_bundle(&self.head, self.before)
            .is_some()
    }
    fn suffix<'a>(&self, text: &'a str) -> Option<&'a str> {
        if let Some((head, tail)) = ordered(text) {
            if native_launch::same_target(head, &self.head) {
                return Some(tail);
            }
        }
        if native_launch::same_target(text, &self.head) {
            return Some("");
        }
        None
    }
}

struct Candidate {
    text: String,
    original: Option<String>,
    stable: bool,
    since: Instant,
    head_since: Instant,
    end: i64,
}
struct Echo {
    key: String,
    alias: Option<String>,
    at: Instant,
}

pub(crate) struct LocalCommand {
    pub text: String,
    pub scene: Option<Arc<crate::native_action::Scene>>,
}

pub(crate) struct Lead {
    engine: Option<LocalPreview>,
    /// When the Live gate is in hangover it still sends quiet packets
    /// to the network. A *new* local decoder needs those consonants too.
    leading: VecDeque<f32>,
    gain: f32,
    cursor: i64,
    start: i64,
    last_loud: i64,
    last_at: Option<Instant>,
    padded: bool,
    replayed: bool,
    fragmented: bool,
    issued: bool,
    preview: Option<Candidate>,
    echoes: VecDeque<Echo>,
    primed: bool,
    local_only: bool,
    started: Option<Started>,
}
#[allow(dead_code)]
impl Lead {
    pub(crate) fn start() -> Self {
        Self {
            engine: if cfg!(test)
                && std::env::var("DOUDIVE_PROVIDER_CHECK").as_deref() != Ok("1")
                && std::env::var("DOUDIVE_TEST_LOCAL_VOICE").as_deref() != Ok("1")
            {
                None
            } else {
                LocalPreview::new()
            },
            leading: VecDeque::new(),
            gain: 16.,
            cursor: 0,
            start: 0,
            last_loud: 0,
            last_at: None,
            padded: false,
            replayed: false,
            fragmented: false,
            issued: false,
            preview: None,
            echoes: VecDeque::new(),
            primed: false,
            local_only: false,
            started: None,
        }
    }
    /// The command was completed before any PCM for it entered the wire.
    /// Keep a late acknowledgement idempotent through the handshake, and
    /// retire the local-only span on the next utterance (which can repeat).
    pub(crate) fn mark_untransmitted(&mut self) {
        self.local_only = true;
    }
    fn prune(&mut self) {
        self.echoes.retain(|e| e.at.elapsed() <= ECHO_LIMIT);
    }
    /// While the speaker is already describing the second step, the
    /// normal executor can start a fully named app. No navigation, typing,
    /// user content or pending confirmation can use this privilege.
    pub(crate) fn first_step(
        &mut self,
        rt: &DoudiveRuntime,
        live: &str,
        active: bool,
    ) -> Option<String> {
        if self.issued
            || active
            || self.started.is_some()
            || !self.echoes.is_empty()
            || self.fragmented
            || self.padded
            || self.last_at?.elapsed() > Duration::from_millis(95)
        {
            return None;
        }
        let candidate = self.preview.as_ref()?;
        if candidate.head_since.elapsed() < Duration::from_millis(65) {
            return None;
        }
        let (head, tail) = ordered(&candidate.text)?;
        if tail.chars().filter(|c| c.is_alphanumeric()).take(2).count() < 2
            || tail.starts_with(['不', '没'])
            || head.starts_with("可以")
            || candidate.text.contains(['?', '？', '吗', '呢'])
            || [
                "别",
                "不要",
                "不用",
                "不对",
                "能不能",
                "是否",
                "如果",
                "取消",
                "等一下",
                "暂停",
                "先停",
                "不许",
                "不打开",
                "别动",
                "不是",
                "还是",
                "改成",
                "换成",
                "假如",
                "假设",
                "暂缓",
                "先等等",
                "先确认",
                "先不",
                "怎么",
                "能否",
                "可不可以",
                "是不是",
                "先问",
            ]
            .iter()
            .any(|w| candidate.text.contains(w))
        {
            return None;
        }
        let heard = key(live);
        if !heard.is_empty()
            && !leading_filler(&key(&candidate.text)).starts_with(leading_filler(&heard))
        {
            return None;
        }
        let prefs = rt.settings.read();
        if prefs.operating_mode != OperatingMode::Live
            || prefs.require_wake_word
            || crate::safety::ask_each(&prefs.custom_instructions)
            || crate::page_read::fixed_view(&prefs.custom_instructions)
            || crate::safety::ask_each(&candidate.text)
            || derive_turn_capability(OperatingMode::Live, head)
                != TurnCapability::ExecuteAuthorized
        {
            return None;
        }
        let name = head.to_owned();
        self.started = Some(Started {
            head: name.clone(),
            before: rt.task_ledger.current_ids().0,
        });
        Some(name)
    }
    pub(crate) fn is_complete_echo(&mut self, live: &str) -> bool {
        self.prune();
        let heard = key(live);
        !heard.is_empty()
            && self.echoes.front().is_some_and(|e| {
                leading_filler(&e.key) == leading_filler(&heard)
                    || e.alias.as_deref() == Some(&heard)
            })
    }

    // SpeechTranscriber may revise an earlier utterance even several
    // seconds later. A committed utterance owns a separate result stream.
    // Retire its buffer immediately; no old token can enter the next turn.
    pub(crate) fn reset_decoder(&mut self) {
        if self.engine.take().is_some() {
            self.engine = LocalPreview::new();
        }
        self.cursor = 0;
        self.leading.clear();
        self.gain = 16.;
        self.last_loud = 0;
        self.last_at = None;
        self.preview = None;
        self.issued = true;
        self.primed = false;
        self.fragmented = false;
        self.padded = false;
    }
    /// Cloud word gaps can exceed the usual end-of-turn timer. A prefix
    /// of an already executed command is not another, shorter request.
    pub(crate) fn pending_echo(&self, live: &str) -> bool {
        let Some(e) = self.echoes.front().filter(|e| e.at.elapsed() < ECHO_LIMIT) else {
            return false;
        };
        let heard = key(live);
        let (seen, expected) = (leading_filler(&heard), leading_filler(&e.key));
        !heard.is_empty()
            && expected != seen
            && (expected.starts_with(seen)
                || e.alias.as_ref().is_some_and(|k| k.starts_with(&heard)))
    }

    pub(crate) fn echo_prefix(&mut self, live: &str) -> bool {
        self.prune();
        let heard = key(live);
        self.started
            .as_ref()
            .is_some_and(|s| leading_filler(&key(&s.head)).starts_with(leading_filler(&heard)))
            || self.echoes.front().is_some_and(|e| {
                e.key.starts_with(&heard)
                    || leading_filler(&e.key).starts_with(leading_filler(&heard))
                    || same_action(&heard, &e.key)
                    || e.alias.as_ref().is_some_and(|k| k.starts_with(&heard))
            })
    }
    #[cfg(test)]
    fn consume_echo(&mut self, live: &str) -> bool {
        !live.is_empty() && self.remaining(live).is_empty()
    }
    /// A packet can acknowledge two already completed commands or
    /// append a new correction to an acknowledgement. Remove an exact
    /// prefix only across an explicit boundary (or a second known echo).
    /// Do not rewrite an embedded fragment into a new instruction.
    pub(crate) fn remaining<'a>(&mut self, mut words: &'a str) -> &'a str {
        self.prune();
        while let Some(first) = self.echoes.front() {
            let heard = key(words);
            if same_action(&heard, &first.key)
                || first.alias.as_ref() == Some(&heard)
                || self.pending_echo(words)
            {
                self.echoes.pop_front();
                return "";
            }
            let seen = leading_filler(&heard);
            let expected = leading_filler(&first.key);
            let Some(tail) = seen.strip_prefix(expected).filter(|_| !expected.is_empty()) else {
                break;
            };
            if tail.is_empty() {
                break;
            }
            let n = heard.chars().count() - tail.chars().count();
            let Some((idx, ch)) = words
                .char_indices()
                .filter(|(_, c)| c.is_alphanumeric())
                .nth(n - 1)
            else {
                break;
            };
            let rest = &words[idx + ch.len_utf8()..];
            let suffix =
                rest.trim_start_matches([' ', '，', ',', '。', '！', '!', '；', ';', '\n']);
            let second = self
                .echoes
                .get(1)
                .is_some_and(|e| same_action(tail, &e.key));
            let continuation = [
                "然后",
                "接着",
                "再帮我",
                "再打开",
                "再点击",
                "先别",
                "不要",
                "别点",
                "别发",
                "暂停",
                "停",
                "取消",
                "不对",
            ]
            .iter()
            .any(|head| suffix.starts_with(head));
            if !second && !continuation && (rest == suffix || rest.trim().is_empty()) {
                break;
            }
            self.echoes.pop_front();
            words = suffix
                .strip_prefix("然后")
                .or_else(|| suffix.strip_prefix("接着"))
                .unwrap_or(suffix)
                .trim_start();
        }
        words
    }
    pub(crate) fn finish_live<'a>(&mut self, rt: &DoudiveRuntime, text: &'a str) -> &'a str {
        let remaining = self
            .started
            .take()
            .and_then(|s| s.verified(rt).then(|| s.suffix(text)).flatten())
            .unwrap_or(text);
        self.reset_decoder();
        self.echoes.clear();
        remaining
    }
    pub(crate) fn agrees(&self, live: &str) -> bool {
        self.preview.as_ref().is_some_and(|p| {
            p.since.elapsed() >= QUIET_AFTER_WORD
                && p.end >= self.last_loud
                && self.padded
                && !self.fragmented
                && key(&p.text) == key(live)
        })
    }

    // Native audio has one authoritative VAD and no second, remote transcript
    // to subtract echoes from. Keep the decoder alive up to that boundary.
    pub(crate) fn stream_native(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        alive: &Arc<AtomicBool>,
        pcm: &[f32],
        quiet_ms: u64,
    ) -> Option<&str> {
        self.feed(
            rt,
            alive,
            pcm,
            quiet_ms == 0,
            Some(Duration::from_millis(quiet_ms)),
        )
    }

    pub(crate) fn native_final<'a>(&'a self, rt: &DoudiveRuntime) -> Option<&'a str> {
        let p = self.preview.as_ref()?;
        if self.engine.is_none()
            || !self.padded
            || self.fragmented
            || !p.stable
            || p.end + RATE / 12 < self.last_loud
            || p.since.elapsed() < QUIET_AFTER_WORD
        {
            return None;
        }
        match &self.started {
            Some(step) if step.verified(rt) => step.suffix(&p.text),
            Some(_) => None,
            None => Some(&p.text),
        }
    }

    pub(crate) fn verified_launch(&self, rt: &DoudiveRuntime) -> Option<native_launch::Opened> {
        let step = self.started.as_ref()?;
        Some(native_launch::Opened {
            name: native_launch::target(&step.head)?.to_owned(),
            bundle: rt
                .task_ledger
                .verified_launch_bundle(&step.head, step.before)?,
        })
    }

    /// Replay the original prefix once, including this frame and any
    /// negation. After that, allow normal breaths without another reset.
    pub(crate) fn resume_native(
        &mut self,
        audio: &doudive_audio::AudioPipeline,
    ) -> Option<Vec<f32>> {
        if !self.padded || self.replayed || self.fragmented || self.engine.is_none() {
            return None;
        }
        let prefix = audio.preview_prefix()?;
        self.reset_decoder();
        self.replayed = true;
        Some(prefix)
    }

    pub(crate) fn reset_native(&mut self) {
        self.started = None;
        self.replayed = false;
        self.reset_decoder();
    }

    /// Only a closed question, a stop or a reversible, complete command
    /// earns the short VAD tail. Preserve long pauses in arbitrary dictation.
    pub(crate) fn brief_native(&self, rt: &DoudiveRuntime, busy: bool) -> bool {
        self.native_final(rt).is_some_and(|text| {
            safe_early(text, busy) || (!busy && crate::native_action::understood(rt, text))
        })
    }

    fn observe(&mut self, res: PreviewResult, rt: &Arc<DoudiveRuntime>, alive: &Arc<AtomicBool>) {
        if self.issued
            || res.end <= self.start
            || res.end > self.cursor + 320
            || res.text.trim().is_empty()
            || res.text.chars().count() >= 350
        {
            return;
        }
        // No suffix-only dispatch after an auto-finalized earlier segment.
        if res.start > self.start + RATE / 4 {
            self.fragmented = true;
        }
        let mut text = preview_text(&res.text);
        let mut original = None;
        if res.stable && !res.alternatives.is_empty() {
            let choices = res
                .alternatives
                .iter()
                .map(|s| preview_text(s))
                .collect::<Vec<_>>();
            if let Some(exact) = crate::native_action::disambiguate(rt, &text, &choices) {
                original = Some(key(&text));
                text = exact;
            }
        }
        if !self.primed && text.chars().count() >= 3 {
            self.primed = crate::page_read::prime(rt, alive, &text);
        }
        let now = Instant::now();
        // The tail can change on every packet while the complete first
        // command stays the same. Time the command, not the growing tail.
        let head_since = self
            .preview
            .as_ref()
            .filter(|old| {
                ordered(&text).is_some_and(|(head, _)| {
                    ordered(&old.text).map_or_else(
                        || old.text.trim_end_matches(['，', ',', ' ']) == head,
                        |(old_head, _)| old_head == head,
                    )
                })
            })
            .map_or(now, |old| old.head_since);
        let since = self
            .preview
            .as_ref()
            .filter(|p| p.text == text)
            .map_or(now, |p| p.since);
        self.preview = Some(Candidate {
            text,
            original,
            stable: res.stable,
            since,
            head_since,
            end: res.end,
        });
    }

    /// Feed real samples only once. A private pad asks the *on-device*
    /// decoder to finish a word without holding the user for a full model
    /// chunk. No synthetic audio ever goes to the microphone or Live.
    fn feed(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        alive: &Arc<AtomicBool>,
        pcm: &[f32],
        loud: bool,
        silence: Option<Duration>,
    ) -> Option<&str> {
        let engine = self.engine.as_mut()?;
        if self.last_at.is_none() && !loud {
            self.leading.extend(pcm.iter().copied());
            let remove = self.leading.len().saturating_sub(3200);
            self.leading.drain(..remove);
            return None;
        }
        let joined;
        let pcm = if self.cursor == 0 && loud && pcm.len() <= 320 && !self.leading.is_empty() {
            joined = self
                .leading
                .drain(..)
                .chain(pcm.iter().copied())
                .collect::<Vec<_>>();
            joined.as_slice()
        } else {
            pcm
        };
        // With a closed gate Live receives up to 320 ms of pre-roll. A long
        // stretch of digital silence shifts the first on-device window and
        // can change short homophones. Trim only silent packets, retaining
        // 50 ms ahead of even a very quiet initial consonant or negation.
        let pcm = if loud && self.cursor == 0 {
            let head = pcm.iter().position(|v| v.abs() > 0.001).unwrap_or(0);
            &pcm[head.saturating_sub(800)..]
        } else {
            pcm
        };
        if loud {
            let new_turn = self.last_at.is_none() || self.issued;
            if new_turn {
                if self.local_only {
                    self.echoes.clear();
                    self.local_only = false;
                }
                self.start = self.cursor;
                self.preview = None;
                self.primed = false;
                self.fragmented = false;
                self.issued = false;
            } else if self.padded {
                // The user continued after an acoustic gap. Live must join
                // the two pieces, even when the latter looks complete.
                self.fragmented = true;
            }
            self.last_at = Some(Instant::now());
            self.padded = false;
        }
        let quiet = silence.unwrap_or(self.last_at?.elapsed());
        if !self.padded && !self.fragmented && quiet < Duration::from_millis(1450) {
            // Normalize a quiet *accepted* utterance only for the local
            // recognizer. A louder packet drops gain immediately. Never
            // amplify the trigger signal, outgoing Live audio or silence.
            let peak = pcm.iter().fold(0f32, |m, v| m.max(v.abs()));
            self.gain = self.gain.min(if peak > 0.04 {
                1.
            } else {
                0.32 / peak.max(0.001)
            });
            let raised;
            let pcm = if self.gain > 1. {
                raised = pcm.iter().map(|v| v * self.gain).collect::<Vec<_>>();
                raised.as_slice()
            } else {
                pcm
            };
            if !engine.push(pcm) {
                self.engine = None;
                return None;
            }
            self.cursor += pcm.len() as i64;
            if loud {
                self.last_loud = self.cursor;
            }
            let endpoint = if silence.is_some() && (self.replayed || self.cursor > RATE * 4) {
                // Once replay is unavailable, don't finish the analyzer
                // during another short hesitation. Keep the full prefix.
                Duration::from_millis(320)
            } else {
                ENDPOINT
            };
            if quiet >= endpoint {
                if !engine.pad(RATE as u32) {
                    self.engine = None;
                    return None;
                }
                self.cursor += RATE;
                self.padded = true;
            }
        }
        let result = engine.take()?;
        self.observe(result, rt, alive);
        self.preview.as_ref().map(|p| p.text.as_str())
    }

    pub(crate) fn audio(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        alive: &Arc<AtomicBool>,
        pcm: &[f32],
        loud: bool,
        live: &str,
        active: bool,
    ) -> Option<LocalCommand> {
        self.feed(rt, alive, pcm, loud, None);
        self.engine.as_ref()?;
        let quiet = self.last_at?.elapsed();
        let candidate = self.preview.as_ref()?;
        if self.issued
            || self.fragmented
            || !self.padded
            || (!candidate.stable && !stop(&candidate.text))
            || candidate.since.elapsed() < QUIET_AFTER_WORD
            || candidate.end < self.last_loud
            || quiet > Duration::from_millis(1450)
            || self.last_loud - self.start < RATE / 10
        {
            return None;
        }
        let text = if let Some(start) = self.started.as_ref() {
            if !start.verified(rt) {
                return None;
            }
            start.suffix(&candidate.text)?.to_owned()
        } else {
            candidate.text.clone()
        };
        let alias = candidate.original.clone();
        let full = key(&candidate.text);
        let heard = key(live);
        if !heard.is_empty()
            && !leading_filler(&full).starts_with(leading_filler(&heard))
            && !compatible(&full, &heard)
            && !stop(&text)
            && !self.echo_prefix(live)
        {
            return None;
        }
        let scene = if (!safe_early(&text, active)
            || crate::native_action::reversible_navigation(&text))
            && !stop(&text)
        {
            if active {
                return None;
            }
            Some(crate::native_action::bind_navigation(rt, &text)?)
        } else {
            None
        };
        self.started = None;
        self.reset_decoder();
        if self.echoes.len() >= 4 {
            self.echoes.pop_front();
        }
        self.echoes.push_back(Echo {
            key: full,
            alias,
            at: Instant::now(),
        });
        Some(LocalCommand { text, scene })
    }
}

#[test]
fn unstable_transcripts_never_grant_typing_payment_or_ambiguous_actions() {
    for text in [
        "打开计算器",
        "暂停任务",
        "请用箭头指出红色方块的位置",
        "积分会过期吗",
        "帮我把红色方块圈出来",
        "设置在哪",
        "设置在哪儿 ？",
        "帮我查一下这个积分的有效期",
        "这些积分可以保留多久",
    ] {
        assert!(safe_early(text, false), "{text}");
    }
    for text in [
        "打开计算",
        "发送给小张",
        "打开计算器然后关掉",
        "点击确认按钮",
        "这个",
        "先不要打开计算器",
        "请用箭头",
        "先转账再打开计算器",
        "往下翻译也",
        "把密码输入这里",
        "请打开计算器，等等",
    ] {
        assert!(!safe_early(text, false), "{text}");
    }
    assert!(!safe_early("打开计算器", true));
    assert!(safe_early("暂停任务", true));
    assert!(compatible("用箭头指出方块的位置", "请用箭头指出方块"));
    assert!(!compatible("打开计算器", "别打开计算器"));
}

#[test]
fn only_a_verified_launch_can_be_removed_from_the_command() {
    assert_eq!(
        ordered("先打开计算器，然后打开日历"),
        Some(("先打开计算器", "打开日历"))
    );
    assert_eq!(
        ordered("请帮我打开备忘录再帮我查一下"),
        Some(("请帮我打开备忘录", "帮我查一下"))
    );
    assert_eq!(
        ordered("打开浏览器然后打开首页"),
        Some(("打开浏览器", "打开首页"))
    );
    for (s, tail) in [
        ("打开浏览器，帮我搜索今天的天气", "帮我搜索今天的天气"),
        ("打开浏览器随后查一下积分", "查一下积分"),
        ("打开浏览器，接下来，打开首页", "打开首页"),
        ("打开浏览器再搜一下", "搜一下"),
    ] {
        assert_eq!(ordered(s), Some(("打开浏览器", tail)), "{s}");
    }
    assert!(native_launch::same_target(
        "打开默认浏览器",
        "帮我把浏览器打开"
    ));
    assert!(!native_launch::same_target("打开默认浏览器", "打开计算器"));
    for s in [
        "先不要打开微信然后回去",
        "我要打开计算器吗然后呢",
        "点击购买然后确认",
        "打开计算器的网址然后保存",
        "打开浏览器，还是用计算器",
        "打开浏览器吗然后打开首页",
        "打开浏览器，的设置在哪里",
        "打开浏览器，",
        "打开计算器",
    ] {
        assert!(ordered(s).is_none(), "{s}");
    }
    let head = Started {
        head: "打开计算器".into(),
        before: 0,
    };
    assert_eq!(head.suffix("先打开计算器，然后别动"), Some("别动"));
    assert_eq!(head.suffix("打开日历然后做记录"), None);
    assert_eq!(head.suffix("不要打开计算器"), None);
}

#[test]
fn continuous_mandarin_requires_a_named_app_and_an_independent_followup() {
    for (phrase, head, tail) in [
        (
            "打开计算器帮我算一下321乘323",
            "打开计算器",
            "帮我算一下321乘323",
        ),
        (
            "先打开计算器，帮我算一下三加五",
            "先打开计算器",
            "帮我算一下三加五",
        ),
        (
            "打开谷歌浏览器搜索一下天气",
            "打开谷歌浏览器",
            "搜索一下天气",
        ),
        (
            "帮我打开Safari给我查一下今天的天气",
            "帮我打开Safari",
            "给我查一下今天的天气",
        ),
    ] {
        assert_eq!(ordered(phrase), Some((head, tail)));
        let started = Started {
            head: head.into(),
            before: 0,
        };
        assert_eq!(started.suffix(phrase), Some(tail));
    }
    for phrase in [
        "不要打开计算器帮我算一下123",
        "打开计算器的网址帮我算一下123",
        "打开浏览器搜索引擎的网址",
        "打开计算器帮我算一下",
        "打开备忘录帮我算一下三加五",
        "打开浏览器的设置搜一下天气",
        "能告诉我怎么打开计算器帮我算一下123",
    ] {
        assert!(ordered(phrase).is_none(), "{phrase}");
    }
}

#[test]
fn cloud_may_split_one_confirmation_across_a_long_word_gap() {
    let mut lead = Lead::start();
    lead.echoes.push_back(Echo {
        alias: None,
        key: key("请用箭头指出设置按钮的位置"),
        at: Instant::now(),
    });
    let part = "请用箭头指出设置按钮";
    assert!(lead.pending_echo(part));
    assert!(!lead.is_complete_echo(part));
    assert!(!lead.pending_echo("别点设置"));
    assert!(!lead.consume_echo("不要点击设置"));
    assert!(lead.consume_echo("请用箭头指出设置按钮的位置。"));
    assert!(!lead.consume_echo("请用箭头指出设置按钮的位置。"));
    assert!(same_action("点击设置", "点一下设置"));
    assert!(!same_action("点击帮助", "点一下设置"));
    assert!(!same_action("先别打开计算器", "打开计算器"));
}

#[test]
fn combined_live_confirmation_preserves_the_next_command_and_veto() {
    let mut lead = Lead::start();
    let known = |s: &str| Echo {
        alias: None,
        key: key(s),
        at: Instant::now(),
    };
    lead.echoes.push_back(known("请点击设置"));
    lead.echoes.push_back(known("点一下帮助"));
    assert_eq!(lead.remaining("点击设置点一下帮助。"), "");
    assert_eq!(lead.remaining("点击设置"), "点击设置");
    for (batch, rest) in [
        ("打开日历，然后不要打开计算器", "不要打开计算器"),
        ("打开日历别发", "别发"),
        ("打开日历。 暂停", "暂停"),
        ("打开日历的设置", "打开日历的设置"),
        ("别打开日历", "别打开日历"),
        ("打开日历？", ""),
        ("打开日历，打开日历", "打开日历"),
    ] {
        lead.echoes.clear();
        lead.echoes.push_back(known("打开日历"));
        assert_eq!(lead.remaining(batch), rest, "{batch}");
    }
}
