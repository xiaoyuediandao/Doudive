//! Preserve explicit constraints independently of which tool the planner
//! selects. No value is inferred here. The only possible edits to the local
//! copy request are adding clause separators around an exact field name.
use super::{dictation, AgentAction, AxSnapshot, ReadableElement};
use anyhow::{ensure, Result};
use std::borrow::Cow;

fn reserved<'s>(s: &'s AxSnapshot, goal: &'s str) -> impl Iterator<Item = &'s ReadableElement> {
    s.elements.iter().filter(move |e| {
        matches!(e.role.as_str(), "AXTextField" | "AXTextArea")
            && (2..=32).contains(&e.title.chars().count())
            && !e.title.contains('…')
            && dictation::asks_to_keep(goal, &e.title)
    })
}

// A dropped comma between “copy …” and “leave X alone” should not
// disqualify every source in that sentence. Split only phrases with one
// exact occurrence, one unique visible field and a complete boundary.
pub(in crate::orchestrator) fn clauses<'a>(s: Option<&AxSnapshot>, goal: &'a str) -> Cow<'a, str> {
    let Some(s) = s.filter(|s| !s.incomplete && s.web.is_some()) else {
        return Cow::Borrowed(goal);
    };
    let mut offsets = Vec::new();
    for e in reserved(s, goal) {
        let name = &e.title;
        if e.occluded
            || !name.chars().all(char::is_alphanumeric)
            || goal.matches(name).count() != 1
            || !s
                .unique_control(name, true)
                .is_some_and(|editor| std::ptr::eq(editor, e))
        {
            continue;
        }
        let Some((before, after)) = goal.split_once(name) else {
            continue;
        };
        let (left, right) = if let Some(v) = [
            "保留",
            "不动",
            "别动",
            "不改",
            "别改",
            "不要动",
            "不要改",
            "不要修改",
        ]
        .iter()
        .find_map(|word| before.strip_suffix(word))
        {
            (v, after)
        } else if let Some(v) = [
            "保持原样",
            "不要动",
            "别动",
            "别改",
            "不换",
            "不要改",
            "不改",
            "不变",
            "照旧",
        ]
        .iter()
        .find_map(|key| after.strip_prefix(key))
        {
            (before, v)
        } else {
            continue;
        };
        // An explicit final prohibition is sometimes glued to a
        // spoken preview request. Only separate it after resolving a
        // unique, enabled and visible preview button on this very page.
        let split_end = right.rsplit_once("预览").and_then(|(head, end)| {
            let tail = end.trim_end_matches(['。', '！']);
            if !super::destination::exclusion(tail)
                && !matches!(tail, "别订" | "别定" | "不要订" | "不要定")
            {
                return None;
            }
            let separated = format!("{head}预览，{tail}");
            let button = super::destination::preview_stop(&separated)?;
            let count = s
                .elements
                .iter()
                .filter(|e| e.role == "AXButton" && e.title == button && e.enabled && !e.occluded)
                .count();
            (count == 1 && button == "预览").then_some(goal.len() - end.len())
        });
        let boundary = |c: char| "，。；,.!！;".contains(c);
        if left.ends_with(['别', '不', '勿', '和', '与', '及', '跟', '、'])
            || [
                "不是", "无需", "不必", "不要", "不用", "除非", "如果", "先问",
            ]
            .iter()
            .any(|v| left.ends_with(v))
            || !(right.is_empty()
                || right.starts_with(boundary)
                || split_end.is_some()
                || super::destination::preview_stop(right).is_some()
                || s.elements
                    .iter()
                    .filter(|el| {
                        el.role == "AXButton"
                            && el.enabled
                            && !el.occluded
                            && super::confirmation::compare_last(right, &el.title)
                    })
                    .count()
                    == 1
                    && !right.contains(boundary))
        {
            continue;
        }
        offsets.extend(split_end);
        if !left.is_empty() && !left.ends_with(boundary) {
            offsets.push(left.len())
        }
        if !right.is_empty() && !right.starts_with(boundary) {
            offsets.push(goal.len() - right.len())
        }
    }
    let mut out = Cow::Borrowed(goal);
    offsets.sort_unstable();
    offsets.dedup();
    for pos in offsets.into_iter().rev() {
        out.to_mut().insert(pos, '，')
    }
    out
}

pub(in crate::orchestrator) fn annotate(hint: &mut String, s: &AxSnapshot, goal: &str) {
    let ids = reserved(s, goal)
        .take(32)
        .map(|e| e.id.as_str())
        .collect::<Vec<_>>();
    if !ids.is_empty() {
        hint.push_str(&format!("\n用户要求保留下列栏位的原值。不要将这些 id 列入任何填写或复制调用，也不要用坐标或键盘改动。{:?}",ids));
    }
}

pub(in crate::orchestrator) fn guard(
    s: Option<&AxSnapshot>,
    goal: &str,
    a: &AgentAction,
) -> Result<()> {
    let Some(s) = s else { return Ok(()) };
    if matches!(
        a,
        AgentAction::Click { .. } | AgentAction::DoubleClick { .. }
    ) && super::super::desktop::title_only(s)
    {
        ensure!(
            !goal.contains("勾选") && !goal.contains("打勾"),
            "目标控件已变化，当前只读到窗口标题。未点击，请先重新查看选项和选中状态"
        );
    }
    for item in reserved(s, goal) {
        let contains = |x: f64, y: f64| {
            (item.x1 as f64..=item.x2 as f64).contains(&x)
                && (item.y1 as f64..=item.y2 as f64).contains(&y)
        };
        let edits = match a {
            AgentAction::Fill { x, y, target, .. } => target == &item.title || contains(*x, *y),
            AgentAction::Form { fields } => fields.iter().any(|f| f.id == item.id),
            AgentAction::CopyFields { ids } => ids.contains(&item.id),
            AgentAction::AxSetValue {
                element_id,
                fallback_x,
                fallback_y,
                ..
            } => {
                element_id == &item.id
                    || fallback_x
                        .zip(*fallback_y)
                        .is_some_and(|(x, y)| contains(x, y))
            }
            AgentAction::TypeText { .. } => item.focused,
            _ => false,
        };
        ensure!(!edits, "该栏被明确要求保留，已拦截此次填写，请去掉该栏");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn a_window_title_alone_cannot_authorize_a_checkbox_click() {
        let mut s = view(vec![control("AXStaticText", "设置", 420, 35)]);
        s.web = None;
        let click = AgentAction::Click {
            x: 420.,
            y: 310.,
            target: "同步".into(),
        };
        assert!(guard(Some(&s), "取消勾选同步", &click).is_err());
        assert!(guard(Some(&s), "点击工具栏", &click).is_ok());
        let mut box_item = control("AXCheckBox", "同步", 420, 310);
        box_item.checked = Some(false);
        s.elements.push(box_item);
        assert!(guard(Some(&s), "勾选同步", &click).is_ok());
    }
    #[test]
    fn explicit_comparison_needs_the_actual_final_button() {
        let input = control("AXTextField", "有效日期", 460, 300);
        let button = control("AXButton", "复核记录", 570, 700);
        let cmd = "原样复制到右侧有效日期不要改然后点复核记录";
        let mut s = view(vec![input]);
        assert_eq!(clauses(Some(&s), cmd), cmd);
        s.elements.push(button.clone());
        assert_eq!(
            clauses(Some(&s), cmd),
            "原样复制到右侧，有效日期不要改，然后点复核记录"
        );
        let extra = format!("{cmd}再点确定");
        assert_eq!(clauses(Some(&s), &extra), extra);
        s.elements.push(button);
        assert_eq!(clauses(Some(&s), cmd), cmd);
    }
    #[test]
    fn no_extra_permission_from_a_glued_negative() {
        let mut s = view(vec![control("AXTextField", "申请人", 420, 330)]);
        let cmd = "补齐单据不动申请人给我看预览不要预订";
        assert_eq!(clauses(Some(&s), cmd), cmd);
        let button = control("AXButton", "预览", 620, 520);
        s.elements.push(button.clone());
        assert_eq!(
            clauses(Some(&s), cmd),
            "补齐单据，不动申请人，给我看预览，不要预订"
        );
        for t in [
            "预订",
            "不要预订之前先通过",
            "不要预订，发给同学",
            "不再发给小李",
        ] {
            let changed = cmd.replace("不要预订", t);
            assert_eq!(clauses(Some(&s), &changed), changed)
        }
        s.elements.push(button);
        assert_eq!(clauses(Some(&s), cmd), cmd);
    }
    #[test]
    fn recover_only_the_spoken_boundaries_around_unambiguous_fields() {
        let s = view(vec![control("AXTextField", "项目名", 460, 300)]);
        for (spoken, split) in [
            (
                "把编号复制到申请单项目名别动点预览就停",
                "把编号复制到申请单，项目名别动，点预览就停",
            ),
            (
                "填写材料，保留项目名到预览就好",
                "填写材料，保留项目名，到预览就好",
            ),
            (
                "保留项目名的前半部分，去掉年份",
                "保留项目名的前半部分，去掉年份",
            ),
            (
                "保留名称和项目名别动点预览就停",
                "保留名称和项目名别动点预览就停",
            ),
            ("不保留项目名点预览就停", "不保留项目名点预览就停"),
            (
                "补齐单据不动项目名给我看预览，别订",
                "补齐单据，不动项目名，给我看预览，别订",
            ),
            (
                "填两个空，别改项目名最后只看预览",
                "填两个空，别改项目名，最后只看预览",
            ),
            ("别改项目名后面的说明", "别改项目名后面的说明"),
            ("保留项目名不要去预览", "保留项目名不要去预览"),
        ] {
            assert_eq!(clauses(Some(&s), spoken), split);
        }
        let a = AgentAction::CopyFields {
            ids: vec![s.elements[0].id.clone()],
        };
        assert!(guard(Some(&s), "项目名不换", &a).is_err());
        assert!(guard(Some(&s), "项目名保持原样", &a).is_err());
        assert!(guard(Some(&s), "复制项目名并保留编号", &a).is_ok());
    }
}
