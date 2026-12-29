//! Guarded decision lists. The reader proposes an ordered list of clauses
//! for each independent result. Each predicate and output must be traceable
//! to a visible sentence. Only existing choices can ever be recommended.
use super::layout::{Record, Shape};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
enum Test {
    #[serde(rename = "=")]
    Equal,
    #[serde(rename = "!=")]
    Excluded,
    #[serde(rename = "<")]
    Less,
    #[serde(rename = "<=")]
    AtMost,
    #[serde(rename = ">")]
    More,
    #[serde(rename = ">=")]
    AtLeast,
}
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Clause {
    #[serde(rename = "if")]
    conditions: Vec<(String, Test, String)>,
    then: String,
    quote: String,
}
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Update {
    from: String,
    to: String,
    quote: String,
}
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Criteria {
    rules: Vec<Vec<Clause>>,
    updates: Vec<Update>,
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}
fn quoted(quote: &str, notes: &[String]) -> bool {
    let q = compact(quote);
    (4..=250).contains(&q.chars().count()) && notes.iter().any(|line| compact(line).contains(&q))
}
fn literal(quote: &str, v: &str) -> bool {
    span(&quote.to_lowercase(), v).is_some()
}
// Input text must be lower case. Keep offsets so a bound is paired
// with its own local comparison and unit rather than a nearby one.
fn span(text: &str, v: &str) -> Option<(usize, usize)> {
    let value = compact(v);
    if value.is_empty() {
        return None;
    }
    // Ignore spaces inside a single value, not its boundaries. In
    // particular "80 min" cannot match a suffix of "180 min".
    let (Some(first), Some(last)) = (value.chars().next(), value.chars().next_back()) else {
        return None;
    };
    let linked = |a: char, b: char| a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric();
    for (start, c) in text.match_indices(first) {
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| linked(ch, first))
        {
            continue;
        }
        let rest = &text[start + c.len()..];
        let mut it = rest.char_indices().filter(|(_, c)| !c.is_whitespace());
        let mut off = 0;
        if !value.chars().skip(1).all(|expected| {
            let Some((i, c)) = it.next() else {
                return false;
            };
            off = i + c.len_utf8();
            c == expected
        }) {
            continue;
        }
        let tail = &rest[off..];
        if tail.chars().next().is_some_and(|ch| linked(last, ch)) {
            continue;
        }
        if first.is_ascii_digit()
            && text[..start]
                .strip_suffix('.')
                .is_some_and(|s| s.ends_with(|c: char| c.is_ascii_digit()))
        {
            continue;
        }
        if last.is_ascii_digit()
            && tail
                .strip_prefix('.')
                .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        {
            continue;
        }
        return Some((start, text.len() - tail.len()));
    }
    None
}

/// No guess at a range, a floating-point rounding, a mixed unit or a
/// locale-specific decimal separator. One optional suffix is a unit.
fn fixed(s: &str) -> Option<(i64, &str)> {
    let s = s.trim();
    let end = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (text, unit) = s.split_at(end);
    let unit = unit.trim();
    if !unit.chars().all(|c| c.is_alphabetic() || c == '%') {
        return None;
    }
    let (i, f) = text.split_once('.').unwrap_or((text, ""));
    if i.is_empty()
        || i.len() > 12
        || f.len() > 3
        || text.ends_with('.')
        || !f.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let frac = if f.is_empty() {
        0
    } else {
        f.parse::<i64>().ok()? * 10_i64.pow((3 - f.len()) as u32)
    };
    Some((i.parse::<i64>().ok()? * 1000 + frac, unit))
}

fn unit_matches(u: &str, expected: &str, quote: &str, v: &str) -> bool {
    if !expected.is_empty() {
        return u.eq_ignore_ascii_case(expected);
    }
    if u.is_empty() {
        return true;
    }
    let q = quote.to_lowercase();
    let Some((_, end)) = span(&q, v) else {
        return false;
    };
    let lower = u.to_lowercase();
    let Some(tail) = q[end..].trim_start().strip_prefix(&lower) else {
        return false;
    };
    !(lower.is_ascii() && tail.starts_with(|c: char| c.is_ascii_alphabetic()))
}

impl Test {
    fn supported(&self, value: &str, quote: &str) -> bool {
        if matches!(self, Self::Equal | Self::Excluded) {
            let v = value.trim().to_lowercase();
            return ![
                "其他",
                "其它",
                "其余",
                "所有",
                "any other ",
                "all other ",
                "other ",
            ]
            .iter()
            .any(|s| v.starts_with(s))
                && !["otherwise", "other", "others", "else", "all"].contains(&v.as_str());
        }
        if fixed(value).is_none() {
            return false;
        }
        let q = quote.to_lowercase();
        let Some((start, end)) = span(&q, value) else {
            return false;
        };
        let prefix = q[..start].trim_end();
        let suffix = q[end..].trim_start();
        // Longer comparisons ("not more than") take precedence over
        // their strict suffixes. Only a sign adjacent to the bound counts.
        let mut best: Option<(usize, Self)> = None;
        for (op, phrases) in [
            (
                Self::AtMost,
                &[
                    "小于或等于",
                    "小于等于",
                    "不超过",
                    "不高于",
                    "不大于",
                    "不多于",
                    "最多",
                    "至多",
                    "<=",
                    "≤",
                    "no more than",
                    "not more than",
                    "at most",
                    "less than or equal to",
                    "up to",
                ][..],
            ),
            (
                Self::AtLeast,
                &[
                    "大于或等于",
                    "大于等于",
                    "不少于",
                    "不低于",
                    "不小于",
                    "达到",
                    "至少",
                    ">=",
                    "≥",
                    "at least",
                    "not less than",
                    "no less than",
                    "greater than or equal to",
                ][..],
            ),
            (
                Self::Less,
                &[
                    "低于",
                    "小于",
                    "不足",
                    "少于",
                    "不满",
                    "低过",
                    "小过",
                    "<",
                    "less than",
                    "below",
                    "under",
                    "fewer than",
                ][..],
            ),
            (
                Self::More,
                &[
                    "大于",
                    "高于",
                    "多于",
                    "超过",
                    ">",
                    "more than",
                    "above",
                    "over",
                    "greater than",
                ][..],
            ),
        ] {
            for &phrase in phrases {
                if let Some(before) = prefix.strip_suffix(phrase) {
                    if phrase.starts_with(|c: char| c.is_ascii_alphabetic())
                        && before.ends_with(|c: char| c.is_ascii_alphanumeric())
                    {
                        continue;
                    }
                    if best.is_none_or(|b| phrase.len() > b.0) {
                        best = Some((phrase.len(), op));
                    }
                }
            }
        }
        if let Some((_, op)) = best {
            return *self == op;
        }
        for (op, terms) in [
            (Self::AtMost, &["以下", "以内", "or less", "or fewer"][..]),
            (Self::AtLeast, &["以上", "or more"][..]),
        ] {
            for term in terms {
                if let Some((unit, _)) = suffix.split_once(term) {
                    if unit.trim().chars().count() <= 7
                        && unit.trim().chars().all(|c| c.is_alphabetic() || c == '%')
                    {
                        return op == *self;
                    }
                }
            }
        }
        false
    }
    fn passes(&self, current: &str, v: &str, quote: &str) -> Option<bool> {
        if matches!(self, Self::Equal | Self::Excluded) {
            let yes = if let (Some((n, u)), Some((x, w))) = (fixed(current), fixed(v)) {
                if !unit_matches(u, w, quote, v) {
                    return None;
                }
                n == x
            } else {
                current.trim().eq_ignore_ascii_case(v.trim())
            };
            return Some(if matches!(self, Self::Equal) {
                yes
            } else {
                !yes
            });
        }
        let (a, u) = fixed(current)?;
        let (b, expected) = fixed(v)?;
        if !unit_matches(u, expected, quote, v) {
            return None;
        }
        Some(match self {
            Self::Equal | Self::Excluded => unreachable!(),
            Self::Less => a < b,
            Self::AtMost => a <= b,
            Self::More => a > b,
            Self::AtLeast => a >= b,
        })
    }
}

impl Criteria {
    /// Normalize only structurally equivalent JSON. Do not invent missing
    /// predicates or reorder clauses to obtain a successful classification.
    pub fn read(mut response: serde_json::Value, scope: &Shape) -> Option<Self> {
        let axes = response.get_mut("rules")?.as_array_mut()?;
        if scope.outcomes.len() == 1
            && !axes.is_empty()
            && axes.iter().all(serde_json::Value::is_object)
        {
            let rules = std::mem::take(axes);
            axes.push(serde_json::Value::Array(rules));
        }
        for axis in axes {
            // An extra array around the entire *single* decision list is
            // unambiguous too. Never flatten or join independent axes.
            let list = axis.as_array_mut()?;
            if list.len() == 1
                && list[0].as_array().is_some_and(|a| {
                    (2..=24).contains(&a.len()) && a.iter().all(serde_json::Value::is_object)
                })
            {
                *list = std::mem::take(list[0].as_array_mut()?);
            }
            for clause in list {
                if let Some(items) = clause.as_array_mut() {
                    if items.len() != 1 {
                        return None;
                    }
                    *clause = items.pop()?;
                }
                for check in clause.get_mut("if")?.as_array_mut()? {
                    let bound = check.as_array_mut()?.get_mut(2)?;
                    if bound.is_number() {
                        *bound = serde_json::Value::String(bound.to_string());
                    }
                }
            }
        }
        serde_json::from_value(response).ok()
    }
    pub fn revised(&self, response: serde_json::Value) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ChangeSet {
            updates: Vec<Update>,
        }
        let change = serde_json::from_value::<ChangeSet>(response).ok()?;
        Some(Self {
            rules: self.rules.clone(),
            updates: change.updates,
        })
    }

    pub fn validate(&self, shape: &Shape, lines: &[String]) -> bool {
        if self.rules.len() != shape.outcomes.len()
            || self.rules.is_empty()
            || self.updates.len() > 8
        {
            return false;
        }
        // A default and an exception can both use the same label.
        // Require evidence for each occurrence, not just one mention.
        let evidence = self
            .rules
            .iter()
            .flatten()
            .map(|c| (c.then.as_str(), c.quote.as_str()))
            .collect::<Vec<_>>();
        if !doudive_ark::verification::covers(lines, &shape.outcomes, &evidence) {
            return false;
        }
        let ordered = lines.iter().any(|l| {
            super::mentions(
                &l.to_lowercase(),
                &[
                    "first applicable",
                    "first matching",
                    "first match",
                    "in this order",
                    "in the following order",
                    "按顺序",
                    "依次匹配",
                    "按下列顺序",
                    "按以下顺序",
                    "最先适用",
                    "第一条符合",
                ],
            )
        });
        for (rules, allowed) in self.rules.iter().zip(&shape.outcomes) {
            if !(2..=24).contains(&rules.len()) {
                return false;
            }
            let mut last = 0;
            for (i, c) in rules.iter().enumerate() {
                if ordered {
                    let Some(at) = lines
                        .iter()
                        .position(|line| compact(line).contains(&compact(&c.quote)))
                    else {
                        return false;
                    };
                    if at < last {
                        return false;
                    }
                    last = at;
                }
                if !allowed.contains(&c.then)
                    || !quoted(&c.quote, lines)
                    || !literal(&c.quote, &c.then)
                    || c.conditions.len() > 6
                {
                    return false;
                }
                if c.conditions.is_empty()
                    && (i + 1 != rules.len()
                        || !super::mentions(
                            &c.quote.to_ascii_lowercase(),
                            &[
                                "其余",
                                "其他",
                                "否则",
                                "默认",
                                "else",
                                "otherwise",
                                "other",
                                "default",
                            ],
                        ))
                {
                    return false;
                }
                for (field, op, value) in &c.conditions {
                    // "Other" can be expressed as a negated predicate only
                    // when an earlier unconditional single-value branch
                    // already established exactly that exclusion.
                    let implied=matches!(op,Test::Excluded) && rules[..i].iter().any(|r|{
                        matches!(r.conditions.as_slice(),[(k,Test::Equal,v)] if k==field && v==value)
                    });
                    if !shape.fields.contains(field)
                        || !op.supported(value, &c.quote)
                        || (!implied && (!literal(&c.quote, value) || matches!(op, Test::Excluded)))
                    {
                        return false;
                    }
                }
            }
        }
        for (rules, allowed) in self.rules.iter().zip(&shape.outcomes) {
            if allowed.iter().any(|v| {
                lines.iter().any(|line| literal(line, v)) && rules.iter().all(|r| &r.then != v)
            }) {
                return false;
            }
        }
        let mut mapped = HashSet::new();
        for update in &self.updates {
            let Update { from, to, quote } = update;
            let q = quote.to_lowercase();
            let earlier = q.find(&from.to_lowercase()) < q.find(&to.to_lowercase());
            let reverse =
                super::mentions(&q, &["instead of", " rather than ", "接替", "代替", "取代"]);
            if !reverse
                && !super::mentions(
                    &q,
                    &[
                        "改由",
                        "调整为",
                        "改去",
                        "改为",
                        "更改为",
                        "移交给",
                        "替换为",
                        "转给",
                        "转入",
                        "转至",
                        "→",
                        "replace ",
                        "changed to",
                        "now use",
                        "switch to",
                        "redirect",
                        "moves to",
                    ],
                )
            {
                return false;
            }
            if !mapped.insert(from)
                || from == to
                || earlier == reverse
                || self.updates.iter().any(|u| &u.from == to)
                || super::mentions(
                    &quote.to_ascii_lowercase(),
                    &[
                        "仅当",
                        "如果",
                        "除非",
                        "只对",
                        " only if ",
                        " unless ",
                        " except ",
                    ],
                )
                || !quoted(quote, &shape.notices)
                || !literal(quote, from)
                || !literal(quote, to)
                || shape
                    .outcomes
                    .iter()
                    .filter(|g| g.contains(from) && g.contains(to))
                    .count()
                    != 1
            {
                return false;
            }
        }
        // Don't silently drop a visible change. Complex conditional changes
        // are outside this grammar and must be considered by the full model.
        shape.notices.iter().all(|n| {
            // Check the *entire* notice. A short quotation may omit a
            // qualifying phrase or a negation just before the excerpt.
            !super::mentions(
                &format!(" {} ", n.to_lowercase()),
                &[
                    "仅当",
                    "如果",
                    "除非",
                    "只对",
                    "仅限",
                    "部分",
                    "不要",
                    "并非",
                    "取消",
                    "不再改",
                    " if ",
                    " unless ",
                    " except ",
                    " only for ",
                    " when ",
                    " do not ",
                    " don't ",
                    " never ",
                    " not replace ",
                ],
            ) && self
                .updates
                .iter()
                .any(|u| compact(n).contains(&compact(&u.quote)))
        })
    }

    pub fn pick(&self, record: &Record) -> Option<(usize, Vec<&str>)> {
        let mut results = Vec::new();
        let mut evidence = Vec::new();
        for axis in &self.rules {
            let mut hit = None;
            for c in axis {
                let mut applies = true;
                for (key, op, value) in &c.conditions {
                    if !op.passes(record.values.get(key)?, value, &c.quote)? {
                        applies = false;
                        break;
                    }
                }
                if applies {
                    hit = Some(c.then.clone());
                    evidence.push(c.quote.as_str());
                    break;
                }
            }
            let mut value = hit?;
            if let Some(change) = self.updates.iter().find(|u| u.from == value) {
                value.clone_from(&change.to);
                evidence.push(&change.quote);
            }
            results.push(value);
        }
        let mut matches = record
            .buttons
            .iter()
            .enumerate()
            .filter(|(_, (parts, _))| *parts == results);
        let (idx, _) = matches.next()?;
        matches.next().is_none().then_some((idx, evidence))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn assertions_are_bound_to_the_exact_value() {
        assert!(literal("Start 45 min", "45"));
        assert!(!literal("Start 145 min", "45"));
        assert!(!literal("Start 45.20 min", "45"));
        assert!(!literal("Start 0.45 min", "45"));
        let t = "not more than 80 min and more than 23 hours";
        assert!(!Test::More.supported("80", t));
        assert!(Test::More.supported("23", t));
        assert!(Test::AtMost.supported("80", t));
        assert!(!Test::AtMost.supported("23", t));
        assert!(Test::AtLeast.supported("21", "温度不低于 21 度"));
        assert!(!Test::Less.supported("21", "温度不低于 21 度"));
        assert!(Test::Less.supported("21", "温度低于 21 度"));
        assert!(Test::AtLeast.supported("21", "温度21度以上"));
        assert_eq!(Test::AtMost.passes("80 m", "80", t), None);
        assert_eq!(Test::AtMost.passes("80 min", "80", t), Some(true));
        assert_eq!(Test::AtMost.passes("80 hours", "80", t), None);
        assert_eq!(Test::Less.passes("80 min", "80", t), Some(false));
    }
}
