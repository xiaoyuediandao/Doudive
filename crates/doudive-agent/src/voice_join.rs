//! Recover a *single* interrupted instruction. Keep the actual, unclaimed
//! samples, never synthesize a command by concatenating captions. A server
//! item can split in the middle of a breath or in the middle of a word.
use super::*;

#[derive(Default)]
pub(super) struct Clauses {
    anchors: Vec<String>,
    previous: Vec<i16>,
    overflow: bool,
    reviewing: tokio::task::JoinSet<Option<String>>,
    submitted: bool,
    dispute: Option<(String, String)>,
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

fn confirms(anchors: &[String], tail: &str, a: &str, b: &str) -> bool {
    if !focus::plain_request(a)
        || !focus::plain_request(b)
        || brain::sensitive(a)
        || brain::sensitive(b)
        || unfinished_clause(a)
        || unfinished_clause(b)
        || !(6..=220).contains(&recognized_chars(a))
    {
        return false;
    }
    // Collapsing case and spaces can turn two different literals into
    // the same request. Never do that for dictation or quoted content.
    if [a, b]
        .iter()
        .any(|s| grounding::entry_requested(s) || s.contains(['“', '「', '"']))
        && a.trim().trim_end_matches('。') != b.trim().trim_end_matches('。')
    {
        return false;
    }
    // The sound tāmen cannot distinguish the two pronouns. This is
    // immaterial only for a closed public plan with identical sites,
    // browser, topics and output. Never fold them in text to be entered.
    let public = brain::Plan::catalog(a).is_some_and(|plan| brain::Plan::catalog(b) == Some(plan));
    let canonical = |s: &str| {
        if public {
            key(s).replace("它们", "他们")
        } else {
            key(s)
        }
    };
    let text = canonical(a);
    if text != canonical(b) || anchors.is_empty() || !text.starts_with(&canonical(&anchors[0])) {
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
    if !end.is_empty() && !text.contains(&end) {
        return false;
    }
    // No review of this kind can introduce a sensitive operation or
    // remove a condition on one. The original desktop checks still apply.
    ![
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
    .any(|s| text.contains(s))
}

impl Clauses {
    pub(super) fn needed(&self) -> bool {
        self.overflow || !self.anchors.is_empty()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn boundary(&mut self, caption: &str) {
        let part = key(caption);
        if part.is_empty() || self.anchors.last() == Some(&part) {
            return;
        }
        if self.anchors.len() >= 8 || part.chars().count() > 220 {
            self.overflow = true;
            return;
        }
        self.anchors.push(part);
    }

    /// A new local onset may retain only an adjacent, unresolved idle
    /// turn. The audio pipeline drains pre-roll, so there is no overlap.
    pub(super) fn resume(
        &mut self,
        elapsed: Option<Duration>,
        caption: &str,
        recording: &mut Option<(Vec<i16>, u64)>,
    ) -> bool {
        let eligible = elapsed.is_some_and(|d| d <= PAUSE)
            && recording.is_some()
            && (self.needed()
                || recognized_chars(caption) >= 6
                || unfinished_clause(caption)
                || research::browser_lead(caption));
        if !eligible {
            self.clear();
            return false;
        }
        self.boundary(caption);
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
                self.anchors.len() + 1
            },
            duration_ms = pcm.len() / 16
        );
        bridge::append_log(if dispute.is_some() {
            "分段字幕有出入，正在单独复听最后一段"
        } else {
            "检测到停顿或分段，正在核对整句原声"
        });
        let runtime = rt.clone();
        let active = active.clone();
        let anchors = self.anchors.clone();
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
            if let Some((whole, part)) = dispute {
                let ok = valid() && corroborated(&whole, &part, &a, &b);
                measure!(
                    runtime.diagnostic(),
                    "split_boundary",
                    ok = ok,
                    chars = recognized_chars(&a)
                );
                return ok.then_some(whole);
            }
            (valid() && confirms(&anchors, "", &a, &b)).then_some(a)
        });
    }

    pub(super) fn poll(
        &mut self,
        tail: &str,
        recording: &mut Option<(Vec<i16>, u64)>,
    ) -> Option<Option<String>> {
        if !self.submitted {
            return None;
        }
        let heard = if self.reviewing.is_empty() {
            None
        } else {
            self.reviewing.try_join_next()?.ok().flatten()
        };
        if let Some(goal) = heard
            .as_deref()
            .filter(|_| self.dispute.is_none() && !self.previous.is_empty())
        {
            if !confirms(&self.anchors, tail, goal, goal) && clipped_edge(goal, tail) {
                self.dispute = Some((goal.to_owned(), key(tail)));
                self.submitted = false;
                return None;
            }
        }
        let verified = heard.filter(|goal| {
            confirms(&self.anchors, tail, goal, goal)
                || self
                    .dispute
                    .as_ref()
                    .is_some_and(|(expected, fragment)| expected == goal && *fragment == key(tail))
        });
        if let Some((audio, ms)) = recording {
            if verified.is_some() && !self.previous.is_empty() {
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
    fn only_adjacent_uncommitted_audio_can_survive_a_pause() {
        let mut parts = Clauses::default();
        let mut audio = Some((vec![1, 2, 3], 3));
        assert!(!parts.resume(
            Some(PAUSE + Duration::from_millis(1)),
            "打开阿里云的官网",
            &mut audio
        ));
        assert!(parts.resume(
            Some(Duration::from_millis(800)),
            "打开阿里云的官网",
            &mut audio
        ));
        assert!(parts.needed());
        assert!(audio.is_none());
        assert_eq!(parts.previous, [1, 2, 3]);
        assert!(!parts.resume(None, "第二句话", &mut None));
        assert!(!parts.needed());
    }
}
