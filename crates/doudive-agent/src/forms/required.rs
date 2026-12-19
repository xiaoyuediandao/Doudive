//! Identify empty picker buttons whose accessible names consist only
//! of placeholder text. A caption is context for the model, never authority
//! to fill a value or to submit a page.
use super::AxSnapshot;

pub(crate) fn pickers(s: &AxSnapshot, goal: &str) -> Option<String> {
    let web = s.web.as_ref()?;
    if web.in_dialog || s.elements.iter().any(|e| e.role == "AXOption" && e.enabled) {
        return None;
    }
    let mut captions = vec![];
    for pair in s.elements.windows(2) {
        let [label, button] = pair else { continue };
        if !matches!(
            button.role.as_str(),
            "AXButton" | "AXComboBox" | "AXPopUpButton"
        ) || !button.enabled
            || !button.value.is_empty()
            || label.role != "AXStaticText"
            || !web.contains(label.cx as f64, label.cy as f64)
            || !web.contains(button.cx as f64, button.cy as f64)
        {
            continue;
        }
        let text = label.title.trim();
        let key = text.trim_matches(['*', '＊', ':', '：', ' ']);
        if !(2..=28).contains(&key.chars().count())
            || key.contains(char::is_control)
            || !text.contains(['*', '＊'])
        {
            continue;
        }
        let above = (9..=72).contains(&(button.cy - label.cy))
            && (button.x1 - 6..=button.x2 + 6).contains(&label.cx);
        let left = (button.cy - label.cy).abs() <= 9 && (0..=40).contains(&(button.x1 - label.x2));
        if !above && !left {
            continue;
        }
        let title = button.title.trim().to_ascii_lowercase();
        if ![
            "点击选择",
            "点击检索",
            "请选择",
            "请搜索",
            "请先选择",
            "select…",
            "select...",
            "search…",
            "search...",
            "choose a",
            "choose…",
        ]
        .iter()
        .any(|t| title.starts_with(t))
        {
            continue;
        }
        if !goal.contains(key)
            && !["填", "录入", "办理", "登记", "完成", "fill", "complete"]
                .iter()
                .any(|t| goal.contains(t))
        {
            continue;
        }
        captions.push(format!(
            "{key:?} {} @({},{})",
            button.id, button.cx, button.cy
        ));
        if captions.len() >= 4 {
            break;
        }
    }
    if captions.is_empty() {
        return None;
    }
    Some(format!("\n[待核对] 这些带星号的选择器仍显示占位文字：{}。若原始资料给出所需选项的完整文字，带 ▼ 的单个检索框可直接 gui_select(触发按钮中心、栏名、选项原文)，本机会核对后选中。文字不全时先展开按钮查看。联动项逐个核对，不可猜值或改动无关栏位。",captions.join("、")))
}

/// List native placeholder IDs only. Never decide which fields are in
/// scope, infer a value, or assume that a dependent picker is independent.
pub(crate) fn native_options(s: &AxSnapshot, goal: &str) -> Option<String> {
    let web = s.web.as_ref()?;
    let goal = goal.to_ascii_lowercase();
    if web.in_dialog
        || s.elements
            .iter()
            .any(|e| e.enabled && matches!(e.role.as_str(), "AXOption" | "AXMenuItem"))
        || ![
            "填", "录入", "登记", "填报", "办理", "补齐", "fill", "complete",
        ]
        .iter()
        .any(|q| goal.contains(q))
    {
        return None;
    }
    let ids: Vec<_> = s
        .elements
        .iter()
        .filter(|e| {
            e.role == "AXPopUpButton"
                && e.enabled
                && !e.title.trim().is_empty()
                && web.contains(e.x1 as f64, e.y1 as f64)
                && web.contains(e.x2 as f64, e.y2 as f64)
                && matches!(
                    e.value
                        .trim()
                        .trim_matches(['…', '.', '-', ' '])
                        .to_ascii_lowercase()
                        .as_str(),
                    "请选择"
                        | "未选择"
                        | "选择"
                        | "select"
                        | "choose"
                        | "select one"
                        | "请选择一项"
                )
                && !s
                    .elements
                    .iter()
                    .any(|o| o.id != e.id && o.role == e.role && o.title == e.title)
        })
        .map(|e| e.id.as_str())
        .take(9)
        .collect();
    (2..=8).contains(&ids.len()).then(||format!("\n[原生下拉] {} 当前仍显示占位符。只处理用户要求且原值有据的字段。相互独立时用同一次 gui_form 合并文本和选项，值用选项原文。若存在联动，先选上游再观察。",ids.join("、")))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn suggest_batch_without_guessing_values_or_scope() {
        let pick = |title, x| {
            let mut e = control("AXPopUpButton", title, x, 310);
            e.value = "请选择...".into();
            e
        };
        let mut s = view(vec![pick("材质", 270), pick("数量", 580)]);
        let goal = "按左侧资料填写";
        assert!(native_options(&s, "读取下拉框数量").is_none());
        assert!(native_options(&s, goal)
            .unwrap()
            .contains("e270310、e580310"));
        s.elements[1].enabled = false;
        assert!(native_options(&s, goal).is_none());
        s.elements[1].enabled = true;
        s.elements.push(pick("数量", 830));
        assert!(native_options(&s, goal).is_none());
        s.elements.pop();
        s.elements[1].value = "已选".into();
        assert!(native_options(&s, goal).is_none());
        s.elements[1].value = "Select…".into();
        assert!(native_options(&s, "Fill the form").is_some());
        s.elements.push(control("AXOption", "已展开", 690, 390));
        assert!(native_options(&s, goal).is_none());
        s.elements.pop();
        s.web.as_mut().unwrap().in_dialog = true;
        assert!(native_options(&s, goal).is_none());
    }

    #[test]
    fn identify_required_button_without_inventing_a_value() {
        let mut s = view(vec![
            control("AXStaticText", "交付地点 *", 440, 260),
            control("AXButton", "点击检索并选择... ▼", 440, 288),
        ]);
        let goal = "按左侧资料帮我填好右侧的表单";
        assert!(pickers(&s, goal).unwrap().contains("交付地点"));
        assert!(pickers(&s, "把备注文字复制出来").is_none());
        s.web.as_mut().unwrap().in_dialog = true;
        assert!(pickers(&s, goal).is_none());
        s.web.as_mut().unwrap().in_dialog = false;
        s.elements[0].cx = 770;
        assert!(pickers(&s, goal).is_none());
        s.elements[0].cx = 440;
        s.elements[1].title = "东南仓库 ▼".into();
        assert!(pickers(&s, goal).is_none());
    }
}
