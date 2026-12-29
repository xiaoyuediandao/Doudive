//! Anchored substitutions in a single observed editor. Every match is
//! computed against the same original text, never a previous replacement.
//! Neither the model nor the platform needs a cursor offset or a Return.
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub field: String,
    pub changes: Vec<Replacement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub find: String,
    pub replacement: String,
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum EditError {
    #[error("修订内容或长度不符合要求")]
    Invalid,
    #[error("原文中找不到完整片段")]
    Missing,
    #[error("原文中有多个相同片段，需要更完整的上下文")]
    Ambiguous,
    #[error("多处修订范围重叠")]
    Overlap,
}

impl Edit {
    pub const LIMIT: usize = 16;
    pub const MAX_BYTES: usize = 32 * 1024;
    pub fn validate(&self) -> Result<(), EditError> {
        if self.field.is_empty()
            || self.field.len() > 80
            || self.field.chars().any(char::is_whitespace)
            || !(1..=Self::LIMIT).contains(&self.changes.len())
        {
            return Err(EditError::Invalid);
        }
        for v in &self.changes {
            if v.find.trim().is_empty()
                || v.find == v.replacement
                || [v.find.as_str(), v.replacement.as_str()].iter().any(|s| {
                    s.len() > 4096
                        || s.chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                })
            {
                return Err(EditError::Invalid);
            }
        }
        Ok(())
    }
    pub fn apply(&self, original: &str) -> Result<String, EditError> {
        self.validate()?;
        if original.len() > Self::MAX_BYTES || original.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(EditError::Invalid);
        }
        let mut spans = Vec::new();
        let mut bytes = original.len();
        for edit in &self.changes {
            let mut matches = 0;
            let mut rest = original;
            while let Some(k) = rest.find(&edit.find) {
                let offset = original.len() - rest.len() + k;
                let end = offset + edit.find.len();
                matches += 1;
                if matches > 1 && !edit.all {
                    return Err(EditError::Ambiguous);
                }
                if spans.len() >= 1024 {
                    return Err(EditError::Invalid);
                }
                spans.push((offset, end, edit.replacement.as_str()));
                bytes = bytes
                    .checked_add(edit.replacement.len())
                    .ok_or(EditError::Invalid)?;
                // Include partially overlapping matches, even in UTF-8.
                let step = edit
                    .find
                    .chars()
                    .next()
                    .ok_or(EditError::Invalid)?
                    .len_utf8();
                rest = &original[offset + step..];
            }
            if matches == 0 {
                return Err(EditError::Missing);
            }
        }
        spans.sort_unstable_by_key(|p| p.0);
        for &(start, end, _) in &spans {
            bytes = bytes.checked_sub(end - start).ok_or(EditError::Overlap)?;
        }
        if bytes > Self::MAX_BYTES || bytes == 0 {
            return Err(EditError::Invalid);
        }
        let mut revised = String::with_capacity(bytes);
        let mut cursor = 0;
        for (start, end, value) in spans {
            if start < cursor {
                return Err(EditError::Overlap);
            }
            revised.push_str(&original[cursor..start]);
            revised.push_str(value);
            cursor = end;
        }
        revised.push_str(&original[cursor..]);
        if revised.trim().is_empty() || revised == original {
            return Err(EditError::Invalid);
        }
        Ok(revised)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn patch(changes: &[(&str, &str, bool)]) -> Edit {
        Edit {
            field: "e3".into(),
            changes: changes
                .iter()
                .map(|(a, b, c)| Replacement {
                    find: (*a).into(),
                    replacement: (*b).into(),
                    all: *c,
                })
                .collect(),
        }
    }
    #[test]
    fn substitutions_are_simultaneous_and_lossless() {
        let original = "  臺灣  🗺\n  \n臺灣 / 台湾  \n";
        for changes in [
            [("臺灣", "台湾", true), ("台湾", "X", false)],
            [("台湾", "X", false), ("臺灣", "台湾", true)],
        ] {
            assert_eq!(
                patch(&changes).apply(original).unwrap(),
                "  台湾  🗺\n  \n台湾 / X  \n"
            );
        }
    }
    #[test]
    fn no_partial_ambiguous_or_overlapping_edits() {
        let original = "🟠🟠🟠 abc abc";
        for (changes, err) in [
            (vec![("abc", "x", false)], EditError::Ambiguous),
            (vec![("🟠🟠", "!", true)], EditError::Overlap),
            (
                vec![("abc", "x", true), ("b", "y", true)],
                EditError::Overlap,
            ),
            (
                vec![("abc", "x", true), ("d", "z", true)],
                EditError::Missing,
            ),
            (vec![("abc", "x\n", true)], EditError::Invalid),
            (vec![("a", "", true), ("", "x", false)], EditError::Invalid),
        ] {
            assert_eq!(patch(&changes).apply(original), Err(err))
        }
        assert!(patch(&[("a", "", false)]).apply("a").is_err());
        assert!(patch(&[("a", &"z".repeat(1000), true)])
            .apply(&"a".repeat(120))
            .is_err());
    }
}
