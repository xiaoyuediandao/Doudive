//! Exact, locale-independent ordering of dates, decimal amounts and
//! dotted versions. Never compare a version as a float or a calendar
//! date as a string. Mixed units or unknown formats have no ordering.
use super::super::solve;
use serde::Deserialize;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    #[default]
    Auto,
    Number,
    Date,
    Version,
}

fn integers(s: &str, sep: char) -> Option<Vec<u32>> {
    s.split(sep)
        .map(|n| {
            (!n.is_empty() && n.len() <= 8 && n.bytes().all(|b| b.is_ascii_digit()))
                .then(|| n.parse().ok())
                .flatten()
        })
        .collect()
}

fn date(s: &str) -> Option<i64> {
    let s = s.strip_suffix('日').unwrap_or(s);
    let parts = integers(&s.replace(['年', '月', '/', '.'], "-"), '-')?;
    let [year, month, day] = *parts.as_slice() else {
        return None;
    };
    if !(1000..=9999).contains(&year) || day == 0 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (day <= last).then_some((year * 10_000 + month * 100 + day) as i64)
}

fn version(s: &str) -> Option<i64> {
    let mut p = integers(s.strip_prefix(['v', 'V']).unwrap_or(s), '.')?;
    if p.is_empty() || p.len() > 4 || p.iter().any(|v| *v > 49_999) {
        return None;
    }
    p.resize(4, 0);
    Some(p.into_iter().fold(0, |v, n| v * 50_000 + n as i64))
}

pub(super) fn comparable(items: &[&str], kind: Kind, heading: &str) -> Option<(Kind, Vec<i64>)> {
    let label = heading.to_ascii_lowercase();
    let versions = [
        "版本", "version", "macos", "ios ", "android ", "固件", "firmware", "内核",
    ]
    .iter()
    .any(|s| label.contains(s));
    let dates = ["日期", "date", "年月日"].iter().any(|s| label.contains(s));
    let kind = if kind != Kind::Auto {
        kind
    } else if dates
        || items
            .iter()
            .all(|s| s.contains(['年', '-', '/']) && date(s).is_some())
    {
        Kind::Date
    } else if versions || items.iter().any(|v| v.matches('.').count() > 1) {
        Kind::Version
    } else {
        Kind::Number
    };
    if (versions && !dates && kind != Kind::Version) || (dates && kind != Kind::Date) {
        return None;
    }
    let values = match kind {
        Kind::Version => items.iter().map(|s| version(s)).collect::<Option<_>>()?,
        Kind::Date => items.iter().map(|s| date(s)).collect::<Option<_>>()?,
        Kind::Number => {
            let mut unit = None;
            let mut out = Vec::new();
            for s in items {
                let (val, suffix) = solve::number(s)?;
                if suffix
                    .chars()
                    .any(|c| !c.is_alphabetic() && !"%‰€￥¥$£°".contains(c))
                {
                    return None;
                }
                if unit.as_ref().is_some_and(|v| v != &suffix) {
                    return None;
                }
                unit = Some(suffix);
                out.push(val)
            }
            out
        }
        Kind::Auto => return None,
    };
    Some((kind, values))
}

// A limit such as 12.3 cannot be justified by 112.30, a row number,
// or by an unrelated version from a candidate. Require an actual token
// in the user's goal or visible page header.
pub(super) fn quoted(needle: &str, haystack: &str) -> bool {
    if needle.is_empty() || !needle.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let continuation = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '/');
    haystack.match_indices(needle).any(|(pos, v)| {
        let mut left = haystack[..pos].chars().rev();
        let before = left.next();
        // Preserve an actual thousands separator, without rejecting a
        // normal clause boundary such as "cost,12 units".
        if before == Some(',') && left.next().is_some_and(|c| c.is_ascii_digit()) {
            return false;
        }
        let mut after = haystack[pos + v.len()..].chars();
        let first = after.next();
        !before.is_some_and(continuation)
            && !first.is_some_and(|c| {
                c.is_ascii_digit()
                    || (continuation(c) || c == ',')
                        && after.next().is_some_and(|n| n.is_ascii_digit())
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_types_units_and_calendar_order() {
        assert!(version("1.10").unwrap() > version("1.9.9").unwrap());
        assert_eq!(version("v1.10.0.0"), version("1.10"));
        assert_ne!(version("v1.10"), version("1.1"));
        assert!(date("2024年2月29日") < date("2024-3-1"));
        assert!(date("2023/02/29").is_none());
        assert!(version("1.4-rc.1").is_none());
        assert!(comparable(&["2.90元", "10.0美元"], Kind::Number, "单价").is_none());
        let (_, amounts) = comparable(&["2.90元", "10.0元"], Kind::Auto, "单价").unwrap();
        assert!(amounts[0] < amounts[1]);
        assert!(comparable(&["13.9", "13.10"], Kind::Number, "最低版本").is_none());
        for value in ["11.9", "1.90", "1.9.4", "9.1.9"] {
            assert!(!quoted("1.9", value))
        }
        assert!(quoted("1.9", "运行版本 1.9。"));
        assert!(quoted("12,500", "至少12,500件"));
        assert!(!quoted("12", "至少12,500件"));
        assert!(!quoted("500", "至少12,500件"));
        assert!(quoted("500", "重量,500公斤"));
    }
}
