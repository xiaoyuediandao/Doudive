//! A direct screen request has one plan, independent of the tool the
//! provider happens to return. Explanation and walkthroughs stay separate.
use super::{intent, target, MarkerScope, MarkerStyle, Presentation};

#[derive(Debug)]
pub(crate) struct MarkerPlan {
    pub scope: MarkerScope,
    style: MarkerStyle,
    pub caption: bool,
    minimum: usize,
    clauses: Vec<MarkerStyle>,
    bindings: Vec<(String, MarkerStyle)>,
}

impl MarkerPlan {
    pub(crate) fn uniform(&self) -> Option<(MarkerStyle, MarkerScope)> {
        (!self.caption && self.clauses.is_empty()).then_some((self.style, self.scope))
    }

    /// Match the actual subject. A model may list the objects in a different
    /// order, and two different styles may legitimately share one name.
    pub(crate) fn style_for(&self, label: &str) -> Option<MarkerStyle> {
        let mut matches = self
            .bindings
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(label.trim()))
            .map(|(_, style)| *style);
        let first = matches.next()?;
        matches.all(|s| s == first).then_some(first)
    }

    // Check the resolved geometry, not how many elements a model proposed.
    pub(crate) fn satisfied_by(&self, marks: &[MarkerStyle]) -> bool {
        if marks.len() < self.minimum {
            return false;
        }
        if self.clauses.is_empty() {
            return marks.iter().all(|&m| m == self.style);
        }
        let mut remaining = self.clauses.clone();
        for m in marks {
            if let Some(index) = remaining.iter().position(|s| s == m) {
                remaining.swap_remove(index);
            }
        }
        remaining.is_empty()
    }
}

// Quantities only count in front of a target classifier. Plain model
// versions, dates, coordinates and quoted names cannot set the count.
fn counted_targets(command: &str) -> usize {
    command
        .match_indices(['个', '张', '处', '项', '枚', '行', '列', '块', '条'])
        .filter_map(|(i, _)| {
            let before = command[..i].trim_end();
            match before.chars().next_back()? {
                '两' | '二' => Some(2),
                '三' => Some(3),
                '四' => Some(4),
                '五' => Some(5),
                '六' => Some(6),
                '七' => Some(7),
                '八' => Some(8),
                '九' => Some(9),
                '十' => Some(10),
                c if c.is_ascii_digit() => {
                    let b = before.trim_end_matches(|c: char| c.is_ascii_digit());
                    before[b.len()..]
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (2..=24).contains(n))
                }
                _ => None,
            }
            .filter(|_| {
                !before
                    .trim_end_matches(|c: char| {
                        c.is_ascii_digit() || "二三四五六七八九十两".contains(c)
                    })
                    .trim_end()
                    .ends_with('第')
            })
        })
        .max()
        .unwrap_or(0)
}

impl Presentation {
    // Count requests in the command, not the label. A title such as
    // “查找和替换” can be one exact target. A follow-up explanation is a
    // separate obligation and must keep the full answering tools available.
    pub(crate) fn marker_plan(self, goal: &str) -> Option<MarkerPlan> {
        if !self.point || self.walkthrough || self.brief {
            return None;
        }
        let text = intent::command(goal).to_ascii_lowercase();
        let mut command = text.trim_end_matches(['。', '！', '？', '?', '!', '.', ' ']);
        for negative in [
            "不用解释",
            "无需解释",
            "不要解释",
            "别解释",
            "不要说明",
            "不用说明",
            "不用讲解",
            "不要讲解",
            "不用介绍",
            "不需要说明",
            "no explanation",
        ] {
            if command.ends_with(negative) {
                command = command.trim_end_matches(negative).trim_end();
            }
        }
        if intent::has(
            command,
            &[
                "解释",
                "为什么",
                "并说",
                "并告诉我",
                "清单",
                "讲解",
                "介绍",
                "比较",
                "对比",
                "说明",
                "区别",
                "步骤",
                "是什么",
                "有什么",
                "有何",
                "不同",
                "怎么用",
                "优缺点",
                "explain",
                "compare",
                "tell me why",
            ],
        ) {
            return None;
        }
        let style = self.style?;
        let caption = style.needs_caption(goal);
        let labels = if caption {
            0
        } else {
            command.matches('\u{fffc}').count()
        };
        let count = counted_targets(command).max(labels);
        let mut clauses = Vec::new();
        let mut bindings = Vec::new();
        // The command has one placeholder per quoted name. Split only on
        // unquoted punctuation, and consume names in their original order.
        const SEPARATORS: [char; 6] = ['，', ',', '、', '；', ';', '。'];
        if command.contains(SEPARATORS) {
            let mut rest = goal;
            for clause in command.split(SEPARATORS).take(24) {
                let style = intent::requested(clause);
                if let Some(style) = style {
                    clauses.push(style);
                    if !clause.contains('\u{fffc}') {
                        if let Some(name) = target::location_name(clause) {
                            bindings.push((name.to_owned(), style));
                        }
                    }
                }
                for _ in clause.matches('\u{fffc}') {
                    let Some((_, name, tail)) = intent::quoted(rest) else {
                        break;
                    };
                    rest = tail;
                    if let Some(style) = style {
                        bindings.push((name.trim().to_owned(), style));
                    }
                }
            }
        }
        let different = clauses.windows(2).any(|w| w[0] != w[1]);
        if !different {
            clauses.clear();
            bindings.clear();
        }
        let multi = count > 1
            || different
            || intent::has(
                command,
                &[
                    "同时",
                    "分别",
                    "然后",
                    "以及",
                    "、",
                    "各自",
                    "这几",
                    "那几",
                    "每个",
                    "多个",
                    "每一个",
                    "哪些",
                    "全部",
                    "所有",
                    "依次",
                    "这两",
                    "这三",
                    "前两",
                    "前三",
                    "都圈",
                    "都框",
                    "都标",
                    "都指",
                    " and ",
                    "both ",
                    "all the ",
                ],
            )
            || command.split_once('和').is_some_and(|(a, b)| {
                let tools = |s: &str| intent::has(s, &["箭头", "画圈", "圈", "方框", "框"]);
                !a.trim().is_empty()
                    && !b.trim().is_empty()
                    && !(tools(a) && tools(b) && command.matches('\u{fffc}').count() <= 1)
            });
        let scope = if multi {
            MarkerScope::Multiple
        } else {
            MarkerScope::Single
        };
        if clauses.is_empty() {
            match style {
                MarkerStyle::Both => clauses.extend([MarkerStyle::Circle, MarkerStyle::Arrow]),
                MarkerStyle::FrameArrow => clauses.extend([MarkerStyle::Frame, MarkerStyle::Arrow]),
                _ => {}
            }
        }
        Some(MarkerPlan {
            scope,
            style,
            caption,
            minimum: count.max(1),
            clauses,
            bindings,
        })
    }

    pub(crate) fn marker_scope(self, goal: &str) -> Option<MarkerScope> {
        self.marker_plan(goal).map(|plan| plan.scope)
    }

    pub fn single_point(self, goal: &str) -> bool {
        self.marker_scope(goal) == Some(MarkerScope::Single)
    }

    pub(crate) fn single_style(self, goal: &str) -> Option<MarkerStyle> {
        self.style.filter(|_| self.single_point(goal))
    }

    pub(crate) fn bare_marks(self, goal: &str) -> Option<(MarkerStyle, MarkerScope)> {
        self.marker_plan(goal)?.uniform()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MarkerStyle::*;

    fn plan(goal: &str) -> MarkerPlan {
        Presentation::for_goal(goal).marker_plan(goal).unwrap()
    }

    #[test]
    fn count_targets_without_counting_ordinals_or_versions() {
        for question in [
            "框出第3张卡片",
            "框出第二个按钮",
            "框出「三个选项」",
            "框出 2.2 版本",
        ] {
            let p = plan(question);
            assert_eq!(p.scope, MarkerScope::Single, "{question}");
            assert!(p.satisfied_by(&[Frame]));
        }
        for question in [
            "框出三张卡片",
            "框出 3 个按钮",
            "框出「保存」、「导入」和「导出」",
        ] {
            let p = plan(question);
            assert_eq!(p.scope, MarkerScope::Multiple);
            assert!(!p.satisfied_by(&[Frame, Frame]));
            assert!(p.satisfied_by(&[Frame, Frame, Frame]));
        }
    }
    #[test]
    fn each_clause_has_to_be_drawn_with_its_own_style() {
        let q = "圈出「导入」，框出「导出」，用箭头指向「设置」";
        let p = plan(q);
        assert!(p.uniform().is_none());
        assert_eq!(p.style_for("设置"), Some(Arrow));
        assert_eq!(p.style_for("导出"), Some(Frame));
        let names = plan("框出「撤销，重做」，圈出「保存」");
        assert_eq!(names.style_for("保存"), Some(Circle));
        assert_eq!(names.style_for("撤销，重做"), Some(Frame));
        let unquoted = plan("圈出导入，框出导出");
        assert_eq!(unquoted.style_for("导出"), Some(Frame));
        assert!(!p.satisfied_by(&[Frame, Circle]));
        assert!(!p.satisfied_by(&[Circle, Circle, Circle]));
        assert!(p.satisfied_by(&[Frame, Arrow, Circle]));
        let mut wanted = Presentation::for_goal(q);
        wanted.mounted_canvas(&[Frame, Arrow, Circle]);
        assert!(!wanted.point);
    }
}
