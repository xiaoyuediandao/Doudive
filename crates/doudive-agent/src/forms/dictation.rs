//! A realtime tool result can omit an entire spoken clause. Bind only to
//! unique visible fields. Any audio review must finish *before* the first
//! write and must account for every allowed field exactly once.
use super::*;
use serde::Deserialize;
use serde_json::json;

/// Only check proposals against the cloud caption and accessible labels.
/// This never creates a field assignment. A disagreement sends the entire
/// untouched request for review, including any "leave unchanged" clauses.
pub(crate) fn unverified_dictation(
    view: &AxSnapshot,
    caption: &str,
    fills: &[(&str, &str)],
) -> bool {
    if view.elements.is_empty() && fills.len() > 1 {
        return true;
    }
    let mut named = Vec::new();
    for field in &view.elements {
        let label = field.title.trim();
        if !field.enabled || label.chars().count() < 2 {
            continue;
        }
        let Some(start) = caption.find(label) else {
            continue;
        };
        if view
            .unique_control(label, true)
            .is_some_and(|e| std::ptr::eq(e, field))
        {
            named.push((start, field));
        }
    }
    if named.is_empty() {
        return false;
    }
    if fills.iter().any(|(target, _)| {
        view.unique_control(target, true)
            .is_some_and(|control| !named.iter().any(|(_, e)| std::ptr::eq(*e, control)))
    }) {
        return true;
    }
    named.sort_by_key(|(at, _)| *at);
    for (i, &(at, el)) in named.iter().enumerate() {
        let mut matching = fills.iter().filter_map(|&(target, value)| {
            view.unique_control(target, true)
                .is_some_and(|f| std::ptr::eq(f, el))
                .then_some(value.trim())
        });
        let Some(proposal) = matching.next() else {
            return true;
        };
        if matching.next().is_some() {
            return true;
        }
        let end = named
            .get(i + 1)
            .map(|&(offset, _)| offset)
            .unwrap_or(caption.len());
        let Some(clause) = caption.get(at + el.title.trim().len()..end) else {
            return true;
        };
        // Punctuation, dictated symbols, raw numbers, case and spacing
        // can legitimately differ. Check short unformatted names and
        // strings where exact comparison is meaningful.
        if (2..=36).contains(&proposal.chars().count())
            && proposal.chars().all(char::is_alphabetic)
            && !clause.contains(proposal)
        {
            return true;
        }
    }
    false
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Audit {
    fields: Vec<FieldEdit>,
    #[serde(default)]
    keep: Vec<String>,
}

pub(crate) struct Batch {
    fields: Vec<Named>,
    pub(crate) review: bool,
}

struct Named {
    id: String,
    label: String,
    proposal: Option<String>,
    protected: bool,
}

/// This is a veto only. A label must already be bound to a unique current
/// editable field. These phrases can never authorize a write.
pub(super) fn asks_to_keep(text: &str, label: &str) -> bool {
    text.match_indices(label).any(|(offset, word)| {
        let before = text[..offset].trim_end().to_ascii_lowercase();
        let after = text[offset + word.len()..]
            .trim_start()
            .to_ascii_lowercase();
        [
            "保留",
            "别改",
            "别动",
            "不动",
            "不改",
            "不要改",
            "不要动",
            "不要修改",
            "不修改",
            "保持",
            "keep",
            "don't change",
            "do not change",
            "leave",
        ]
        .iter()
        .any(|w| before.ends_with(w))
            || [
                "保持",
                "保留",
                "不动",
                "不改",
                "不换",
                "不变",
                "维持",
                "照旧",
                "不填",
                "别改",
                "别动",
                "不要填",
                "不要动",
                "不要改",
                "不用改",
                "无需修改",
                "不需要改",
                "as is",
                "unchanged",
            ]
            .iter()
            .any(|w| after.starts_with(w))
    })
}

impl Batch {
    /// Exclude custom editors, secrets and anonymous controls. The verifier
    /// can choose text for these named fields only. It cannot add targets.
    pub(crate) fn new(view: &AxSnapshot, caption: &str, fills: &[(&str, &str)]) -> Option<Self> {
        let mut named = Vec::new();
        for field in &view.elements {
            if !field.enabled
                || !matches!(field.role.as_str(), "AXTextArea" | "AXTextField")
                || field.value == "[secure]"
                || field.title.chars().count() < 2
                || !caption.contains(field.title.trim())
                || view
                    .web
                    .as_ref()
                    .is_some_and(|w| !w.contains(field.cx as f64, field.cy as f64))
            {
                continue;
            }
            if std::ptr::eq(view.unique_control(&field.title, true)?, field) {
                let mut proposals = fills.iter().filter_map(|&(target, content)| {
                    view.unique_control(target, true)
                        .is_some_and(|e| std::ptr::eq(e, field))
                        .then_some(content)
                });
                let first = proposals.next();
                let proposal = first
                    .filter(|_| proposals.next().is_none())
                    .map(str::to_owned);
                named.push(Named {
                    id: field.id.clone(),
                    label: field.title.clone(),
                    proposal,
                    protected: asks_to_keep(caption, field.title.trim()),
                });
            }
        }
        if !(1..=8).contains(&named.len())
            || fills.iter().any(|(target, _)| {
                view.unique_control(target, true)
                    .is_none_or(|e| !named.iter().any(|n| n.id == e.id))
            })
        {
            return None;
        }
        let review = unverified_dictation(view, caption, fills)
            || named.iter().any(|n| n.proposal.is_none() || n.protected);
        Some(Self {
            fields: named,
            review,
        })
    }

    pub(crate) fn input(&self, caption: &str) -> Value {
        let fields: Vec<_> = self
            .fields
            .iter()
            .map(|f| json!({"id":f.id,"label":f.label}))
            .collect();
        // Do not bias an independent review with a conflicting homophone.
        // A strictly longer completion of the last spoken token can help
        // when realtime captions lag behind the final audio packet.
        let last = self
            .fields
            .iter()
            .filter_map(|f| caption.rfind(&f.label).map(|i| (i, f)))
            .max_by_key(|(i, _)| *i);
        let end = last.and_then(|(i, f)| {
            let tail = caption[i + f.label.len()..]
                .trim_end_matches(|c: char| c.is_whitespace() || "。，！？.!?".contains(c));
            f.proposal.as_ref().filter(|s| {
                s.chars().count() <= 64
                    && s.char_indices()
                        .skip(1)
                        .any(|(end, _)| tail.ends_with(&s[..end]))
            })
        });
        json!({"partial_caption":caption,"visible_fields":fields,"possible_end":end})
    }

    pub(crate) fn resolve(&self, result: Option<Value>) -> Result<ToolInvocation> {
        let audit = if let Some(output) = result {
            ensure!(self.review, "未请求原声复核");
            serde_json::from_value::<Audit>(output).context("录入内容有歧义，请说清字段和值")?
        } else {
            ensure!(!self.review, "口述里有字段尚未核实");
            Audit {
                fields: self
                    .fields
                    .iter()
                    .map(|f| FieldEdit {
                        id: f.id.clone(),
                        value: f.proposal.clone().unwrap_or_default(),
                    })
                    .collect(),
                keep: vec![],
            }
        };
        ensure!(
            !audit
                .fields
                .iter()
                .any(|e| self.fields.iter().any(|f| f.id == e.id && f.protected)),
            "这次填写会改动要求保留的内容，已停止"
        );
        let mut seen = std::collections::HashSet::new();
        for id in audit.fields.iter().map(|e| &e.id).chain(&audit.keep) {
            ensure!(
                self.fields.iter().any(|f| f.id == *id) && seen.insert(id),
                "语音复核存在重复或额外字段，未填写"
            );
        }
        ensure!(
            seen.len() == self.fields.len() && !audit.fields.is_empty(),
            "无法确认每一栏的内容，未填写"
        );
        // Use the same strict, non-empty, single-line form schema as text
        // turns. A returned control character cannot become a key press.
        let raw = serde_json::to_string(&json!({"fields":audit.fields}))?;
        let action = doudive_ark::parse_tool_call("gui_form", &raw)?;
        Ok(ToolInvocation {
            action,
            name: "gui_form".into(),
            call_id: String::new(),
            arguments_raw: raw,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn review_cannot_add_a_field_skip_an_id_or_submit() {
        let mut scene = view(vec![
            control("AXTextField", "代号", 210, 301),
            control("AXTextArea", "说明", 660, 421),
            control("AXTextField", "预算", 180, 521),
        ]);
        let raw = "代号填成冬青，说明改到现场解答";
        let proposal = [("说明", "现场解答")];
        let b = Batch::new(&scene, raw, &proposal).unwrap();
        assert!(b.review);
        assert!(b.resolve(None).is_err());
        let code = &scene.elements[0].id;
        let title = &scene.elements[1].id;
        let mismatch = Batch::new(
            &scene,
            "代号改成冬青，说明改到现场",
            &[("代号", "东青"), ("说明", "现场解答")],
        )
        .unwrap();
        let data = mismatch.input("代号改成冬青，说明改到现场");
        assert_eq!(data["possible_end"], "现场解答");
        assert!(!data.to_string().contains("东青"));
        assert!(mismatch.input("代号改成冬青，说明改到现场解答")["possible_end"].is_null());
        let price = &scene.elements[2].id;
        let first = json!({"id":code,"value":"冬青"});
        let second = json!({"id":title,"value":"现场解答"});
        for v in [
            json!({"fields":[first]}),
            json!({"fields":[first,second],"keep":[code]}),
            json!({"fields":[first,second,{"id":price,"value":"0"}]}),
            json!({"fields":[first,second],"submit":true}),
            json!({"fields":[first,{"id":title,"value":"line\nsubmit"}]}),
            json!({"fields":[first,{"id":title,"value":""}]}),
            json!({"fields":[],"keep":[code,title]}),
        ] {
            assert!(b.resolve(Some(v)).is_err());
        }
        assert!(b.resolve(Some(json!({"fields":[first,second]}))).is_ok());
        assert!(b
            .resolve(Some(json!({"fields":[first],"keep":[title]})))
            .is_ok());
        assert!(unverified_dictation(
            &scene,
            "代号填成冬青",
            &[("代号", "冬青"), ("预算", "0")]
        ));
        assert!(Batch::new(&scene, raw, &[("预算", "0")]).is_none());
        let guarded =
            Batch::new(&scene, "代号填成冬青，说明保持原样", &[("代号", "冬青")]).unwrap();
        assert!(guarded
            .resolve(Some(json!({"fields":[first,second]})))
            .is_err());
        assert!(guarded
            .resolve(Some(json!({"fields":[first],"keep":[title]})))
            .is_ok());
        let b = Batch::new(&scene, raw, &[("说明", "现场解答"), ("代号", "冬青")]).unwrap();
        assert!(!b.review);
        assert!(b.resolve(None).is_ok());
        scene.elements[1].value = "[secure]".into();
        assert!(Batch::new(&scene, raw, &proposal).is_none());
    }
}
