//! Independent consistency checks for spoken number limits. "At most
//! N days" and "at least N items" constrain eligible rows, not the order.
//! These checks can reject a filter, never manufacture a missing one.
use super::{values, Data, Rule};

const LOWER: &[&str] = &[
    "至少",
    "不低于",
    "不少于",
    "最少",
    "能容纳",
    "能坐下",
    "能装下",
    "at least ",
];
const UPPER: &[&str] = &["至多", "最多", "不高于", "不超过", "不多于", "at most "];

fn number_after(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let n = text
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
        .unwrap_or(text.len());
    let number = text[..n].trim_end_matches(['.', ',']);
    if !number.starts_with(|c: char| c.is_ascii_digit()) || number.matches('.').count() > 1 {
        return None;
    }
    Some((number, text[number.len()..].trim_start()))
}

/// Mask only numeric quantifiers for the directional test. The original
/// bytes, including all negations, still go through the rule and goal checks.
pub(super) fn direction_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("最少") && !text.contains("最多") {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::new();
    let mut start = 0;
    for (i, _) in text.match_indices('最') {
        let suffix = &text[i..];
        if ["最多", "最少"]
            .iter()
            .any(|k| suffix.strip_prefix(k).and_then(number_after).is_some())
        {
            out.push_str(&text[start..i]);
            out.push('至');
            start = i + '最'.len_utf8();
        }
    }
    out.push_str(&text[start..]);
    std::borrow::Cow::Owned(out)
}

/// A negative inside a *numeric* inequality cannot veto an otherwise
/// explicit selection. No other negative may use this exception.
pub(in crate::orchestrator) fn other_negation(text: &str) -> bool {
    text.match_indices('不').any(|(i, _)| {
        !LOWER
            .iter()
            .chain(UPPER)
            .any(|k| text[i..].strip_prefix(k).and_then(number_after).is_some())
    })
}

fn heading(text: &str) -> (&str, Option<&str>) {
    if let Some((name, rest)) = text.split_once(['（', '(']) {
        if let Some(unit) = rest.strip_suffix(['）', ')']) {
            let unit = unit.trim();
            if !name.trim().is_empty() && !unit.is_empty() && unit.chars().count() <= 10 {
                return (name.trim(), Some(unit));
            }
        }
    }
    (text.trim(), None)
}

/// Exact header before the comparison, or an unambiguous suffix of at
/// least two CJK characters. An ambiguous reference binds to no column.
fn named(prefix: &str, data: &Data) -> Option<usize> {
    let left = prefix.trim_end();
    let mut hit = None;
    let mut best = 1;
    for (i, raw) in data.columns.iter().enumerate() {
        let (name, _) = heading(raw);
        let len = if name.chars().all(|c| ('\u{3400}'..='\u{9fff}').contains(&c)) {
            name.chars()
                .rev()
                .zip(left.chars().rev())
                .take_while(|(a, b)| a == b)
                .count()
        } else if !name.is_empty()
            && left.ends_with(&name.to_ascii_lowercase())
            && !left[..left.len() - name.len()].ends_with(|c: char| c.is_ascii_alphanumeric())
        {
            name.chars().count()
        } else {
            0
        };
        if len > best {
            best = len;
            hit = Some(i);
        } else if len == best {
            hit = None;
        }
    }
    hit
}

fn unique_unit(rest: &str, data: &Data) -> Option<usize> {
    let mut matches = data.columns.iter().enumerate().filter_map(|(i, c)| {
        let unit = heading(c).1?;
        let rest = rest.strip_prefix(&unit.to_ascii_lowercase())?;
        // A shorter unit ("m") is not a prefix of a bigger one ("mm").
        (!rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '/' || c == '每'))
            .then_some(i)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

// "Distance (out)" and "Distance (back)" do not determine which
// journey the user means. A model must not silently choose one even if
// both columns contain the same unit or only one would give a result.
fn distinguished(label: &str, goal: &str, data: &Data) -> bool {
    let (name, tag) = heading(label);
    let competitors = data
        .columns
        .iter()
        .filter(|s| s.as_str() != label && heading(s).0.eq_ignore_ascii_case(name));
    for other in competitors {
        let Some(tag) = tag else {
            return false;
        };
        if !goal.contains(&tag.to_lowercase())
            || heading(other)
                .1
                .is_some_and(|v| goal.contains(&v.to_lowercase()))
        {
            return false;
        }
    }
    true
}

pub(super) fn consistent(rule: &Rule, goal: &str, data: &Data) -> bool {
    if !distinguished(&rule.order_by, goal, data)
        || rule
            .filters
            .iter()
            .any(|f| !distinguished(&f.column, goal, data))
    {
        return false;
    }
    for (words, op) in [
        (LOWER, ">="),
        (UPPER, "<="),
        (&["超过", "多于", "高于", "大于"][..], ">"),
        (&["少于", "低于", "小于"][..], "<"),
    ] {
        for key in words {
            for (pos, k) in goal.match_indices(key) {
                if matches!(op, "<" | ">")
                    && ["不", "不要", "不能", "不得", "不可", "未", "没", "别", "勿"]
                        .iter()
                        .any(|v| goal[..pos].ends_with(v))
                {
                    continue;
                }
                let Some((value, rest)) = number_after(&goal[pos + k.len()..]) else {
                    continue;
                };
                let column = named(&goal[..pos], data);
                let unit = unique_unit(rest, data);
                if matches!((column,unit),(Some(a),Some(b)) if a!=b) {
                    return false;
                }
                if rule
                    .filters
                    .iter()
                    .filter(|f| {
                        f.op == op
                            && column.or(unit).is_none_or(|i| data.columns[i] == f.column)
                            && f.values.iter().any(|v| values::quoted(value, v))
                    })
                    .count()
                    != 1
                {
                    return false;
                }
            }
        }
    }
    for op in [
        "最高", "最低", "最早", "最晚", "最短", "最长", "最小", "最大",
    ] {
        for (i, _) in goal.match_indices(op) {
            if named(&goal[..i], data).is_some_and(|j| data.columns[j] != rule.order_by) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn need_the_qualifier_for_repeated_headers() {
        let mut d = Data {
            columns: vec![
                "公里数（去程）".into(),
                "公里数（返程）".into(),
                "时长".into(),
            ],
            rows: Vec::new(),
            notes: Vec::new(),
        };
        let mut rule: Rule = serde_json::from_value(serde_json::json!({
             "order_by":"时长","direction":"min","complete":true,
             "filters":[{"column":"公里数（去程）","values":["80"],"op":"<="}]
        }))
        .unwrap();
        assert!(!consistent(&rule, "找不超过80公里的，打开时长最短的", &d));
        assert!(!consistent(&rule, "返程不超过80公里，打开时长最短的", &d));
        assert!(consistent(&rule, "去程不超过80公里，打开时长最短的", &d));
        assert!(!consistent(&rule, "去程少于80公里，打开时长最短的", &d));
        d.columns.pop();
        rule.order_by = "公里数（返程）".into();
        assert!(!consistent(&rule, "去程不超过80公里，打开公里数最高的", &d));
        assert_eq!(number_after("12,500件"), Some(("12,500", "件")));
        assert_eq!(number_after("12,选"), Some(("12", ",选")));
    }
    #[test]
    fn bounds_do_not_select_a_direction() {
        let text = "库存最少18件，交期最多 9 天，挑成本最高的，打开详情";
        assert_eq!(
            direction_text(text),
            "库存至少18件，交期至多 9 天，挑成本最高的，打开详情"
        );
        assert_eq!(direction_text("单价最少的"), "单价最少的");
        assert!(!other_negation("库存不少于22件，工期不超过5天"));
        for t in [
            "不超过5天，不要点",
            "不少于",
            "不打开",
            "不要做",
            "不低于.元",
            "不再进",
        ] {
            assert!(other_negation(t), "{t}");
        }
    }
    #[test]
    fn equal_digits_and_swapped_dimensions_are_not_equivalent() {
        let mut d = Data {
            columns: vec!["到货周期（天）", "可用库存", "单价（元）", "总额（元）"]
                .into_iter()
                .map(String::from)
                .collect(),
            rows: Vec::new(),
            notes: Vec::new(),
        };
        let mut rule:Rule=serde_json::from_value(serde_json::json!({
            "order_by":"单价（元）","direction":"min","complete":true,
            "filters":[{"column":"可用库存","values":["15"],"op":">="},{"column":"到货周期（天）","values":["15"],"op":"<="}]
        })).unwrap();
        let goal = "库存至少15件，周期最多15天，选单价最低的";
        assert!(consistent(&rule, goal, &d));
        assert!(!consistent(
            &rule,
            "周期至少15天，库存最多15件，选单价最低的",
            &d
        ));
        assert!(!consistent(
            &rule,
            "库存至少15天，周期最多15件，选单价最低的",
            &d
        ));
        assert!(!consistent(
            &rule,
            "至少15天，库存不超过15件，选单价最低的",
            &d
        ));
        rule.order_by = "总额（元）".into();
        assert!(!consistent(&rule, goal, &d));
        d.columns.push("运输周期（天）".into());
        assert!(named("周期", &d).is_none());
        assert!(unique_unit("天", &d).is_none());
        assert_eq!(named("选到货周期", &d), Some(0));
    }
}
