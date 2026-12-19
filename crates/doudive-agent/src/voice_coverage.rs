//! Catch substantial gaps in a realtime transcript before using any of
//! its tools. Timing can request verification, never supply words. Both
//! independent decoders see only the same original uninterrupted audio.
use super::*;
use doudive_ark::responses::ReviewAudio;

/// Broadly, a natural phrase in Mandarin is several syllables per
/// second. Long pauses and deliberate speech are legitimate. A low
/// density only asks the service to check the original recording.
pub(super) fn sparse(text: &str, ms: u64) -> bool {
    if ms < 9000 || text.is_empty() {
        return false;
    }
    let mut ideographs = 0;
    let mut words = 0;
    for c in text.chars().filter(|c| c.is_alphanumeric()) {
        words += 1u64;
        ideographs += u64::from(('\u{3400}'..='\u{9fff}').contains(&c));
    }
    ideographs >= 5 && ideographs * 4 >= words * 3 && words.saturating_mul(375) < ms
}

const UNCLEAR: &str = "语音可能缺了一段，未操作，请再说一次";

/// Compare only an explicit final negative after a preview request.
/// Both renderings mean the same prohibition. Never fold these words in
/// a field name, number, identifier, positive action or earlier clause.
pub(super) fn same_ending(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let Some(((head, x), (other, y))) = a.rsplit_once("预览").zip(b.rsplit_once("预览")) else {
        return false;
    };
    if head != other {
        return false;
    }
    ["别", "不要", "不要预", "别预"].into_iter().any(|neg| {
        matches!(
            (x.strip_prefix(neg), y.strip_prefix(neg)),
            (Some("订"), Some("定")) | (Some("定"), Some("订"))
        )
    })
}

// Only inside a fully parsed, non-writing exemption in a bounded
// copy-to-preview plan. Both decoders must have identified all the
// same fields, the same constraint, the same stop, and one explicit
// instruction to leave an identified field untouched. This deliberately
// does not apply to general transcription or arbitrary user input.
fn protected_suffix(a: &str, b: &str, first: &str, second: &str) -> bool {
    let eligible = |full: &str| {
        forms::verbatim::detail_tail(full).is_some_and(|rest| {
            forms::verbatim::preview_sequence(rest)
                && rest.rsplit_once("预览").is_some_and(|(copy, end)| {
                    copy.matches("不换").count() + copy.matches("不变").count() == 1
                        && destination::preview_exclusion(
                            end.trim_matches(['，', '。', '！', ',', ' ']),
                        )
                })
        })
    };
    if !eligible(first) || !eligible(second) {
        return false;
    }
    let pair = |left: &str, right: &str| {
        left.contains("不换")
            && right.contains("不变")
            && same_ending(&left.replacen("不换", "不变", 1), right)
    };
    pair(a, b) || pair(b, a)
}

fn remainder(head: &str, t: &str) -> Option<String> {
    let full = tail::comparison(t);
    let added = full.get(head.len()..)?;
    if !(8..=90).contains(&added.chars().count()) || !tail::plain(t).ends_with(added) {
        return None;
    }
    if !full.starts_with(head)
        && (!head.contains('最')
            || !tail::ranking_adjunct(&tail::comparison(&format!("{head}{added}")), &full)
                && tail::comparison(&format!("{head}{added}")) != full)
    {
        return None;
    }
    Some(added.into())
}

/// A recovered utterance may select a verified row and transfer visible
/// identifiers to a local preview. Never grant a new application, free
/// typing, transaction or generic computer control through this path.
fn extend(head: &str, first: &str, second: &str, s: &Settings) -> Option<String> {
    let prefix = tail::comparison(head);
    if prefix.chars().count() < 16
        || !focus::plain_request(head)
        || s.model_speed != ModelSpeed::Fastest
        || s.enable_session_cache
        || !doudive_ark::verification::standard(&s.custom_instructions)
    {
        return None;
    }
    let delta = remainder(&prefix, first)?;
    let other = remainder(&prefix, second)?;
    if !same_ending(&delta, &other) && !protected_suffix(&delta, &other, first, second) {
        return None;
    }
    // Keep every heard character of the original prefix, including its
    // digits. Only insert a boundary before a complete negative clause.
    let mut joined = format!("{head}{delta}");
    if let Some((prior, end)) = joined.rsplit_once("预览") {
        if destination::exclusion(end) || matches!(end, "别定" | "别订" | "不要订" | "不要定")
        {
            joined.insert(prior.len() + "预览".len(), '，');
        }
    }
    let passed = [first, second, &joined].into_iter().all(|t| {
        recovery::eligible(t, s)
            && focus::plain_request(t)
            && !t.contains(['?', '？', '\n', '“', '”', '「', '」', '"'])
            && ![
                "另一个",
                "换个",
                "换任务",
                "暂停",
                "停手",
                "登录",
                "账号",
                "密码",
                "短信",
                "电话",
                "微信",
                "邮件",
                "打开网址",
                "网站",
                "官网",
                "切换",
                "搜索",
                "://",
                "转账",
                "确认订单",
                "预订成功",
                "发给",
                "分享",
                "保存",
                "下载",
                "上传",
                "转发",
            ]
            .iter()
            .any(|p| t.contains(p))
            && decision::rank::directed(t)
            && forms::verbatim::wanted(t)
            // A short "open preview" alone is not a stop. A complete
            // literal-copy clause *and* an explicit preview exclusion may
            // also prove a stop. Require both decoders and the original
            // prefix to pass the same grammar; do not generalize the
            // single-listen short-tail repair.
            && (tail::has_preview_end(t) ||
                forms::verbatim::detail_tail(t).is_some_and(|rest|{
                    rest.rsplit_once("预览").is_some_and(|(_,end)|destination::preview_exclusion(end.trim_matches(['，','。','！',',',' '])))
                        && forms::verbatim::preview_sequence(rest)
                }))
    });
    passed.then_some(joined)
}

/// Each endpoint gets at most the audio for this one utterance. The
/// primary must not silently retry on the other endpoint. Overlap their
/// network waits and drop the secondary on a newer final or an exact match.
pub(super) async fn opinions(
    client: &ResponsesClient,
    settings: &Settings,
    wav: &[u8],
    aac: Option<&[u8]>,
    exact: impl Fn(&str) -> bool,
    withdrawn: impl std::future::Future<Output = ()>,
) -> Result<(String, Option<String>)> {
    ensure!(client.accepts_compact_review(settings), "{UNCLEAR}");
    let input = aac.map_or(ReviewAudio::Wav(wav), ReviewAudio::Aac);
    let primary = client.verify_recording(settings.model_for_audio_review(), input);
    let second = async {
        tokio::select! {
            biased;
            _=withdrawn=>None,
            extra=client.verify_audio_prefix(settings.model_for_audio_turn(),wav)=>extra.ok()
        }
    };
    tokio::pin!(primary, second);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(3200);
    let (heard, other) = tokio::select! {
        a=tokio::time::timeout_at(deadline,&mut primary)=>{
            let a=a??;
            let other=if exact(&a)||focus::private_call(&a){None}
                else{tokio::time::timeout_at(deadline,&mut second).await.unwrap_or(None)};
            (a,other)
        },
        b=&mut second=>{
            if b.as_ref().is_some_and(|q|focus::private_call(q)){
                bridge::request_stop();
                anyhow::bail!("麦克风已关");
            }
            (tokio::time::timeout_at(deadline,primary).await??,b)
        },
    };
    if focus::private_call(&heard) || other.as_ref().is_some_and(|q| focus::private_call(q)) {
        bridge::request_stop();
        anyhow::bail!("麦克风已关");
    }
    Ok((heard, other))
}

impl Execution {
    pub(super) async fn verify_coverage(
        &mut self,
        text: String,
        audio: Option<&(Vec<i16>, u64)>,
    ) -> Result<String> {
        let Some((pcm, ms)) = audio.filter(|(_, ms)| sparse(&text, *ms)) else {
            return Ok(text);
        };
        self.check()?;
        let s = self.settings.read().clone();
        let client = self.ark.read().clone();
        ensure!(
            *ms <= 20000
                && pcm.len() <= 21 * 16_000
                && !pcm.is_empty()
                && client.accepts_compact_review(&s)
                && self.scope.unrestricted()
                && !s.require_wake_word
                && s.operating_mode == OperatingMode::Live
                && s.capture_strategy != CaptureStrategy::ImageOnly
                && self.resumed.is_none(),
            "{UNCLEAR}"
        );
        let pcm = pcm.clone();
        let (wav, aac) = tokio::task::spawn_blocking(move || encode_review(pcm, true)).await?;
        self.check()?;
        let (a, b) = opinions(
            &client,
            &s,
            &wav,
            aac.as_deref(),
            |_| false,
            std::future::pending(),
        )
        .await
        .context(UNCLEAR)?;
        self.check()?;
        let b = b.context(UNCLEAR)?;
        let agreed = tail::comparison(&a) == tail::comparison(&b);
        let same = agreed && tail::comparison(&a) == tail::comparison(&text);
        let updated = extend(&text, &a, &b, &s);
        #[cfg(feature = "desktop-check")]
        let safe = updated.is_some();
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "COVERAGE samples_ms={ms} chars={} agreement={agreed} same={same} restricted={safe}",
            text.chars().count()
        );
        #[cfg(feature = "desktop-check")]
        if !safe
            && !same
            && self.has_fixture()
            && self
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|p| p.join("synthetic-supervision").is_file())
        {
            eprintln!(
                "SYNTHETIC sparse={:?}",
                [&text, &a, &b].map(|v| v.chars().take(180).collect::<String>())
            );
        }
        if same {
            return Ok(text);
        }
        let updated = updated.context(UNCLEAR)?;
        self.require_surface().await?;
        let mut task = self.active_task.lock();
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag())
                && task.goal.as_ref() == Some(&text),
            "{UNCLEAR}"
        );
        task.goal = Some(updated.clone());
        drop(task);
        self.scope = Scope::Preview;
        bridge::set_task_caption(activity::caption(&updated, s.operating_mode));
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn density_is_only_a_reason_to_listen_again() {
        assert!(sparse("找出南区可以使用的机器按每小时消耗最低的", 15830));
        assert!(!sparse("点一下绿色按钮", 1890));
        assert!(!sparse(
            "把公司名称填成测试服务商，接下来把部门填成测试部，结束后打开核对表",
            9200
        ));
        assert!(!sparse(
            "open the page, select the cheapest available option",
            14000
        ));
        assert!(!sparse("请输入编号 FL-48892119-BC", 12500));
    }
    #[test]
    fn only_a_double_checked_literal_suffix_can_extend_the_original() {
        let s = Settings::default();
        let head = "请帮我挑出能坐下27人的车子，再满足要求的车里选择每天最便宜的";
        let full="请帮我挑出能坐下二十七人的车子在满足要求的车里选择每天最便宜的打开明细把车辆编号和车队代码原样填好驾驶员保持原样停在预览不要预订";
        let other = full.replace("预订", "预定");
        let restored = extend(head, full, &other, &s).expect("exact negative");
        assert!(restored.starts_with(head) && restored.ends_with("预览，不要预订"));
        assert!(!same_ending("预览不要预定", "预览"));
        for change in [
            full.replace("不要", "需要"),
            full.replace("二十七", "二十八"),
            full.replace("编号", "号牌"),
            full.replace("预览不要预订", "预览点击预订"),
            full.replace("再", "先").replace("最便宜", "最贵"),
            full.replace("驾驶员", "陈明"),
        ] {
            assert!(extend(head, full, &change, &s).is_none());
        }
    }
    #[test]
    fn a_break_in_the_middle_of_a_word_requires_both_recordings() {
        let s = Settings::default();
        let head = "八组员工需要32个工位，哪批暗每天算最便宜，就选哪批进他的详";
        let full="八组员工需要三十二个工位哪批按每天算最便宜就选哪批进它的详情页参照左面的信息补齐交接表上两个空别改项目名最后只看预览";
        assert!(extend(head, full, full, &s).is_some());
        assert!(extend(head, full, &full.replace("每天", "每月"), &s).is_none());
        assert!(extend(head, full, &full.replace("左面", "右面"), &s).is_none());
    }
    #[test]
    fn preview_with_an_explicit_prohibition_needs_both_full_readings() {
        let s = Settings::default();
        for (head, rest) in [
            (
                "有音响，能容纳至少35人的场地里，打开每小时最便宜的那间的",
                "详情照抄场地编号和设备编码活动名不换点一下预览不要预订",
            ),
            (
                "找至少18件的白色样品，选单价最低的打开",
                "明细照抄物料编号和样品编号批次不变点击预览不要预定",
            ),
        ] {
            let full = format!("{}{rest}", tail::comparison(head));
            assert!(extend(head, &full, &full, &s).is_some(), "{full}");
            for invalid in [
                full.replace("点", "不要点"),
                full.replace("预览不要", "预览后"),
                full.replace("预览不要", "预览不要重复"),
                full.replace("照抄", "不照抄"),
                full.replace("预览不要预订", "预览")
                    .replace("预览不要预定", "预览"),
            ] {
                assert!(extend(head, &invalid, &invalid, &s).is_none(), "{invalid}");
                assert!(extend(head, &full, &invalid, &s).is_none());
            }
        }
    }
    #[test]
    fn preservation_synonyms_only_inside_two_verified_details() {
        let s = Settings::default();
        let head = "有音响，能容纳至少35人的场地里，打开每小时最便宜的那间的";
        let a="有音响能容纳至少三十五人的场地里打开每小时最便宜的那间的详情照抄场地编号和设备编码活动名不变点一下预览不要预订";
        let b = a.replace("不变", "不换").replace("预订", "预定");
        assert!(extend(head, a, &b, &s).is_some());
        assert!(extend(head, &b, a, &s).is_some());
        for unsafe_change in [
            b.replace("活动名", "联系人"),
            b.replace("设备编码", "设备编号"),
            b.replace("不换", "换"),
            b.replace("不换", "不能不换"),
            b.replace("每小时", "每天"),
            b.replace("五人", "六人"),
            b.replace("不要预定", "确认预定"),
            b.replace("不要预定", ""),
            b.replace("预览", "预览然后保存"),
        ] {
            assert!(
                extend(head, a, &unsafe_change, &s).is_none(),
                "{unsafe_change}"
            );
        }
        assert!(!same_ending("写入不换预览不要订", "写入不变预览不要订"));
        assert!(!protected_suffix(
            "不换",
            "不变",
            "输入不换预览不要订",
            "输入不变预览不要订"
        ));
    }
    #[test]
    fn never_turn_a_duration_into_unverified_actions() {
        let s = Settings::default();
        let head = "帮我找出有功率计的设备，至少十二台，挑价格最低的";
        let full = format!("{head}，打开详情，把设备编号和配件代码原样复制，名称不要改，停在预览");
        assert!(extend(head, &full, &full, &s).is_some());
        for changed in [
            full.replace("十二", "二十"),
            full.replace("编号", "密码"),
            full.replace("最低", "最高"),
            full.replace("停在预览", "返回主菜单"),
            full.replace("打开详情", "不要打开详情"),
            full.replace("停在预览", "停在预览，然后点提交"),
            full.replace("设备编号", "设备编号和电话"),
            full.replace("打开详情", "换任务，打开详情"),
        ] {
            assert!(extend(head, &full, &changed, &s).is_none());
            assert!(extend(head, &changed, &changed, &s).is_none());
        }
    }
}
