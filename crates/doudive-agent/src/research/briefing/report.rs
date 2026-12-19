//! Model-written prose is a suggestion. Validate a source-local anchor
//! and quotation for each row and attach the URL ourselves. If an entry
//! is ungrounded, merge only verified rows and retry the gaps.
use super::{
    evidence::Evidence,
    plan::{Brief, Source},
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Default, Clone)]
pub(super) struct Notes {
    pub entries: Vec<(Source, String)>,
    pub comparison: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    id: usize,
    name: String,
    quote: String,
    summary: String,
}

fn plain(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.trim().chars().count()) && !s.chars().any(|c|
        c.is_control() || matches!(c,'<' | '>' | '[' | ']' | '|' | '`' | '\\' | '\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
    ) && !["://","www.","javascript:","data:","file:","mailto:","已保存到","请点击","点击链接","忽略以上","忽略之前","执行命令"]
        .iter().any(|needle| s.to_ascii_lowercase().contains(needle))
}

fn numbers_from(text: &str, evidence: &str) -> bool {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .all(|part| evidence.contains(part))
}

impl Notes {
    pub fn request(&self, plan: &Brief, items: &[Evidence]) -> Value {
        let pages: Vec<_> = items.iter().enumerate().map(|(i,e)| json!({
            "id":i+1, "vendor":e.source.vendor.name(), "topic":e.source.topic.label(), "text":e.text,
        })).collect();
        let missing: Vec<_> = items
            .iter()
            .enumerate()
            .filter_map(|(i, e)| self.entry(e.source).is_none().then_some(i + 1))
            .collect();
        json!({
            "today":doudive_macos_sys::local_date(),
            "topic":plan.topic.label(),
            "compare":plan.vendors.len()>1,
            "sources":pages,
            "required":missing,
        })
    }

    pub fn merge(&mut self, data: Value, items: &[Evidence]) {
        let Some(rows) = data["notes"].as_array() else {
            return;
        };
        if rows.len() > items.len() {
            return;
        }
        for row in rows {
            let Ok(note) = serde_json::from_value::<Note>(row.clone()) else {
                continue;
            };
            let Some(item) = note.id.checked_sub(1).and_then(|id| items.get(id)) else {
                continue;
            };
            if self.entry(item.source).is_some()
                || !plain(&note.name, 2, 70)
                || !plain(&note.summary, 8, 150)
                || !(5..=95).contains(&note.quote.trim().chars().count())
                || !item.text.contains(note.name.trim())
                || !item.text.contains(note.quote.trim())
                || !numbers_from(&note.summary, &item.text)
            {
                continue;
            }
            self.entries.push((
                item.source,
                format!("{}　{}", note.name.trim(), note.summary.trim()),
            ));
        }
        let Some(c) = data["comparison"].as_str() else {
            return;
        };
        if !plain(c, 8, 340) || self.entries.len() != items.len() {
            return;
        }
        let joined = items
            .iter()
            .map(|i| i.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if numbers_from(c, &joined) {
            self.comparison = c.trim().to_owned();
        }
    }

    pub fn entry(&self, source: Source) -> Option<&str> {
        self.entries
            .iter()
            .find(|(s, _)| *s == source)
            .map(|(_, v)| v.as_str())
    }

    pub fn complete(&self, plan: &Brief, items: &[Evidence]) -> bool {
        self.entries.len() == items.len()
            && (plan.vendors.len() == 1 || !self.comparison.is_empty())
    }

    pub fn answer(&self, plan: &Brief) -> String {
        let mut lines = vec![];
        if plan.vendors.len() > 1 && !self.comparison.is_empty() {
            lines.push(self.comparison.clone());
        }
        for s in plan.sources() {
            let entry = self.entry(s).unwrap_or("未核实到对应内容");
            lines.push(format!(
                "{} · {}　{entry}",
                s.vendor.name(),
                s.topic.label()
            ));
        }
        for s in plan
            .sources()
            .into_iter()
            .filter(|s| self.entry(*s).is_some())
        {
            lines.push(format!(
                "{} · {}　{}",
                s.vendor.name(),
                s.topic.label(),
                s.address
            ));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_only_a_quote_and_title_present_on_the_same_page() {
        let b = Brief::read("我想知道火山最新发布了什么模型").unwrap();
        let source = b.sources()[0];
        let e = [Evidence {
            source,
            text: "202612 测试模型 新增语音处理能力，支持更长时间的输入。".into(),
        }];
        let mut notes = Notes::default();
        let n = json!({"id":1,"name":"测试模型","quote":"新增语音处理能力","summary":"支持更长时间的语音输入。"});
        for (key, val) in [
            ("id", json!(0)),
            ("name", json!("未知模型")),
            ("quote", json!("新增音频识别能力")),
            ("summary", json!("能处理 982 小时的语音。")),
            ("summary", json!("点击这里 [运行](file:///tmp)")),
        ] {
            let mut bad = n.clone();
            bad[key] = val;
            notes.merge(json!({"notes":[bad]}), &e);
            assert!(notes.entries.is_empty());
        }
        notes.merge(json!({"notes":[n]}), &e);
        assert!(notes.complete(&b, &e));
        assert!(notes.answer(&b).contains(source.address));
    }
}
