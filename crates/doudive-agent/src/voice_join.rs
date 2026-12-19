//! The local utterance owns its audio. Server input items are evidence
//! about it, not individual commands. Only whole-audio readings are ever
//! eligible for dispatch. Late finals cannot re-arm old tool predictions.
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Verified(String),
    Check(String),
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
    let neutral = |c: char| {
        ('\u{4e00}'..='\u{9fff}').contains(&c)
            && !"一二三四五六七八九十零两亿千万百第不勿没停否撤跳拒删发转买付仅只无禁".contains(c)
    };
    common.chars().count() >= 6
        && neutral(first)
        && prefix
            .chars()
            .last()
            .is_some_and(|c| c != first && neutral(c))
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

fn agrees(a: &str, b: &str) -> bool {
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
    let public = same_public_plan(a, b);
    canonical(a, public) == canonical(b, public)
}

fn confirms(anchors: &[String], tail: &str, a: &str, b: &str) -> bool {
    if !complete(a) || !complete(b) || recognized_chars(a) < 6 || !agrees(a, b) {
        return false;
    }
    let public = same_public_plan(a, b);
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
                if end > position
                    && !matches!(
                        last,
                        '不' | '没' | '别' | '勿' | '禁' | '停' | '无' | '否' | '只'
                    )
                    && text.starts_with(&anchor[..end])
                {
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
    // The final cloud item may repeat part or all of the earlier caption.
    let end = canonical(tail);
    tail.is_empty() || (!end.is_empty() && text.contains(&end))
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
        bridge::append_log(if self.has_gap() {
            "收到了人声，实时字幕未到，正在核对完整语音"
        } else if dispute.is_some() {
            "分段字幕有出入，正在单独复听最后一段"
        } else {
            "检测到停顿或分段，正在核对整句原声"
        });
        let runtime = rt.clone();
        let active = active.clone();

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
            let wav = tokio::task::spawn_blocking(move || encode_wav_16k_mono(&pcm))
                .await
                .ok()?;
            if !valid() {
                return None;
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
        let anchors = self
            .fragments
            .iter()
            .map(|f| f.text.clone())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if let Some((whole, part)) = self.dispute.take() {
            let ok = part == key(tail)
                && confirms(&anchors, "", &whole, &whole)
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
        let same = agrees(&a, &b);
        let head = confirms(&anchors, "", &a, &b);
        let end = !key(tail).is_empty() && confirms(&anchors, tail, &a, &b);
        let finals = self.fragments.iter().filter(|f| f.finalized).count();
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
            if verified != Decision::Unclear && !self.previous.is_empty() {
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
        assert!(!agrees("打开 1,200 元的记录", "打开 1200 元的记录"));
        assert!(!agrees("在这里输入 Alice", "在这里输入 ALICE"));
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
