//! The local utterance owns its audio. Server input items are evidence
//! about it, not individual commands. Only whole-audio readings are ever
//! eligible for dispatch. Late finals cannot re-arm old tool predictions.
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Verified(String),
    Check(String),
    Withdrawn,
    Unclear,
}

struct Fragment {
    id: Option<String>,
    text: String,
    finalized: bool,
    // Only a local endpoint lacking text constitutes an acoustic gap.
    // An empty service item during one continuous recording does not.
    uncovered: bool,
}

#[derive(Default)]
pub(super) struct Clauses {
    fragments: Vec<Fragment>,
    previous: Vec<i16>,
    overflow: bool,
    reviewing: tokio::task::JoinSet<Option<(String, String)>>,
    submitted: bool,
    dispute: Option<(String, String)>,
    missing: bool,
}

const LIMIT: usize = 20 * 16_000;
const PAUSE: Duration = Duration::from_millis(1150);
const LONG_RECORDING: usize = 10 * 16_000;

/// Both readers receive only this recording. Start them together and
/// retire both futures on any superseding utterance. A stalled reader
/// can never promote the other one's transcript to a command.
async fn read_whole(
    client: &ResponsesClient,
    settings: &Settings,
    wav: &[u8],
    aac: Option<&[u8]>,
    probe: &voice_report::Probe,
) -> Result<(String, String)> {
    let listen = |index: u8| async move {
        let model = if index == 0 {
            settings.model_for_audio_review()
        } else {
            settings.model_for_audio_turn()
        };
        let start = Instant::now();
        let result = client
            .verify_long_recording(settings, model, wav, aac)
            .await;
        measure!(
            probe,
            "whole_reader",
            index = index,
            elapsed_ms = start.elapsed().as_millis(),
            compact = aac.is_some(),
            chars = result.as_ref().map_or(0, |s| recognized_chars(s)),
            ok = result.is_ok(),
            timeout = result
                .as_ref()
                .is_err_and(|e| ResponsesClient::audio_failure(e) == "timeout")
        );
        let heard = result?;
        if focus::private_call(&heard) {
            bridge::request_stop();
            anyhow::bail!("麦克风已关");
        }
        ensure!(recognized_chars(&heard) > 0, "未核实原声");
        Ok(heard)
    };
    tokio::try_join!(listen(0), listen(1))
}

fn key(s: &str) -> String {
    tail::plain(s)
        .chars()
        .filter(|c| !matches!(c, ',' | ';' | '!' | '？' | '?'))
        .collect::<String>()
        .to_ascii_lowercase()
}

// If a new server item starts mid-word it can disagree at its *left*
// edge. This alignment only permits another audio-only measurement. It
// cannot repair any text, introduce a target or confer permission.
fn clipped_edge(whole: &str, part: &str) -> bool {
    if !focus::plain_request(part)
        || !brain::positive(part)
        || !brain::positive(whole)
        || grounding::entry_requested(whole)
        || whole.contains(['“', '「', '"', '\'', '《', '@', '/'])
        || [
            "停止", "暂停", "改成", "改为", "取消", "修改", "先", "只", "仅", "无需", "撤回", "免",
        ]
        .iter()
        .any(|s| part.contains(s))
    {
        return false;
    }
    let text = key(whole);
    let end = key(part);
    let Some(first) = end.chars().next() else {
        return false;
    };
    let common = &end[first.len_utf8()..];
    let Some(prefix) = text.strip_suffix(common) else {
        return false;
    };
    common.chars().count() >= 6
        && neutral_edge(first)
        && prefix
            .chars()
            .last()
            .is_some_and(|c| c != first && neutral_edge(c))
}

fn neutral_edge(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
        && !"一二三四五六七八九十零两亿千万百第不别勿没停否撤跳拒删发转买付仅只无禁".contains(c)
}

fn corroborated(whole: &str, part: &str, a: &str, b: &str) -> bool {
    let isolated = key(a);
    clipped_edge(whole, part)
        && isolated == key(b)
        && isolated.chars().count() >= key(part).chars().count() + 2
        && key(whole).ends_with(&isolated)
        && !brain::sensitive(a)
        && !focus::private_call(a)
}

fn restricted(text: &str) -> bool {
    let compact = key(text);
    brain::sensitive(text)
        || focus::private_call(text)
        || [
            "付款",
            "支付",
            "提交",
            "授权",
            "购买",
            "删除",
            "发送",
            "下单",
            "密码",
            "转账",
            "确认订单",
            "submit",
            "payment",
            "password",
            "purchase",
            "delete",
            "send",
        ]
        .iter()
        .any(|s| compact.contains(s))
}

fn complete(text: &str) -> bool {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}')
    };
    text.chars().count() <= 256
        && !text.chars().any(hidden)
        && focus::plain_request(text)
        && !restricted(text)
        && !unfinished_clause(text)
        && (4..=220).contains(&recognized_chars(text))
}

fn same_public_plan(a: &str, b: &str) -> bool {
    brain::Plan::catalog(a).is_some_and(|plan| brain::Plan::catalog(b) == Some(plan))
}

fn canonical(text: &str, public: bool) -> String {
    if public {
        // Only inside a fully parsed plan with equal operands. This has
        // no bearing on entered text, a number or an arbitrary command.
        key(text)
            .replace("它们", "他们")
            .replace("她们", "他们")
            .replace(['啊', '呃', '额', '嗯'], "")
    } else {
        key(text)
    }
}

fn agrees(a: &str, b: &str, public: bool) -> bool {
    // Collapsing case and spaces can turn two different literals into
    // the same request. Never do that for dictation or quoted content.
    if [a, b].iter().any(|s| {
        grounding::entry_requested(s)
            || s.contains(['“', '「', '"', '/', '@'])
            || s.chars().any(|c| c.is_ascii_digit())
    }) && a.trim().trim_end_matches('。') != b.trim().trim_end_matches('。')
    {
        return false;
    }
    canonical(a, public) == canonical(b, public)
}

fn aligned(anchors: &[String], a: &str, public: bool) -> bool {
    let canonical = |s: &str| canonical(s, public);
    let text = canonical(a);
    let Some(head) = anchors.first().map(|s| canonical(s)) else {
        return false;
    };
    if head.is_empty() || !text.starts_with(&head) {
        return false;
    }
    let mut position = 0;
    for anchor in anchors {
        let anchor = canonical(anchor);
        if text.starts_with(&anchor) {
            position = position.max(anchor.len());
            continue;
        }
        // A rolling caption can repeat the entire confirmed prefix and
        // end on the first sound of a new word. Only the last syllable
        // after an already aligned prefix can be provisional here.
        // Both full readers must still agree on exactly the same plan.
        if public && position > 0 && anchor.starts_with(&text[..position]) {
            if let Some((end, last)) = anchor.char_indices().next_back() {
                if end > position && neutral_edge(last) && text.starts_with(&anchor[..end]) {
                    position = end;
                    continue;
                }
            }
        }
        let Some(offset) = text[position..].find(&anchor) else {
            return false;
        };
        position += offset + anchor.len();
    }
    true
}

struct Agreement {
    same: bool,
    head: bool,
    end: bool,
}

impl Agreement {
    fn read(anchors: &[String], tail: &str, a: &str, b: &str, public: bool) -> Self {
        let same = agrees(a, b, public);
        let head = same
            && complete(a)
            && complete(b)
            && recognized_chars(a) >= 6
            && aligned(anchors, a, public);
        // The final cloud item may repeat the whole prefix. A detached
        // substring in the middle cannot certify a changed final clause.
        let last = canonical(tail, public);
        let end = head && !last.is_empty() && canonical(a, public).ends_with(&last);
        Self { same, head, end }
    }
}

// This can only discard a pending goal. No execution, mic or task
// authority is granted by the inferred boundary of a clipped control.
fn withdrawn(a: &str, b: &str, tail: &str) -> bool {
    if tail.trim().is_empty()
        || [a, b, tail]
            .iter()
            .any(|s| s.contains(['?', '？', '“', '「', '"', '\'']) || grounding::entry_requested(s))
    {
        return false;
    }
    let last = key(tail);
    let first = a.trim_end_matches(['。', '.', '!', '！', ' ']);
    let other = b.trim_end_matches(['。', '.', '!', '！', ' ']);
    if last.is_empty() || !key(first).ends_with(&last) {
        return false;
    }
    first.char_indices().rev().take(24).any(|(at, _)| {
        let (lead, control) = first.split_at(at);
        let Some(another) = other.strip_suffix(control) else {
            return false;
        };
        // Don't split an English word such as "nonstop". A clipped
        // suffix alone may only veto an action with two whole readings.
        if control.starts_with(|c: char| c.is_ascii_alphabetic())
            && [lead, another]
                .iter()
                .any(|s| s.ends_with(|c: char| c.is_ascii_alphanumeric()))
        {
            return false;
        }
        let whole = key(control);
        (whole == last || (recognized_chars(&last) >= 3 && whole.ends_with(&last)))
            && matches!(
                focus::session_control(control, false),
                Some(focus::SessionControl::Stop | focus::SessionControl::Pause)
            )
            && recognized_chars(lead) >= 4
            && recognized_chars(another) >= 4
            && brain::positive(lead)
            && brain::positive(another)
    })
}

fn promptable(a: &str, b: &str, anchors: &[String], tail: &str) -> bool {
    // Neither a stand-alone suffix nor the first part on its own is a
    // replacement for all the user's speech. A replayed rolling caption
    // can, however, already contain the whole utterance.
    if let Some(head) = anchors.first() {
        let last = key(tail);
        if [a, b].iter().any(|s| {
            let utterance = key(s);
            (utterance == last && !utterance.starts_with(head))
                || (utterance == *head && !utterance.contains(&last))
        }) {
            return false;
        }
    }
    [a, b].iter().all(|s| {
        complete(s)
            && brain::positive(s.trim_end_matches(['?', '？']))
            && !grounding::entry_requested(s)
            && !s.contains(['“', '「', '"', '\'', '@', '/'])
    }) && anchors
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(tail))
        .all(|s| {
            !restricted(s)
                && brain::positive(s.trim_end_matches(['?', '？']))
                && !grounding::entry_requested(s)
        })
}

impl Clauses {
    // Some providers move a growing hypothesis to new item IDs. Walk
    // backwards from each final so only a contiguous, lossless chain of
    // interim prefixes can share one anchor. Keep the original entries
    // intact for late corrections and never bridge acoustic gaps.
    fn anchors(&self, public: bool) -> Vec<String> {
        let mut anchors = Vec::with_capacity(self.fragments.len());
        let mut next: Option<&str> = None;
        for f in self.fragments.iter().rev() {
            let bound = public && f.id.is_some() && !f.uncovered && !f.text.is_empty();
            let covered = bound
                && !f.finalized
                && recognized_chars(&f.text) >= 4
                && next.is_some_and(|later| later.starts_with(&f.text));
            next = (bound && (f.finalized || covered)).then_some(f.text.as_str());
            if !covered && !f.text.is_empty() {
                anchors.push(f.text.clone());
            }
        }
        anchors.reverse();
        anchors
    }
    pub(super) fn needed(&self) -> bool {
        self.missing || self.overflow || !self.fragments.is_empty()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn boundary(&mut self, caption: &str, id: Option<&str>, finalized: bool) {
        self.remember(caption, id, finalized, false);
    }

    fn remember(&mut self, caption: &str, id: Option<&str>, finalized: bool, uncovered: bool) {
        let part = key(caption);
        let id = id.filter(|s| !s.is_empty());
        if !uncovered && part.is_empty() && id.is_none() {
            return;
        }
        if self.fragments.len() >= 8 || part.chars().count() > 220 {
            self.overflow = true;
            return;
        }
        self.fragments.push(Fragment {
            id: id.map(str::to_owned),
            text: part,
            finalized,
            uncovered,
        });
    }

    fn has_gap(&self) -> bool {
        if self.missing {
            return true;
        }
        self.fragments.iter().enumerate().any(|(at, f)| {
            if !f.uncovered {
                return false;
            }
            // If there was an ID, only the final for that ID can fill
            // the gap. Without one, a rolling final must cover the
            // preceding prefix and extend into this additional clause.
            let Some(previous) = at.checked_sub(1).and_then(|i| self.fragments.get(i)) else {
                return true;
            };
            let Some(next) = self.fragments.get(at + 1) else {
                return true;
            };
            f.id.is_some()
                || !next.finalized
                || previous.text.is_empty()
                || !next
                    .text
                    .strip_prefix(&previous.text)
                    .is_some_and(|extra| recognized_chars(extra) >= 3)
        })
    }

    pub(super) fn late_final(&mut self, id: &str, text: &str) -> bool {
        let Some(item) = self
            .fragments
            .iter_mut()
            .find(|f| !f.finalized && f.id.as_deref() == Some(id))
        else {
            return false;
        };
        let full = key(text);
        if full.is_empty() {
            return false;
        }
        if full.chars().count() > 220 {
            self.overflow = true;
            return false;
        }
        // A correction can invalidate an interim hypothesis. Retain
        // conflicting evidence for a user decision, never silently drop
        // a condition or a negation from a prior fragment.
        if !full.starts_with(&item.text) && !item.text.is_empty() {
            item.finalized = true;
            self.boundary(text, Some(id), true);
        } else {
            item.text = full;
            item.finalized = true;
            item.uncovered = false;
        }
        true
    }

    pub(super) fn no_transcript(&mut self) {
        self.missing = true;
    }

    pub(super) fn missing_final(&self) -> bool {
        self.missing
    }

    /// A new local onset may retain only an adjacent, unresolved idle
    /// turn. The audio pipeline drains pre-roll, so there is no overlap.
    pub(super) fn resume(
        &mut self,
        elapsed: Option<Duration>,
        caption: &str,
        id: Option<&str>,
        finalized: bool,
        signal: bool,
        recording: &mut Option<(Vec<i16>, u64)>,
    ) -> bool {
        // The microphone can start again before the missing-ASR timer.
        // Do not make retention depend on whether the service has begun
        // transcribing. Unknown prefixes require explicit confirmation.
        let untranscribed = signal && caption.trim().is_empty();
        let eligible = elapsed.is_some_and(|d| d <= PAUSE)
            && recording.is_some()
            && (self.needed()
                || untranscribed
                || recognized_chars(caption) >= 6
                || streaming::can_continue(caption)
                || unfinished_clause(caption)
                || research::browser_lead(caption));
        if !eligible {
            self.clear();
            return false;
        }
        self.remember(caption, id, finalized, untranscribed);
        let (pcm, _) = recording.take().unwrap();
        if self.previous.len() + pcm.len() > LIMIT {
            self.overflow = true;
        } else {
            self.previous.extend(pcm);
        }
        self.reviewing = Default::default();
        self.submitted = false;
        self.dispute = None;
        true
    }

    /// Both local utterances were independently streamed. Keep the
    /// original samples in order for any later field/coverage check.
    pub(super) fn take_audio(
        &mut self,
        recording: &mut Option<(Vec<i16>, u64)>,
    ) -> Option<(Vec<i16>, u64)> {
        let mut older = std::mem::take(self);
        let (pcm, ms) = recording.take()?;
        if older.overflow {
            return None;
        }
        if older.previous.is_empty() {
            return Some((pcm, ms));
        }
        older.previous.extend(pcm);
        let duration = older.previous.len() as u64 / 16;
        Some((older.previous, duration))
    }

    pub(super) fn start(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        recording: &Option<(Vec<i16>, u64)>,
        stamp: focus::Stamp,
        active: &Arc<AtomicBool>,
    ) {
        if self.submitted {
            return;
        }
        self.submitted = true;
        let Some((samples, _)) = recording else {
            return;
        };
        let settings = rt.settings.read().clone();
        let client = rt.ark.read().clone();
        if self.overflow
            || samples.is_empty()
            || self.previous.len() + samples.len() > LIMIT
            || rt.api_key.read().0.is_empty()
            || settings.require_wake_word
            || settings.operating_mode != OperatingMode::Live
            || settings.capture_strategy == CaptureStrategy::ImageOnly
            || !client.accepts_compact_review(&settings)
            || stamp.occupied
            || stamp.paused
            || settings.model_for_audio_review() == settings.model_for_audio_turn()
        {
            return;
        }
        let dispute = self.dispute.clone();
        let mut pcm = if dispute.is_some() {
            Vec::new()
        } else {
            self.previous.clone()
        };
        pcm.extend(samples);
        measure!(
            rt.diagnostic(),
            "split_review",
            parts = if dispute.is_some() {
                1
            } else {
                self.fragments.len() + 1
            },
            duration_ms = pcm.len() / 16
        );
        bridge::voice_stage(bridge::VoiceStage::Checking);
        bridge::append_log(if self.has_gap() {
            "收到了人声，实时字幕未到，正在核对完整语音"
        } else if dispute.is_some() {
            "分段字幕有出入，正在单独复听最后一段"
        } else {
            "检测到停顿或分段，正在核对整句原声"
        });
        let runtime = rt.clone();
        let active = active.clone();
        let probe = rt.diagnostic();
        // A disputed suffix stays lossless. Never substitute the encoded
        // data for the original samples retained by the execution path.
        let long = dispute.is_none() && pcm.len() >= LONG_RECORDING;

        self.reviewing.spawn(async move {
            let valid = || {
                active.load(Ordering::Acquire)
                    && runtime.stamp() == stamp
                    && {
                        let now = runtime.settings.read();
                        !now.require_wake_word
                            && now.operating_mode == OperatingMode::Live
                            && now.capture_strategy != CaptureStrategy::ImageOnly
                    }
                    && client
                        .credential_epoch()
                        .ptr_eq(&runtime.ark.read().credential_epoch())
            };
            if !valid() {
                return None;
            }
            let (wav, aac) = tokio::task::spawn_blocking(move || encode_review(pcm, long))
                .await
                .ok()?;
            if !valid() {
                return None;
            }
            if long {
                let pair = read_whole(&client, &settings, &wav, aac.as_deref(), &probe)
                    .await
                    .ok()?;
                return valid().then_some(pair);
            }
            let (a, b) = coverage::opinions(
                &client,
                &settings,
                &wav,
                None,
                |_| false,
                std::future::pending(),
            )
            .await
            .ok()?;
            let b = b?;
            valid().then_some((a, b))
        });
    }

    /// Resolve at consumption time: a finalized caption can arrive while
    /// either blind reader is running. It may only strengthen the evidence
    /// for this still unclaimed utterance.
    fn resolve(
        &mut self,
        tail: &str,
        readings: Option<(String, String)>,
        probe: &voice_report::Probe,
    ) -> Option<Decision> {
        let Some((a, b)) = readings else {
            measure!(
                probe,
                "speech_evidence",
                mode = 0,
                first = 0,
                second = 0,
                same = false,
                head = false,
                end = false,
                finals = 0
            );
            return Some(Decision::Unclear);
        };
        if let Some((whole, part)) = self.dispute.take() {
            let public = brain::Plan::catalog(&whole).is_some();
            let anchors = self.anchors(public);
            let ok = !self.has_gap()
                && part == key(tail)
                && Agreement::read(&anchors, "", &whole, &whole, public).head
                && corroborated(&whole, &part, &a, &b);
            measure!(
                probe,
                "split_boundary",
                ok = ok,
                chars = recognized_chars(&a)
            );
            return Some(if ok {
                Decision::Verified(whole)
            } else if promptable(&whole, &whole, &anchors, tail) {
                Decision::Check(whole)
            } else {
                Decision::Unclear
            });
        }
        if !self.previous.is_empty() && withdrawn(&a, &b, tail) {
            return Some(Decision::Withdrawn);
        }
        let public = same_public_plan(&a, &b);
        let anchors = self.anchors(public);
        let Agreement { same, head, end } = Agreement::read(&anchors, tail, &a, &b, public);
        let finals = self.fragments.iter().filter(|f| f.finalized).count();
        let covered = self.fragments.iter().filter(|f| !f.text.is_empty()).count() - anchors.len();
        let missing = self.has_gap();
        let mode = if missing { 2 } else { 1 };
        measure!(
            probe,
            "speech_evidence",
            mode = mode,
            first = recognized_chars(&a),
            second = recognized_chars(&b),
            same = same,
            head = head,
            end = end,
            covered = covered,
            finals = finals
        );
        if !missing && head && end && !anchors.is_empty() {
            return Some(Decision::Verified(a));
        }
        if !missing && head && !self.previous.is_empty() && clipped_edge(&a, tail) {
            self.dispute = Some((a, key(tail)));
            self.submitted = false;
            return None;
        }
        if self.missing
            && self.previous.is_empty()
            && anchors.is_empty()
            && tail.is_empty()
            && short::agreed(&a, Some(&b))
        {
            return Some(Decision::Verified(a));
        }
        // At least two independent readings must support a candidate.
        // A fresh click can allow that exact request, never a tool or a
        // half-caption. One reader alone must not solicit a new action.
        let choice = if same {
            Some(a.as_str())
        } else if finals > 0 && !key(tail).is_empty() {
            let matches = |goal: &str| key(goal) == format!("{}{}", anchors.concat(), key(tail));
            [a.as_str(), b.as_str()].into_iter().find(|s| matches(s))
        } else {
            None
        };
        Some(match choice {
            Some(goal) if promptable(&a, &b, &anchors, tail) => Decision::Check(goal.to_owned()),
            _ => Decision::Unclear,
        })
    }

    pub(super) fn poll(
        &mut self,
        tail: &str,
        recording: &mut Option<(Vec<i16>, u64)>,
        probe: &voice_report::Probe,
    ) -> Option<Decision> {
        if !self.submitted {
            return None;
        }
        let heard = if self.reviewing.is_empty() {
            None
        } else {
            self.reviewing.try_join_next()?.ok().flatten()
        };
        let verified = self.resolve(tail, heard, probe)?;
        if let Some((audio, ms)) = recording {
            if matches!(verified, Decision::Check(_) | Decision::Verified(_))
                && !self.previous.is_empty()
            {
                self.previous.append(audio);
                *audio = std::mem::take(&mut self.previous);
                *ms = audio.len() as u64 / 16;
            }
        }
        self.clear();
        Some(verified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirms(anchors: &[String], tail: &str, a: &str, b: &str) -> bool {
        let result = Agreement::read(anchors, tail, a, b, same_public_plan(a, b));
        result.head && (tail.is_empty() || result.end)
    }

    #[test]
    fn an_explicit_last_control_retires_the_pending_goal_even_if_the_caption_was_clipped() {
        let mut input = Clauses {
            previous: vec![1; 8000],
            ..Default::default()
        };
        input.boundary("先打开电脑上的日历", Some("one"), true);
        for (control, tail) in [
            ("取消当前任务", "当前任务"),
            ("暂停任务", "暂停任务。"),
            ("停下来", "停下来"),
        ] {
            let whole = format!("先打开电脑上的日历{control}");
            let heard = Some((whole.clone(), whole.clone()));
            assert_eq!(
                input.resolve(tail, heard, &Default::default()),
                Some(Decision::Withdrawn)
            );
        }
        for t in [
            "先打开电脑上的日历不要取消当前任务",
            "在文本框里输入“取消当前任务”",
            "先打开电脑上的日历取消当前任务吗",
            "先打开电脑上的日历取消当前任务？",
        ] {
            assert!(!withdrawn(t, t, "当前任务"), "{t}");
        }
        let first = "先打开电脑上的日历取消当前任务";
        assert!(!withdrawn(
            first,
            "先打开电脑上的日历继续当前任务",
            "当前任务"
        ));
        assert!(!withdrawn(first, first, "任务"));
        assert!(!withdrawn(first, first, "打开备忘录"));
        assert!(!withdrawn("search nonstop", "search nonstop", "stop"));
        assert!(withdrawn("start maps stop", "start maps stop", "stop"));
    }

    #[test]
    fn a_repeated_intermediate_hypothesis_needs_a_confirmed_copy() {
        let mut input = Clauses::default();
        let part = "查一下各自的新模型";
        input.boundary("打开两个网站", Some("a"), true);
        input.boundary(part, Some("b"), false);
        input.boundary(part, Some("c"), true);
        assert_eq!(input.anchors(true), ["打开两个网站", part]);
        assert_eq!(input.anchors(false).len(), 3);
        assert_eq!(input.fragments.len(), 3);
        input.fragments[1].finalized = true;
        assert_eq!(input.anchors(true).len(), 3);
        input.fragments[1].finalized = false;
        input.fragments[1].uncovered = true;
        assert_eq!(input.anchors(true).len(), 3);
        input.fragments[1].uncovered = false;
        assert!(input.late_final("b", "不要查一下各自的新模型"));
        assert!(input.anchors(true).iter().any(|s| s.starts_with("不要")));
    }

    #[test]
    fn growing_interims_are_covered_only_by_an_unbroken_verbatim_final() {
        let mut p = Clauses::default();
        p.boundary("请比较", Some("first"), true);
        p.boundary("腾讯云和", Some("part1"), false);
        p.boundary("腾讯云和阿里", Some("part2"), false);
        p.boundary("腾讯云和阿里最新", Some("final"), true);
        let full = "请比较腾讯云和阿里最新上架了哪些模型";
        let tail = "上架了哪些模型";
        let pair = || Some((full.to_owned(), full.to_owned()));
        assert!(same_public_plan(full, full));
        assert_eq!(p.anchors(true), ["请比较", "腾讯云和阿里最新"]);
        assert_eq!(p.anchors(false).len(), 4);
        assert_eq!(
            p.resolve(tail, pair(), &Default::default()),
            Some(Decision::Verified(full.to_owned()))
        );
        assert_eq!(p.fragments.len(), 4);
        p.fragments[3].finalized = false;
        assert_eq!(p.anchors(true).len(), 4);
        p.fragments[3].finalized = true;
        p.fragments[2].id = None;
        assert_eq!(p.anchors(true).len(), 4);
        p.fragments[2].id = Some("part2".into());
        p.fragments[2].uncovered = true;
        assert_eq!(p.anchors(true).len(), 4);
        p.fragments[2].uncovered = false;
        assert!(p.late_final("part1", "腾讯云和阿里都不要"));
        assert!(!matches!(
            p.resolve(tail, pair(), &Default::default()),
            Some(Decision::Verified(_))
        ));
    }

    #[test]
    fn extensions_cannot_hide_a_conflicting_clause_or_a_quantity() {
        let whole = "请比较腾讯云和阿里最新上架了哪些模型";
        for extra in [
            "不",
            "别",
            "没",
            "只",
            "仅",
            "一",
            "两",
            "3",
            "不要打开",
            "还要比较其他公司",
        ] {
            let mut p = Clauses::default();
            p.boundary("请比较", Some("a"), true);
            p.boundary("请比较腾讯云", Some("b"), false);
            p.boundary(&format!("请比较腾讯云{extra}"), Some("c"), true);
            let anchors = p.anchors(true);
            assert_eq!(anchors.len(), 2);
            assert!(anchors[1].ends_with(extra));
            assert!(!aligned(&anchors, whole, true), "{extra}");
        }
        let mut p = Clauses::default();
        p.boundary("看看最新的公告", Some("one"), false);
        p.boundary("看看最初的公告", Some("two"), true);
        assert_eq!(p.anchors(true).len(), 2);
        p.boundary("看看最初的公告以及日期", Some("three"), true);
        assert_eq!(p.anchors(true).len(), 3);
    }

    #[test]
    fn a_matching_middle_is_not_a_completed_ending() {
        let words = "先打开地图然后打开日历最后到备忘录";
        let anchors = [key("先打开地图")];
        assert!(confirms(&anchors, "最后到备忘录", words, words));
        assert!(!confirms(&anchors, "然后打开日历", words, words));
        let mut input = Clauses::default();
        input.boundary("先打开地图", Some("a"), true);
        input.no_transcript();
        assert_eq!(
            input.resolve(
                "最后到备忘录",
                Some((words.into(), words.into())),
                &Default::default()
            ),
            Some(Decision::Check(words.to_owned()))
        );
    }

    #[test]
    fn a_short_tail_cannot_replace_the_first_site_or_a_negation() {
        let head = key("打开浏览器看看火山引擎、阿里和腾讯最新发布的模型");
        let end = "横向对比一下";
        let full = format!("{head}，然后{end}。");
        let anchors = [head.clone()];
        assert!(confirms(&anchors, end, &full, &full));
        assert!(!confirms(&anchors, end, end, end));
        assert!(!confirms(&anchors, end, &full, "打开腾讯官网"));
        assert!(!confirms(&anchors, "只看腾讯", &full, &full));
        assert!(!confirms(&[key("不要打开")], end, &full, &full));
        let unsafe_task = format!("{head}然后直接付款");
        assert!(!confirms(
            &anchors,
            "然后直接付款",
            &unsafe_task,
            &unsafe_task
        ));
    }

    #[test]
    fn a_pronoun_cannot_block_a_site_comparison_or_change_a_literal() {
        let a="打开浏览器访问火山阿里腾讯的官网然后浏览它们最新发布的模型和服务做一下横向的对比写个文件到我的下载目录用 md 格式吧";
        let b = a.replace("它们", "他们");
        assert!(confirms(
            &[key(
                "打开浏览器访问火山阿里腾讯的官网然后浏览他们最新发布的模型"
            )],
            "下载目录用 MD 格式吧。",
            a,
            &b
        ));
        assert!(!confirms(
            &[key("在这里输入")],
            "问题",
            "在这里输入他们的问题",
            "在这里输入它们的问题"
        ));
        assert!(!confirms(
            &[key("打开浏览器")],
            "md格式吧",
            a,
            &b.replace("腾讯", "")
        ));
    }

    #[test]
    fn boundary_review_requires_more_audio_evidence_than_the_mistaken_fragment() {
        let task = "把几种构建方式做个比较然后写一份说明到下载目录用 MD 格式吧";
        let fragment = "改目录，用 MD 格式吧。";
        let last = "写一份说明到下载目录，用 md 格式吧。";
        assert!(clipped_edge(task, fragment));
        assert!(!corroborated(task, fragment, fragment, fragment));
        assert!(!corroborated(task, fragment, last, "改到桌面"));
        assert!(corroborated(task, fragment, last, last));
        let other = "请在地图里帮我查看附近图书馆的开放时间";
        let segment = "帮我查看附近图书馆的开放时间";
        assert!(corroborated(other, "途书馆的开放时间", segment, segment));
        for fragment in [
            "别书馆的开放时间",
            "只书馆的开放时间",
            "不书馆的开放时间",
            "五书馆的开放时间",
            "更换目的地",
            "前面说的都不要了",
        ] {
            assert!(!clipped_edge(other, fragment));
        }
        assert!(!clipped_edge(&format!("在窗口输入{task}"), fragment));
    }

    #[test]
    fn delayed_transcription_strengthens_only_the_right_input_item() {
        let mut p = Clauses::default();
        p.boundary("先打开日历", Some("orig"), false);
        assert!(!p.late_final("other", "先打开备忘录"));
        assert!(p.late_final("orig", "先打开日历和地图"));
        assert!(!p.late_final("orig", "停止"));
        let goal = "先打开日历和地图然后打开备忘录";
        let evidence = Some((goal.into(), goal.into()));
        assert_eq!(
            p.resolve("然后打开备忘录", evidence, &Default::default()),
            Some(Decision::Verified(goal.into()))
        );
        let short = "先打开日历然后打开备忘录";
        assert_ne!(
            p.resolve(
                "然后打开备忘录",
                Some((short.into(), short.into())),
                &Default::default()
            ),
            Some(Decision::Verified(short.into()))
        );
        p.clear();
        assert!(!p.late_final("orig", "再打开另一个窗口"));
    }

    #[test]
    fn missing_asr_preserves_the_untranscribed_audio_across_a_breath() {
        let mut p = Clauses::default();
        let mut start = Some((vec![2; 16000], 1000));
        assert!(p.resume(
            Some(Duration::from_millis(239)),
            "",
            None,
            false,
            true,
            &mut start
        ));
        assert_eq!(p.previous.len(), 16_000);
        assert!(p.needed() && p.has_gap() && start.is_none());
        let full = "请把浏览器打开然后查看最近的公告";
        let pair = Some((full.to_string(), full.to_owned()));
        assert_eq!(
            p.resolve("", pair, &Default::default()),
            Some(Decision::Check(full.into()))
        );
        assert_eq!(
            p.resolve(
                "",
                Some(("继续".into(), "继续".into())),
                &Default::default()
            ),
            Some(Decision::Unclear)
        );
        p.clear();
        assert!(!p.resume(
            Some(Duration::from_millis(200)),
            "",
            None,
            false,
            false,
            &mut Some((vec![0; 1000], 64))
        ));
    }

    #[test]
    fn only_its_own_final_or_a_complete_rolling_item_can_resolve_a_gap() {
        let mut p = Clauses::default();
        p.boundary("打开日历", Some("one"), true);
        p.remember("", Some("two"), false, true);
        assert!(p.has_gap());
        p.boundary("打开日历然后打开地图", Some("three"), true);
        assert!(p.has_gap());
        assert!(!p.late_final("unrelated", "然后打开地图"));
        assert!(p.has_gap());
        assert!(p.late_final("two", "然后打开地图"));
        assert!(!p.has_gap());
        for (text, finalized, want_gap) in [
            ("另一句话", true, true),
            ("打开日历", true, true),
            ("打开日历然后打开地图", false, true),
            ("打开日历然后打开地图", true, false),
        ] {
            p.clear();
            p.boundary("打开日历", Some("one"), false);
            p.remember("", None, false, true);
            p.boundary(text, Some("new"), finalized);
            assert_eq!(p.has_gap(), want_gap);
        }
    }

    #[test]
    fn disputed_transcript_is_never_permission_or_an_editable_literal() {
        let mut p = Clauses::default();
        p.boundary("打开浏览器", Some("a"), true);
        p.boundary("foreign caption", Some("b"), true);
        let review = |p: &mut Clauses, task: &str| {
            p.resolve(
                "另一个片段",
                Some((task.to_string(), task.to_string())),
                &Default::default(),
            )
        };
        let task = "打开浏览器查一下明天的天气";
        assert_eq!(review(&mut p, task), Some(Decision::Check(task.into())));
        for blocked in [
            "打开浏览器然后输入我的密码",
            "提交付款",
            "在搜索框输入“明天的天气”",
            "不要打开浏览器",
            "打开浏览器\u{202e}切换窗口",
            "另一个片段",
        ] {
            assert_eq!(
                review(&mut p, blocked),
                Some(Decision::Unclear),
                "{blocked}"
            );
        }
        p.clear();
        p.boundary("打开地图但是不要", Some("old"), true);
        assert_eq!(review(&mut p, task), Some(Decision::Unclear));
        assert_eq!(
            p.resolve("", None, &Default::default()),
            Some(Decision::Unclear)
        );
    }

    #[test]
    fn two_decoders_and_a_disagreeing_third_are_not_a_majority_on_side_effects() {
        let mut p = Clauses::default();
        p.boundary("打开日历", Some("a"), true);
        let full = "打开日历然后打开备忘录";
        let other = "打开日历然后打开地图";
        let decision = p.resolve(
            "然后打开备忘录",
            Some((other.into(), full.into())),
            &Default::default(),
        );
        assert_eq!(decision, Some(Decision::Check(full.into())));
        assert_eq!(
            p.resolve(
                "然后打开计算器",
                Some((other.into(), full.into())),
                &Default::default()
            ),
            Some(Decision::Unclear)
        );
        assert!(!agrees("打开 1,200 元的记录", "打开 1200 元的记录", false));
        assert!(!agrees("在这里输入 Alice", "在这里输入 ALICE", false));
    }

    #[test]
    fn only_adjacent_uncommitted_audio_can_survive_a_pause() {
        let mut parts = Clauses::default();
        let mut audio = Some((vec![1, 2, 3], 3));
        assert!(!parts.resume(
            Some(PAUSE + Duration::from_millis(1)),
            "打开阿里云的官网",
            Some("previous"),
            false,
            true,
            &mut audio
        ));
        assert!(parts.resume(
            Some(Duration::from_millis(800)),
            "打开阿里云的官网",
            Some("previous"),
            false,
            true,
            &mut audio
        ));
        assert!(parts.needed());
        assert!(audio.is_none());
        assert_eq!(parts.previous, [1, 2, 3]);
        assert!(!parts.resume(None, "第二句话", None, false, true, &mut None));
        assert!(!parts.needed());
    }
}
