//! One optional follow-up, requested verbatim by the user and explicitly
//! selected by the planner. Never submit or commit. A new view must still
//! match the original page, rules, all rows, selected state and target.
use super::*;
use doudive_macos_sys::ax::Document;

pub(crate) const TOOL: &str = "gui_select_and_preview";

#[derive(Clone)]
pub(crate) struct Preview {
    pub(super) data: Data,
    pub(super) mask: u32,
    pub(super) doc: Arc<Document>,
    pub(super) pid: i32,
    pub(super) title: String,
    pub(super) position: (i32, i32),
}

fn affirmative(goal: &str, title: &str) -> bool {
    let name = title.trim().to_lowercase();
    let goal = goal.to_lowercase();
    if !(name.ends_with("预览") || name.starts_with("preview") || name.ends_with(" preview"))
        || name.chars().count() > 36
        || name.chars().any(char::is_control)
        || [
            "并", "后", "提交", "保存", "发布", "发送", "确认", "下单", "付款", "删除", " and ",
            "submit", "send", "buy", "apply", "publish", "pay", "save", "delete", "/", "&", "+",
        ]
        .iter()
        .any(|s| name.contains(s))
    {
        return false;
    }
    let Some((before, tail)) = goal.split_once(&name) else {
        return false;
    };
    if tail.contains(&name)
        || [
            "别点",
            "不点",
            "不要点",
            "勿点",
            "不用点",
            "等我",
            "手动",
            "先问",
            "暂停",
            "再决定",
            "不要预览",
            "不预览",
            "don't",
            "not ",
            "do not",
            "wait ",
            "before ",
            "manually",
        ]
        .iter()
        .any(|s| goal.contains(s))
    {
        return false;
    }
    let before = before.trim_end_matches([' ', '「', '“', '『', '"', '‘', '\'']);
    let tail = tail.trim_start_matches([' ', '」', '”', '』', '"', '’', '\'']);
    if !tail.is_empty()
        && !tail.starts_with(['。', '，', '、', '.', ',', '!', '！', ';', '；', '\n'])
    {
        return false;
    }
    let phrase = before
        .rsplit(['。', '，', '、', '.', ',', '!', '！', ';', '；', '\n'])
        .next()
        .unwrap_or_default()
        .trim();
    if [
        "若", "如果", "确认", "通知", "不", "没", "可能", "先别", "除非", " if ", "unless ",
        "only ",
    ]
    .iter()
    .any(|s| before.contains(s))
    {
        return false;
    }
    [
        "点",
        "再点",
        "点开",
        "点击",
        "请点击",
        "再点击",
        "然后点击",
        "打开",
        "再打开",
        "click",
        "then click",
        "open",
        "then open",
    ]
    .contains(&phrase)
}

impl Preview {
    pub(super) fn bind(goal: &str, s: &AxSnapshot, table: &Table<'_>, mask: u32) -> Option<Self> {
        if s.web.as_ref()?.in_dialog {
            return None;
        }
        let mut buttons = s
            .elements
            .iter()
            .filter(|e| e.enabled && e.role == "AXButton" && affirmative(goal, &e.title));
        let e = buttons.next()?;
        if buttons.next().is_some() {
            return None;
        }
        let title = e.title.clone();
        let action = AgentAction::Click {
            x: e.cx as f64,
            y: e.cy as f64,
            target: title.clone(),
        };
        if forms::button_anchor(&action, s)? != e || evaluate_local_risk(&action).suspicious {
            return None;
        }
        Some(Self {
            data: table.data.clone(),
            mask,
            doc: s.document.clone()?,
            pid: s.app_pid,
            title,
            position: (e.cx, e.cy),
        })
    }

    pub(crate) fn tool(&self) -> Option<Value> {
        let mut tool = doudive_ark::tools::form_schema();
        tool["name"] = json!(TOOL);
        tool["description"]=json!(format!("仅当用户要求、条件和目标全都已核实，设置这些复选框，重新读屏核对条件和每一项选中状态后点击「{}」。不提交。若需分步确认可选 gui_form。",self.title));
        Some(tool)
    }
    pub(crate) fn verified(&self, current: &Self) -> Option<AgentAction> {
        (self.pid == current.pid
            && self.data == current.data
            && self.mask == current.mask
            && self.title == current.title
            && self.doc.same_page(&current.doc)
            && (self.position.0 - current.position.0).abs() <= 12
            && (self.position.1 - current.position.1).abs() <= 28)
            .then(|| AgentAction::Click {
                x: current.position.0 as f64,
                y: current.position.1 as f64,
                target: self.title.clone(),
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_preview_is_eligible() {
        assert!(affirmative(
            "挑出耗电最少的组合，点「费用预览」。别提交。",
            "费用预览"
        ));
        assert!(affirmative(
            "Choose the cheapest option, then click “Preview plan”.",
            "Preview plan"
        ));
        for goal in [
            "别点费用预览。",
            "我看看费用预览",
            "若有需要，点费用预览。",
            "填写「点击费用预览」",
            "点击费用预览之前先等我",
            "点费用预览，不要预览",
            "不要点「费用预览」",
        ] {
            assert!(!affirmative(goal, "费用预览"), "{goal}");
        }
        for word in [
            "发布并预览",
            "支付后预览",
            "删除预览",
            "提交预览",
            "操作",
            "Preview and publish",
            "Save preview",
        ] {
            assert!(!affirmative(&format!("点「{word}」"), word));
        }
    }
}
