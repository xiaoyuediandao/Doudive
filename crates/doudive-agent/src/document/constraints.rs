//! Bind explicit instructions to original paragraph IDs. The language model
//! can still plan edits by visible phrases without requiring line numbers.
use super::{compact, has, ordinal, Edit, Placement, Plan};

pub(super) fn references(text: &str) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    text.match_indices('第').filter_map(|(i, prefix)| {
        let tail = &text[i + prefix.len()..];
        let n = tail
            .find(|c: char| !c.is_ascii_digit() && !"〇零一二三四五六七八九十百千两".contains(c))?;
        if n == 0 || !tail[n..].starts_with('段') {
            return None;
        }
        Some((
            i,
            i + prefix.len() + n + '段'.len_utf8(),
            ordinal(&tail[..n])?,
        ))
    })
}

/// Only binds two adjacent references within a single clause.
/// E.g. "move paragraph A before paragraph B". No paths from the model.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(super) struct Transfer {
    op: &'static str,
    pub(super) source: usize,
    pub(super) paragraph: usize,
    pub(super) position: Option<Placement>,
    #[serde(skip)]
    direct: bool,
    #[serde(skip)]
    pub(super) negated: bool,
}

pub(super) fn transfers(goal: &str, is_copy: bool) -> Vec<Transfer> {
    let refs = references(goal).collect::<Vec<_>>();
    let mut out = vec![];
    for pair in refs.windows(2) {
        let (begin, left, a) = pair[0];
        let (right, end, b) = pair[1];
        let between = &goal[left..right];
        if between.contains(['。', '；', '\n', '！', '？', ';']) {
            continue;
        }
        let verbs: &[&str] = if is_copy {
            &[
                "复制到",
                "复制至",
                "拷贝到",
                "粘贴到",
                "粘贴至",
                "复制粘贴到",
                "照搬到",
                "复制并插入",
                "复制后插入",
            ]
        } else {
            &[
                "调到",
                "移到",
                "移动到",
                "挪到",
                "移至",
                "挪至",
                "拖到",
                "移动至",
                "拖拽到",
            ]
        };
        if !has(between, verbs) {
            continue;
        }
        let suffix = goal[end..].trim_start_matches('的');
        let expected = if suffix.starts_with('前') || suffix.starts_with("之前") {
            Some(Placement::Before)
        } else if suffix.starts_with('后') || suffix.starts_with("之后") {
            Some(Placement::After)
        } else {
            None
        };
        let clause = goal[..right]
            .rsplit(['。', '，', '；', ';', '！', '？', ','])
            .next()
            .unwrap_or("");
        let negated = has(
            clause,
            &[
                "别把",
                "不把",
                "切勿",
                "禁止",
                "不要",
                "不得",
                "不许",
                "无需",
                "别将",
                "不要将",
                "不用",
                "并非",
                "没有",
                "不可",
                "不能",
                "不移",
                "别移",
                "不复制",
                "别复制",
                "不挪",
                "勿挪",
                "别挪",
                "勿将",
            ],
        );
        let direct = expected.is_some()
            && verbs.contains(&between)
            && !goal[..begin].ends_with([
                '至', '到', '、', '和', '与', '及', '或', '从', '-', '～', '~',
            ])
            && !goal[end..].starts_with("前后")
            && !goal[end..].starts_with("前的")
            && !goal[end..].starts_with("后的");
        out.push(Transfer {
            op: if is_copy { "copy" } else { "move" },
            source: a,
            paragraph: b,
            position: expected,
            negated,
            direct,
        });
    }
    out
}

pub(super) fn transfer_matches(
    goal: &str,
    is_copy: bool,
    source: usize,
    target: usize,
    position: Placement,
) -> bool {
    let list = transfers(goal, is_copy);
    list.is_empty()
        || list.iter().any(|v| {
            !v.negated
                && v.source == source
                && v.paragraph == target
                && v.position.is_none_or(|p| p == position)
        })
}

/// Resolve an exact reversible mixup in a single numbered in-document
/// move. Never invent a paragraph ID, transfer between files or change a
/// side inferred from text. Any ambiguity goes back to strict validation.
pub(super) fn bind_move(goal: &str, plan: &mut Plan) {
    let moves = transfers(goal, false);
    let [binding] = moves.as_slice() else { return };
    if !binding.direct
        || binding.negated
        || binding.source == binding.paragraph
        || plan
            .edits
            .iter()
            .filter(|e| matches!(e, Edit::Move { .. }))
            .count()
            != 1
    {
        return;
    }
    for e in &mut plan.edits {
        if let Edit::Move {
            source,
            paragraph,
            position,
        } = e
        {
            if *paragraph == binding.source
                && *source == binding.paragraph
                && Some(*position) == binding.position
            {
                std::mem::swap(source, paragraph);
            }
        }
    }
}

pub(super) fn instructions(goal: &str) -> Vec<Transfer> {
    transfers(goal, true)
        .into_iter()
        .chain(transfers(goal, false))
        .filter(|v| !v.negated && v.position.is_some())
        .collect()
}

fn unquote(s: &str) -> String {
    s.chars()
        .filter(|c| !"\"'`“”‘’「」『』".contains(*c))
        .collect()
}

/// Preserve case and whitespace of delivered strings. Ignore layout and
/// quoting only when looking up a spoken/textual authorization.
pub(super) fn substitution_matches(goal: &str, old: &str, new: &str) -> bool {
    if old.trim().is_empty() || old == new {
        return false;
    }
    let a = compact(old);
    let b = compact(new);
    let text = unquote(goal);
    if !text.contains(&unquote(&a)) {
        return false;
    }
    if b.is_empty() {
        return new.is_empty()
            && has(
                &text,
                &["删除", "删掉", "去除", "去掉", "移除", "delete", "remove"],
            );
    }
    let (a, b) = (unquote(&a), unquote(&b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // A fully specified literal assignment is directional. Never allow
    // the presence of both strings alone to reverse that assignment.
    let verbs = [
        "改成",
        "改为",
        "换成",
        "换为",
        "替换为",
        "替换成",
        "变更为",
        "更换为",
        "替换到",
        "修改为",
    ];
    let forward = |from: &str, to: &str| {
        verbs.iter().any(|v| {
            ["", "统一", "全都", "全部", "都", "一律", "一并"]
                .iter()
                .any(|adv| text.contains(&format!("{from}{adv}{v}{to}")))
        }) || ["用", "使用", "改用", "采用"]
            .iter()
            .any(|v| text.contains(&format!("{v}{to}替换{from}")))
    };
    if forward(&a, &b) {
        return true;
    }
    if forward(&b, &a) {
        return false;
    }
    text.match_indices(&a).any(|(i, _)| {
        text[i + a.len()..]
            .split(['。', ';', '；', '！', '？'])
            .next()
            .is_some_and(|tail| tail.contains(&b))
    })
}

/// A paragraph number, price, or word fragment elsewhere in the prompt is
/// not by itself permission to replace a paragraph with that fragment.
pub(super) fn explicit_text(goal: &str, value: &str) -> bool {
    let v = compact(value);
    if v.is_empty() {
        return false;
    }
    let text = unquote(goal);
    let v = unquote(&v);
    if v.is_empty() {
        return false;
    }
    [
        "改为",
        "改成",
        "替换成",
        "替换为",
        "换成",
        "换为",
        "改写为",
        "修改为",
        "写成",
        "替换成以下内容",
        "正文为",
        "replacewith",
        "with",
    ]
    .iter()
    .any(|verb| {
        text.match_indices(verb).any(|(i, _)| {
            let tail = text[i + verb.len()..].trim_start_matches([':', '：']);
            tail.strip_prefix(&v).is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(['。', '，', '、', '；', '.', ',', '!', '！', ';'])
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Placement::*;
    #[test]
    fn transfers_follow_the_correct_order_and_side() {
        let t = "将第四段原样复制到乙的第213段之前。第55段挪到第九段后面。";
        assert!(transfer_matches(t, true, 4, 213, Before));
        assert!(!transfer_matches(t, true, 213, 4, Before));
        assert!(!transfer_matches(t, true, 4, 213, After));
        assert!(!transfer_matches(t, true, 4, 213, Replace));
        assert!(transfer_matches(t, false, 55, 9, After));
        assert!(!transfer_matches(t, false, 55, 9, Before));
        assert!(!transfer_matches(t, false, 4, 213, Before));
        assert!(transfer_matches(
            "把简介原样复制到第五段之前",
            true,
            1,
            5,
            Before
        ));
    }
    #[test]
    fn enforce_original_indices_only_for_an_explicit_unique_move() {
        let attempt = |text: &str| {
            let mut p = Plan {
                target: "d2".into(),
                edits: vec![Edit::Move {
                    source: 6,
                    paragraph: 17,
                    position: Before,
                }],
            };
            bind_move(text, &mut p);
            matches!(
                p.edits[0],
                Edit::Move {
                    source: 17,
                    paragraph: 6,
                    position: Before
                }
            )
        };
        assert!(attempt("把第十七段移动到第六段之前"));
        assert!(!attempt("不要把第十七段移动到第六段之前"));
        assert!(!attempt("把第十七段移动到第六段之后"));
        assert!(!attempt("把第五段至第十七段移动到第六段之前"));
        assert!(!attempt("把第十七段移动到第六段之前。第四段移到第八段后面"));
        assert!(!attempt("把第十一段移动到第六段之前"));
        assert!(!transfer_matches(
            "请不要把第四段移动到第七段之后",
            false,
            4,
            7,
            After
        ));
    }
    #[test]
    fn replacements_are_ordered_and_not_partial_authorizations() {
        assert!(substitution_matches(
            "全文将“旧名称”统一替换为“新名称”。",
            "旧名称",
            "新名称"
        ));
        assert!(!substitution_matches(
            "全文将“旧名称”统一替换为“新名称”。",
            "新名称",
            "旧名称"
        ));
        assert!(substitution_matches("用乙方替换甲方", "甲方", "乙方"));
        assert!(!substitution_matches("用乙方替换甲方", "乙方", "甲方"));
        assert!(!substitution_matches("全部替换乙方。", "乙方", ""));
        assert!(substitution_matches("删除所有测试编号", "测试编号", ""));
        assert!(!explicit_text("把第3段润色", "3"));
        assert!(explicit_text("将第五段改为“限期15天。”", "限期15天。"));
        assert!(!explicit_text("将第五段改为“限期15天。”", "限期1"));
        assert!(!explicit_text("把全文改为简洁风格", ""));
    }
}
