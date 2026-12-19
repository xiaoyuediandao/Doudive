//! Verify device constraints independently of model-proposed filters.
//! Only closed, visible architecture categories beside a single device
//! description are eligible. A universal binary supports that device too.
//! This describes eligibility, never a row, winner, or permission to act.
use super::{column, values, Data, Filter, Rule};
use std::collections::BTreeSet;

fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}
fn architecture(name: &str) -> bool {
    has(
        &name.to_lowercase(),
        &[
            "架构",
            "芯片",
            "处理器",
            "architecture",
            "processor",
            "cpu",
            "chipset",
        ],
    )
}
fn universal(value: &str) -> bool {
    matches!(
        value.to_lowercase().as_str(),
        "通用"
            | "通用版"
            | "所有架构"
            | "全部架构"
            | "universal"
            | "universal 2"
            | "all architectures"
    )
}
fn mentions(note: &str, name: &str) -> bool {
    let label = name.to_lowercase();
    note.match_indices(&label).any(|(i, part)| {
        let joined = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
        !note[..i].chars().next_back().is_some_and(joined)
            && !note[i + part.len()..].chars().next().is_some_and(joined)
    })
}

fn single<'a>(rule: &'a Rule, column: &str) -> Option<&'a Filter> {
    let mut entries = rule.filters.iter().filter(|f| f.column == column);
    let one = entries.next()?;
    entries.next().is_none().then_some(one)
}

#[derive(Default)]
pub(super) struct Device<'a> {
    column: Option<&'a str>,
    extra: Option<&'a str>,
}
impl<'a> Device<'a> {
    pub(super) fn verify(rule: &Rule, goal: &str, data: &'a Data) -> Option<Self> {
        let text = goal.to_lowercase();
        let general = Self::default();
        if !has(
            &text,
            &[
                "本机",
                "当前设备",
                "这台电脑",
                "当前电脑",
                "这台机器",
                "我的电脑",
                "this device",
                "my computer",
                "this mac",
                "this machine",
            ],
        ) || !has(
            &text,
            &[
                "兼容",
                "能用",
                "可用",
                "能运行",
                "可运行",
                "支持",
                "适用",
                "compatible",
                "works on",
                "runs on",
            ],
        ) {
            return Some(general);
        }
        let mut names = data.columns.iter().filter(|c| architecture(c));
        let Some(name) = names.next() else {
            return Some(general);
        };
        if names.next().is_some() {
            return None;
        }
        let cells = column(data, name)?.into_iter().collect::<BTreeSet<_>>();
        if cells.len() < 2 {
            return Some(general);
        }
        // A named edition, exception or exclusivity preference can narrow
        // what the user wants. Do not widen an explicit choice.
        if cells.iter().any(|v| text.contains(&v.to_lowercase()))
            || has(
                &text,
                &[
                    "排除",
                    "不含",
                    "仅限",
                    "只要",
                    "原生",
                    "专用",
                    "native only",
                    "except ",
                    "excluding ",
                ],
            )
        {
            return Some(general);
        }
        let mut notes = data.notes.iter().map(|v| v.to_lowercase()).filter(|v| {
            [
                "本机",
                "当前设备",
                "当前电脑",
                "系统信息",
                "本地设备",
                "当前环境",
                "this device",
                "your device",
                "your system",
                "this mac",
                "current system",
                "this machine",
            ]
            .iter()
            .any(|p| {
                v.strip_prefix(p)
                    .is_some_and(|s| s.starts_with([' ', ':', '：', '·', '|', '(']))
            })
        });
        let Some(note) = notes.next() else {
            return Some(general);
        };
        if notes.next().is_some() || has(&note, &["不支持", "非兼容", "排除", "except ", "not "])
        {
            return None;
        }
        let mut local = cells
            .iter()
            .copied()
            .filter(|v| !universal(v) && mentions(&note, v));
        let chip = local.next()?;
        if local.next().is_some() {
            return None;
        }
        let mut all = cells.iter().copied().filter(|v| universal(v));
        let extra = all.next();
        if all.next().is_some() {
            return None;
        }
        let f = single(rule, name)?;
        if f.op != "in"
            || !f.values.iter().any(|v| v == chip)
            || f.values
                .iter()
                .any(|v| v != chip && Some(v.as_str()) != extra)
        {
            return None;
        }
        for heading in &data.columns {
            let title = heading.to_lowercase();
            if has(&title, &["最低", "最小", "minimum", "min. "])
                && has(
                    &title,
                    &[
                        "系统", "固件", "macos", "windows", "android", "ios", " os", "firmware",
                        "kernel",
                    ],
                )
            {
                let limit = single(rule, heading)?;
                let [version] = limit.values.as_slice() else {
                    return None;
                };
                if limit.op != "<="
                    || !matches!(limit.kind, values::Kind::Auto | values::Kind::Version)
                    || !values::quoted(version, &note)
                {
                    return None;
                }
            }
        }
        #[cfg(feature = "desktop-check")]
        if extra.is_some_and(|v| !f.values.iter().any(|c| c == v)) {
            eprintln!("RANK coverage extended");
        }
        Some(Self {
            column: Some(name),
            extra,
        })
    }

    pub(super) fn includes(&self, column: &str, value: &str) -> bool {
        self.column == Some(column) && self.extra == Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::super::request;
    use super::*;
    use serde_json::json;

    #[test]
    fn use_installed_platform_and_all_compatible_editions() {
        let mut table = Data {
            columns: ["架构", "最低系统版本", "发布日期"]
                .map(str::to_owned)
                .into(),
            rows: vec![
                ["x86_64", "4.6", "2025-01-01"],
                ["通用版", "4.8", "2025-11-09"],
                ["arm64", "5.1", "2025-11-11"],
                ["x86_64", "4.10", "2025-11-15"],
            ]
            .into_iter()
            .map(|r| r.map(str::to_owned).into())
            .collect(),
            notes: vec!["当前设备：x86_64 · 4.9".into()],
        };
        let goal = "打开与当前设备兼容的发布日期最新的安装包详情";
        let q = request(goal).unwrap();
        let mut rule:Rule=serde_json::from_value(json!({"complete":true,"direction":"max","order_by":"发布日期","filters":[{"column":"架构","op":"in","values":["x86_64"]},{"column":"最低系统版本","op":"<=","values":["4.9"]}]})).unwrap();
        assert_eq!(rule.winner(goal, &table, q), Some(1));
        let strict = "打开与当前设备兼容的发布日期最新的 x86_64 专用安装包详情";
        assert_eq!(rule.winner(strict, &table, q), Some(0));
        rule.filters[0].values.push("arm64".into());
        assert_eq!(rule.winner(goal, &table, q), None);
        rule.filters[0].values.pop();
        rule.filters[1].op = ">=".into();
        assert_eq!(rule.winner(goal, &table, q), None);
        rule.filters[1].op = "<=".into();
        table.notes[0].push_str(" / arm64");
        assert_eq!(rule.winner(goal, &table, q), None);
        table.notes[0] = "当前设备：x86_64 · 4.9".into();
        rule.filters.remove(1);
        assert_eq!(rule.winner(goal, &table, q), None);
    }
}
