//! Bind a relative condition before dispatch. The screen actor owns
//! the field and replacement. An independent tool-free reader supplies
//! a relation, never a row value, click, offset or document fragment.
use super::*;
use serde::Deserialize;
use std::hash::{BuildHasher, RandomState};

use doudive_ark::types::{EditSelection, RecordOrder as Order};

// No part of a document, proposed value, rule or external error is kept
// in the failure. Both the next stateless turn and the local log get
// a reason, not an answer to copy from the other decision maker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::orchestrator) enum Issue {
    Changed,
    Field,
    Single,
    Unclear,
    Format,
    Quote,
    Order,
    Rank,
    Tied,
    Name,
    Anchor,
    Replacement,
}

impl Issue {
    pub(in crate::orchestrator) fn guidance(self) -> &'static str {
        match self {
            Self::Changed => "核对时窗口或原文变了。按新画面重新定位，不沿用旧编号。",
            Self::Field => "未能核实聚焦的原编辑区。只使用本帧提供的正文和控件编号。",
            Self::Single => "此处只接受一处局部修订。不能批量改写或使用 all。",
            Self::Unclear => "独立核对无法确定选择条件或替换值。不要猜测或改用直接输入。",
            Self::Format => "独立核对的返回格式无效。按原话保留选择条件，不要改猜另一项。",
            Self::Quote => "独立核对的条件或新词未逐字对应原话。只按用户原话选择，不改变目标。",
            Self::Order => {
                "两次独立判断的选择方式或顺序不一致。区分按值排序、原文顺序和明确名称，按原话核实。"
            }
            Self::Rank => "名次不一致或超出范围。核实原话中的次序，不要把行号当成排序名次。",
            Self::Tied => "所选名次出现并列，不能凭位置猜测。缺少区分条件时请暂停。",
            Self::Name => "原话指定的名称或值未能唯一对应记录。不要改用猜测的行号。",
            Self::Anchor => "原文片段与独立定位结果不一致。按工具要求只填原词和新词，不附加整行。",
            Self::Replacement => {
                "替换文字与独立核对结果不一致。原样使用用户指定的新词，不要添加标点或上下文。"
            }
        }
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.guidance())
    }
}
impl std::error::Error for Issue {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    order: Order,
    rank: usize,
    reference: String,
    replacement: String,
}

pub(in crate::orchestrator) struct Scope {
    old: String,
    rows: usize,
    column: usize,
    separators: String,
    salt: RandomState,
    stamp: u64,
}

impl Scope {
    pub(in crate::orchestrator) fn offer(scene: &desktop::Scene, goal: &str) -> Option<Self> {
        let e = local_editor(scene.controls.as_ref()?)?;
        Self::detect(&scene.handles.original_value(e)?, goal)
    }

    fn detect(text: &str, goal: &str) -> Option<Self> {
        if text.len() > Edit::MAX_BYTES
            || brain::sensitive(goal)
            || forms::matching::private_context(goal)
        {
            return None;
        }
        let first = text.lines().find(|s| s.chars().any(char::is_numeric))?;
        // A repeated word must be explicit in the user request. Only the
        // user's copy may be used in either prompt. Avoid an unbounded
        // search or inferring which of several columns the user means.
        let mut words = first.split_whitespace().filter_map(|v| {
            if v.chars().any(char::is_numeric) || v.chars().count() < 2 {
                return None;
            }
            goal.get(receipt::from_request(goal, v)?)
        });
        let mut eligible = None;
        for word in words.by_ref().take(8) {
            if let Some(data) = comparison::records(text, word) {
                if eligible.is_some() {
                    return None;
                }
                let salt = RandomState::new();
                eligible = Some(Self {
                    old: word.to_owned(),
                    rows: data.rows.len(),
                    column: data.column,
                    separators: data.separators,
                    stamp: salt.hash_one((goal, text)),
                    salt,
                });
            }
        }
        if words.next().is_some() {
            return None;
        }
        eligible
    }

    pub(in crate::orchestrator) fn request(&self, goal: &str) -> Value {
        json!({"goal":goal,"old":self.old,"rows":self.rows,
            "numeric_column":self.column,"separators":self.separators})
    }

    pub(in crate::orchestrator) fn describe(&self, tool: &mut Value) {
        tool["parameters"]["required"] = json!(["field", "selection", "changes"]);
        tool["parameters"]["properties"]["selection"] = json!({
            "type":"object","additionalProperties":false,"required":["order","rank"],
            "description":"按用户原始条件指定哪条。数值从小到大或从早到晚用 ascending，反向用 descending。原顺序用 forward，倒数用 reverse。整篇绝对行号用 line。按原话明确的名称或值用 named。rank 取用户指定的名次，从 1 起，极值或 named 用 1。不要按画面猜行号。",
            "properties":{
                "order":{"type":"string","enum":["ascending","descending","forward","reverse","line","named"]},
                "rank":{"type":"integer","minimum":1}
            }
        });
        tool["description"]=json!("当前唯一聚焦的正文存在同列重复原词。需要改该词时，field 用本帧控件编号，changes 只给一项，find 只给原词本身，replacement 只给用户明说的替换词，不加整行、空格、换行、行号或 all。客户端会独立核实用户指定的唯一位置，无法确认则不写。");
        tool["parameters"]["properties"]["changes"]["items"]["properties"]["find"]["description"] = json!(
            format!("用户原话中与同列重复项逐字相同的原词为「{}」。", self.old)
        );
    }

    pub(in crate::orchestrator) fn current(
        &self,
        original: &desktop::Scene,
        latest: &desktop::Scene,
        goal: &str,
    ) -> bool {
        if !view::Surface::capture(original).is_some_and(|w| w.contains(latest)) {
            return false;
        }
        let Some(before) = original.controls.as_ref().and_then(local_editor) else {
            return false;
        };
        let Some(after) = latest.controls.as_ref().and_then(local_editor) else {
            return false;
        };
        original
            .handles
            .control_identity(before)
            .is_some_and(|id| id.matches(&latest.handles, after))
            && latest
                .handles
                .original_value(after)
                .is_some_and(|text| self.salt.hash_one((goal, text.as_str())) == self.stamp)
    }

    fn choose(&self, text: &str, goal: &str, rule: &Rule) -> Result<usize, Issue> {
        if self.salt.hash_one((goal, text)) != self.stamp {
            return Err(Issue::Changed);
        }
        if rule.reference.trim().is_empty()
            || rule.reference.chars().count() > 96
            || !goal.contains(&rule.reference)
            || rule.reference.contains(&self.old)
            || rule.reference.contains(&rule.replacement)
            || rule.replacement == self.old
            || receipt::from_request(goal, &rule.replacement).is_none()
        {
            return Err(Issue::Quote);
        }
        let index = rule.rank.checked_sub(1).ok_or(Issue::Rank)?;
        let mut rows = comparison::records(text, &self.old)
            .ok_or(Issue::Changed)?
            .rows;
        match rule.order {
            Order::Line => {
                return rows
                    .iter()
                    .any(|(n, _)| *n == rule.rank)
                    .then_some(rule.rank)
                    .ok_or(Issue::Rank)
            }
            Order::Named => {
                if rule.rank != 1 {
                    return Err(Issue::Rank);
                }
                let mut found = rows.iter().filter_map(|(n, _)| {
                    let line = text.lines().nth(n - 1)?;
                    receipt::from_request(line, &rule.reference).map(|_| *n)
                });
                let item = found.next().ok_or(Issue::Name)?;
                return found.next().is_none().then_some(item).ok_or(Issue::Name);
            }
            Order::Forward => {}
            Order::Reverse => rows.reverse(),
            Order::Ascending | Order::Descending => {
                rows.sort_unstable_by(|a, b| a.1.cmp(&b.1));
                if matches!(rule.order, Order::Descending) {
                    rows.reverse();
                }
                let (_, key) = rows.get(index).ok_or(Issue::Rank)?;
                if rows.iter().filter(|(_, v)| v == key).nth(1).is_some() {
                    return Err(Issue::Tied);
                }
            }
        }
        rows.get(index).map(|(n, _)| *n).ok_or(Issue::Rank)
    }

    pub(super) fn apply(
        &self,
        text: &str,
        goal: &str,
        edit: &Edit,
        selection: EditSelection,
        answer: Value,
    ) -> Result<String, Issue> {
        edit.validate().map_err(|_| Issue::Single)?;
        let [change] = edit.changes.as_slice() else {
            return Err(Issue::Single);
        };
        if change.all {
            return Err(Issue::Single);
        }
        if answer.as_object().is_some_and(|obj| obj.is_empty()) {
            return Err(Issue::Unclear);
        }
        let rule = serde_json::from_value::<Rule>(answer).map_err(|_| Issue::Format)?;
        if rule.order != selection.order {
            return Err(Issue::Order);
        }
        if rule.rank != selection.rank {
            return Err(Issue::Rank);
        }
        let line = self.choose(text, goal, &rule)?;
        if change.find == self.old && change.replacement != rule.replacement {
            return Err(Issue::Replacement);
        }
        let mut start = 0;
        for (i, row) in text.split('\n').enumerate() {
            if i + 1 == line {
                let mut positions = row.match_indices(&self.old);
                let offset = positions.next().ok_or(Issue::Anchor)?.0;
                if positions.next().is_some() {
                    return Err(Issue::Anchor);
                }
                let mut expected = text.to_owned();
                let pos = start + offset;
                expected.replace_range(pos..pos + self.old.len(), &rule.replacement);
                // Never redirect an explicitly anchored edit to a
                // different line. A bare word is permitted only when
                // both independent proposals agree on the replacement.
                if (change.find == self.old && change.replacement == rule.replacement)
                    || edit.apply(text).is_ok_and(|value| value == expected)
                {
                    doudive_macos_sys::ax::local_change(text, &expected).ok_or(Issue::Anchor)?;
                    return Ok(expected);
                }
                return Err(Issue::Anchor);
            }
            start += row.len() + 1;
        }
        Err(Issue::Anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doudive_kernel::Replacement;
    fn edit(find: &str, value: &str) -> Edit {
        Edit {
            field: "cell".into(),
            changes: vec![Replacement {
                find: find.into(),
                replacement: value.into(),
                all: false,
            }],
        }
    }
    fn proposed(order: Order, rank: usize) -> EditSelection {
        EditSelection { order, rank }
    }
    fn answer(choice: EditSelection, reference: &str) -> Value {
        json!({"order":choice.order,"rank":choice.rank,"reference":reference,"replacement":"blue"})
    }
    const GOAL: &str = "Change grey to blue on the second smallest record";
    const ROWS: &str = "Inventory\nopal  9.8 grey\njade  2.8 grey\nonyx  3.1 grey\nend";
    #[test]
    fn one_independent_rule_and_both_screen_and_editor_must_agree() {
        let scope = Scope::detect(ROWS, GOAL).unwrap();
        let selection = proposed(Order::Ascending, 2);
        let data = answer(selection, "second smallest");
        let apply =
            |text, goal, selection, v: &Edit, d| scope.apply(text, goal, v, selection, d).ok();
        let bare = edit("grey", "blue");
        let want = ROWS.replace("3.1 grey", "3.1 blue");
        for e in [&bare, &edit("onyx  3.1 grey", "onyx  3.1 blue")] {
            assert_eq!(
                apply(ROWS, GOAL, selection, e, data.clone()),
                Some(want.clone())
            );
        }
        for e in [
            edit("opal  9.8 grey", "opal  9.8 blue"),
            edit("grey", "teal"),
            edit("onyx 3.1 grey", "onyx 3.1 blue"),
        ] {
            assert!(apply(ROWS, GOAL, selection, &e, data.clone()).is_none());
        }
        for other in [
            proposed(Order::Descending, 2),
            proposed(Order::Forward, 2),
            proposed(Order::Ascending, 1),
        ] {
            assert!(apply(ROWS, GOAL, other, &bare, data.clone()).is_none());
        }
        for invalid in [
            json!({}),
            answer(selection, "second largest"),
            answer(selection, ""),
            answer(selection, "grey"),
            answer(proposed(Order::Forward, 1), "second smallest"),
        ] {
            assert!(apply(ROWS, GOAL, selection, &bare, invalid).is_none());
        }
        let different = ROWS.replace("2.8", "7.9");
        assert!(apply(&different, GOAL, selection, &bare, data.clone()).is_none());
        assert!(apply(ROWS, "new goal", selection, &bare, data).is_none());
        let sent = scope.request(GOAL).to_string();
        for private in [
            "onyx",
            "opal",
            "jade",
            "9.8",
            "3.1",
            "2.8",
            "Inventory",
            "field",
            "rank",
        ] {
            assert!(!sent.contains(private));
        }
    }
    #[test]
    fn shifting_every_record_preserves_the_semantic_target_not_its_offset() {
        let mut rows = [
            "c 4 grey",
            "b 001 grey",
            "e 20 grey",
            "a 2 grey",
            "d 9 grey",
        ];
        for _ in 0..rows.len() {
            rows.rotate_left(1);
            let body = rows.join("\n");
            for (which, n, target) in [
                (Order::Ascending, 2, "a 2"),
                (Order::Descending, 2, "d 9"),
                (Order::Descending, 1, "e 20"),
            ] {
                let reference = format!("{which:?} {n}");
                let goal = format!("Change grey to blue according to {reference}");
                let scope = Scope::detect(&body, &goal).unwrap();
                let selection = proposed(which, n);
                let actual = scope
                    .apply(
                        &body,
                        &goal,
                        &edit("grey", "blue"),
                        selection,
                        answer(selection, &reference),
                    )
                    .unwrap();
                assert_eq!(
                    actual,
                    body.replace(&format!("{target} grey"), &format!("{target} blue"))
                );
            }
        }
    }
    #[test]
    fn failures_are_typed_without_disclosing_rows_or_proposed_values() {
        let scope = Scope::detect(ROWS, GOAL).unwrap();
        let pick = proposed(Order::Ascending, 2);
        let value = answer(pick, "second smallest");
        let bare = edit("grey", "blue");
        let check = |rows, sel, change: &Edit, data| {
            scope.apply(rows, GOAL, change, sel, data).unwrap_err()
        };
        assert_eq!(check(ROWS, pick, &bare, json!({})), Issue::Unclear);
        assert_eq!(check(ROWS, pick, &bare, json!({"rank":2})), Issue::Format);
        assert_eq!(
            check(ROWS, pick, &bare, answer(pick, "approximate")),
            Issue::Quote
        );
        assert_eq!(
            check(ROWS, proposed(Order::Forward, 2), &bare, value.clone()),
            Issue::Order
        );
        assert_eq!(
            check(ROWS, proposed(Order::Ascending, 1), &bare, value.clone()),
            Issue::Rank
        );
        assert_eq!(
            check(ROWS, pick, &edit("grey", "red"), value.clone()),
            Issue::Replacement
        );
        assert_eq!(
            check(
                ROWS,
                pick,
                &edit("opal  9.8 grey", "opal  9.8 blue"),
                value.clone()
            ),
            Issue::Anchor
        );
        let moved = ROWS.replace("2.8", "7.4");
        assert_eq!(check(&moved, pick, &bare, value.clone()), Issue::Changed);
        let tied = ROWS.replace("3.1", "2.8");
        let other = Scope::detect(&tied, GOAL).unwrap();
        assert_eq!(
            other.apply(&tied, GOAL, &bare, pick, value),
            Err(Issue::Tied)
        );
    }
    #[test]
    fn tied_keys_are_not_broken_by_document_order_or_control_id() {
        let text = ROWS.replace("3.1", "2.8");
        let scope = Scope::detect(&text, GOAL).unwrap();
        for n in [0, 1, 2, 4, usize::MAX] {
            let pick = proposed(Order::Ascending, n);
            assert!(scope
                .apply(
                    &text,
                    GOAL,
                    &edit("grey", "blue"),
                    pick,
                    answer(pick, "second smallest")
                )
                .is_err());
        }
        for text in [
            "zero 1 grey\nzero 2 grey VAT 5",
            "plain 2 grey",
            "unknown 120\nlow 90 grey",
            "password 1 grey\nother 2 grey",
        ] {
            assert!(Scope::detect(text, GOAL).is_none());
        }
    }
}
