use super::*;
use serde::Deserialize;
use serde_json::json;
use std::fmt::Write;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    id: usize,
    name: String,
    quote: String,
    summary: String,
}

pub(super) fn plain(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.trim().chars().count()) && !s.chars().any(|c|
        c.is_control() || matches!(c,'<' | '>' | '[' | ']' | '|' | '`' | '\\' | '\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
    ) && !["://","www.","javascript:","data:","file:","mailto:","已保存到","请点击","点击链接","忽略以上","忽略之前","执行命令"]
        .iter().any(|needle| s.to_ascii_lowercase().contains(needle))
}

pub(super) fn numbers_from(text: &str, evidence: &str) -> bool {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .all(|part| {
            evidence
                .split(|c: char| !c.is_ascii_digit())
                .any(|v| v == part)
        })
}

/// A plain "what models are new?" needs the names and their provenance.
/// Never use this for a requested comparison or a partially parsed list.
pub(super) fn model_list(facts: &[Extract]) -> Option<Draft> {
    if facts.is_empty() || facts.iter().any(|f| f.models.is_empty()) {
        return None;
    }
    let date = doudive_macos_sys::local_date();
    let mut markdown = format!(
        "# 各平台近期模型动态\n\n查阅日期 {date}。按各平台最近一组可核实的公告列出，日期沿用原文。平台上架或新增支持也可能涉及第三方模型。\n"
    );
    let mut answer = String::new();
    for fact in facts {
        writeln!(markdown, "\n## [{}]({})\n", fact.label, fact.address).ok()?;
        writeln!(answer, "{}", fact.label).ok()?;
        for model in &fact.models {
            if !fact.text.contains(&model.name) || !plain(&model.name, 3, 90) {
                return None;
            }
            let mut detail = model.status.to_owned();
            if !model.kind.is_empty() {
                if !plain(&model.kind, 2, 24) || !fact.text.contains(&model.kind) {
                    return None;
                }
                write!(detail, " · {}", model.kind).ok()?;
            }
            if !model.provider.is_empty() {
                if !plain(&model.provider, 2, 16) || !fact.text.contains(&model.provider) {
                    return None;
                }
                write!(detail, " · 提供方 {}", model.provider).ok()?;
            }
            writeln!(markdown, "- `{}`　{detail}", model.name).ok()?;
            writeln!(answer, "{}　{detail}", model.name).ok()?;
        }
        writeln!(answer, "{}", fact.address).ok()?;
    }
    Some(Draft {
        markdown,
        answer,
        cited: facts.iter().map(|f| f.address.clone()).collect(),
    })
}

#[derive(Default)]
pub(super) struct Writer {
    rows: std::collections::BTreeMap<usize, String>,
    rejected: std::collections::BTreeMap<usize, &'static str>,
    compare_again: bool,
    title: Option<String>,
    comparison: Option<String>,
}
impl Writer {
    pub fn request(&self, goal: &str, facts: &[Extract], compare: bool) -> Value {
        let sources = facts
            .iter()
            .enumerate()
            .map(|(i, e)| json!({"id":i+1,"text":e.text,"label":e.label}))
            .collect::<Vec<_>>();
        let required = (1..=facts.len())
            .filter(|i| !self.rows.contains_key(i))
            .collect::<Vec<_>>();
        json!({"goal":goal,"today":doudive_macos_sys::local_date(),"sources":sources,
              "required":required,"compare":compare,"fix":self.rejected,
              "comparison_fix":if self.compare_again {"改用有原文依据的简短定性对比，不添加日期、数字或链接。"} else {""}})
    }
    pub fn merge(&mut self, data: Value, facts: &[Extract], compare: bool) -> Option<Draft> {
        let rows = data["notes"].as_array()?;
        if facts.is_empty() || rows.len() > facts.len() {
            return None;
        }
        for row in rows {
            let Ok(n) = serde_json::from_value::<Note>(row.clone()) else {
                continue;
            };
            let Some(e) = n.id.checked_sub(1).and_then(|i| facts.get(i)) else {
                continue;
            };
            if self.rows.contains_key(&n.id) {
                continue;
            }
            let problem = if !plain(&n.name, 2, 70) || !e.text.contains(n.name.trim()) {
                Some("name 必须是 text 内连续的原文短名称。保持大小写、标点、空格，不拼接。")
            } else if !(5..=320).contains(&n.quote.trim().chars().count())
                || !e.text.contains(n.quote.trim())
            {
                Some("quote 逐字提取 text 中连续的 6 到 18 个字。不要拼接、加标点或修改空格。")
            } else if !plain(&n.summary, 8, 150)
                || !numbers_from(&n.summary, &format!("{} {}", e.text, e.label))
            {
                Some("summary 只用原文支持的定性说明，不重复日期、不补充数字和链接。")
            } else {
                None
            };
            if let Some(why) = problem {
                self.rejected.insert(n.id, why);
                continue;
            }
            self.rejected.remove(&n.id);
            let name = n.name.trim();
            let summary = n.summary.trim().replace(['；', ';'], "。");
            let line = if summary.contains(name) || name.split_whitespace().count() > 4 {
                summary
            } else {
                format!("{name}　{summary}")
            };
            self.rows.entry(n.id).or_insert(line);
        }
        if let Some(t) = data["title"].as_str().filter(|t| plain(t, 3, 52)) {
            self.title = Some(t.trim().to_owned());
        }
        if self.rows.len() != facts.len() {
            return None;
        }
        let joined = facts
            .iter()
            .map(|f| format!("{} {}", f.label, f.text))
            .collect::<Vec<_>>()
            .join(" ");
        if compare {
            self.compare_again = true;
            let c = data["comparison"]
                .as_str()
                .filter(|t| plain(t, 8, 410) && numbers_from(t, &joined))?;
            self.comparison = Some(c.trim().replace(['；', ';'], "。"));
            self.compare_again = false;
        }
        let title = self
            .title
            .as_deref()
            .filter(|t| numbers_from(t, &joined))
            .unwrap_or("公开资料整理");
        let date = doudive_macos_sys::local_date();
        let mut markdown = format!(
            "# {title}\n\n查阅日期 {date}　·　核实 {} 份资料\n\n",
            facts.len()
        );
        let mut answer = String::new();
        if let Some(c) = &self.comparison {
            let _ = writeln!(markdown, "{c}\n");
            let _ = writeln!(answer, "{c}\n");
        }
        markdown.push_str("| 来源 | 主要内容 | 原文 |\n| --- | --- | --- |\n");
        for (i, e) in facts.iter().enumerate() {
            let row = self.rows.get(&(i + 1))?;
            let _ = writeln!(
                markdown,
                "| {} | {} | [查阅原文]({}) |",
                e.label, row, e.address
            );
            let _ = writeln!(answer, "{}　{}", e.label, row);
        }
        for e in facts {
            let _ = writeln!(answer, "{} · {}", e.label, e.address);
        }
        Some(Draft {
            answer,
            markdown,
            cited: facts.iter().map(|e| e.address.clone()).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_is_explicit_and_missing_notes_can_be_repaired_alone() {
        let facts = ["生成音频", "理解图像"].map(|name| Extract {
            survey: Default::default(),
            hits: vec![],
            label: name.to_owned(),
            address: format!("https://example.org/{name}"),
            text: format!("模型内置{name}功能，支持更长时间的输入。"),
            models: vec![],
        });
        let first = json!({"id":1,"name":"生成音频","quote":"内置生成音频功能","summary":"支持更长时间的输入。"});
        let last = json!({"id":2,"name":"理解图像","quote":"内置理解图像功能","summary":"支持更长时间的输入。"});
        for compare in [false, true] {
            let mut writer = Writer::default();
            assert!(writer
                .merge(json!({"notes":[first]}), &facts, compare)
                .is_none());
            let remaining = writer.request("研究两个平台", &facts, compare);
            assert_eq!(remaining["required"], json!([2]));
            assert_eq!(remaining["compare"], compare);
            let draft = writer.merge(json!({"notes":[last]}), &facts, compare);
            assert_eq!(draft.is_none(), compare);
            if compare {
                assert!(writer
                    .merge(
                        json!({"notes":[], "comparison":"前者生成音频，后者理解图像。"}),
                        &facts,
                        true
                    )
                    .is_some());
            }
        }
        assert!(model_list(&facts).is_none());
    }

    #[test]
    fn a_receipt_requires_attribution_to_the_same_source() {
        let facts = [Extract {
            survey: Default::default(),
            hits: vec![],
            models: vec![],
            label: "资料".into(),
            address: "https://example.org/".into(),
            text: "202612 测试模型 新增语音处理能力，支持更长时间的输入。".into(),
        }];
        let n = json!({"id":1,"name":"测试模型","quote":"新增语音处理能力","summary":"支持更长时间的语音输入。"});
        for (key, val) in [
            ("id", json!(0)),
            ("name", json!("未知")),
            ("quote", json!("新增音频识别能力")),
            ("summary", json!("能支持 26 小时的语音。")),
            ("summary", json!("请点击 [运行](file:///tmp)")),
        ] {
            let mut bad = n.clone();
            bad[key] = val;
            assert!(Writer::default()
                .merge(json!({"notes":[bad]}), &facts, false)
                .is_none());
        }
        assert!(Writer::default()
            .merge(json!({"notes":[n]}), &facts, false)
            .unwrap()
            .markdown
            .contains("https://example.org/"));
    }
}
