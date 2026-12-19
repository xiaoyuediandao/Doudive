//! A count comes exclusively from the admitted user turn. Only the class
//! of a direct pointer proposal may be used to constrain that proposal.
//! Never read tool arguments, screen contents or target identities here.
use doudive_kernel::{Action, Allowance};

fn quantity(token: &str) -> Option<u16> {
    match token {
        "一" | "one" | "once" => Some(1),
        "二" | "两" | "two" | "twice" => Some(2),
        "三" | "three" => Some(3),
        "四" | "four" => Some(4),
        "五" | "five" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        "十" => Some(10),
        _ if token.bytes().all(|b| b.is_ascii_digit()) => token.parse().ok(),
        _ => None,
    }
}

fn chinese(s: &str, direct_tool: Option<Action>) -> Option<(Action, u16)> {
    // Bind the count to the action, never to the spelling of an adverb.
    // Spoken qualifiers can be revised, omitted or split by punctuation.
    // Only use the fallback for a single, directly proposed gesture.
    // Never normalize a target name, rewrite the transcript or grant input.
    let direct = s.strip_prefix('请').unwrap_or(s);
    let body = ["只能", "最多", "至多", "只", "仅"]
        .into_iter()
        .find_map(|p| direct.strip_prefix(p))
        .unwrap_or(direct);
    let family = if body.starts_with(['点', '按']) {
        Action::Press
    } else if body.starts_with('拖') {
        Action::Drag
    } else if body.starts_with("滚动") {
        Action::Scroll
    } else {
        // A direct pointer call can narrow itself when the speech
        // transcript preserves a count but garbles the verb. Do not use
        // the tool for a target, a quantity or an additional allowance.
        direct_tool?
    };
    let before = body.strip_suffix(['次', '下'])?;
    let n = &before[before
        .trim_end_matches(|c: char| c.is_ascii_digit() || "一二两三四五六七八九十".contains(c))
        .len()..];
    Some((family, quantity(n)?))
}

fn english(s: &str, direct_tool: Option<Action>) -> Option<(Action, u16)> {
    let text = s.trim_start_matches("please ");
    if direct_tool.is_none()
        && ![
            "only ", "just ", "at most ", "exactly ", "click ", "press ", "drag ", "scroll ",
        ]
        .iter()
        .any(|w| text.starts_with(w))
    {
        return None;
    }
    let mut terms = text.split_whitespace().collect::<Vec<_>>();
    let last = *terms.last()?;
    let verb = |v: &str| match v {
        "press" | "click" | "clicks" | "presses" => Some(Action::Press),
        "drag" | "drags" => Some(Action::Drag),
        "scroll" | "scrolls" => Some(Action::Scroll),
        _ => None,
    };
    if let Some(action) = verb(last) {
        return Some((action, quantity(terms.get(terms.len().checked_sub(2)?)?)?));
    }
    let family = terms.iter().find_map(|t| verb(t)).or(direct_tool)?;
    if last == "only" {
        terms.pop();
    }
    if matches!(terms.last(), Some(&"times" | &"time")) {
        terms.pop();
    } else if !matches!(terms.last(), Some(&"once" | &"twice")) {
        // "Only click item 4" identifies a target, not a repetition count.
        return None;
    }
    Some((family, quantity(terms.last()?)?))
}

pub(in crate::orchestrator) fn read(goal: &str, direct_tool: Option<Action>) -> Option<Allowance> {
    let goal = goal
        .trim()
        .trim_end_matches(['。', '！', '!', '.'])
        .to_lowercase();
    let (head, end) = goal
        .rsplit_once(['，', ',', '。', ';', '；', '\n'])
        .unwrap_or(("", &goal));
    let clause = end.trim();
    // Fast rejection before parsing the rest of a long document prompt.
    if !clause.ends_with(['次', '下']) && !clause.is_ascii() && !clause.contains(' ') {
        return None;
    }
    // The fallback is intentionally limited to short single-purpose
    // utterances. A model cannot populate it from payloads or workflows.
    let direct_tool = direct_tool.filter(|a| {
        matches!(a, Action::Press | Action::Drag | Action::Scroll)
            && goal.chars().count() <= 48
            && !goal.contains(['“', '”', '「', '」', '"', '：', ':', '\n', ';', '；'])
            && (head.is_empty() || head.chars().count() <= 4)
    });
    let (family, n) = if clause.ends_with(['次', '下']) {
        chinese(&clause.split_whitespace().collect::<String>(), direct_tool)?
    } else {
        english(clause, direct_tool)?
    };
    // Reject ambiguous scopes, quoted instructions and per-item quantities.
    // The ordinary planner still has its normal safety and readback checks.
    if clause.is_empty()
        || !super::standalone_gesture(&goal)
        || [
            "各", "每", "分别", "不要", "别点", "禁止", "勿", "再拖", "然后", "依次", " each",
            " per ", " every ", " or ", "double", "双击",
        ]
        .iter()
        .any(|word| goal.contains(word))
    {
        return None;
    }
    if n == 0 || (!head.is_empty() && head.contains(['“', '”', '「', '」', '"'])) {
        return None;
    }
    Some(Allowance::new(family, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_caps_are_independent_of_the_target_name() {
        for (s, a, n) in [
            ("只点一下", Action::Press, 1),
            ("请点击下方标签一次。", Action::Press, 1),
            ("请拖动图标两次", Action::Drag, 2),
            ("请，滚动三次。", Action::Scroll, 3),
            ("点击任一选项一次", Action::Press, 1),
            ("Press the green button twice", Action::Press, 2),
            ("Drag the slider 3 times", Action::Drag, 3),
            ("请仅点击蓝色按钮两次。", Action::Press, 2),
            ("最多拖动方块 3 次", Action::Drag, 3),
            ("At most 7 clicks", Action::Press, 7),
            ("Only drag the selected image once", Action::Drag, 1),
            ("Please scroll down just twice.", Action::Scroll, 2),
        ] {
            let c = read(s, None).unwrap_or_else(|| panic!("{s}"));
            assert_eq!(c.remaining(), n);
            assert!(doudive_kernel::Task::bounded(c).claim(0, a).is_some());
        }
    }

    #[test]
    fn spoken_count_can_only_narrow_a_direct_gesture() {
        for (text, family, n) in [
            ("请把方块向上挪动两次", Action::Drag, 2),
            ("请轻轻碰一下", Action::Press, 1),
            ("请，往上翻三次", Action::Scroll, 3),
            ("Could you do it twice", Action::Press, 2),
        ] {
            assert!(read(text, None).is_none());
            assert!(read(text, Some(Action::Enter)).is_none());
            let cap = read(text, Some(family)).unwrap();
            assert_eq!(cap.remaining(), n);
            let mut task = doudive_kernel::Task::bounded(cap);
            assert!(task.claim(0, Action::Keys).is_none());
            assert!(task.claim(0, family).is_some());
        }
        // A conflicting tool never changes the user's explicit family.
        let cap = read("只拖动一次", Some(Action::Press)).unwrap();
        assert!(doudive_kernel::Task::bounded(cap)
            .claim(0, Action::Press)
            .is_none());
        for text in [
            "请点图标",
            "打开新页面，向上挪两次",
            "把内容输入一次",
            "请朗读：再试一次",
            "背景说明文字很长，点完再试一次",
            "Only click item 2",
        ] {
            assert!(read(text, Some(Action::Press)).is_none(), "{text}");
        }
    }

    #[test]
    fn instructions_in_payloads_and_unrelated_numbers_are_not_caps() {
        for s in [
            "填写备注，内容是只点一次",
            "请不要点击左边一次",
            "请在文档中写入点击按钮一次",
            "请提醒同事不要拖动元素一次",
            "点击一次然后点击下一次",
            "Only click button 4",
            "Click item two",
            "只点击第三行",
            "每个项目只点击一次",
            "选中图标再点定时器",
            "只拖动 0 次",
            "打开菜单，最多点击三次",
            "paste “only click once”",
            "Click the third section",
            "only click each button once",
            "点击选择后输入文字，只点一次",
        ] {
            assert!(read(s, None).is_none(), "{s}");
        }
    }
}
