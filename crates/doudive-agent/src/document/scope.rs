//! Cross-check a proposed multi-action edit against the original request.
//! Index checks are global to the plan, even when another clause concerns
//! an entire file or a second document.
use super::{
    constraints::{references, transfers},
    has, Edit, Plan,
};
use anyhow::{ensure, Result};
use std::collections::HashSet;

const EDIT: &[&str] = &[
    "精简",
    "润色",
    "改写",
    "改为",
    "改成",
    "修改",
    "替换为",
    "替换成",
    "改得",
    "调整措辞",
    "优化措辞",
    "重写",
    "缩写",
];
const NEGATIVE: &[&str] = &[
    "禁止",
    "别把",
    "不要",
    "无需",
    "不用",
    "别改",
    "不得",
    "不改",
    "勿改",
    "不对",
    "仅检查",
    "先别",
    "不可",
];
fn rewrite_targets(goal: &str) -> HashSet<usize> {
    let mut ids = HashSet::new();
    for clause in goal.split(['，', ',', '。', '；', ';', '！', '？', '\n']) {
        if !has(clause, EDIT)
            || has(clause, NEGATIVE)
            || has(
                clause,
                &[
                    "全文",
                    "整篇",
                    "全篇",
                    "全局",
                    "复制",
                    "粘贴",
                    "挪到",
                    "移到",
                    "移动至",
                    "移至",
                    "到第",
                    "至第",
                    "插入",
                    "之间",
                    "新增",
                    "之前",
                    "之后",
                    "后面",
                    "前面",
                ],
            )
        {
            continue;
        }
        let refs = references(clause).collect::<Vec<_>>();
        if let [(_, _, n)] = refs.as_slice() {
            ids.insert(*n);
        }
    }
    ids
}
fn bulk_conflict(goal: &str) -> bool {
    // "all occurrences in paragraph N" does not authorize a whole-file edit.
    goal.split(['。', '；', ';', '！', '？', '\n'])
        .any(|clause| {
            references(clause).next().is_some()
                && has(clause, &["所有", "每一处", "全部", "每个", "批量"])
                && !has(clause, &["全文", "全局", "整篇", "整份", "全篇"])
                && has(
                    clause,
                    &[
                        "替换",
                        "改为",
                        "修改为",
                        "改成",
                        "换为",
                        "换成",
                        "删除",
                        "去掉",
                    ],
                )
        })
}
pub(super) fn validate(plan: &Plan, goal: &str) -> Result<()> {
    let mut unique = HashSet::new();
    let mut moves = HashSet::new();
    let mut rewrites = HashSet::new();
    let requested = rewrite_targets(goal);
    let mut touched = HashSet::new();
    for edit in &plan.edits {
        ensure!(
            unique.insert(serde_json::to_string(edit)?),
            "编辑计划有重复项，未写入"
        );
        match edit {
            Edit::Copy {
                paragraph,
                position: super::Placement::Replace,
                ..
            } => {
                touched.insert(*paragraph);
            }
            Edit::Move { source, .. } => {
                ensure!(moves.insert(*source), "同一段落有多个移动目标，未写入")
            }
            Edit::Rewrite { paragraph, .. } | Edit::Replace { paragraph, .. } => {
                ensure!(
                    requested.is_empty() || requested.contains(paragraph),
                    "段落编号与指令不一致，未写入"
                );
                if matches!(edit, Edit::Rewrite { .. }) {
                    ensure!(rewrites.insert(*paragraph), "不能重复改写同一段，未写入");
                }
                touched.insert(*paragraph);
            }
            Edit::ReplaceAll { .. } | Edit::ReplaceBody { .. } => {
                ensure!(!bulk_conflict(goal), "指定段落的替换不能扩大到全文")
            }
            _ => {}
        }
    }
    ensure!(requested.is_subset(&touched), "计划漏掉指定段落，未写入");
    for copy in [true, false] {
        for binding in transfers(goal, copy).into_iter().filter(|tr| !tr.negated) {
            let count = plan
                .edits
                .iter()
                .filter(|e| {
                    let (source, paragraph, position) = match e {
                        Edit::Copy {
                            source,
                            paragraph,
                            position,
                            ..
                        } if copy => (*source, *paragraph, *position),
                        Edit::Move {
                            source,
                            paragraph,
                            position,
                        } if !copy => (*source, *paragraph, *position),
                        _ => return false,
                    };
                    source == binding.source
                        && paragraph == binding.paragraph
                        && binding.position.is_none_or(|p| p == position)
                })
                .count();
            ensure!(count == 1, "指定的复制或移动缺漏或重复，未写入");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Placement;
    use super::*;
    fn edits(list: Vec<Edit>) -> Plan {
        Plan {
            target: "d2".into(),
            edits: list,
        }
    }
    fn copy(source: usize, paragraph: usize) -> Edit {
        Edit::Copy {
            from: "d1".into(),
            source,
            paragraph,
            position: Placement::After,
        }
    }
    fn rewrite(n: usize) -> Edit {
        Edit::Rewrite {
            paragraph: n,
            text: "新内容".into(),
        }
    }
    fn bulk() -> Edit {
        Edit::ReplaceAll {
            find: "旧词".into(),
            text: "新词".into(),
        }
    }
    #[test]
    fn edits_across_files_keep_their_local_targets() {
        let goal = "把甲第12段复制到乙第57段之后。全文把旧词替换为新词，再润色第九段。";
        assert!(validate(&edits(vec![copy(12, 57), bulk(), rewrite(9)]), goal).is_ok());
        assert!(validate(&edits(vec![copy(12, 57), bulk(), rewrite(8)]), goal).is_err());
        assert!(validate(&edits(vec![copy(12, 57), bulk()]), goal).is_err());
        assert!(validate(
            &edits(vec![copy(12, 57), copy(12, 57), bulk(), rewrite(9)]),
            goal
        )
        .is_err());
    }
    #[test]
    fn the_entire_plan_must_be_present() {
        let goal = "把第3段复制到第8段后面，再把第5段复制到第20段后面。";
        assert!(validate(&edits(vec![copy(3, 8)]), goal).is_err());
        assert!(validate(&edits(vec![copy(3, 8), copy(5, 20)]), goal).is_ok());
        assert!(validate(&edits(vec![bulk()]), "把第六段里所有旧词替换为新词").is_err());
        assert!(validate(&edits(vec![rewrite(3)]), "精简第3段。润色第4段。").is_err());
        assert!(validate(
            &edits(vec![rewrite(3), rewrite(4)]),
            "精简第3段。润色第4段。"
        )
        .is_ok());
    }
}
