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
const FORMAT_WORDS: &[&str] = &[
    "加粗",
    "粗体",
    "取消加粗",
    "不加粗",
    "去掉加粗",
    "斜体",
    "倾斜",
    "下划线",
    "bold",
    "unbold",
    "italic",
    "underline",
];
const WHOLE_DOC_WORDS: &[&str] = &[
    "全文",
    "整篇",
    "全篇",
    "整份",
    "全局",
    "通篇",
    "所有段落",
    "全部正文",
    "replaceall",
    "replaceentirebody",
];

/// Resolves the active user clauses after applying sequential `；`-separated mid-task corrections
/// (e.g. `"改第一段；不对，只改第二段"` drops superseded `"改第一段"`).
pub(super) fn effective_goal_clauses(goal: &str) -> Vec<&str> {
    let turns: Vec<&str> = goal
        .split(['；', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if turns.len() <= 1 {
        return turns;
    }
    // If a later turn contains an exclusive override ("只改", "改成改", "改为改", "重来只"),
    // keep from the latest exclusive override onward so superseded paragraph targets are revoked.
    if let Some(last_exclusive_idx) = turns.iter().rposition(|t| {
        has(
            t,
            &["只改", "仅改", "只把", "仅把", "改成第", "改为第", "换成改"],
        )
    }) {
        return turns[last_exclusive_idx..].to_vec();
    }
    turns
}

/// Paragraphs explicitly prohibited by negative clauses (e.g. `"别改第一段"`, `"不要动第3段"`).
pub(super) fn forbidden_paragraphs(goal: &str) -> HashSet<usize> {
    let mut denied = HashSet::new();
    for clause in goal.split(['，', ',', '。', '；', ';', '！', '？', '\n']) {
        if has(
            clause,
            &["别改", "不要改", "不改", "勿改", "不要动", "别动", "先别改"],
        ) {
            for (_, _, n) in references(clause) {
                denied.insert(n);
            }
        }
    }
    // If a later exclusive clause explicitly re-authorized a paragraph, un-deny it.
    let active = effective_goal_clauses(goal).join("；");
    for clause in active.split(['，', ',', '。', '；', ';', '！', '？', '\n']) {
        if !has(clause, NEGATIVE) && (has(clause, EDIT) || has(clause, FORMAT_WORDS)) {
            for (_, _, n) in references(clause) {
                denied.remove(&n);
            }
        }
    }
    denied
}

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

fn format_targets(goal: &str) -> HashSet<usize> {
    let mut ids = HashSet::new();
    if has(goal, WHOLE_DOC_WORDS) {
        return ids;
    }
    for clause in goal.split(['，', ',', '。', '；', ';', '！', '？', '\n']) {
        if has(clause, NEGATIVE) && !has(clause, &["取消加粗", "不加粗", "去掉加粗"]) {
            continue;
        }
        if has(clause, FORMAT_WORDS) || has(clause, EDIT) {
            for (_, _, n) in references(clause) {
                ids.insert(n);
            }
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

pub(super) fn format_only_goal(goal: &str) -> bool {
    let has_format = has(goal, FORMAT_WORDS);
    let has_text_edit = has(goal, EDIT)
        || has(
            goal,
            &[
                "替换", "换成", "换为", "删除", "删掉", "去掉", "移除", "复制", "粘贴", "拷贝",
                "照搬", "移到", "移动", "挪到", "插入", "新增", "补写", "补充", "replace", "copy",
                "move", "insert", "rewrite",
            ],
        );
    has_format && !has_text_edit
}

fn check_format_attributes_authorized(
    goal: &str,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
) -> Result<()> {
    ensure!(
        bold.is_some() || italic.is_some() || underline.is_some(),
        "格式操作必须明确指定 bold、italic 或 underline 目标值"
    );
    if let Some(want_b) = bold {
        if want_b {
            ensure!(
                has(goal, &["加粗", "粗体", "bold"]),
                "当前指令未授权设置加粗样式，已拒绝修改"
            );
        } else {
            ensure!(
                has(goal, &["取消加粗", "不加粗", "去掉加粗", "unbold", "常规"]),
                "当前指令未授权取消加粗样式，已拒绝修改"
            );
        }
    }
    if italic.is_some() {
        ensure!(
            has(goal, &["斜体", "倾斜", "italic"]),
            "当前指令未授权修改斜体样式，已拒绝越权样式变更"
        );
    }
    if underline.is_some() {
        ensure!(
            has(goal, &["下划线", "underline"]),
            "当前指令未授权修改下划线样式，已拒绝越权样式变更"
        );
    }
    Ok(())
}

pub(super) fn validate(plan: &Plan, goal: &str) -> Result<()> {
    validate_with_completed(plan, goal, &std::collections::BTreeSet::new())
}

pub(super) fn validate_with_completed(
    plan: &Plan,
    full_goal: &str,
    already_rewritten: &std::collections::BTreeSet<usize>,
) -> Result<()> {
    let active_turns = effective_goal_clauses(full_goal);
    let active_goal = active_turns.join("；");
    // When earlier turns' paragraphs were already rewritten in this task, scope the current
    // incremental patch to the latest turn unless the latest turn re-mentions earlier paragraphs.
    let latest_turn = active_turns.last().copied().unwrap_or(full_goal);
    let incremental_turn_only = !already_rewritten.is_empty() && active_turns.len() > 1;
    let scope_goal = if incremental_turn_only {
        latest_turn
    } else {
        active_goal.as_str()
    };

    let mut unique = HashSet::new();
    let mut moves = HashSet::new();
    let mut rewrites = HashSet::new();
    let denied = forbidden_paragraphs(full_goal);
    let mut requested = rewrite_targets(scope_goal);
    if !incremental_turn_only {
        for done_p in already_rewritten {
            requested.remove(done_p);
        }
    }
    let fmt_targets = format_targets(scope_goal);
    let only_format = format_only_goal(scope_goal);
    let whole_doc_authorized = has(scope_goal, WHOLE_DOC_WORDS) && !bulk_conflict(scope_goal);
    let mut touched = HashSet::new();

    for edit in &plan.edits {
        ensure!(
            unique.insert(serde_json::to_string(edit)?),
            "编辑计划有重复项，未写入"
        );
        if only_format {
            ensure!(
                matches!(edit, Edit::Format { .. }),
                "本次指令仅授权调整格式样式，禁止改动文档正文文字"
            );
        }
        match edit {
            Edit::Format {
                paragraph,
                bold,
                italic,
                underline,
                ..
            } => {
                ensure!(
                    !denied.contains(paragraph),
                    "第 {paragraph} 段已被用户明确禁止修改，未写入"
                );
                ensure!(
                    fmt_targets.is_empty() || fmt_targets.contains(paragraph),
                    "格式操作的目标段落（第 {paragraph} 段）不在指令授权范围内，未写入"
                );
                check_format_attributes_authorized(scope_goal, *bold, *italic, *underline)?;
            }
            Edit::Copy {
                paragraph,
                position,
                ..
            } => {
                ensure!(
                    !denied.contains(paragraph),
                    "目标段落已被用户禁止修改，未写入"
                );
                if *position == super::Placement::Replace {
                    touched.insert(*paragraph);
                }
            }
            Edit::Move {
                source, paragraph, ..
            } => {
                ensure!(
                    !denied.contains(source) && !denied.contains(paragraph),
                    "移动涉及被用户禁止修改的段落，未写入"
                );
                ensure!(moves.insert(*source), "同一段落有多个移动目标，未写入");
            }
            Edit::Insert {
                paragraph,
                position,
                ..
            } => {
                ensure!(
                    *position != super::Placement::Replace,
                    "insert 操作位置不能为 replace"
                );
                ensure!(
                    has(
                        scope_goal,
                        &[
                            "新增",
                            "补写",
                            "补充",
                            "插入",
                            "添加",
                            "增加",
                            "加一段",
                            "insert",
                        ],
                    ),
                    "当前指令未授权插入新段落，未写入"
                );
                let ins_refs: HashSet<usize> = references(scope_goal).map(|(_, _, n)| n).collect();
                ensure!(
                    ins_refs.is_empty() || whole_doc_authorized || ins_refs.contains(paragraph),
                    "插入位置段落编号与指令不一致，未写入"
                );
            }
            Edit::Rewrite { paragraph, .. } | Edit::Replace { paragraph, .. } => {
                ensure!(
                    !denied.contains(paragraph),
                    "第 {paragraph} 段已被用户明确禁止修改，未写入"
                );
                ensure!(
                    requested.is_empty() || requested.contains(paragraph),
                    "段落编号与指令不一致，未写入"
                );
                if matches!(edit, Edit::Rewrite { .. }) {
                    ensure!(rewrites.insert(*paragraph), "不能重复改写同一段，未写入");
                }
                touched.insert(*paragraph);
            }
            Edit::ReplaceAll { .. } => {
                ensure!(!bulk_conflict(scope_goal), "指定段落的替换不能扩大到全文");
                ensure!(
                    has(
                        scope_goal,
                        &[
                            "全文",
                            "全部",
                            "所有",
                            "整篇",
                            "整份",
                            "通篇",
                            "全篇",
                            "每一处",
                            "每个",
                            "批量",
                            "全局",
                            "replaceall",
                            "alloccurrences",
                            "everyoccurrence",
                        ],
                    ),
                    "当前指令未授权全文批量替换（仅限指定段落范围），未写入"
                );
            }
            Edit::ReplaceBody { .. } => {
                ensure!(!bulk_conflict(scope_goal), "指定段落的替换不能扩大到全文");
                ensure!(
                    whole_doc_authorized
                        && requested.is_empty()
                        && plan.edits.len() == 1
                        && has(
                            scope_goal,
                            &[
                                "全文换成",
                                "全文改成",
                                "正文全部替换成",
                                "全文替换为",
                                "全文替换成",
                                "全文换为",
                                "整篇替换成",
                                "整篇替换为",
                                "全文全部替换成",
                                "全文重写",
                                "重写全文",
                                "整篇改写",
                                "replaceentirebody",
                            ],
                        ),
                    "局部编辑指令严禁使用 replace_body 替换整篇文档，未写入"
                );
            }
        }
    }
    ensure!(requested.is_subset(&touched), "计划漏掉指定段落，未写入");
    for copy in [true, false] {
        for binding in transfers(scope_goal, copy)
            .into_iter()
            .filter(|tr| !tr.negated)
        {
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

/// Enforces STRICT per-item frozen checklist grants (`AuthorizedItemGrant`):
/// - Every edit in `plan.edits` MUST match a specific frozen grant by `(doc_target, original_sha256,
///   paragraph, exact operation & format attributes)`.
/// - Prevents cross-item permission borrowing (e.g., item 1's Rewrite grant on para 1 can NEVER
///   authorize a Rewrite on para 2 whose grant only permits FormatBold!).
/// - Allows explicit `bold: Some(false)` (with no other attributes) ONLY on cancelled bold paragraphs
///   so post-save mid-flight cancellation (`"不用加粗了，去掉加粗"`) can cleanly undo bold.
/// - Atomic all-or-nothing check: any single unauthorized edit rejects the ENTIRE plan before commit.
pub(super) fn validate_checklist_scope(
    plan: &Plan,
    cscope: &crate::task_ledger::ChecklistScope,
    target_original_sha256: &[u8; 32],
) -> Result<()> {
    let mut unique = HashSet::new();
    let mut rewrites = HashSet::new();

    let grant_matches_doc_and_para = |gr: &crate::task_ledger::AuthorizedItemGrant, para: usize| {
        let doc_ok = gr.doc_target.as_deref().is_none_or(|t| t == plan.target);
        let ver_ok = gr
            .original_sha256
            .as_ref()
            .is_none_or(|sha| sha == target_original_sha256);
        let para_ok = gr.paragraph.is_none_or(|p| p == para);
        doc_ok && ver_ok && para_ok
    };

    for edit in &plan.edits {
        ensure!(
            unique.insert(serde_json::to_string(edit)?),
            "编辑计划有重复项，未写入"
        );
        match edit {
            Edit::ReplaceAll { .. } | Edit::ReplaceBody { .. } => {
                anyhow::bail!("当前仅授权执行已选中的清单条目，禁止全文批量替换");
            }
            Edit::Format {
                paragraph,
                bold,
                italic,
                underline,
                ..
            } => {
                ensure!(
                    bold.is_some() || italic.is_some() || underline.is_some(),
                    "格式操作必须明确指定 bold、italic 或 underline 目标值"
                );
                // Explicit bold undo (`bold: Some(false)` only) on a cancelled bold paragraph:
                let is_bold_undo_for_cancelled = *bold == Some(false)
                    && italic.is_none()
                    && underline.is_none()
                    && (cscope.cancelled_all_bold
                        || cscope.cancelled_bold_paragraphs.contains(paragraph));
                if is_bold_undo_for_cancelled {
                    continue;
                }
                if *bold == Some(true)
                    && (cscope.cancelled_all_bold
                        || cscope.cancelled_bold_paragraphs.contains(paragraph))
                {
                    anyhow::bail!("第 {paragraph} 段的加粗要求已被用户取消，已拦截加粗写入");
                }
                if cscope.forbidden_paragraphs.contains(paragraph) {
                    anyhow::bail!("第 {paragraph} 段属于未选中或已取消的条目，禁止改动");
                }
                if *bold == Some(true) {
                    let has_bold_grant = cscope
                        .grants
                        .iter()
                        .any(|gr| grant_matches_doc_and_para(gr, *paragraph) && gr.allow_bold);
                    ensure!(
                        has_bold_grant,
                        "第 {paragraph} 段未获得加粗授权（或文档版本已变更），已拦截"
                    );
                }
                if italic.is_some() || underline.is_some() || *bold == Some(false) {
                    let has_other_fmt_grant = cscope.grants.iter().any(|gr| {
                        grant_matches_doc_and_para(gr, *paragraph) && gr.allow_other_format
                    });
                    ensure!(
                        has_other_fmt_grant,
                        "第 {paragraph} 段未获得对应样式格式授权，已拦截"
                    );
                }
            }
            Edit::Rewrite { paragraph, .. }
            | Edit::Replace { paragraph, .. }
            | Edit::Insert { paragraph, .. } => {
                ensure!(
                    !cscope.forbidden_paragraphs.contains(paragraph),
                    "第 {paragraph} 段属于未选中或已取消的条目，禁止改动"
                );
                let has_rewrite_grant = cscope
                    .grants
                    .iter()
                    .any(|gr| grant_matches_doc_and_para(gr, *paragraph) && gr.allow_rewrite);
                ensure!(
                    has_rewrite_grant,
                    "第 {paragraph} 段未获得正文改写授权（不可借用其他条目的改写权限），已拦截"
                );
                if matches!(edit, Edit::Rewrite { .. }) {
                    ensure!(rewrites.insert(*paragraph), "不能重复改写同一段，未写入");
                }
            }
            Edit::Copy { paragraph, .. } | Edit::Move { paragraph, .. } => {
                ensure!(
                    !cscope.forbidden_paragraphs.contains(paragraph),
                    "第 {paragraph} 段属于未选中或已取消的条目，禁止改动"
                );
                let has_rewrite_grant = cscope
                    .grants
                    .iter()
                    .any(|gr| grant_matches_doc_and_para(gr, *paragraph) && gr.allow_rewrite);
                ensure!(
                    has_rewrite_grant,
                    "第 {paragraph} 段未获得段落移动/复制授权，已拦截"
                );
            }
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
