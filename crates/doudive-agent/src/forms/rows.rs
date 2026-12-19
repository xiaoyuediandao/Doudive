//! Guard multi-column edits on repeating line items. A new empty row and
//! the existing one above it often have identical accessible field names.
use super::{AxSnapshot, FieldEdit, ReadableElement};
use anyhow::{ensure, Result};

fn eligible(e: &ReadableElement) -> bool {
    e.enabled
        && !e.title.is_empty()
        && e.value != "[secure]"
        && matches!(
            e.role.as_str(),
            "AXTextField" | "AXTextArea" | "AXIncrementor" | "AXPopUpButton"
        )
}
fn aligned(a: &ReadableElement, b: &ReadableElement) -> bool {
    a.role == b.role && a.title == b.title && (a.cx - b.cx).abs() <= 10
}

fn groups(s: &AxSnapshot) -> Vec<Vec<&ReadableElement>> {
    let Some(page) = &s.web else {
        return Vec::new();
    };
    let mut items: Vec<_> = s
        .elements
        .iter()
        .filter(|e| eligible(e) && page.contains(e.cx as f64, e.cy as f64))
        .collect();
    items.sort_unstable_by_key(|e| e.cy);
    let mut all: Vec<Vec<&ReadableElement>> = vec![];
    for field in items {
        if let Some(g) = all.last_mut().filter(|g| (field.cy - g[0].cy).abs() <= 7) {
            g.push(field);
        } else {
            all.push(vec![field]);
        }
    }
    all.retain(|g| g.len() >= 2);
    for g in &mut all {
        g.sort_unstable_by_key(|e| e.cx);
    }
    all
}

fn repeated(a: &[&ReadableElement], b: &[&ReadableElement]) -> bool {
    a.iter()
        .filter(|e| b.iter().any(|other| aligned(e, other)))
        .take(2)
        .count()
        >= 2
}

pub(in super::super) fn hint(s: &AxSnapshot) -> Option<String> {
    let rows = groups(s);
    let mut labels = Vec::new();
    for row in &rows {
        if !rows
            .iter()
            .any(|r| r[0].cy != row[0].cy && repeated(row, r))
        {
            continue;
        }
        let ids = row
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        labels.push(format!(
            "y={} [{}]，{} 个空栏",
            row[0].cy,
            ids,
            row.iter().filter(|e| e.value.is_empty()).count()
        ));
    }
    if labels.len() < 2 {
        return None;
    }
    labels.truncate(8);
    Some(format!("\n[同名多行] 按一行从左到右核对最新控件编号。新增记录只填写新行，不能把新数据写到原有行或跨行拼接。不同记录分次 gui_form。{}",labels.join(" / ")))
}

pub(super) fn guard(s: &AxSnapshot, fields: &[FieldEdit]) -> Result<()> {
    if fields.len() < 2 {
        return Ok(());
    }
    let rows = groups(s);
    let targets = |e: &&ReadableElement| fields.iter().any(|f| f.id == e.id);
    for (i, a) in rows.iter().enumerate() {
        if !a.iter().any(targets) {
            continue;
        }
        for b in &rows[i + 1..] {
            if !b.iter().any(targets) || !repeated(a, b) {
                continue;
            }
            let empty = |row: &Vec<&ReadableElement>| {
                row.iter().filter(|e| e.value.is_empty()).count() >= 2
            };
            if empty(a) == empty(b) {
                continue;
            }
            let adds_and_replaces = a
                .iter()
                .filter(|e| targets(e))
                .chain(b.iter().filter(|e| targets(e)))
                .any(|e| {
                    !e.value.is_empty() && fields.iter().any(|f| f.id == e.id && f.value != e.value)
                });
            ensure!(!adds_and_replaces,"目标控件已变化，计划同时覆盖原行并填写新行。整批未写入，请按同一个 y 行分开 gui_form，先写新行。不要移除或重置");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn reject_misplaced_edits_before_overwriting_an_old_row() {
        let mut values = vec![];
        for y in [400, 460] {
            for (x, label) in [(540, "序号"), (680, "费用"), (820, "备注")] {
                let mut field = control("AXTextField", label, x, y);
                if y == 400 {
                    field.value = format!("{x}");
                }
                values.push(field);
            }
        }
        let s = view(values);
        let field = |n: usize| FieldEdit {
            id: s.elements[n].id.clone(),
            value: "新值".into(),
        };
        assert!(guard(&s, &[field(0), field(3), field(4)]).is_err());
        assert!(guard(&s, &[field(1), field(3)]).is_err());
        assert!(guard(&s, &[field(0), field(2)]).is_ok());
        assert!(guard(&s, &[field(3), field(4), field(5)]).is_ok());
        assert!(hint(&s).unwrap().contains("y=460"));
    }
}

// A request to remove a record and then add a new one never means
// "overwrite the old row". Keeping the identity intact also lets the normal
// deletion policy verify a concrete key again at click time.
pub(crate) struct Reserved {
    pub note: String,
    editors: Vec<ReadableElement>,
}
impl Reserved {
    pub(crate) fn protects(&self, action: &super::AgentAction) -> bool {
        use super::AgentAction;
        self.editors.iter().any(|e| match action {
            AgentAction::Form { fields } => fields.iter().any(|f| f.id == e.id),
            AgentAction::Fill { x, y, .. } | AgentAction::Select { x, y, .. } => {
                (e.x1 as f64..=e.x2 as f64).contains(x) && (e.y1 as f64..=e.y2 as f64).contains(y)
            }
            AgentAction::TypeText { .. } => e.focused,
            AgentAction::AxSetValue { element_id, .. } => element_id == &e.id,
            _ => false,
        })
    }
}
pub(crate) fn removal(s: &AxSnapshot, goal: &str) -> Option<Reserved> {
    let web = s.web.as_ref()?;
    if web.in_dialog {
        return None;
    }
    let requests = super::removal_clauses(goal);
    if requests.is_empty() {
        return None;
    }
    let mut notes = vec![];
    let mut editors = vec![];
    for row in groups(s) {
        let mut buttons = s.elements.iter().filter(|e| {
            e.role == "AXButton"
                && e.enabled
                && super::is_removal(&e.title)
                && super::is_row(&e.title)
                && (row[0].cy - e.cy).abs() <= 10
                && web.contains(e.cx as f64, e.cy as f64)
        });
        let Some(button) = buttons.next() else {
            continue;
        };
        if buttons.next().is_some() {
            continue;
        }
        let Some(key) = row.iter().find(|e| {
            let value = e.value.trim();
            (3..=40).contains(&value.chars().count())
                && value.chars().any(char::is_alphabetic)
                && !value.chars().any(char::is_control)
                && !value.contains('…')
                && requests.iter().any(|q| q.contains(value))
                && s.elements
                    .iter()
                    .filter(|f| f.role == e.role && f.value == e.value)
                    .count()
                    == 1
        }) else {
            continue;
        };
        notes.push(format!(
            "记录 {:?}，行按钮 {} {:?} @({},{})",
            key.value, button.id, button.title, button.cx, button.cy
        ));
        editors.extend(row.into_iter().cloned());
        if notes.len() >= 4 {
            break;
        }
    }
    (!notes.is_empty()).then(||Reserved{note:format!("\n[原记录] 用户明确要求移除的标识还在，{}。核实用户原话和行按钮，勿将新资料覆盖到该行。移除后核对旧标识消失再新增，不可重复点同一位置。",notes.join("、")),editors})
}

#[cfg(test)]
mod removal_tests {
    use super::super::{
        tests::{control, view},
        AgentAction,
    };
    use super::*;
    #[test]
    fn do_not_overwrite_an_identifiable_pending_removal() {
        let mut a = control("AXTextField", "仓库", 120, 405);
        a.value = "过期备货单".into();
        let mut b = control("AXTextField", "编码", 470, 405);
        b.value = "SK-119".into();
        let c = control("AXButton", "移除本行", 700, 405);
        let d = control("AXTextField", "仓库", 120, 465);
        let mut screen = view(vec![a.clone(), b.clone(), c, d.clone()]);
        let task = "请移除过期备货单那行，再补上两行";
        let row = removal(&screen, task).unwrap();
        let form = |id: &str| AgentAction::Form {
            fields: vec![FieldEdit {
                id: id.into(),
                value: "新数据".into(),
            }],
        };
        assert!(row.protects(&form(&a.id)));
        assert!(row.protects(&form(&b.id)));
        assert!(!row.protects(&form(&d.id)));
        assert!(removal(&screen, "不要移除过期备货单").is_none());
        assert!(removal(&screen, "只需把过期备货单改为普通订单").is_none());
        screen.elements[3].value = a.value;
        assert!(removal(&screen, task).is_none());
    }
}
