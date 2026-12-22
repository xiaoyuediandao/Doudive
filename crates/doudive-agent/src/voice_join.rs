//! Direct, instant concatenation of split utterances within a short pause
//! (~400ms). Trusts the primary ASR transcript directly without launching
//! multi-pass blind-listen LLM calls or rejecting on 1-char mismatch.
use super::*;

struct Segment {
    id: Option<String>,
    text: String,
    finalized: bool,
}

#[derive(Default)]
pub(super) struct Clauses {
    segments: Vec<Segment>,
    previous: Vec<i16>,
    overflow: bool,
}

const LIMIT: usize = 30 * 16_000;
/// Natural pause window (~850ms) for joining a single utterance split across
/// consecutive local VAD endpoints or server items while the user thinks.
pub(super) const PAUSE: Duration = Duration::from_millis(850);
const COMPLETE_PAUSE: Duration = Duration::from_millis(120);
const THINKING_PAUSE: Duration = Duration::from_millis(650);

fn has_unclosed_delimiters(text: &str) -> bool {
    let pairs = [
        ('“', '”'),
        ('「', '」'),
        ('『', '』'),
        ('（', '）'),
        ('(', ')'),
        ('[', ']'),
        ('【', '】'),
    ];
    for (open, close) in pairs {
        let mut depth: i32 = 0;
        for c in text.chars() {
            if c == open {
                depth += 1;
            } else if c == close && depth > 0 {
                depth -= 1;
            }
        }
        if depth > 0 {
            return true;
        }
    }
    text.chars().filter(|&c| c == '"').count() % 2 == 1
}

fn is_dangling_utterance(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || has_unclosed_delimiters(trimmed) {
        return true;
    }
    if trimmed.ends_with(['，', ',', '、', '；', ';', '…']) {
        return true;
    }
    let core = trimmed
        .trim_end_matches(['。', '！', '？', '!', '?', '.'])
        .trim();
    if core.is_empty() {
        return true;
    }
    let lower = core.to_ascii_lowercase();
    // Always-dangling connectors, prepositions, or intent openers.
    if [
        "然后", "并且", "而且", "如果", "接着", "或者", "以及", "但是", "不过", "因为", "所以",
        "还有", "帮我", "给我", "我想", "我要", "把", "先", "再", "在", "用", "从",
    ]
    .iter()
    .any(|w| lower.ends_with(w))
    {
        return true;
    }
    if ["and", "then", "or", "but", "if", "to", "for", "with"]
        .iter()
        .any(|w| lower == *w || lower.ends_with(&format!(" {w}")))
    {
        return true;
    }
    // Check the tail clause (after the last comma/separator) for bare fillers or
    // objectless verbs like "打开" / "帮我打开" / "再去" / "点", without falsely
    // flagging complete commands such as "把计算器打开" or "点旁边那个".
    let last_clause = lower
        .rsplit(['，', ',', '、', '；', ';', '。'])
        .next()
        .unwrap_or("")
        .trim();
    let mut stripped = last_clause;
    loop {
        let prev = stripped;
        for lead in [
            "麻烦你",
            "请你",
            "你先",
            "你帮我",
            "你给我",
            "帮我",
            "给我",
            "我想",
            "我要",
            "然后",
            "接着",
            "再",
            "先",
            "去",
            "请",
            "你",
            "呃",
            "嗯",
            "啊",
        ] {
            stripped = stripped.strip_prefix(lead).unwrap_or(stripped).trim_start();
        }
        if stripped == prev {
            break;
        }
    }
    matches!(
        stripped,
        "" | "那个"
            | "就是"
            | "打开"
            | "点"
            | "点击"
            | "点开"
            | "去"
            | "搜"
            | "搜索"
            | "搜一下"
            | "查找"
            | "查一下"
            | "找一下"
            | "输入"
            | "填写"
            | "切到"
            | "切换到"
            | "换到"
            | "open"
            | "click"
            | "search"
    )
}

/// Adaptive clause-join wait budget:
/// - Complete standalone command/question -> 120ms budget
/// - Dangling/incomplete utterance -> 650ms thinking budget
///
/// Subtracts already-elapsed silence (`since_speech_end`) so fast ASR/VAD
/// completions dispatch immediately with zero redundant delay.
pub(in crate::orchestrator) fn adaptive_pause(text: &str, since_speech_end: Duration) -> Duration {
    let budget = if is_dangling_utterance(text) {
        THINKING_PAUSE
    } else {
        COMPLETE_PAUSE
    };
    budget.saturating_sub(since_speech_end)
}

fn ends_with_sep(s: &str) -> bool {
    s.ends_with([
        '，', '。', '！', '？', '、', '；', ',', '.', '!', '?', ';', ' ',
    ])
}

fn starts_with_sep(s: &str) -> bool {
    s.starts_with([
        '，', '。', '！', '？', '、', '；', ',', '.', '!', '?', ';', ' ',
    ])
}

fn append_clause(out: &mut String, next: &str) {
    let next = next.trim();
    if next.is_empty() {
        return;
    }
    if out.is_empty() {
        out.push_str(next);
        return;
    }
    let out_norm = tail::plain(out);
    let next_norm = tail::plain(next);
    if next_norm.is_empty() || next_norm == out_norm || out_norm.ends_with(&next_norm) {
        return;
    }
    if !out_norm.is_empty() && next_norm.starts_with(&out_norm) {
        out.clear();
        out.push_str(next);
        return;
    }
    if research::site_clause(next) {
        if let Some(head) = research::browser_launch(out) {
            let clean = head.to_owned();
            out.clear();
            out.push_str(&clean);
            out.push_str("，然后");
            out.push_str(next);
            return;
        }
    }
    if !ends_with_sep(out) && !starts_with_sep(next) {
        let ascii_boundary = out
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric())
            && next
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        out.push(if ascii_boundary { ' ' } else { '，' });
    }
    out.push_str(next);
}

impl Clauses {
    pub(super) fn needed(&self) -> bool {
        !self.segments.is_empty()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn boundary(&mut self, caption: &str, id: Option<&str>, finalized: bool) {
        let text = caption.trim();
        let id = id.filter(|s| !s.is_empty()).map(str::to_owned);
        if text.is_empty() && id.is_none() {
            return;
        }
        if self.segments.len() >= 16 {
            return;
        }
        self.segments.push(Segment {
            id,
            text: text.chars().take(1024).collect(),
            finalized,
        });
    }

    pub(super) fn late_final(&mut self, id: &str, text: &str) -> bool {
        let trimmed = text.trim();
        if id.is_empty() || trimmed.is_empty() {
            return false;
        }
        let Some(item) = self
            .segments
            .iter_mut()
            .find(|s| !s.finalized && s.id.as_deref() == Some(id))
        else {
            return false;
        };
        item.text = trimmed.chars().take(1024).collect();
        item.finalized = true;
        true
    }

    /// Retain an adjacent unresolved segment when speech resumes within the
    /// short pause window (~400ms) so multi-part sentences merge seamlessly.
    pub(super) fn resume(
        &mut self,
        elapsed: Option<Duration>,
        caption: &str,
        id: Option<&str>,
        finalized: bool,
        signal: bool,
        recording: &mut Option<(Vec<i16>, u64)>,
    ) -> bool {
        let eligible = elapsed.is_some_and(|d| d <= PAUSE)
            && (self.needed() || !caption.trim().is_empty() || (signal && recording.is_some()));
        if !eligible {
            self.clear();
            return false;
        }
        self.boundary(caption, id, finalized);
        if let Some((pcm, _)) = recording.take() {
            if self.previous.len().saturating_add(pcm.len()) > LIMIT {
                self.overflow = true;
            } else {
                self.previous.extend(pcm);
            }
        }
        true
    }

    pub(super) fn join(&self, tail: &str) -> String {
        let mut out = String::new();
        for piece in self
            .segments
            .iter()
            .map(|s| s.text.as_str())
            .chain(std::iter::once(tail))
        {
            append_clause(&mut out, piece);
        }
        out
    }

    pub(super) fn total_chars(&self, current: &str) -> usize {
        recognized_chars(&self.join(current))
    }

    /// Combine original PCM samples in order for downstream execution if available.
    pub(super) fn take_audio(
        &mut self,
        recording: &mut Option<(Vec<i16>, u64)>,
    ) -> Option<(Vec<i16>, u64)> {
        let mut older = std::mem::take(self);
        let current = recording.take();
        if older.overflow {
            return current;
        }
        match (older.previous.is_empty(), current) {
            (true, current) => current,
            (false, None) => {
                let ms = older.previous.len() as u64 / 16;
                Some((older.previous, ms))
            }
            (false, Some((pcm, _))) => {
                if older.previous.len().saturating_add(pcm.len()) <= LIMIT {
                    older.previous.extend(pcm);
                }
                let ms = older.previous.len() as u64 / 16;
                Some((older.previous, ms))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_utterances_merge_cleanly_without_blind_listen_rejection() {
        let mut clauses = Clauses::default();
        clauses.boundary("打开 Safari", Some("item-1"), true);
        assert!(clauses.needed());
        assert_eq!(
            clauses.join("然后查一下火山引擎官网"),
            "打开 Safari，然后查一下火山引擎官网"
        );
        assert_eq!(
            clauses.total_chars("然后查一下火山引擎官网"),
            recognized_chars("打开 Safari，然后查一下火山引擎官网")
        );
    }

    #[test]
    fn rolling_prefix_caption_deduplicates_without_repeating() {
        let mut clauses = Clauses::default();
        clauses.boundary("打开日历", Some("item-1"), false);
        assert_eq!(
            clauses.join("打开日历，查看明天的会议"),
            "打开日历，查看明天的会议"
        );
    }

    #[test]
    fn late_final_updates_earlier_segment_in_place() {
        let mut clauses = Clauses::default();
        clauses.boundary("打开", Some("item-1"), false);
        assert!(clauses.late_final("item-1", "打开备忘录。"));
        assert!(!clauses.late_final("item-1", "不会二次覆盖"));
        assert_eq!(clauses.join("新建一条笔记"), "打开备忘录。新建一条笔记");
    }

    #[test]
    fn short_pause_resumes_and_merges_audio_while_long_pause_resets() {
        let mut clauses = Clauses::default();
        let mut rec1 = Some((vec![10i16; 1600], 100));
        assert!(clauses.resume(
            Some(Duration::from_millis(380)),
            "打开计算器",
            Some("a"),
            true,
            true,
            &mut rec1,
        ));
        assert!(rec1.is_none());
        assert_eq!(
            clauses.join("算一下 45 乘以 12"),
            "打开计算器，算一下 45 乘以 12"
        );
        let mut rec2 = Some((vec![20i16; 3200], 200));
        let (pcm, ms) = clauses.take_audio(&mut rec2).unwrap();
        assert_eq!(pcm.len(), 4800);
        assert_eq!(ms, 300);

        // Long pause starts a fresh turn instead of merging unrelated speech.
        let mut clauses = Clauses::default();
        let mut rec = Some((vec![1i16; 1600], 100));
        assert!(!clauses.resume(
            Some(Duration::from_millis(1100)),
            "打开计算器",
            Some("a"),
            true,
            true,
            &mut rec,
        ));
        assert!(!clauses.needed());
    }

    #[test]
    fn english_clauses_join_with_space() {
        let mut clauses = Clauses::default();
        clauses.boundary("Open Safari", Some("e1"), true);
        assert_eq!(
            clauses.join("then search news"),
            "Open Safari then search news"
        );
    }

    #[test]
    fn adaptive_pause_fast_tracks_complete_commands_and_waits_for_dangling_clauses() {
        for complete in [
            "往下滑",
            "打开计算器",
            "把计算器打开",
            "点一下设置",
            "把刚才那条点开",
            "点旁边那个",
            "帮我看看这个新闻讲了什么",
            "这是干嘛的？",
            "Open Safari",
        ] {
            assert_eq!(
                adaptive_pause(complete, Duration::ZERO),
                Duration::from_millis(120),
                "{complete}"
            );
            assert_eq!(
                adaptive_pause(complete, Duration::from_millis(80)),
                Duration::from_millis(40),
                "{complete}"
            );
            assert_eq!(
                adaptive_pause(complete, Duration::from_millis(180)),
                Duration::ZERO,
                "{complete}"
            );
        }

        for dangling in [
            "",
            "打开",
            "帮我打开",
            "打开 Safari，然后",
            "打开浏览器，再点",
            "帮我把",
            "我想去",
            "那个",
            "如果",
            "输入“你好",
            "帮我查一下，",
            "Open Safari and",
        ] {
            assert_eq!(
                adaptive_pause(dangling, Duration::ZERO),
                Duration::from_millis(650),
                "{dangling}"
            );
            assert_eq!(
                adaptive_pause(dangling, Duration::from_millis(200)),
                Duration::from_millis(450),
                "{dangling}"
            );
            assert_eq!(
                adaptive_pause(dangling, Duration::from_millis(700)),
                Duration::ZERO,
                "{dangling}"
            );
        }
    }
}
