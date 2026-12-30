//! Presentation requirements are determined locally from the user's request.
//! Only an acknowledged native mount may discharge them. A model summary,
//! style change, optimistic tool argument or annotation from a prior task cannot.
use crate::task_ledger::{BriefProposal, BriefSection};
use doudive_ark::AgentAction;

pub(crate) mod intent;
mod overlay;
mod plan;
pub(crate) use overlay::present_overlay;
pub(crate) use plan::MarkerPlan;
pub(crate) mod target;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkerStyle {
    Frame = 0,
    Arrow = 1,
    Circle = 2,
    Both = 3,
    Check = 4,
    FrameArrow = 5,
}

impl MarkerStyle {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Arrow => "arrow",
            Self::Circle => "circle",
            Self::Both => "both",
            Self::Check => "check",
            Self::FrameArrow => "frame_arrow",
        }
    }

    pub(crate) fn purpose(self) -> Option<&'static str> {
        match self {
            Self::Arrow => Some("locate"),
            Self::Circle => Some("circle"),
            Self::Frame => Some("frame"),
            _ => None,
        }
    }

    pub(crate) fn from_tool(style: &str) -> Self {
        match style.trim().to_ascii_lowercase().as_str() {
            "frame" | "box" | "rect" => Self::Frame,
            "arrow" => Self::Arrow,
            "circle" => Self::Circle,
            "check" => Self::Check,
            "frame_arrow" => Self::FrameArrow,
            _ => Self::Both,
        }
    }

    /// A caption is itself a user request. A locator's description is
    /// retained for grounding but need not be repeated over the screen.
    pub(crate) fn needs_caption(self, goal: &str) -> bool {
        self == Self::Check
            || intent::quoted_tip(goal).is_some()
            || intent::has(
                &intent::command(goal).to_ascii_lowercase(),
                &[
                    "写上",
                    "旁边写",
                    "旁边标上",
                    "加个提示",
                    "加一个提示",
                    "旁边提示",
                    "旁注",
                    "加个标签",
                    "加个说明",
                    "label it",
                    "caption",
                ],
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkerScope {
    Single,
    Multiple,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Presentation {
    pub point: bool,
    style: Option<MarkerStyle>,
    pub walkthrough: bool,
    pub brief: bool,
    pub checklist: bool,
}

impl Presentation {
    pub fn for_goal(text: &str) -> Self {
        let lower = text.trim().to_ascii_lowercase();
        let command = intent::command(&lower);
        let has = |words: &[&str]| intent::has(&command, words);
        if intent::literal_instruction(&lower) || intent::clear_requested(&lower) {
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
        let style = (!walkthrough).then(|| intent::requested(&lower)).flatten();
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

    pub fn request(self) -> Option<&'static str> {
        if self.walkthrough {
            Some("本次是跟做教学。请调用 annotate_callout(wait_for_user=true, step_number=1) 只标当前一步，等待用户操作。")
        } else if self.point {
            Some("请在画面直接标出目标。单点定位用 annotate_callout，按需指定样式，单纯问路只画一支箭头。多个目标用 screen_draw 一批画完。需讲解再补充说明。仅输出文字或 done 不算标注。")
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
            target,
            tip,
            spotlight,
            ..
        } = action
        {
            if let Some(preferred) = self.style {
                preferred.name().clone_into(style);
                if self.single_point(goal) {
                    *wait_for_user = false;
                    *step_number = None;
                    *spotlight = goal.contains("聚光") || goal.contains("遮罩");
                    if let Some(caption) = intent::quoted_tip(goal) {
                        *tip = caption;
                    } else if !preferred.needs_caption(goal) {
                        if target.trim().is_empty() {
                            if let Some(name) = target::location_name(goal) {
                                name.clone_into(target);
                            }
                        }
                        tip.clear();
                    }
                }
            }
        } else if let Some((style, MarkerScope::Single)) = self.bare_marks(goal) {
            // Older providers can still issue the original primitive tools.
            // Pass only the proposed location to the same canvas resolver.
            let el = match action {
                AgentAction::AnnotateArrow { to_x, to_y, .. } => {
                    serde_json::json!({"kind":"arrow","x":to_x,"y":to_y})
                }
                AgentAction::PointCursor {
                    x,
                    y,
                    visible: true,
                    ..
                } => serde_json::json!({"kind":"arrow","x":x,"y":y}),
                AgentAction::AnnotateCircle { x, y, radius, .. } => {
                    serde_json::json!({"kind":"circle","x":x,"y":y,"radius":radius})
                }
                AgentAction::AnnotateBox { x1, y1, x2, y2, .. }
                | AgentAction::AnnotateSpotlight { x1, y1, x2, y2, .. } => {
                    serde_json::json!({"kind":"rect","x1":x1,"y1":y1,"x2":x2,"y2":y2})
                }
                _ => return,
            };
            *action = AgentAction::ScreenDraw {
                payload_json: serde_json::json!({"purpose":style.purpose(),"elements":[el]})
                    .to_string(),
            };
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
        self.mounted_style(received);
    }

    pub(crate) fn mounted_canvas(&mut self, marks: &[MarkerStyle]) {
        let arrow = marks.contains(&MarkerStyle::Arrow);
        let combined = match self.style {
            Some(MarkerStyle::Both) => arrow && marks.contains(&MarkerStyle::Circle),
            Some(MarkerStyle::FrameArrow) => arrow && marks.contains(&MarkerStyle::Frame),
            _ => false,
        };
        if combined || self.style.is_some_and(|s| marks.contains(&s)) {
            self.point = false;
            self.style = None;
        }
    }

    fn mounted_style(&mut self, received: &str) {
        if self.style.map(MarkerStyle::name) == Some(received)
            || (received == "both"
                && matches!(self.style, Some(MarkerStyle::Frame | MarkerStyle::Arrow)))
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
                bounds: None,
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
    fn marker_scope_is_independent_of_quoted_words_and_additional_requests() {
        for q in [
            "Evolving在哪",
            "用箭头和画圈标出「设置」",
            "「查找和替换」在哪",
            "圈出「对比和说明」",
            "Evolving 在哪，不用解释。",
        ] {
            assert!(Presentation::for_goal(q).single_point(q), "{q}");
        }
        for q in ["框出前三张卡片", "圈出设置和帮助", "分别用箭头指出两个按钮"]
        {
            let p = Presentation::for_goal(q);
            assert_eq!(p.marker_scope(q), Some(MarkerScope::Multiple), "{q}");
            assert!(p.bare_marks(q).is_some(), "{q}");
        }
        for q in [
            "Evolving在哪，介绍下有什么用",
            "用箭头指向设置并解释",
            "框出搜索框，给我简报",
            "教我一步步操作",
        ] {
            assert!(Presentation::for_goal(q).bare_marks(q).is_none(), "{q}");
        }
        for q in [
            "指出这段话的问题",
            "Evolving在哪些方面有优势",
            "输入「圈出按钮」",
            "只用文字回答设置在哪",
            "清除屏幕上的标注",
        ] {
            assert!(!Presentation::for_goal(q).point, "{q}");
        }
        assert_eq!(
            Presentation::for_goal("不要圈，用箭头指向设置").style,
            Some(MarkerStyle::Arrow)
        );
        assert_eq!(
            Presentation::for_goal("用方框框住设置并用箭头指向它").style,
            Some(MarkerStyle::FrameArrow)
        );
    }

    #[test]
    fn quoted_text_never_requests_a_marker_or_edit() {
        assert_eq!(
            Presentation::for_goal("输入「画个箭头」"),
            Presentation::default()
        );
        assert_eq!(
            Presentation::for_goal("箭头指出设置在哪？").style,
            Some(MarkerStyle::Arrow)
        );
        assert!(Presentation::for_goal("教我一步步导出文档").walkthrough);
        let panel = answer_panel("## 两处差异\n- 第一处在右上\n- **第二处**在左下", None);
        assert_eq!(panel.title, "两处差异");
        assert_eq!(panel.sections[0].body, "• 第一处在右上\n• 第二处在左下");
        assert!(panel.checklist.is_empty() && panel.sources.is_empty());
    }
}
