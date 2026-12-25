//! Presentation requirements are determined locally from the user's request.
//! Only an acknowledged native mount may discharge them. A model summary,
//! style change, optimistic tool argument or annotation from a prior task cannot.
use crate::task_ledger::{BriefProposal, BriefSection};
use doudive_ark::AgentAction;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Presentation {
    pub point: bool,
    style: Option<&'static str>,
    pub walkthrough: bool,
    pub brief: bool,
    pub checklist: bool,
}

impl Presentation {
    pub fn for_goal(text: &str) -> Self {
        let lower = text.trim().to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        if crate::orchestrator::literal_or_clear(&lower) {
            return Self::default();
        }
        let walkthrough = has(&[
            "一步步",
            "一步一步",
            "逐步教",
            "带我操作",
            "教我",
            "等我点",
            "walk me through",
            "guide me step by step",
        ]) && !has(&["不用教", "不要教", "你来操作", "你帮我操作", "只说步骤"]);
        let style = if walkthrough || has(&["不要画", "别画", "不用标", "不用画", "只用文字"])
        {
            None
        } else {
            crate::orchestrator::marker_style(&lower)
        };
        let numbered_suggestions =
            has(&["列", "给我", "提"]) && has(&["条建议", "项建议", "条意见"]);
        let checklist = (numbered_suggestions
            || has(&[
                "列出清单",
                "给我清单",
                "建议清单",
                "修改建议",
                "修改意见",
                "列成清单",
                "列个清单",
                "分项建议",
            ]))
            && !has(&[
                "采纳",
                "按照",
                "不用列",
                "不要列",
                "并执行",
                "直接执行",
                "执行第",
                "执行前",
                "执行这些",
            ]);
        let brief = checklist
            || (has(&[
                "做成简报",
                "原位简报",
                "给我简报",
                "展示简报",
                "屏幕简报",
                "在屏幕上展示",
                "分节展示",
            ]) && !has(&["不要简报", "收起", "关闭"]));
        Self {
            point: style.is_some(),
            style,
            walkthrough,
            brief,
            checklist,
        }
    }

    pub fn single_point(self, goal: &str) -> bool {
        self.point
            && !self.walkthrough
            && !self.brief
            && ![
                "解释",
                "为什么",
                "同时",
                "分别",
                "然后",
                "并说",
                "告诉我",
                "清单",
                "以及",
                "两个",
                "三个",
                "两处",
                "三处",
                "全部",
                "所有",
                "依次",
                "说明",
                "区别",
                "步骤",
                " and ",
                "explain",
                "both",
            ]
            .iter()
            .any(|s| goal.contains(s))
    }

    pub fn request(self) -> Option<&'static str> {
        if self.walkthrough {
            Some("本次是跟做教学。请调用 annotate_callout(wait_for_user=true, step_number=1) 只标当前一步，等待用户操作。")
        } else if self.point {
            Some("需要在当前画面直接标出目标。先调用 annotate_callout，并提供真实目标、准确坐标和简短提示。仅输出文字或 done 不算标注。无法定位请用 ask_user。")
        } else if self.checklist {
            Some("请用 present_brief 的 checklist 展示可选的建议，提供稳定 id、操作类型及对应依据。不要把建议写进 done。")
        } else if self.brief {
            Some("请调用 present_brief 在当前屏幕展示简报，至少提供一节有内容的 sections。")
        } else {
            None
        }
    }

    /// A locator supplies geometry. The user chooses how to display it and
    /// whether to enter step-by-step teaching. Apply that choice locally.
    pub fn apply_display_choice(self, action: &mut AgentAction, goal: &str) {
        if let AgentAction::AnnotateCallout {
            style,
            wait_for_user,
            step_number,
            ..
        } = action
        {
            if let Some(preferred) = self.style {
                preferred.clone_into(style);
                if self.single_point(goal) {
                    *wait_for_user = false;
                    *step_number = None;
                }
            }
        }
    }

    pub fn mounted(&mut self, action: &AgentAction) {
        let received = match action {
            AgentAction::AnnotateArrow { .. } => "arrow",
            AgentAction::AnnotateCallout { style, .. } => style.as_str(),
            AgentAction::AnnotateCircle { .. } => "circle",
            AgentAction::AnnotateBox { .. } | AgentAction::AnnotateSpotlight { .. } => "frame",
            _ => return,
        };
        if self.style == Some(received)
            || (received == "both" && matches!(self.style, Some("frame" | "arrow")))
        {
            self.point = false;
            self.style = None;
        }
    }
}

/// Convert a read-only response into the same persistent, selectable panel as
/// present_brief. Text can never create a selectable edit, citation or tick.
pub(crate) fn answer_panel(reply: &str, bundle: Option<String>) -> BriefProposal {
    let mut proposal = BriefProposal {
        title: String::new(),
        bound_bundle_id: bundle,
        ..Default::default()
    };
    let mut section = BriefSection {
        heading: String::new(),
        body: String::new(),
    };
    for line in reply.trim().lines() {
        let line = line.trim();
        let clean = line.replace("**", "").replace("__", "");
        let heading = clean.trim_start_matches('#');
        if heading.len() < clean.len() && heading.starts_with(' ') {
            if proposal.title.is_empty() && section.body.is_empty() {
                proposal.title = heading.trim().to_owned();
            } else {
                if !section.heading.is_empty() || !section.body.is_empty() {
                    proposal.sections.push(section);
                }
                section = BriefSection {
                    heading: heading.trim().to_owned(),
                    body: String::new(),
                };
            }
        } else if !line.is_empty() {
            if !section.body.is_empty() {
                section.body.push('\n');
            }
            if let Some(bullet) = clean
                .strip_prefix("- ")
                .or_else(|| clean.strip_prefix("* "))
            {
                section.body.push_str("• ");
                section.body.push_str(bullet);
            } else {
                section.body.push_str(&clean);
            }
        }
    }
    if !section.heading.is_empty() || !section.body.is_empty() {
        proposal.sections.push(section);
    }
    if proposal.title.is_empty() {
        proposal.title = "当前画面".into();
    }
    if proposal.sections.is_empty() {
        proposal.sections.push(BriefSection {
            heading: String::new(),
            body: std::mem::replace(&mut proposal.title, "当前画面".into()),
        });
    }
    proposal
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_style_and_wait_mode_are_user_choices() {
        for (text, expected) in [
            ("画一个箭头指向设置", "arrow"),
            ("用圆圈圈出帮助", "circle"),
            ("用方框标出设置", "frame"),
            ("在退出旁边画个对勾", "check"),
        ] {
            let mut wanted = Presentation::for_goal(text);
            let mut marker = AgentAction::AnnotateCallout {
                x: 102.,
                y: 220.,
                target: "设置".to_owned(),
                tip: "这里".to_owned(),
                style: "circle".to_owned(),
                spotlight: false,
                step_number: Some(3),
                wait_for_user: true,
            };
            if expected != "circle" {
                wanted.mounted(&marker);
                assert!(wanted.point, "{text}");
            }
            wanted.apply_display_choice(&mut marker, text);
            assert!(
                matches!(&marker, AgentAction::AnnotateCallout { style, wait_for_user: false, step_number: None, .. } if style == expected),
                "{text}"
            );
            wanted.mounted(&marker);
            assert!(!wanted.point);
        }
        assert!(Presentation::for_goal("先列三条建议，先别执行").checklist);
        assert!(!Presentation::for_goal("直接执行前两条建议").checklist);
    }

    #[test]
    fn quoted_text_never_requests_a_marker_or_edit() {
        assert_eq!(
            Presentation::for_goal("输入「画个箭头」"),
            Presentation::default()
        );
        assert_eq!(
            Presentation::for_goal("箭头指出设置在哪？").style,
            Some("arrow")
        );
        assert!(Presentation::for_goal("教我一步步导出文档").walkthrough);
        let panel = answer_panel("## 两处差异\n- 第一处在右上\n- **第二处**在左下", None);
        assert_eq!(panel.title, "两处差异");
        assert_eq!(panel.sections[0].body, "• 第一处在右上\n• 第二处在左下");
        assert!(panel.checklist.is_empty() && panel.sources.is_empty());
    }
}
