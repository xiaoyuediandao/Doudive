//! A verified change can be located by position or a relative property.
//! Measure the original, before replacing anything. Keep only counts and
//! shape, never candidate lines, field values, identifiers or the sort key.
//! This has no access to targets, model calls or input permissions.
use super::*;

#[derive(Debug, serde::Serialize)]
pub(super) struct Order {
    ordinal: usize,
    rows: usize,
    column: usize,
    separators: String,
    lower: usize,
    equal: usize,
    higher: usize,
}

#[derive(PartialEq)]
struct Shape {
    fields: usize,
    old_column: usize,
    key_column: usize,
    separators: String,
    widths: Vec<usize>,
}

// Only one complete, unsigned numeric column. Components after the
// first must have consistent width, including any fractional part.
// No units, implicit conversions, calendar rules or domain inference.
fn comparable(line: &str, old: &str) -> Option<(Shape, Vec<u32>)> {
    let mut fields = 0;
    let mut old_column = None;
    let mut numeric = None;
    for word in line.split_whitespace() {
        fields += 1;
        if word == old && old_column.replace(fields).is_some() {
            return None;
        }
        if word.chars().any(char::is_numeric) && numeric.replace((fields, word)).is_some() {
            return None;
        }
    }
    let (key_column, raw) = numeric?;
    let old_column = old_column?;
    if old_column == key_column || raw.len() > 24 {
        return None;
    }
    let separators: String = raw.chars().filter(|c| !c.is_ascii_digit()).collect();
    if separators.len() > 3 || !separators.chars().all(|c| ".:/-".contains(c)) {
        return None;
    }
    let mut values = Vec::new();
    let mut widths = Vec::new();
    for part in raw.split(|c: char| !c.is_ascii_digit()) {
        if part.len() > 9 {
            return None;
        }
        if !values.is_empty() {
            widths.push(part.len());
        }
        values.push(part.parse().ok()?);
    }
    Some((
        Shape {
            fields,
            old_column,
            key_column,
            separators,
            widths,
        },
        values,
    ))
}

// Keys live only in the local comparison. Never serialize this object.
pub(super) struct Table {
    pub rows: Vec<(usize, Vec<u32>)>,
    pub column: usize,
    pub separators: String,
}

pub(super) fn records(original: &str, old: &str) -> Option<Table> {
    if original.len() > 32768
        || old.is_empty()
        || old.chars().any(char::is_whitespace)
        || forms::matching::private_context(original)
        || brain::sensitive(original)
    {
        return None;
    }
    let mut rows = Vec::new();
    let mut shape: Option<Shape> = None;
    for (i, row) in original.lines().enumerate() {
        // Never silently omit a conflicting row with another format,
        // another status or a missing value.
        if !row.contains(old) && !row.chars().any(char::is_numeric) {
            continue;
        }
        let (pattern, key) = comparable(row, old)?;
        if shape.as_ref().is_some_and(|s| s != &pattern) || rows.len() == 128 {
            return None;
        }
        shape = Some(pattern);
        rows.push((i + 1, key));
    }
    let shape = shape?;
    (rows.len() >= 2).then_some(Table {
        rows,
        column: shape.key_column,
        separators: shape.separators,
    })
}

pub(super) fn measure(original: &str, old: &str, line: usize) -> Option<Order> {
    let table = records(original, old)?;
    let (offset, (_, actual)) = table
        .rows
        .iter()
        .enumerate()
        .find(|(_, (n, _))| *n == line)?;
    let mut result = Order {
        rows: table.rows.len(),
        ordinal: offset + 1,
        column: table.column,
        separators: table.separators,
        lower: 0,
        equal: 0,
        higher: 0,
    };
    for (_, key) in &table.rows {
        match key.cmp(actual) {
            std::cmp::Ordering::Less => result.lower += 1,
            std::cmp::Ordering::Equal => result.equal += 1,
            std::cmp::Ordering::Greater => result.higher += 1,
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measuring_is_symmetric_and_retains_ties_without_disclosing_the_source() {
        let rows = "category\ncoal 16.20 raw\nlime 9.85 raw\nsnow 16.20 raw\nink 120.00 raw";
        for (line, expected) in [
            (2, (1, 2, 1)),
            (3, (0, 1, 3)),
            (4, (1, 2, 1)),
            (5, (3, 1, 0)),
        ] {
            let m = measure(rows, "raw", line).unwrap();
            assert_eq!((m.lower, m.equal, m.higher), expected);
            assert_eq!((m.rows, m.ordinal, m.column), (4, line - 1, 2));
            let encoded = json!(m).to_string();
            for private in ["coal", "snow", "ink", "16.20", "16", "120", "raw"] {
                assert!(!encoded.contains(private));
            }
        }
        let pair = measure("flag 2:50:00\nflag 11:01:00", "flag", 2).unwrap();
        assert_eq!((pair.lower, pair.equal, pair.higher), (1, 1, 0));
    }
    #[test]
    fn ambiguous_columns_mixed_shapes_missing_rows_and_private_context_abstain() {
        for row in [
            "b 12.8 raw",
            "b 10.25 done",
            "b 10.25 raw raw",
            "b raw",
            "b -10.25 raw",
            "10.25 b raw",
            "b 10.25 09 raw",
            "b 10:25 raw",
            "b 10.25kg raw",
            "password 11.00 raw",
        ] {
            assert!(
                measure(&format!("a 10.55 raw\n{row}"), "raw", 1).is_none(),
                "{row}"
            );
        }
        assert!(measure("9 blue\n7 blue", "blue", 3).is_none());
        assert!(measure("9 blue\n7 blue", "9", 1).is_none());
    }
}
