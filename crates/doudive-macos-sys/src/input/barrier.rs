//! A capability mismatch is different from a stale coordinate. It is
//! safe to tell the planner why we refused, without replaying UI strings.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputBarrier {
    NeedsEditor,
    NeedsPicker,
    StateControl,
    FieldChanged,
    Unfocused,
    OutsideWindow,
    ConflictingControl,
    EditorHit,
    InactiveEditor,
    CoveredPoint,
    FocusedEditorBehindAction,
    ContainerHit,
    MissingHit,
}

impl InputBarrier {
    pub fn tag(self) -> &'static str {
        match self {
            Self::NeedsEditor => "not_an_editor",
            Self::NeedsPicker => "not_a_picker",
            Self::StateControl => "state_control",
            Self::FieldChanged => "field_changed_before_text",
            Self::Unfocused => "focus_not_verified",
            Self::OutsideWindow => "outside_requested_window",
            Self::ConflictingControl => "control_name_mismatch",
            Self::EditorHit => "editor_hit_unverified",
            Self::InactiveEditor => "inactive_editor_container",
            Self::CoveredPoint => "covered_point",
            Self::FocusedEditorBehindAction => "other_editor_still_focused",
            Self::ContainerHit => "container_instead_of_control",
            Self::MissingHit => "no_live_target",
        }
    }

    fn state_control(role: &str) -> bool {
        matches!(role, "AXRadioButton" | "AXCheckBox" | "AXSwitch" | "AXTab")
    }

    // Reject a contradictory hit, not the absence of a standard role.
    // Custom views still need a verified editable first responder.
    pub fn check_editor(role: &str) -> Result<(), Self> {
        if Self::state_control(role) {
            Err(Self::StateControl)
        } else if matches!(
            role,
            "AXButton"
                | "AXPopUpButton"
                | "AXMenuButton"
                | "AXMenuItem"
                | "AXSlider"
                | "AXLink"
                | "AXDisclosureTriangle"
                | "AXOption"
        ) {
            Err(Self::NeedsEditor)
        } else {
            Ok(())
        }
    }
    pub(super) fn check_picker(role: &str, has_popup: bool) -> Result<(), Self> {
        if Self::state_control(role) {
            Err(Self::StateControl)
        } else if matches!(role, "AXSlider" | "AXLink" | "AXMenuItem" | "AXOption")
            || !has_popup
                && matches!(
                    role,
                    "AXTextField" | "AXTextArea" | "AXSearchField" | "AXEditableText"
                )
        {
            Err(Self::NeedsPicker)
        } else {
            Ok(())
        }
    }
}

impl fmt::Display for InputBarrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NeedsEditor => "目标控件已变化，实际命中非输入控件，未点击。请用当前文本框编号和中心位置填写",
            Self::NeedsPicker => "目标控件已变化，这不是下拉菜单，未点击。读取实际控件类型，输入文字用 gui_fill",
            Self::StateControl => "目标控件已变化，实际命中的是状态选项，未点击。核对当前选中状态和目标，不能当作输入框或下拉框",
            Self::FieldChanged => "目标控件已变化，原输入框的身份、位置或内容不再一致，未发送文字",
            Self::Unfocused => "目标输入框未获得焦点，未发送文字。先核对当前窗口的输入焦点，勿直接发送快捷键",
            Self::OutsideWindow => "目标控件已变化，位置在指定窗口以外，未点击。需要切换应用时请先明确打开目标应用",
            Self::ConflictingControl => "目标控件已变化，指向的真实控件和所报名称不同，未点击。先读新结果，再核对本轮的完整控件名称",
            Self::EditorHit => "目标控件已变化，命中位置无法核实为原输入框，未点击或写入。先检查输入框是否展开及当前焦点，不要改动无关选项",
            Self::InactiveEditor => "目标控件已变化，当前只能命中容器或提示文字，输入框未聚焦，未点击或写入。先调用本应用对应的聚焦命令并重新观察，不要重试原坐标",
            Self::CoveredPoint => "目标控件已变化，位置仍由其他进程占用，未发送输入。检查新画面和目标窗口，可先用应用内定位功能聚焦控件。不要反复试点、操作遮挡窗口或直接输入文字",
            Self::FocusedEditorBehindAction => "目标控件已变化，未核实按钮，当前仍有输入框处于编辑状态。未点击。保留已有输入，核对结果和焦点，先处理浮层或移出编辑焦点再观察，不要重复点击",
            Self::ContainerHit => "目标控件已变化，点击位置实际命中容器或其他内容，未核实目标控件。未点击。先检查控件是否完整可见及有无浮层，改用当前应用可验证的其他途径",
            Self::MissingHit => "目标控件已变化，未读到落点的实时身份，未点击。等待界面稳定或核对窗口和遮挡，不要反复点击同一位置",
        })
    }
}
impl std::error::Error for InputBarrier {}

#[cfg(test)]
mod tests {
    use super::InputBarrier as B;
    #[test]
    fn a_valid_coordinate_does_not_make_a_tool_applicable() {
        for role in ["AXRadioButton", "AXTab", "AXCheckBox", "AXSwitch"] {
            assert_eq!(B::check_editor(role), Err(B::StateControl));
            assert_eq!(B::check_picker(role, true), Err(B::StateControl));
        }
        for role in ["AXTextArea", "AXTextField", "AXSearchField"] {
            assert!(B::check_editor(role).is_ok());
            assert_eq!(B::check_picker(role, false), Err(B::NeedsPicker));
            assert!(B::check_picker(role, true).is_ok());
        }
        for role in ["AXPopUpButton", "AXButton", "AXMenuButton"] {
            assert!(B::check_picker(role, false).is_ok());
            assert_eq!(B::check_editor(role), Err(B::NeedsEditor));
        }
        assert!(B::check_picker("AXComboBox", false).is_ok());
        assert!(B::check_editor("AXGroup").is_ok());
    }
}
