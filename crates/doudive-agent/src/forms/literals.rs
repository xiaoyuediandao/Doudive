//! Keep field text distinct from the surrounding user instruction. The
//! planner still chooses each edit. This code cannot add any new destination,
//! infer a value from the page or strip punctuation from arbitrary prose.
use super::{AgentAction, AxSnapshot, FieldEdit, ReadableElement};

#[derive(Debug)]
struct Assignment<'a> {
    label: &'a str,
    literal: &'a str,
    quoted: bool,
    delimiter: char,
}

fn numbered(line: &str) -> Option<(usize, &str)> {
    let line = line.trim();
    let n = line.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=3).contains(&n) {
        return None;
    }
    let number = line[..n].parse().ok()?;
    let body = line[n..].strip_prefix(['.', '、', ')', '）'])?.trim_start();
    (!body.starts_with(|c: char| c.is_ascii_digit())).then_some((number, body))
}

fn parse_line(line: &str, list: bool) -> Option<Assignment<'_>> {
    let (label, value) = line.split_once([':', '：', '=', '＝'])?;
    let label = label.trim();
    let key = [
        "改为",
        "改成",
        "填写为",
        "填为",
        "填入",
        "设为",
        "写入",
        "替换为",
        "更新为",
    ]
    .into_iter()
    .find_map(|end| label.strip_suffix(end))
    .unwrap_or(label)
    .trim();
    if !(2..=28).contains(&key.chars().count())
        || !key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return None;
    }
    let raw = value.trim();
    let delimiter = raw
        .chars()
        .last()
        .filter(|t| matches!(t, '。' | '；' | ';'));
    let body = delimiter
        .and_then(|t| raw.strip_suffix(t))
        .map_or(raw, str::trim_end);
    for (left, right) in [
        ('“', '”'),
        ('「', '」'),
        ('『', '』'),
        ('"', '"'),
        ('‘', '’'),
    ] {
        if let Some(text) = body.strip_prefix(left).and_then(|s| s.strip_suffix(right)) {
            if text.is_empty() || text.contains([left, right]) {
                return None;
            }
            return Some(Assignment {
                label: key,
                literal: text,
                quoted: true,
                delimiter: delimiter.unwrap_or('。'),
            });
        }
    }
    if !list
        || body.is_empty()
        || body.contains([
            '“', '”', '「', '」', '『', '』', '‘', '’', '"', '。', '；', ';', '！', '？', '…',
            '：', ':', '=', '＝',
        ])
        || body.ends_with(['.', '!', '?', '，', ','])
        || body.chars().count() > 128
    {
        return None;
    }
    Some(Assignment {
        label: key,
        literal: body,
        quoted: false,
        delimiter: delimiter?,
    })
}

#[derive(Default)]
pub(crate) struct Assignments<'a>(Vec<Assignment<'a>>, Vec<Assignment<'a>>);

// In an inline series of key=value pairs, a final stop can be either
// prose or a field character. Only accept the boundary if an independent
// label + value in the visible source corroborates the user's own bytes.
fn inline_pairs(goal: &str) -> Vec<Assignment<'_>> {
    if [
        "原样",
        "末尾",
        "标点",
        "照抄",
        "结尾",
        "逐字",
        "句号",
        "去掉",
        "保留符号",
        "删除",
        "润色",
        "改写",
        "补充",
        "增加标记",
        "加上",
    ]
    .iter()
    .any(|s| goal.contains(s))
    {
        return Vec::new();
    }
    goal.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.matches(['=', '＝']).count() < 3 {
                return None;
            }
            let tail = line.rsplit(['，', ',', '；', ';', '、']).next()?;
            if tail == line || !tail.contains(['=', '＝']) {
                return None;
            }
            let assignment = parse_line(tail.trim(), true)?;
            if assignment.quoted
                || assignment.literal.chars().count() < 6
                || goal.matches(assignment.label).count() != 1
                || goal.matches(assignment.literal).count() != 1
            {
                return None;
            }
            Some(assignment)
        })
        .collect()
}

fn corroborated(s: &AxSnapshot, e: &ReadableElement, a: &Assignment<'_>) -> bool {
    let Some(web) = s.web.as_ref() else {
        return false;
    };
    if s.incomplete || web.in_dialog || e.occluded || !web.contains(e.cx as f64, e.cy as f64) {
        return false;
    }
    let visible =
        |item: &ReadableElement| !item.occluded && web.contains(item.cx as f64, item.cy as f64);
    if !e.title.contains(a.label)
        || s.elements
            .iter()
            .filter(|field| {
                matches!(field.role.as_str(), "AXTextArea" | "AXTextField")
                    && field.title.contains(a.label)
            })
            .count()
            != 1
    {
        return false;
    }
    let mut candidates = s.elements.iter().enumerate().filter(|(_, item)| {
        item.role == "AXStaticText" && visible(item) && item.title.starts_with(a.literal)
    });
    let Some((index, value)) = candidates.next() else {
        return false;
    };
    if candidates.next().is_some() || value.title != a.literal || index == 0 {
        return false;
    }
    let label = &s.elements[index - 1];
    let name = label
        .title
        .trim()
        .trim_end_matches(['*', '：', ':'])
        .trim_end();
    label.role == "AXStaticText"
        && visible(label)
        && name.contains(a.label)
        && e.title.contains(name)
        && value.cy.abs_diff(label.cy) <= 36
        && (value.x2 < e.x1 || value.x1 > e.x2)
        && (label.x2 <= value.x1 || (label.x1.abs_diff(value.x1) <= 28 && label.cy < value.cy))
}

impl<'a> Assignments<'a> {
    pub(crate) fn new(goal: &'a str) -> Self {
        if goal.len() > 32000 || !goal.contains(['：', ':', '=', '＝']) {
            return Self::default();
        }
        let lines: Vec<_> = goal
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let numbered_lines: Vec<_> = lines.iter().filter_map(|s| numbered(s)).collect();
        // Require the same syntax on at least three consecutive numbered
        // entries, including another machine-like value. A trailing period on
        // a single instruction or prose paragraph is intrinsically ambiguous.
        let common = numbered_lines.first().and_then(|(_, s)| s.chars().last());
        let list = numbered_lines.len() >= 3
            && ![
                "原文",
                "照抄",
                "逐字",
                "标点",
                "句号",
                "原样",
                "一字不",
                "照录",
                "原封不动",
            ]
            .iter()
            .any(|s| goal.contains(s))
            && numbered_lines.windows(2).all(|w| w[1].0 == w[0].0 + 1)
            && numbered_lines
                .iter()
                .all(|(_, l)| l.chars().last() == common)
            && numbered_lines.iter().any(|(_, s)| {
                s.strip_suffix(['。', '；', ';'])
                    .and_then(|s| s.rsplit_once(['：', ':', '=', '＝']))
                    .is_some_and(|(_, v)| {
                        v.chars().any(|c| c.is_ascii_digit())
                            && v.trim().chars().all(|c| {
                                c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')
                            })
                    })
            });
        Self(
            lines
                .into_iter()
                .filter_map(|line| {
                    let pair = numbered(line);
                    let a = parse_line(pair.map_or(line, |p| p.1), list && pair.is_some())?;
                    (goal.matches(a.label).count() == 1).then_some(a)
                })
                .collect(),
            inline_pairs(goal),
        )
    }

    fn replacement(&self, s: &AxSnapshot, el: &ReadableElement, text: &str) -> Option<&'a str> {
        if !el.enabled
            || el.value == "[secure]"
            || !matches!(el.role.as_str(), "AXTextArea" | "AXTextField")
        {
            return None;
        }
        let matches = |item: &ReadableElement, name: &str| {
            let label = item
                .title
                .trim()
                .trim_end_matches(['*', '：', ':'])
                .trim_end();
            matches!(item.role.as_str(), "AXTextField" | "AXTextArea")
                && (label == name || (name.chars().count() >= 4 && label.ends_with(name)))
        };
        let mut requested = self.0.iter().filter(|a| matches(el, a.label));
        let Some(a) = requested.next() else {
            let mut inline = self.1.iter().filter(|a| {
                text.strip_suffix(a.delimiter) == Some(a.literal) && corroborated(s, el, a)
            });
            let proposal = inline.next()?;
            return inline.next().is_none().then_some(proposal.literal);
        };
        if requested.next().is_some()
            || s.elements.iter().filter(|e| matches(e, a.label)).count() != 1
            || text == a.literal
        {
            return None;
        }
        let extra = text.strip_suffix(a.delimiter) == Some(a.literal);
        let omitted = a.quoted
            && a.literal
                .strip_suffix(['。', '；', ';', '!', '！', '?', '？', '.'])
                == Some(text);
        (extra || omitted).then_some(a.literal)
    }

    pub(crate) fn bind(&self, s: &AxSnapshot, action: &mut AgentAction) {
        if (self.0.is_empty() && self.1.is_empty()) || s.web.is_none() {
            return;
        }
        let by_id = |id: &str| s.elements.iter().find(|e| e.id == id);
        let update = |e: &ReadableElement, value: &mut String| {
            if let Some(literal) = self.replacement(s, e, value) {
                literal.clone_into(value);
                #[cfg(feature = "desktop-check")]
                eprintln!("FORM literal boundary verified");
            }
        };
        match action {
            AgentAction::Form { fields } => {
                for FieldEdit { id, value } in fields {
                    if let Some(e) = by_id(id) {
                        update(e, value);
                    }
                }
            }
            AgentAction::AxSetValue {
                element_id, value, ..
            } => {
                if let Some(e) = by_id(element_id) {
                    update(e, value)
                }
            }
            AgentAction::Fill {
                x,
                y,
                content,
                replace: true,
                ..
            } => {
                let mut fields = s.elements.iter().filter(|e| {
                    matches!(e.role.as_str(), "AXTextArea" | "AXTextField")
                        && *x >= e.x1 as f64
                        && *x <= e.x2 as f64
                        && *y >= e.y1 as f64
                        && *y <= e.y2 as f64
                });
                if let Some(e) = fields.next() {
                    if fields.next().is_none() {
                        update(e, content);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;

    fn written(goal: &str, name: &str, proposal: &str) -> String {
        let field = control("AXTextArea", name, 560, 380);
        let mut action = AgentAction::Form {
            fields: vec![FieldEdit {
                id: field.id.clone(),
                value: proposal.to_owned(),
            }],
        };
        Assignments::new(goal).bind(&view(vec![field]), &mut action);
        let AgentAction::Form { fields } = action else {
            panic!("did not preserve tool")
        };
        fields[0].value.clone()
    }

    #[test]
    fn numbered_directives_are_not_part_of_values() {
        let lines="把调整项填完，不要提交。\n1. 版本号设为：ZP-135。\n2. 送货说明改为：送达后，放在北门。\n3. 件数=12。\n预览。";
        assert_eq!(
            written(lines, "采购送货说明", "送达后，放在北门。"),
            "送达后，放在北门"
        );
        assert_eq!(written(lines, "送货说明", "另一段。"), "另一段。");
        assert_eq!(
            written(lines, "送货说明", "送达后，放在南门。"),
            "送达后，放在南门。"
        );
        assert_eq!(
            written(lines, "送货说明", "送达后，放在北门"),
            "送达后，放在北门"
        );
        assert_eq!(
            written(lines, "产品说明", "送达后，放在北门。"),
            "送达后，放在北门。"
        );
    }

    #[test]
    fn keep_prose_and_quoted_punctuation() {
        assert_eq!(
            written("名称填为：‘开放日！’。", "名称", "开放日"),
            "开放日！"
        );
        assert_eq!(
            written("名称填写为：「开放日」。", "名称", "开放日。"),
            "开放日"
        );
        assert_eq!(
            written("名称填为：‘开放日。’。", "名称", "开放日。"),
            "开放日。"
        );
        let lines = "1. 总数=17。\n2. 来源=样件。\n3. 说明改为：准备妥当。";
        for goal in [
            String::from("说明改为：准备妥当。"),
            lines.replace("3.", "4."),
            lines.replace("17", "尚不确定"),
            lines.replace("17。", "17；"),
            format!("原样照录\n{lines}"),
            format!("{lines}\n别改说明"),
            lines
                .replace("准备", "「准备")
                .replace("妥当。", "妥当。」。"),
        ] {
            assert_eq!(written(&goal, "说明", "准备妥当。"), "准备妥当。", "{goal}");
        }
        assert_eq!(
            written(
                &lines.replace("准备", "已经完成。准备"),
                "说明",
                "已经完成。准备妥当。"
            ),
            "已经完成。准备妥当。"
        );
    }

    #[test]
    fn inline_data_needs_both_a_single_request_and_independent_visible_field() {
        let correct = "在河岸的三号仓库卸货";
        let proposal = format!("{correct}。");
        let goal = format!("主表：车次=T37，件数=9，交接={proposal}");
        let label = control("AXStaticText", "收货交接", 60, 220);
        let value = control("AXStaticText", correct, 190, 228);
        let editor = control("AXTextArea", "收货交接说明", 600, 425);
        let run = |goal: &str, src: Vec<ReadableElement>| {
            let mut page = view(src);
            page.elements.push(editor.clone());
            Assignments::new(goal)
                .replacement(&page, &editor, &proposal)
                .map(str::to_string)
        };
        let both = || vec![label.clone(), value.clone()];
        assert_eq!(run(&goal, both()).as_deref(), Some(correct));
        assert_eq!(run(&goal, vec![value.clone()]), None);
        assert_eq!(
            run(
                &goal,
                vec![label.clone(), control("AXStaticText", &proposal, 165, 220)]
            ),
            None
        );
        let mut dup = both();
        dup.push(control("AXTextArea", "收货交接备注", 610, 520));
        assert_eq!(run(&goal, dup), None);
        let mut covered = both();
        covered[0].occluded = true;
        assert_eq!(run(&goal, covered), None);
        for changed in [
            format!("保留标点。{goal}"),
            goal.replace("交接=", "交接=「") + "」",
            goal.replace("件数=9，", ""),
            goal.replace("件数", "交接"),
        ] {
            assert_eq!(run(&changed, both()), None)
        }
    }

    #[test]
    fn never_guess_between_controls_or_append_text() {
        let field = control("AXTextField", "说明", 610, 320);
        let other = control("AXTextField", "说明", 610, 400);
        let goal = Assignments::new("说明填为：「请靠边」。");
        let mut action = AgentAction::Fill {
            x: 610.,
            y: 320.,
            target: "说明".to_owned(),
            replace: true,
            content: "请靠边。".to_owned(),
        };
        let before = action.clone();
        goal.bind(&view(vec![field.clone(), other]), &mut action);
        assert_eq!(action, before);
        let s = view(vec![field]);
        goal.bind(&s, &mut action);
        assert!(matches!(action,AgentAction::Fill{content,..} if content=="请靠边"));
        let mut append = before.clone();
        if let AgentAction::Fill { replace, .. } = &mut append {
            *replace = false;
        }
        let expected = append.clone();
        goal.bind(&s, &mut append);
        assert_eq!(append, expected);
    }
}
