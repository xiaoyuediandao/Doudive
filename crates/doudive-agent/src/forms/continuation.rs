//! Continue a previously verified selection on its own detail view.
//! Local proposals cover complete, literal clauses only. The originating
//! record, source text, empty editors, protected values and final action
//! must all be independently identified. No network response or coordinate
//! is synthesized. Incomplete coverage falls back to ordinary planning.
use super::super::{advance, confirmation, destination, dictation, matching, protected};
use super::*;
use doudive_ark::ToolInvocation;
use doudive_macos_sys::AxEngine;

fn name_list(names: &[&str], phrase: &str) -> bool {
    let mut found = phrase
        .split(['和', '与', '、', '及', '跟'])
        .collect::<Vec<_>>();
    found.sort_unstable();
    found == names
}

fn copy_clause(s: &AxSnapshot, clause: &str, names: &[&str]) -> bool {
    copy_shape(
        clause,
        |list| name_list(names, list),
        |title| visible_title(s, title),
    )
}

fn visible_title(s: &AxSnapshot, title: &str) -> bool {
    s.elements
        .iter()
        .filter(|e| e.role == "AXStaticText" && !e.occluded && e.title == title)
        .count()
        == 1
}

fn copy_shape(clause: &str, labels: impl Fn(&str) -> bool, caption: impl Fn(&str) -> bool) -> bool {
    let text = clause.strip_prefix(['把', '将']).unwrap_or(clause);
    for word in [
        "逐字复制",
        "原样复制",
        "照抄",
        "复制",
        "抄录",
        "原样填好",
        "原样填入",
        "填入",
        "填到",
    ] {
        let Some((left, right)) = text.split_once(word) else {
            continue;
        };
        if left.is_empty() {
            if labels(right) {
                return true;
            }
            continue;
        }
        if !labels(left) {
            continue;
        }
        if right.is_empty() && !matches!(word, "填到" | "填入") {
            return true;
        }
        let to = right.strip_prefix('到').unwrap_or(right);
        let to = to.strip_suffix('里').unwrap_or(to);
        // The destination must be the visible form caption, not a
        // person's name, the system clipboard or a hidden destination.
        if (2..=20).contains(&to.chars().count())
            && to.ends_with(['单', '表', '栏', '区'])
            && to.chars().all(char::is_alphanumeric)
            && caption(to)
        {
            return true;
        }
    }
    false
}

fn preserved(clause: &str, name: &str) -> bool {
    ["保留", "不动", "别改", "别动", "不要改", "不要动", "不改"]
        .iter()
        .any(|k| clause.strip_prefix(k) == Some(name))
        || [
            "保持原样",
            "别改",
            "别动",
            "不换",
            "不改",
            "不变",
            "照旧",
            "不要改",
            "不要动",
        ]
        .iter()
        .any(|k| clause.strip_suffix(k) == Some(name))
}

// Only a single explicit instruction, no conditions or transformation.
// The prior table selection has already been executed and verified.
pub(in crate::orchestrator) fn tail(goal: &str) -> Option<&str> {
    if goal.chars().count() > 180
        || goal.contains([
            '?', '？', '假', '若', '禁', '勿', '等', '或', '除', '仅', '暂', '先', '“', '”', '"',
            '「', '」', '\n',
        ])
        || [
            "如果",
            "同意",
            "之前",
            "询问",
            "批准",
            "确保",
            "确认后",
            "允许",
            "每个",
            "每一",
            "分别",
            "之后再",
            "不用",
            "不必",
            "不是",
            "不要把",
            "不要将",
            "部分",
            "前面",
            "后面",
            "截取",
            "合并",
        ]
        .iter()
        .any(|w| goal.contains(w))
    {
        return None;
    }
    let mut parts = ["详细信息", "明细", "详情"]
        .into_iter()
        .flat_map(|word| goal.match_indices(word));
    let (i, k) = parts.next()?;
    let prefix = &goal[..i];
    if parts.next().is_some()
        || prefix.contains(['别', '无', '没', '停'])
        || crate::orchestrator::decision::rank::other_negation(prefix)
        || [
            "发送", "提交", "复制", "填写", "写入", "替换", "检查", "付款", "输入", "邮件", "删除",
            "预览",
        ]
        .iter()
        .any(|w| prefix.contains(w))
    {
        return None;
    }
    let rest = &goal[i + k.len()..];
    Some(rest.strip_prefix('页').unwrap_or(rest))
}

/// The entire source pane and all destinations must be separated. A
/// single label on the requested side cannot authorize a mixed transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}
fn source_side(pairs: impl Iterator<Item = (i32, i32, i32, i32)>) -> Option<Side> {
    let mut left = (i32::MAX, i32::MIN);
    let mut right = left;
    let mut total = 0;
    for (a, b, c, d) in pairs {
        if a >= b || c >= d {
            return None;
        }
        left = (left.0.min(a), left.1.max(b));
        right = (right.0.min(c), right.1.max(d));
        total += 1;
    }
    if total < 2 {
        return None;
    }
    if left.1.saturating_add(8) < right.0 {
        Some(Side::Left)
    } else if right.1.saturating_add(8) < left.0 {
        Some(Side::Right)
    } else {
        None
    }
}
fn group_clause(s: &AxSnapshot, clause: &str, count: usize, side: Side) -> bool {
    group_shape(clause, count, side, |title| visible_title(s, title))
}
fn group_shape(clause: &str, count: usize, side: Side, caption: impl Fn(&str) -> bool) -> bool {
    let body = clause.strip_prefix(['把', '将']).unwrap_or(clause);
    let (source, dest) = match side {
        Side::Left => ("左", "右"),
        Side::Right => ("右", "左"),
    };
    let Some((before, after)) = body.split_once(source) else {
        return false;
    };
    let Some(after) = after.strip_prefix(['面', '边', '侧']) else {
        return false;
    };
    if !(2..=6).contains(&count) {
        return false;
    }
    let exact = |raw: &str, blank: bool| {
        let forms = ["", "", "两", "三", "四", "五", "六"];
        [count.to_string(), forms[count].to_owned()]
            .iter()
            .any(|num| {
                raw.strip_prefix(num).is_some_and(|object| {
                    matches!(object, "个空" | "个空格" | "处空白" | "个空栏")
                        || (!blank
                            && matches!(
                                object,
                                "个编号" | "个编码" | "个代码" | "处编号" | "个标识"
                            ))
                })
            })
    };
    // Counted identifiers copied in the explicitly named direction.
    if let Some(verbs) = ["参照", "照着", "对照", "按照", "从"]
        .iter()
        .find_map(|v| before.strip_suffix(v))
        .filter(|prefix| !prefix.is_empty())
    {
        if !exact(verbs, false) {
            return false;
        }
        let text = after.strip_prefix("的原文").unwrap_or(after);
        return ["填到", "填入", "抄到", "复制到"].iter().any(|v| {
            text.strip_prefix(v)
                .and_then(|end| end.strip_prefix(dest))
                .is_some_and(|end| matches!(end, "边" | "面" | "侧"))
        });
    }
    // A unique form caption and an exact number of blanks, on a page
    // with no other writable controls except those explicitly preserved.
    if !matches!(before, "参照" | "照着" | "对照" | "按照" | "根据") {
        return false;
    }
    let text = [
        "的原文",
        "的信息",
        "的资料",
        "的内容",
        "原文",
        "资料",
        "信息",
    ]
    .iter()
    .find_map(|v| after.strip_prefix(v))
    .unwrap_or(after);
    let Some(text) = ["补齐", "填满", "填好", "补全"]
        .iter()
        .find_map(|v| text.strip_prefix(v))
    else {
        return false;
    };
    let Some((title, items)) = text.split_once(['上', '里']) else {
        return false;
    };
    if !title.ends_with(['表', '单', '卡'])
        || !(2..=20).contains(&title.chars().count())
        || !title.chars().all(char::is_alphanumeric)
        || !exact(items.strip_prefix('的').unwrap_or(items), true)
    {
        return false;
    }
    caption(title)
}

// Lexical preflight for an independently admitted *selection*. It never
// supplies form values. The actual transfer requires every live binding,
// label, side, count, kept value and button to pass prepare() below.
pub(in crate::orchestrator) fn preview_sequence(rest: &str) -> bool {
    if rest.chars().count() > 110 {
        return false;
    }
    let label = |value: &str| {
        (1..=14).contains(&value.chars().count())
            && value
                .chars()
                .all(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
            && !value.contains('最')
            && !value.contains([
                '再', '别', '不', '才', '但', '要', '选', '换', '挑', '找', '筛', '超', '第', '需',
                '还', '比', '另', '转', '发', '改', '限', '低', '高',
            ])
            && !matching::sensitive(value)
    };
    let labels = |list: &str| {
        let mut names = list.split(['和', '与', '跟', '及', '、']);
        (2..=6).contains(&names.clone().count())
            && names.all(|name| {
                label(name)
                    && [
                        "编号", "编码", "代码", "代号", "型号", "序号", "单号", "货号", "标识",
                    ]
                    .iter()
                    .any(|s| name.ends_with(s))
            })
    };
    let transfer = |first: &str| {
        copy_shape(first, labels, label)
            || (2..=6).any(|n| {
                [Side::Left, Side::Right]
                    .into_iter()
                    .any(|side| group_shape(first, n, side, label))
            })
    };
    let keep = |part: &str| {
        part.char_indices().any(|(i, _)| {
            let (a, b) = part.split_at(i);
            (label(a) && preserved(part, a)) || (label(b) && preserved(part, b))
        })
    };
    let divider = |c: char| "，。；,;！! ".contains(c);
    let covered = |prefix: &str| {
        let mut parts = prefix.split(divider).filter(|s| !s.is_empty());
        let Some(first) = parts.next() else {
            return false;
        };
        // ASR punctuation is optional at a boundary only if both
        // complete grammatical units can be matched independently.
        parts.all(keep)
            && (transfer(first)
                || first.char_indices().rev().take(22).any(|(i, _)| {
                    let (copy, remaining) = first.split_at(i);
                    keep(remaining) && transfer(copy)
                }))
    };
    let rest = rest.trim_end_matches(divider);
    let Some((before, after)) = rest.split_once("预览") else {
        return false;
    };
    if after.contains("预览") {
        return false;
    }
    let follow = if destination::preview_exclusion(after) {
        format!("，{after}")
    } else {
        after.to_owned()
    };
    // No unknown clauses may be hidden by preview_stop, which considers
    // only the final affirmative clause.
    if !follow
        .split(divider)
        .skip(1)
        .all(|s| s.is_empty() || destination::preview_exclusion(s))
    {
        return false;
    }
    before
        .char_indices()
        .rev()
        .take(10)
        .take_while(|(_, c)| !divider(*c))
        .any(|(i, _)| {
            let (prefix, end) = before.split_at(i);
            let finish = format!("{end}预览{follow}");
            destination::preview_stop(&finish).as_deref() == Some("预览") && covered(prefix)
        })
}

fn covered(
    s: &AxSnapshot,
    goal: &str,
    names: &[&str],
    kept: &[&str],
    button: &str,
    group: Option<Side>,
) -> bool {
    let Some(tail) = tail(goal) else { return false };
    let mut clauses = tail
        .split(['，', '。', '；', ',', ';', '！', '!'])
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let Some(transfer) = clauses.next() else {
        return false;
    };
    if !match group {
        Some(side) => group_clause(s, transfer, names.len(), side),
        None => copy_clause(s, transfer, names),
    } {
        return false;
    }
    let mut pending = kept.to_vec();
    for _ in 0..pending.len() {
        let Some(part) = clauses.next() else {
            return false;
        };
        let Some(i) = pending.iter().position(|name| preserved(part, name)) else {
            return false;
        };
        pending.swap_remove(i);
    }
    let remaining = clauses.collect::<Vec<_>>();
    let Some(last) = remaining.first() else {
        return false;
    };
    if remaining.len() == 1 && confirmation::compare_last(last, button) {
        return true;
    }
    let end = remaining.join("，");
    destination::preview_stop(&end).as_deref() == Some(button)
        && last.contains(button)
        && remaining.iter().skip(1).all(|v| {
            destination::exclusion(v) || matches!(*v, "别订" | "别定" | "不要定" | "不要订")
        })
}

pub(in crate::orchestrator) fn prepare(
    s: &AxSnapshot,
    goal: &str,
    bindings: &[Binding],
    button_id: &str,
    ax: &AxEngine,
) -> Option<(ToolInvocation, advance::Next)> {
    if !(2..=6).contains(&bindings.len())
        || !advance::valid(s)
        || s.web.as_ref()?.in_dialog
        || !s.document.as_ref()?.is_current()
    {
        return None;
    }
    let button = &s.elements.iter().find(|e| e.id == button_id)?.title;
    let group = if bindings
        .iter()
        .any(|b| !goal.contains(&b.destination.title))
    {
        let fields = group_targets(s, goal)?;
        if fields.len() != bindings.len()
            || !fields
                .iter()
                .all(|e| bindings.iter().any(|b| b.id() == e.id))
        {
            return None;
        }
        Some(source_side(bindings.iter().map(|b| {
            (b.source.x1, b.source.x2, b.destination.x1, b.destination.x2)
        }))?)
    } else {
        None
    };
    let mut names = Vec::new();
    for b in bindings {
        let e = &b.destination;
        if b.proposed
            || e.role != "AXTextField"
            || !e.value.is_empty()
            || matching::sensitive(&e.title)
            || ![
                "编号", "编码", "代码", "代号", "型号", "序号", "单号", "货号", "标识",
            ]
            .iter()
            .any(|key| e.title.ends_with(key))
            || !e.title.chars().all(char::is_alphanumeric)
            || dictation::asks_to_keep(goal, &e.title)
            || goal.matches(&e.title).count() != usize::from(group.is_none())
            || b.reviewed_literal().is_none()
            || !identifier(&e.title, &b.text)
            || !s
                .unique_control(&e.title, true)
                .is_some_and(|item| item.id == e.id)
        {
            return None;
        }
        names.push(e.title.as_str());
    }
    names.sort_unstable();
    if names.windows(2).any(|a| a[0] == a[1]) {
        return None;
    }
    let mut kept = Vec::new();
    for e in s.elements.iter().filter(|e| advance::editable(e)) {
        if bindings.iter().any(|b| b.id() == e.id) {
            continue;
        }
        if e.role != "AXTextField"
            || e.value.is_empty()
            || e.occluded
            || !e.enabled
            || !dictation::asks_to_keep(goal, &e.title)
            || matching::sensitive(&e.title)
            || goal.matches(&e.title).count() != 1
            || !s
                .unique_control(&e.title, true)
                .is_some_and(|f| f.id == e.id)
        {
            return None;
        }
        kept.push(e.title.as_str());
    }
    #[cfg(feature = "desktop-check")]
    eprintln!(
        "CONTINUATION covered={} blanks={} kept={}",
        covered(s, goal, &names, &kept, button, group),
        names.len(),
        kept.len()
    );
    if !covered(s, goal, &names, &kept, button, group) {
        return None;
    }
    let ids = bindings
        .iter()
        .map(|b| b.id().to_owned())
        .collect::<Vec<_>>();
    let mut inv = ToolInvocation {
        call_id: String::new(),
        name: "gui_copy_fields".into(),
        arguments_raw: json!({"ids":ids,"after":button_id}).to_string(),
        action: AgentAction::CopyFields { ids },
    };
    protected::guard(Some(s), goal, &inv.action).ok()?;
    resolve(&mut inv.action, bindings).ok()?;
    let next = advance::copied(s, button_id, bindings, &inv, ax)?;
    Some((inv, next))
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{control, view};
    use super::*;
    #[test]
    fn all_blank_identifiers_must_have_the_same_direction_and_exact_count() {
        assert_eq!(
            source_side([(10, 80, 200, 300), (20, 70, 210, 302)].into_iter()),
            Some(Side::Left)
        );
        assert_eq!(
            source_side([(200, 310, 10, 120), (230, 360, 15, 89)].into_iter()),
            Some(Side::Right)
        );
        assert_eq!(
            source_side([(10, 120, 200, 310), (230, 360, 15, 89)].into_iter()),
            None
        );
        assert_eq!(
            source_side([(10, 120, 200, 310), (148, 250, 270, 432)].into_iter()),
            None
        );
        let s = view(vec![control("AXStaticText", "出库表", 510, 440)]);
        let valid = |t: &str| group_clause(&s, t, 3, Side::Left);
        assert!(valid("把三个编码照着左边填到右边"));
        assert!(valid("参照左边的原文补齐出库表上的三个空"));
        for invalid in [
            "把三个编码照着右边填到左边",
            "把两个编码照着左边填到右边",
            "把三个编码照着左边填到右边再发出",
            "把三个编码照着左边填到右边前两位",
            "参照左边的资料补齐出库单上三个空",
            "根据左侧原文填满出库表上两个空",
            "别把三个编码照着左边填到右边",
        ] {
            assert!(!valid(invalid), "{invalid}");
        }
    }

    #[test]
    fn strict_coverage_requires_every_label_and_only_one_preview() {
        let s = view(vec![control("AXStaticText", "盘点表", 510, 450)]);
        let accepts = |cmd: &str| {
            covered(
                &s,
                cmd,
                &["库位编号", "物料编码"],
                &["批次名"],
                "预览",
                None,
            )
        };
        assert!(accepts("找到金额最低的记录打开明细，把物料编码和库位编号复制到盘点表，保留批次名，停在预览，不要提交"));
        assert!(accepts(
            "打开详情页，照抄库位编号及物料编码，批次名不变，最后只看预览"
        ));
        assert!(accepts(
            "进入详细信息，将物料编码和库位编号原样填好，不动批次名，点预览就停"
        ));
        let base = "进入明细，把物料编码和库位编号复制到盘点表，批次名不变，停在预览";
        for (a, b) in [
            ("进入", "先等我确认进入"),
            ("进入", "如果管理员批准，进入"),
            ("进入", "不要进入"),
            ("进入", "发邮件然后进入"),
            ("把", "不要把"),
            ("复制", "复制后润色再写"),
            ("物料编码", "物料代号"),
            ("库位编号", "批次名"),
            ("盘点表", "发货单"),
            ("盘点表", "剪贴板"),
            ("批次名不变", "换批次名"),
            ("批次名不变，", ""),
            ("停在预览", "保存后停在预览"),
            ("停在预览", "停在预览，发给主管"),
            ("复制", "删掉末尾再复制"),
            ("库位编号", "库位编号中的前三位"),
        ] {
            assert!(!accepts(&base.replace(a, b)), "{b}");
        }
    }
}
