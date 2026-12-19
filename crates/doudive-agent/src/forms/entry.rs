//! Identify the *currently visible* last entry row above an add-row
//! control. No row index, website name, field values or future positions
//! are learned or reused. All changes still go through gui_form.
use super::*;

pub(super) fn insert_label(label: &str) -> bool {
    let prefixed = label.trim_start().starts_with('+');
    let label = label.trim().trim_start_matches('+').trim();
    if matches!(
        label,
        "add row"
            | "add a row"
            | "add another row"
            | "new row"
            | "insert row"
            | "添加行"
            | "添加一行"
            | "插入行"
            | "新增行"
            | "新增一行"
    ) {
        return true;
    }
    // A short noun between a row-insertion verb and a literal row
    // suffix is common. Reject compound labels and transaction verbs.
    let name = if let Some(s) = ["新增", "添加", "插入"]
        .iter()
        .find_map(|v| label.strip_prefix(v))
    {
        if !prefixed || s.ends_with("银行") {
            return false;
        }
        s.strip_suffix('行')
    } else if let Some(s) = ["add ", "insert ", "new "]
        .iter()
        .find_map(|v| label.strip_prefix(v))
    {
        s.strip_suffix(" row")
    } else {
        None
    };
    let Some(name) = name else { return false };
    (1..=18).contains(&name.chars().count())
        && name.chars().all(|c| c == ' ' || c.is_alphabetic())
        && !name.trim().is_empty()
        && ![
            "并", "后", "再", "且", "跳", "删", "清空", "绑定", "提交", "支付", "收费", "付款",
            "发布", "发送", "分享", "上传", "授权", "执行", "生效", "同步", "购买", "订单", "交易",
            "保存", "确认", "注册", "批准", "审核", "签署", "开通", "订阅", "订购", "办理", "导出",
            "and ", " then", "save", "send", "publish", "pay", "submit", "delete", "place ",
            "purchase", "charge", "confirm", "sign ",
        ]
        .iter()
        .any(|x| name.contains(x))
}

fn can_add(goal: &str) -> bool {
    let g = goal.to_lowercase();
    ![
        "仅",
        "只填",
        "只改",
        "不加",
        "不要",
        "不新增",
        "不可",
        "不再",
        "不用",
        "不添加",
        "勿",
        "别加",
        "别填",
        "禁止",
        "不允许",
        "手动",
        "等我",
        "only",
        "single",
        "one row",
        "one item",
        "never",
        "don't",
        "do not",
        "without",
        "no new",
    ]
    .iter()
    .any(|w| g.contains(w))
        && [
            "新增",
            "增加",
            "添加",
            "加行",
            "追加",
            "插入",
            "逐条",
            "逐项",
            "每一行",
            "多行",
            "多条",
            "各条",
            "所有",
            "全部",
            "完整",
            "填完",
            "填报",
            "明细",
            "add ",
            "append",
            "each row",
            "every row",
            "all rows",
            "all items",
            "all entries",
            "complete the",
        ]
        .iter()
        .any(|w| g.contains(w))
}

struct Cell {
    id: String,
    select: bool,
    needs_value: bool,
}

pub(super) struct Row {
    pub button: String,
    cells: Vec<Cell>,
    pub may_add: bool,
}

impl Row {
    pub fn read(s: &AxSnapshot, goal: &str) -> Option<Self> {
        let page = s.web.as_ref()?;
        if page.in_dialog
            || s.incomplete
            || s.elements.iter().any(|e| {
                e.enabled && matches!(e.role.as_str(), "AXOption" | "AXMenuItem" | "AXAlert")
            })
        {
            return None;
        }
        let mut buttons = s.elements.iter().filter(|e| {
            e.role == "AXButton"
                && e.enabled
                && !e.occluded
                && page.contains(e.cx as f64, e.cy as f64)
                && insert_label(&e.title.to_lowercase())
        });
        let add = buttons.next()?;
        if buttons.next().is_some() {
            return None;
        }
        let visible = |el: &&ReadableElement| {
            matches!(
                el.role.as_str(),
                "AXTextField"
                    | "AXPopUpButton"
                    | "AXIncrementor"
                    | "AXComboBox"
                    | "AXSearchField"
                    | "AXTextArea"
            ) && el.y2 < add.y1
                && add.cy - el.cy <= 105
        };
        let last = s.elements.iter().filter(visible).max_by_key(|e| e.cy)?;
        let mut line = s
            .elements
            .iter()
            .filter(visible)
            .filter(|e| e.cy.abs_diff(last.cy) <= 7)
            .collect::<Vec<_>>();
        line.sort_by_key(|e| e.cx);
        if !(3..=12).contains(&line.len())
            || line.iter().any(|e| {
                e.id.is_empty()
                    || !e.enabled
                    || e.occluded
                    || e.value == "[secure]"
                    || !matches!(
                        e.role.as_str(),
                        "AXTextField" | "AXPopUpButton" | "AXIncrementor"
                    )
                    || !page.contains(e.x1 as f64, e.y1 as f64)
                    || !page.contains(e.x2 as f64, e.y2 as f64)
            })
            || line.windows(2).any(|pair| pair[0].x2 > pair[1].x1 + 2)
            || line
                .iter()
                .filter(|e| e.role != "AXPopUpButton" && e.value.trim().is_empty())
                .count()
                < 2
            || add.x2 < line.first()?.x1
            || add.x1 > line.last()?.x2
            || s.elements.iter().any(|e| {
                e.cy.abs_diff(last.cy) <= 7
                    && matches!(e.role.as_str(), "AXRadioButton" | "AXCheckBox" | "AXSwitch")
            })
        {
            return None;
        }
        Some(Self {
            button: add.id.clone(),
            cells: line
                .into_iter()
                .map(|e| Cell {
                    id: e.id.clone(),
                    select: e.role == "AXPopUpButton",
                    needs_value: e.value.trim().is_empty()
                        || e.role == "AXPopUpButton"
                            && ["请选择", "选择", "select ", "choose "]
                                .iter()
                                .any(|word| e.value.trim().to_lowercase().starts_with(word)),
                })
                .collect(),
            may_add: can_add(goal),
        })
    }
    pub fn covers(&self, fields: &[FieldEdit]) -> bool {
        self.may_add
            && fields.len() >= 2
            && fields.iter().all(|f| {
                !f.value.trim().is_empty() && self.cells.iter().any(|cell| cell.id == f.id)
            })
            && self
                .cells
                .iter()
                .all(|cell| !cell.needs_value || fields.iter().any(|f| f.id == cell.id))
    }
    pub fn hint(&self) -> String {
        let fields = self
            .cells
            .iter()
            .map(|cell| format!("{}{}", cell.id, if cell.select { "(选项原文)" } else { "" }))
            .collect::<Vec<_>>()
            .join(" ");
        let add = if self.may_add {
            format!(" 仅当用户要求继续录入且资料中明确还有下一条没填，附 after=\"{}\" 新增空行。最后一条绝不加行。",self.button)
        } else {
            String::new()
        };
        format!("\n[当前空行] 左到右 {fields}。先对照原文确定这一条。独立下拉和文本字段一次 gui_form 写完本行，保持已正确的默认值。字段联动时先操作上游再观察。值不确定时先核对。{add}")
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    fn fixture() -> AxSnapshot {
        let mut choose = control("AXPopUpButton", "", 200, 420);
        choose.value = "选择类型".into();
        view(vec![
            control("AXTextField", "备注", 320, 210),
            choose,
            control("AXTextField", "品名", 345, 420),
            control("AXTextField", "规格", 450, 422),
            control("AXButton", "+ 新增商品行", 220, 487),
        ])
    }
    #[test]
    fn only_cover_the_complete_visible_row_for_advance() {
        let s = fixture();
        let goal = "按要求录入所有记录";
        let row = Row::read(&s, goal).unwrap();
        let fields = [1, 2, 3, 0].map(|n| FieldEdit {
            id: s.elements[n].id.clone(),
            value: "值".into(),
        });
        assert!(row.covers(&fields[..3]));
        assert!(!row.covers(&fields[1..3]));
        assert!(!row.covers(&fields[..2]));
        assert!(!row.covers(&fields));
        for g in [
            "填好这一条",
            "只改品名",
            "不要添加新行",
            "fill one row",
            "禁止新增，填完为止",
        ] {
            assert!(!Row::read(&s, g).unwrap().covers(&fields[..3]));
        }
    }
    #[test]
    fn reject_risky_or_ambiguous_rows() {
        for caption in [
            "+ 新增收款银行",
            "新增一行并执行",
            "add and pay next row",
            "新增付款行",
            "新增",
            "取消",
            "add row and save",
        ] {
            assert!(!insert_label(caption), "{caption}");
        }
        for change in 0..7 {
            let mut s = fixture();
            match change {
                0 => s.elements[2].occluded = true,
                1 => s.elements[1].enabled = false,
                2 => s.elements[2].value = "[secure]".into(),
                3 => s.web.as_mut().unwrap().in_dialog = true,
                4 => s.elements.push(control("AXButton", "Add row", 200, 600)),
                5 => s.elements.push(control("AXCheckBox", "other", 610, 420)),
                _ => s.incomplete = true,
            }
            assert!(Row::read(&s, "添加明细").is_none(), "{change}");
        }
    }
}
