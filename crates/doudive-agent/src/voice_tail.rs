//! A realtime caption can stop on a function word even after a server
//! endpoint. Never complete the user's sentence from the screen. Compare
//! one blind transcription of the actual audio, before any input.
use super::*;

pub(super) fn clipped(text: &str) -> bool {
    let v = text.trim_end_matches(|c: char| c.is_whitespace() || "，。；、,.!?！？".contains(c));
    let v = v.to_ascii_lowercase();
    v.chars().count() >= 20
        && grounding::needs_observation(&v)
        && [
            "然后给",
            "给我",
            "给",
            "给我看",
            "让我看",
            "给我看看",
            "最后只",
            "最后看",
            "最后再",
            "最后",
            "停留在",
            "停在",
            "先不要",
            "不要再",
            "不要",
            "先别",
            "别再",
            "然后再",
            "就停在",
            " and then",
            " and show me",
            " and leave",
            " without",
            " do not",
        ]
        .iter()
        .any(|p| v.ends_with(p))
}

pub(super) fn plain(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_whitespace() && !"，。；、！".contains(*c))
        .collect()
}

// WSS formats small counts as digits. The independent audio review
// often spells out exactly the same quantity in Chinese. Compare only
// ordinary, positive counts with a classifier. Never use this key for
// the user's actual text, IDs, addresses, prices or dates.
pub(in crate::orchestrator) fn comparison(text: &str) -> String {
    let mut key = String::new();
    let mut start = 0;
    for (i, _) in text.match_indices(|c: char| c.is_ascii_digit()) {
        if i < start {
            continue;
        }
        let rest = text[i..].trim_start_matches(|c: char| c.is_ascii_digit());
        let end = text.len() - rest.len();
        key.push_str(&text[start..i]);
        start = end;
        let raw = &text[i..end];
        let ordinary = !raw.starts_with('0')
            && raw.len() <= 2
            && !text[..i].trim_end().ends_with(|c: char| {
                c.is_ascii_alphanumeric() || "零一二三四五六七八九十百千万两点第.-+_/:".contains(c)
            })
            && [
                "人", "位", "名", "个", "件", "台", "份", "张", "辆", "箱", "套", "页", "项", "把",
                "本", "家", "段", "次", "款", "趟", "种",
            ]
            .iter()
            .any(|unit| rest.trim_start().starts_with(unit));
        if !ordinary {
            key.push_str(raw);
            continue;
        }
        let digit = |i: u8| {
            ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'][usize::from(i - b'0')]
        };
        let bytes = raw.as_bytes();
        if bytes.len() == 2 {
            if bytes[0] != b'1' {
                key.push(digit(bytes[0]));
            }
            key.push('十');
        }
        let last = bytes[bytes.len() - 1];
        if last != b'0' {
            key.push(digit(last));
        }
    }
    key.push_str(&text[start..]);
    // Spoken ta in an explicit navigation phrase is the same sound.
    // Do not equate names, recipients, personal pronouns elsewhere, or
    // different buttons. The command retains its original spelling.
    let mut comparable = plain(&key);
    for verb in ["进入", "进", "打开", "点开", "查看"] {
        for control in ["详情", "详细信息", "明细"] {
            for pronoun in ["他", "她"] {
                let word = format!("{verb}{pronoun}的{control}");
                if comparable.contains(&word) {
                    comparable = comparable.replace(&word, &format!("{verb}它的{control}"));
                }
            }
        }
    }
    comparable
}

// Only recover a restrictive ending or a final request to *show* a
// preview. Transaction, new target, format, dictation and navigation
// clauses must always be spoken again. Earlier words cannot change.
pub(super) fn has_preview_end(text: &str) -> bool {
    let full = comparison(text);
    full.char_indices().rev().take(25).any(|(i, _)| {
        let (before, ending) = full.split_at(i);
        ending.contains("预览")
            && !before.ends_with(['别', '勿', '不', '禁', '要'])
            && terminal(ending)
    })
}

fn terminal(text: &str) -> bool {
    let mut stem = text;
    let mut suffix = false;
    for _ in 0..4 {
        let Some((i, _)) = stem.char_indices().rev().find(|(i, _)| {
            let clause = &stem[*i..];
            (clause.starts_with("不要") || clause.starts_with("别") || clause.starts_with("勿"))
                && (destination::exclusion(clause)
                    || matches!(clause, "别订" | "别定" | "不要订" | "不要定"))
        }) else {
            break;
        };
        stem = &stem[..i];
        suffix = true;
    }
    suffix && matches!(stem, "" | "先" | "然后" | "最后")
        || [
            "给我看",
            "给我看看",
            "最后只看",
            "最后看",
            "最后",
            "最后再点",
            "停留在",
            "停在",
            "就停在",
            "让我看",
            "然后给我看",
        ]
        .iter()
        .any(|p| {
            stem.strip_prefix(p).is_some_and(|v| {
                matches!(v, "预览" | "预览页" | "预览页面" | "预览就好" | "预览就停")
            })
        })
}

// A complete-sounding preservation clause may itself be followed by
// the user's stopping point. Only check this narrow class of lengthy,
// directed transfers. A matching review leaves the request untouched.
fn ends_with_constraint(t: &str) -> bool {
    if !(30..=180).contains(&t.chars().count())
        || !forms::verbatim::wanted(t)
        || !grounding::needs_observation(t)
        || !focus::plain_request(t)
        || destination::observed_end(t).is_some()
    {
        return false;
    }
    let Some(last) = t
        .rsplit(['，', '。', '；', ',', ';', '！', '!'])
        .map(str::trim)
        .find(|v| !v.is_empty())
    else {
        return false;
    };
    [
        "别改",
        "别动",
        "不动",
        "不改",
        "保留",
        "保持",
        "不要修改",
        "不要改",
        "不要动",
    ]
    .iter()
    .any(|p| {
        last.strip_prefix(p).is_some_and(|name| {
            (2..=12).contains(&name.chars().count())
                && name.chars().all(char::is_alphanumeric)
                && !name.contains([
                    '再', '先', '后', '然', '给', '预', '看', '点', '到', '发', '交', '停',
                ])
        })
    })
}

// Isolate an adjunct of a ranking clause, well before the action and
// stopping point. A single same-tone reading of its preposition can
// disagree across cloud transcripts. It is never substituted in the
// command. Names, recipients, values and the actual predicate still
// have to match exactly.
pub(super) fn ranking_adjunct(left: &str, heard: &str) -> bool {
    let Some(prefix) = heard.get(..left.len()) else {
        return false;
    };
    let Some((i, _)) = left
        .char_indices()
        .find(|(i, c)| !prefix.get(*i..).is_some_and(|r| r.starts_with(*c)))
    else {
        return false;
    };
    let (before, original) = left.split_at(i);
    let Some(after) = prefix.get(i..) else {
        return false;
    };
    if before.chars().count() < 5
        || before.ends_with([
            '不', '别', '勿', '未', '非', '无', '没', '禁', '叫', '给', '姓', '写', '名', '向',
            '发', '找',
        ])
    {
        return false;
    }
    let span = if let Some(place) = after.strip_prefix('在') {
        if !["符合", "满足", "合格", "通过"]
            .iter()
            .any(|start| place.starts_with(start))
            || !place
                .chars()
                .take(14)
                .any(|c| matches!(c, '里' | '中' | '内'))
        {
            return false;
        }
        "在"
    } else if let Some(rate) = after.strip_prefix('按') {
        let Some(unit) = [
            "分钟", "小时", "钟头", "每月", "每天", "每件", "每次", "每页", "每人", "每份", "每台",
        ]
        .iter()
        .find(|unit| {
            rate.strip_prefix(**unit).is_some_and(|rest| {
                ["算", "计算", "计费", "结算"]
                    .iter()
                    .any(|start| rest.starts_with(start))
            })
        }) else {
            return false;
        };
        &after[..'按'.len_utf8() + unit.len()]
    } else {
        return false;
    };
    let Some(raw) = original.get(..span.len()) else {
        return false;
    };
    let rest = &original[span.len()..];
    rest.chars().count() >= 18
        && rest == &after[span.len()..]
        && rest.chars().take(20).any(|c| c == '最')
        && raw.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        && bridge::same_mandarin_reading(raw, span)
}

fn extend(old: &str, review: &str) -> Option<String> {
    let whole = !clipped(old) && ends_with_constraint(old);
    if (!whole && !clipped(old))
        || !focus::plain_request(old)
        || !focus::plain_request(review)
        || unfinished_clause(review)
        || crate::safety::ask_each(review)
        || review.chars().count() > 220
    {
        return None;
    }
    let left = comparison(old);
    let full = comparison(review);
    let extra = if let Some(extra) = full.strip_prefix(&left) {
        extra
    } else if !whole && ranking_adjunct(&left, &full) {
        &full[left.len()..]
    } else {
        return None;
    };
    // Only the independently heard, verbatim suffix may be added.
    if !plain(review).ends_with(extra) {
        return None;
    }
    if extra.is_empty()
        || extra.chars().count() > 24
        || if whole {
            !terminal(extra)
        } else {
            !left.char_indices().rev().take(8).any(|(i, _)| {
                let prior = &full[..i];
                !["别", "不", "勿", "不要", "不能", "禁止", "不许", "无需"]
                    .iter()
                    .any(|p| prior.ends_with(p))
                    && terminal(&full[i..])
            })
        }
    {
        return None;
    }
    // The review can only add the checked ending. Never rewrite the
    // user's existing numbers, punctuation, exclusion or control names.
    let old = old.trim_end_matches(|c: char| c.is_whitespace() || "。！".contains(c));
    let end = full.rsplit_once("预览").and_then(|(before, tail)| {
        (destination::exclusion(tail) || matches!(tail, "别订" | "别定" | "不要订" | "不要定"))
            .then_some(&full[..before.len() + "预览".len()])
    });
    let separator = if whole && !old.ends_with(['，', '；', ',', ';']) {
        "，"
    } else {
        ""
    };
    let mut assembled = format!("{old}{separator}{extra}");
    if let Some(head) = end.filter(|head| head.ends_with("预览") && head.len() >= left.len()) {
        assembled.insert(old.len() + separator.len() + head.len() - left.len(), '，');
    }
    Some(assembled)
}

impl Execution {
    pub(super) async fn complete_tail(
        &self,
        text: String,
        audio: Option<&(Vec<i16>, u64)>,
    ) -> Result<String> {
        let unclear = clipped(&text);
        if !unclear {
            if !audio.is_some_and(|(_, ms)| (6000..=20000).contains(ms))
                || !ends_with_constraint(&text)
            {
                return Ok(text);
            }
            let s = self.settings.read();
            if s.operating_mode != OperatingMode::Live
                || s.require_wake_word
                || s.capture_strategy == CaptureStrategy::ImageOnly
                || !doudive_ark::verification::standard(&s.custom_instructions)
            {
                return Ok(text);
            }
        }
        const REPEAT: &str = "没有听全指令的结尾，未操作，请再说一次";
        self.check()?;
        let (samples, ms) = audio.context(REPEAT)?;
        let settings = self.settings.read().clone();
        ensure!(
            (3500..=20000).contains(ms)
                && samples.len() <= 16_000 * 21
                && settings.operating_mode == OperatingMode::Live
                && !settings.require_wake_word
                && settings.capture_strategy != CaptureStrategy::ImageOnly,
            "{REPEAT}"
        );
        let client = self.ark.read().clone();
        let reviewed =
            voice_review::listen(&client, &settings, samples.clone(), || self.check().is_ok())
                .await;
        self.check()?;
        let reviewed =
            reviewed.map_err(|_| anyhow::anyhow!("语音结尾复核失败，未操作，请再说一次"))?;
        if focus::private_call(&reviewed) {
            bridge::request_stop();
            anyhow::bail!("麦克风已关");
        }
        if !unclear && comparison(&text) == comparison(&reviewed) {
            return Ok(text);
        }
        let recovered = extend(&text, &reviewed);
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "TAIL checked={} old={} review={} prefix={}",
            recovered.is_some(),
            text.chars().count(),
            reviewed.chars().count(),
            if comparison(&reviewed).starts_with(&comparison(&text)) {
                "true"
            } else if recovered.is_some() {
                "adjunct"
            } else {
                "false"
            }
        );
        #[cfg(feature = "desktop-check")]
        if recovered.is_none()
            && self.has_fixture()
            && self
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|d| d.join("synthetic-supervision").is_file())
        {
            eprintln!(
                "SYNTHETIC review={:?}",
                reviewed.chars().take(190).collect::<String>()
            );
        }
        let updated = recovered.context(REPEAT)?;
        let mut task = self.active_task.lock();
        ensure!(
            Arc::ptr_eq(&self.token, &self.interrupt.abort_flag())
                && task.goal.as_ref() == Some(&text),
            "{REPEAT}"
        );
        task.goal = Some(updated.clone());
        drop(task);
        bridge::set_task_caption(activity::caption(&updated, settings.operating_mode));
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_quantity_agreement_does_not_rewrite_the_command() {
        for (digits, spoken) in [
            ("6", "六"),
            ("10", "十"),
            ("17", "十七"),
            ("30", "三十"),
            ("91", "九十一"),
        ] {
            let old = format!("请在目录里选至少{digits}件的包装，进入详情，把两项编号填好，给");
            let verify = format!(
                "{}我看预览别定",
                old.replace(digits, spoken).replace('，', "")
            );
            assert_eq!(extend(&old, &verify), Some(format!("{old}我看预览，别定")));
            assert_eq!(extend(&old, &verify.replace(spoken, "十二")), None);
        }
        for (a, b) in [
            ("批号18", "批号十八"),
            ("B18件", "B十八件"),
            ("第18页", "第十八页"),
            ("18元", "十八元"),
            ("018人", "十八人"),
            ("1.18人", "1.十八人"),
            ("18号", "十八号"),
            ("18人", "一八人"),
            ("18人", "十七人"),
            ("18人", "一十八人"),
            ("18台", "十八件"),
        ] {
            assert_ne!(comparison(a), comparison(b));
        }
        for spoken in [
            "我们有十八人",
            "我们有 18 人",
            "我们有 18人",
            "我们有18 人",
            "我们有18人",
        ] {
            assert_eq!(comparison("我们有18人"), comparison(spoken));
        }
        for wrong in [
            "我们有1 8人",
            "我们有180 人",
            "我们有18.1人",
            "我们有1. 18人",
            "我们有 18 件",
        ] {
            assert_ne!(comparison("我们有18人"), comparison(wrong));
        }
        let phrase = "给62个人挑合适的时间，进他的详情页，填好申请单，最后";
        assert_eq!(
            extend(
                phrase,
                "给六十二个人挑合适的时间进它的详情页填好申请单最后只看预览"
            ),
            Some(format!("{phrase}只看预览"))
        );
        assert_eq!(
            extend(
                phrase,
                "给六十二个人挑合适的时间进它的明细页填好申请单最后只看预览"
            ),
            None
        );
        assert_ne!(comparison("给他一份资料"), comparison("给她一份资料"));
        let blocked = "按上面的要求筛选，填好两个编码后先别给我看";
        assert!(extend(blocked, &format!("{blocked}预览")).is_none());
    }
    #[test]
    fn final_preservation_clause_is_not_permission_to_guess() {
        let first = "打开能满足人数要求且最便宜的项目详情，照抄合同编号和设备编码，别改项目名";
        assert!(ends_with_constraint(first));
        let verify = |tail: &str| extend(first, &format!("{first}{tail}"));
        assert_eq!(
            verify("最后只看预览"),
            Some(format!("{first}，最后只看预览"))
        );
        assert_eq!(
            verify("给我看预览，别提交"),
            Some(format!("{first}，给我看预览，别提交"))
        );
        for unsafe_end in [
            "",
            "然后付款",
            "然后请联系同事",
            "然后开另外一项",
            "给我看预览再下载",
            "最后只看预览不要等待，直接确认",
        ] {
            assert!(verify(unsafe_end).is_none())
        }
        assert!(!ends_with_constraint("照抄这两个字段，别改名字"));
        assert!(!ends_with_constraint(&format!("{first}，停在预览")));
    }
    #[test]
    fn a_preposition_is_not_a_new_target_or_an_action() {
        let verify = |a: &str, b: &str| {
            let make = |span: &str| {
                format!("筛出容量超过十人的项目，{span}，打开详情，把产品编号和型号原样复制到空白栏位，停在预览不要")
            };
            let first = make(a);
            let check = format!("{}提交", make(b));
            assert_eq!(extend(&first, &check), Some(format!("{first}提交")));
            assert!(extend(&first, &check.replace("编号", "备注")).is_none());
            assert!(extend(&first, &check.replace("不要提交", "不要提交然后付款")).is_none());
        };
        verify(
            "再满足要求的项目里挑最低价的",
            "在满足要求的项目里挑最低价的",
        );
        verify("挑案中头算最便宜的", "挑按钟头算最便宜的");
        let rejects = |a: &str, b: &str| {
            let make = |x: &str| {
                format!("出差的同事需要车辆{x}最便宜的车，打开详情，把两个编号原样填写，保持备注，停在预览不要")
            };
            assert!(extend(&make(a), &format!("{}提交", make(b))).is_none());
        };
        rejects("再输入", "在输入");
        rejects("再支付", "在支付");
        rejects("发给李峰", "发给李锋");
        rejects("每人三十元", "每人四十元");
        rejects("给再合格的项目中", "给在合格的项目中");
        rejects("按钟头计算", "按小时计算");
        rejects("再满足要求的项目里选", "在满足要求的项目里挑");
    }
    #[test]
    fn only_a_corroborated_restrictive_tail() {
        let old = "打开供应商目录，把两项编号复制到申请单，不动名称给";
        let verify = |suffix: &str| extend(old, &format!("{old}{suffix}")).is_some();
        assert!(verify("我看预览，不要提交。"));
        assert!(verify("我看看预览就好。"));
        for v in [
            "",
            "我发给甲方",
            "我看预览然后付款",
            "我看预览提交",
            "我看预览，别提交直到我批准",
            "我看预览，然后打开收件箱",
        ] {
            assert!(!verify(v), "{v}")
        }
        assert!(extend(
            old,
            "打开客户目录，把两项编号复制到申请单，不动名称给我看预览。"
        )
        .is_none());
        assert!(!clipped("点击页面上的给我"));
        let no = "打开供应商目录，把两项编号复制到申请单，先不要";
        assert!(extend(no, &format!("{no}发送")).is_some());
    }
}
