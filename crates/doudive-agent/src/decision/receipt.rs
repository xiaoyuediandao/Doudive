//! Receipt for a user-requested final selection preview. A successful
//! click, a list of row names in the wrong pane, or an unchanged source
//! table is insufficient. Compare the observed data cells themselves.
use super::super::{destination, forms, handbook::receipt::State, AgentAction};
use super::{table::Data, Preview};
use doudive_macos_sys::{AxSnapshot, ReadableElement};

impl Preview {
    pub(in crate::orchestrator::decision) fn clicked(
        &self,
        action: &AgentAction,
        s: &AxSnapshot,
    ) -> bool {
        forms::button_anchor(action, s).is_some_and(|el| {
            el.title == self.title && el.cx == self.position.0 && el.cy == self.position.1
        })
    }
    pub(in crate::orchestrator::decision) fn outcome(&self, goal: &str, s: &AxSnapshot) -> State {
        if self.pid != s.app_pid
            || !s.document.as_ref().is_some_and(|d| self.doc.same_page(d))
            || !destination::at_preview(goal, &self.title, s)
        {
            return State::Unrelated;
        }
        if verified_rows(&self.data, self.mask, s) {
            State::Verified
        } else {
            State::ReadOnly
        }
    }
}

fn verified_rows(data: &Data, mask: u32, s: &AxSnapshot) -> bool {
    let Some(web) = s.web.as_ref() else {
        return false;
    };
    if s.incomplete
        || web.in_dialog
        || mask == 0
        || !(2..=12).contains(&data.columns.len())
        || data.rows.len() > 18
        || mask >> data.rows.len() != 0
    {
        return false;
    }
    let mut texts = Vec::new();
    for el in &s.elements {
        if !web.contains(el.cx as f64, el.cy as f64) {
            continue;
        }
        match el.role.as_str() {
            "AXStaticText" if !el.title.trim().is_empty() => {
                let token = el.title.trim().to_ascii_lowercase();
                if [
                    "loading",
                    "pending",
                    "out of date",
                    "changed",
                    "expired",
                    "updating",
                    "mismatch",
                    "missing",
                    "请重新",
                    "已更新",
                    "有变化",
                    "已调整",
                    "新要求",
                    "请修改",
                    "失效",
                    "校验失败",
                    "加载中",
                    "更新中",
                    "不满足",
                ]
                .iter()
                .any(|word| token.contains(word))
                {
                    return false;
                }
                texts.push(el);
            }
            "AXCheckBox" | "AXSwitch" | "AXTextField" | "AXRadioButton" | "AXTextArea"
            | "AXComboBox" | "AXPopUpButton" => return false,
            _ => {}
        }
    }
    texts.sort_by_key(|e| (e.cy, e.cx));
    let mut lines: Vec<Vec<&ReadableElement>> = vec![];
    for e in texts {
        match lines.last_mut() {
            Some(line) if e.cy.abs_diff(line[0].cy) <= 5 => line.push(e),
            _ => lines.push(vec![e]),
        }
    }
    for line in &mut lines {
        line.sort_by_key(|e| e.cx);
    }
    let mut found = lines.iter().enumerate().filter(|(_, row)| {
        row.iter()
            .map(|e| e.title.trim())
            .eq(data.columns.iter().map(String::as_str))
    });
    let Some((where_at, header)) = found.next() else {
        return false;
    };
    if found.next().is_some() || header.windows(2).any(|p| p[1].cx - p[0].cx < 12) {
        return false;
    }
    let body = &lines[where_at + 1..];
    let expected = mask.count_ones() as usize;
    if body.len() < expected {
        return false;
    }
    let (rows, rest) = body.split_at(expected);
    let mut last = header[0].cy;
    let mut remaining = mask;
    for row in rows {
        if row.len() != header.len() || !(10..=94).contains(&(row[0].cy - last)) {
            return false;
        }
        last = row[0].cy;
        for (i, (cell, col)) in row.iter().zip(header).enumerate() {
            let gap = header
                .get(i + 1)
                .map_or(140, |e| e.cx - col.cx)
                .min(i.checked_sub(1).map_or(140, |j| col.cx - header[j].cx));
            if cell.cx.abs_diff(col.cx) * 2 >= gap as u32
                && !(cell.x1 < cell.x2
                    && col.x1 < col.x2
                    && (cell.x1.abs_diff(col.x1) <= 6 || cell.x2.abs_diff(col.x2) <= 6))
            {
                return false;
            }
        }
        let Some(index) = data.rows.iter().position(|saved| {
            row.iter()
                .map(|e| e.title.trim())
                .eq(saved.iter().map(String::as_str))
        }) else {
            return false;
        };
        if remaining & (1 << index) == 0 {
            return false;
        }
        remaining &= !(1 << index);
    }
    // A trailing summary is allowed. Another table or a repeated item
    // outside the verified rows cannot serve as proof of completion.
    remaining == 0
        && !rest.iter().any(|line| {
            line.len() >= data.columns.len()
                || line.iter().any(|e| {
                    data.rows
                        .iter()
                        .any(|r| r.first().is_some_and(|name| name == e.title.trim()))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn table() -> (Data, AxSnapshot) {
        let columns = ["Service", "Seats", "Price"].map(String::from).to_vec();
        let rows = [
            ["Morning", "16", "$2.14"],
            ["Day", "12", "$1.90"],
            ["Night", "22", "$3.55"],
        ]
        .into_iter()
        .map(|r| r.map(String::from).to_vec())
        .collect::<Vec<_>>();
        let data = Data {
            columns,
            rows,
            notes: vec![],
        };
        let elements=[&data.columns,&data.rows[2],&data.rows[0]].into_iter().enumerate()
            .flat_map(|(r,line)|line.iter().enumerate().map(move |(c,word)|{
                let x=120+(c as i32)*80;let y=220+(r as i32)*30;
                serde_json::json!({"id":format!("n{r}{c}"),"role":"AXStaticText","title":word,"value":"","focused":false,
                "x1":x-18,"x2":x+18,"y1":y-6,"y2":y+6,"cx":x,"cy":y})
            })).collect::<Vec<_>>();
        let view=serde_json::from_value(serde_json::json!({"app_name":"Browser","app_pid":411,"elapsed_ms":0.,
        "web":{"origin":"https://example.invalid","title":"Options","bounds":[0,80,900,900]},"elements":elements})).unwrap();
        (data, view)
    }
    #[test]
    fn same_column_and_all_selected_items_are_required() {
        let (d, s) = table();
        assert!(verified_rows(&d, 5, &s));
        for mask in [0, 1, 4, 6, 7, 13] {
            assert!(!verified_rows(&d, mask, &s));
        }
        let mut v = s.clone();
        v.elements.reverse();
        assert!(verified_rows(&d, 5, &v));
        let mut v = s.clone();
        v.elements.pop();
        assert!(!verified_rows(&d, 5, &v));
        for i in 0..9 {
            let mut v = s.clone();
            v.elements[i].title.push('4');
            assert!(!verified_rows(&d, 5, &v));
            let mut v = s.clone();
            v.elements[i].cy += 12;
            assert!(!verified_rows(&d, 5, &v));
        }
        let mut v = s.clone();
        let mut add = v.elements[5].clone();
        add.cy += 120;
        add.title = "Requirements changed".into();
        v.elements.push(add);
        assert!(!verified_rows(&d, 5, &v));
        let mut v = s.clone();
        v.incomplete = true;
        assert!(!verified_rows(&d, 5, &v));
        let mut v = s.clone();
        v.elements
            .extend(s.elements[3..6].iter().cloned().map(|mut x| {
                x.cy += 120;
                x
            }));
        assert!(!verified_rows(&d, 5, &v));
    }
}
