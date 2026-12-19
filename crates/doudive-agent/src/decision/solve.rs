//! Bounded, exact optimization over visible options. Never generate a
//! click here. A second visual pass handles unsupported or ambiguous rules.
use super::table::Data;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Direction {
    Max,
    Min,
}
#[derive(Clone, Copy, Debug, Deserialize)]
pub(super) enum Op {
    #[serde(rename = "=")]
    Equals,
    #[serde(rename = "<=")]
    AtMost,
    #[serde(rename = ">=")]
    AtLeast,
}
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Expression {
    Count {
        op: Op,
        value: u32,
        quote: String,
    },
    Sum {
        column: String,
        op: Op,
        value: serde_json::Number,
        quote: String,
    },
    Match {
        column: String,
        equals: String,
        op: Op,
        value: u32,
        quote: String,
    },
    Distinct {
        column: String,
        quote: String,
    },
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Problem {
    column: String,
    direction: Direction,
    constraints: Vec<Expression>,
    complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Solution {
    pub mask: u32,
    pub total: i64,
    pub feasible: u32,
}

pub(super) fn number(input: &str) -> Option<(i64, String)> {
    let token = input.trim();
    let start = token.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let end = token[start..]
        .find(|c: char| !c.is_ascii_digit() && !".-,".contains(c))
        .map(|n| start + n)
        .unwrap_or(token.len());
    let unit = format!("{}{}", token[..start].trim(), token[end..].trim());
    if unit.contains(|c: char| c.is_ascii_digit())
        || unit.chars().count() > 10
        || unit.contains(['~', '+', '/', '–', '—', '至', '约', '>', '<'])
    {
        return None;
    }
    let raw = &token[start..end];
    let unsigned = raw.trim_start_matches('-');
    if raw.starts_with("--") || unsigned.contains('-') {
        return None;
    }
    let (whole, decimal) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let mut parts = whole.split(',');
    let head = parts.next()?;
    if head.is_empty()
        || (whole.contains(',') && head.len() > 3)
        || parts.any(|p| p.len() != 3)
        || decimal.len() > 3
        || !decimal.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let n: i64 = whole.replace(',', "").parse().ok()?;
    if n > 1_000_000_000_000 {
        return None;
    }
    let sub: i64 = format!("{decimal:0<3}").parse().ok()?;
    Some((
        (n * 1000 + sub) * if raw.starts_with('-') { -1 } else { 1 },
        unit,
    ))
}
fn column_index(data: &Data, label: &str) -> Option<usize> {
    data.columns.iter().position(|s| s == label)
}
fn numeric_column(data: &Data, key: &str) -> Option<Vec<i64>> {
    let col = column_index(data, key)?;
    let mut units = None;
    data.rows
        .iter()
        .map(|r| {
            let (n, unit) = number(r.get(col)?)?;
            if units.as_ref().is_some_and(|old| *old != unit) {
                return None;
            }
            units = Some(unit);
            Some(n)
        })
        .collect()
}

enum Check {
    Size(u32, Op, u32),
    Group(Vec<u32>),
    Sum(Vec<i64>, Op, i64),
}
impl Op {
    fn test<T: Ord>(self, a: T, b: T) -> bool {
        match self {
            Self::Equals => a == b,
            Self::AtMost => a <= b,
            Self::AtLeast => a >= b,
        }
    }
}

fn sum(values: &[i64], mut bits: u32) -> i64 {
    let mut result = 0;
    while bits != 0 {
        result += values[bits.trailing_zeros() as usize];
        bits &= bits - 1;
    }
    result
}
impl Check {
    fn valid(&self, mask: u32) -> bool {
        match self {
            Self::Size(group, op, n) => op.test((mask & group).count_ones(), *n),
            Self::Group(groups) => groups.iter().all(|group| (mask & group).count_ones() <= 1),
            Self::Sum(nums, op, n) => op.test(sum(nums, mask), *n),
        }
    }
}

fn normalized(s: &str) -> String {
    s.split_whitespace().collect::<String>().to_lowercase()
}

fn contains_quote(source: &str, quote: &str) -> bool {
    let line = normalized(source);
    line.match_indices(quote).any(|(start, _)| {
        // A model must not shorten "under 140" to "under 14".
        let head = &line[..start];
        let tail = &line[start + quote.len()..];
        let number = |c: char| c.is_ascii_digit() || c == '.';
        let joins_digit = |a: &str, b: &str| a.ends_with(number) && b.starts_with(number);
        !joins_digit(head, quote)
            && !joins_digit(quote, tail)
            && !(quote.ends_with(number)
                && tail
                    .strip_prefix(',')
                    .is_some_and(|s| s.starts_with(number)))
            && !(quote.starts_with(number) && head.ends_with(['-', ',']))
    })
}

impl Expression {
    fn quote(&self) -> &str {
        match self {
            Self::Match { quote, .. }
            | Self::Sum { quote, .. }
            | Self::Distinct { quote, .. }
            | Self::Count { quote, .. } => quote,
        }
    }

    fn bound_matches(&self) -> bool {
        let q = normalized(self.quote());
        let any = |v: &[&str]| v.iter().any(|s| q.contains(s));
        let lower = any(&[
            "至少",
            "不得低于",
            "不少于",
            "不低于",
            "不小于",
            "≥",
            ">=",
            "atleast",
            "noless",
            "notlessthan",
            "minimumof",
        ]);
        let upper = any(&[
            "至多",
            "最多",
            "不得超过",
            "不超过",
            "不多于",
            "不得高于",
            "不高于",
            "≤",
            "<=",
            "atmost",
            "nomorethan",
            "upto",
            "maximumof",
        ]);
        let exact = any(&["恰好", "正好", "exactly"]);
        let distinct = any(&[
            "不能重复",
            "不得重复",
            "各不相同",
            "不同的",
            "distinct",
            "noduplicate",
            "different",
            "unique",
        ]);
        match self {
            Self::Distinct { .. } => !upper && !lower && !exact,
            Self::Match { op, .. } | Self::Sum { op, .. } | Self::Count { op, .. } => {
                !distinct
                    && (!lower || matches!(op, Op::AtLeast))
                    && (!upper || matches!(op, Op::AtMost))
                    && (!exact || matches!(op, Op::Equals))
            }
        }
    }
}

impl Problem {
    pub fn label(&self) -> &str {
        &self.column
    }
    /// Only use rules with source text present in the request or the
    /// current observation. Every bound must occur in that source.
    pub fn evaluate(&self, goal: &str, data: &Data) -> Option<Solution> {
        let size = data.rows.len();
        if !self.complete
            || !(2..=18).contains(&size)
            || !(1..=12).contains(&self.constraints.len())
            || data.columns.iter().collect::<HashSet<_>>().len() != data.columns.len()
            || data.rows.iter().any(|r| r.len() != data.columns.len())
        {
            return None;
        }
        let full = (1u32 << size) - 1;
        let mut tests = Vec::new();
        let grounded = |quote: &str, n: Option<i64>| -> bool {
            let q = normalized(quote);
            if q.chars().count() < 2
                || !(contains_quote(goal, &q) || data.notes.iter().any(|s| contains_quote(s, &q)))
            {
                return false;
            }
            n.is_none_or(|v| {
                q.split(|c: char| !c.is_ascii_digit() && !"-., ".contains(c))
                    .any(|t| {
                        number(t.trim_matches([',', '.'])).is_some_and(|(value, _)| value == v)
                    })
            })
        };
        // Catch omitted, plainly marked criteria even if the model
        // classified its own answer as complete. Do not invent bounds.
        for note in &data.notes {
            let line = normalized(note);
            if [
                "恰好",
                "至少",
                "至多",
                "不超过",
                "不得超过",
                "不得低于",
                "不低于",
                "不少于",
                "不能重复",
                "不得重复",
                "各不相同",
                "atleast",
                "atmost",
                "exactly",
                "nomorethan",
                "noless",
                "noduplicates",
                "≤",
                "≥",
                ">=",
                "<=",
            ]
            .iter()
            .any(|w| line.contains(w))
                && !self
                    .constraints
                    .iter()
                    .any(|rule| contains_quote(note, &normalized(rule.quote())))
            {
                return None;
            }
        }
        for rule in &self.constraints {
            if !rule.bound_matches() {
                return None;
            }
            match rule {
                Expression::Count { op, value, quote } => {
                    if !grounded(quote, Some(*value as i64 * 1000)) {
                        return None;
                    }
                    tests.push(Check::Size(full, *op, *value));
                }
                Expression::Sum {
                    column,
                    op,
                    value,
                    quote,
                } => {
                    let n = number(&value.to_string())?.0;
                    if !grounded(quote, Some(n)) {
                        return None;
                    }
                    tests.push(Check::Sum(numeric_column(data, column)?, *op, n));
                }
                Expression::Match {
                    column,
                    equals,
                    op,
                    value,
                    quote,
                } => {
                    let i = column_index(data, column)?;
                    let mut labels = 0;
                    for (j, row) in data.rows.iter().enumerate() {
                        if row[i] == *equals {
                            labels |= 1 << j;
                        }
                    }
                    if labels == 0 || !grounded(quote, Some(*value as i64 * 1000)) {
                        return None;
                    }
                    tests.push(Check::Size(labels, *op, *value));
                }
                Expression::Distinct { column, quote } => {
                    if !grounded(quote, None) {
                        return None;
                    }
                    let i = column_index(data, column)?;
                    let mut groups = std::collections::HashMap::new();
                    for (j, row) in data.rows.iter().enumerate() {
                        if row[i].is_empty() {
                            return None;
                        }
                        *groups.entry(&row[i]).or_insert(0u32) |= 1 << j;
                    }
                    tests.push(Check::Group(
                        groups
                            .into_values()
                            .filter(|v| v.count_ones() > 1)
                            .collect(),
                    ));
                }
            }
        }
        tests.sort_by_key(|c| match c {
            Check::Size(..) => 0,
            Check::Group(_) => 1,
            Check::Sum(..) => 2,
        });
        let objective = numeric_column(data, &self.column)?;
        let mut tied = false;
        let mut best: Option<(i64, i64, u32)> = None;
        let mut feasible = 0;
        for mask in 1..=full {
            if !tests.iter().all(|test| test.valid(mask)) {
                continue;
            }
            feasible += 1;
            let value = sum(&objective, mask);
            let score = if matches!(self.direction, Direction::Max) {
                value
            } else {
                -value
            };
            if best.is_none_or(|(v, ..)| score > v) {
                best = Some((score, value, mask));
                tied = false;
            } else if best.is_some_and(|(v, ..)| v == score) {
                tied = true;
            }
        }
        let (_, total, mask) = best?;
        (!tied).then_some(Solution {
            mask,
            total,
            feasible,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scenario() -> (Problem, Data) {
        let data = Data {
            columns: ["unit", "type", "period", "value", "weight"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            rows: [
                ["A", "a", "u", "32", "1.50 kg"],
                ["B", "a", "u", "46", "5.2 kg"],
                ["C", "b", "v", "29", "3 kg"],
                ["D", "b", "w", "40", "4 kg"],
            ]
            .into_iter()
            .map(|row| row.into_iter().map(str::to_owned).collect())
            .collect(),
            notes: [
                "choose 2",
                "different periods",
                "at least 1 type a",
                "limit 6 kg",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        };
        let problem=serde_json::from_value(json!({"complete":true,"direction":"max","column":"value","constraints":[
            {"kind":"count","op":"=","value":2,"quote":"choose 2"},
            {"kind":"distinct","column":"period","quote":"different periods"},
            {"kind":"match","column":"type","equals":"a","op":">=","value":1,"quote":"at least 1 type a"},
            {"kind":"sum","column":"weight","op":"<=","value":6,"quote":"limit 6 kg"}]})).unwrap();
        (problem, data)
    }
    #[test]
    fn decimal_weights_require_visible_constraints_and_compatible_units() {
        let (mut problem, mut data) = scenario();
        assert_eq!(
            problem.evaluate("", &data),
            Some(Solution {
                mask: 9,
                total: 72000,
                feasible: 2
            })
        );
        problem.direction = Direction::Min;
        assert_eq!(problem.evaluate("", &data).unwrap().mask, 5);
        data.rows[2][4] = "3000 g".into();
        assert!(problem.evaluate("", &data).is_none());
        data.rows[2][4] = "3 kg".into();
        data.notes.pop();
        assert!(problem.evaluate("", &data).is_none());
        assert!(problem.evaluate("limit 6 kg", &data).is_some());
        assert!(problem.evaluate("limit 16 kg", &data).is_none());
    }
    #[test]
    fn prevent_shortened_evidence_or_dropped_criteria() {
        assert!(!contains_quote("At most 62", "atmost6"));
        assert!(!contains_quote("no more than 6.25 V", "nomorethan6"));
        let (mut p, mut data) = scenario();
        data.notes.push("At most 1 type b".into());
        assert!(p.evaluate("", &data).is_none());
        data.notes.pop();
        if let Expression::Match { op, .. } = &mut p.constraints[2] {
            *op = Op::AtMost;
        }
        assert!(p.evaluate("", &data).is_none());
    }
    #[test]
    fn ties_hidden_values_and_unknowns_are_not_certified() {
        let (mut p, mut d) = scenario();
        d.rows[2][3] = "40".into();
        assert!(p.evaluate("", &d).is_none());
        d.rows[2][3] = "1-20".into();
        assert!(p.evaluate("", &d).is_none());
        d.rows[2][3] = "20".into();
        p.complete = false;
        assert!(p.evaluate("", &d).is_none());
        assert_eq!(number("-4,001.50元"), Some((-4001500, "元".into())));
        for v in [
            "-", "1...2", "$12/14", "10,0", "3-5", "0.0003", "1.5km/h", "-2.4-5.8",
        ] {
            assert!(number(v).is_none(), "{v}");
        }
    }
}
