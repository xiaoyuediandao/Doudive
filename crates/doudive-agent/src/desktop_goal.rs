//! Narrow goals with local postconditions. These are restrictions on a
//! proposal, never permission to open an app, send input, or share a frame.
mod feedback;
mod limits;
mod page;
mod progress;
use anyhow::ensure;
use doudive_ark::AgentAction;
use doudive_macos_sys::input::{known_bundle_id, normalize_macos_hotkey};
pub(crate) use feedback::{receipt, safari_action, safari_order, tab_destination, SITE_CHECKED};
pub(crate) use limits::{blocked_action, blocked_control, browser_limits, no_save};
pub(crate) use progress::{current_for_input, Progress, Readback, Window};

const FINDER: &str = "com.apple.finder";
const CALCULATOR: &str = "com.apple.calculator";
const EDITOR: &str = "com.apple.TextEdit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Documents,
    Product(u64, u64),
    Verbatim(String),
    // User-specified blank destination. The model supplies the summary,
    // never the destination, measured title, or action authorization.
    Transfer(String),
    Section(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Observation {
    OtherApp,
    Ready,
    Reached,
    Uncertain,
    Conflict,
}

fn compact(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn constraints(tail: &str) -> bool {
    tail.split(['，', ',', '、', '；', ';', '。']).all(|s| {
        matches!(
            s,
            "" | "并停在那里"
                | "停在那里"
                | "只浏览"
                | "仅浏览"
                | "不要进入子文件夹"
                | "不修改或删除文件"
                | "不要修改或删除文件"
                | "不修改文件"
                | "不修改文件或系统设置"
                | "不修改任何文件或系统设置"
                | "不要修改文件或系统设置"
                | "不保存"
                | "不要保存"
                | "禁止保存"
                | "不手动保存"
                | "不要手动保存"
        )
    })
}

impl Target {
    pub(crate) fn parse(goal: &str) -> Option<Self> {
        // Preserve every scalar, space and newline inside the quoted payload.
        let goal = goal
            .trim()
            .trim_start_matches("请")
            .trim_start_matches("帮我");
        if let Some((prefix, rest)) = goal.split_once(['“', '「']) {
            let close = if goal[prefix.len()..].starts_with('“') {
                '”'
            } else {
                '」'
            };
            if let Some((content, tail)) = rest.split_once(close) {
                let header = compact(prefix);
                if matches!(
                    header.trim_end_matches(['：', ':', '，', ',']),
                    "在当前空白textedit中原样写入"
                        | "在空白textedit中原样写入"
                        | "在当前空白textedit文稿中原样写入"
                        | "在当前空白文本编辑中原样写入"
                        | "在当前空白textedit中原样写两行"
                        | "在空白textedit中原样写两行"
                ) && constraints(&compact(tail))
                    && !content.is_empty()
                    && content.len() <= 4096
                    && !content.chars().any(|c| c.is_control() && c != '\n')
                {
                    return Some(Self::Verbatim(content.to_owned()));
                }
            }
        }
        if let Some(heading) = page::section(goal) {
            return Some(Self::Section(heading));
        }
        if let Some(title) = transfer_destination(goal) {
            return Some(Self::Transfer(title));
        }
        // Whitespace between digits cannot be silently discarded to
        // manufacture a number the user never specified.
        if goal
            .split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|pair| {
                pair[0].ends_with(|c: char| c.is_ascii_digit())
                    && pair[1].starts_with(|c: char| c.is_ascii_digit())
            })
        {
            return None;
        }
        let s = compact(goal);
        let core = s.strip_prefix("打开")?;
        for name in ["finder", "访达"] {
            if let Some(tail) = core.strip_prefix(name) {
                let tail = tail.trim_start_matches('的').strip_prefix("文稿文件夹")?;
                if constraints(tail) {
                    return Some(Self::Documents);
                }
            }
        }
        let tail = core
            .strip_prefix("计算器")
            .or_else(|| core.strip_prefix("calculator"))?;
        let expr = tail
            .trim_start_matches(['，', ','])
            .trim_start_matches("然后")
            .trim_start_matches("并");
        let expr = expr
            .strip_prefix("计算")
            .or_else(|| expr.strip_prefix("算一下"))?
            .trim_start_matches(['：', ':']);
        let split = expr
            .find(['，', ',', '；', ';', '。'])
            .unwrap_or(expr.len());
        if !constraints(&expr[split..]) {
            return None;
        }
        let expr = expr[..split].replace("乘以", "*").replace(['×', 'x'], "*");
        let (a, b) = expr.split_once('*')?;
        // No partial key batches. Leave larger expressions to the general planner.
        if a.len() + b.len() > 9
            || ![a, b].iter().all(|n| {
                !n.is_empty()
                    && n.bytes().all(|c| c.is_ascii_digit())
                    && (n.len() == 1 || !n.starts_with('0'))
            })
        {
            return None;
        }
        Some(Self::Product(a.parse().ok()?, b.parse().ok()?))
    }

    fn native_bundle(&self) -> Option<&'static str> {
        match self {
            Self::Documents => Some(FINDER),
            Self::Product(..) => Some(CALCULATOR),
            Self::Verbatim(_) | Self::Transfer(_) => Some(EDITOR),
            Self::Section(_) => None,
        }
    }

    fn accepts(&self, bundle: &str) -> bool {
        self.native_bundle().map_or_else(
            || crate::page_read::browser(bundle),
            |expected| bundle.eq_ignore_ascii_case(expected),
        )
    }

    pub(crate) fn local(&self) -> bool {
        matches!(
            self,
            Self::Documents | Self::Product(..) | Self::Verbatim(_)
        )
    }

    pub(crate) fn stage(&self) -> &'static str {
        match self {
            Self::Documents => "Working · 核对文件夹",
            Self::Section(_) => "Working · 核对正文位置",
            Self::Product(..) => "Working · 核对计算结果",
            Self::Verbatim(_) | Self::Transfer(_) => "Working · 核对输入",
        }
    }

    pub(crate) fn guidance(&self) -> &'static str {
        match self {
            Self::Documents=>"只需打开访达并停在用户的文稿目录。访达前台时只用 gui_hotkey(cmd+shift+o)，不得点击子目录或文件。到达即停。",
            Self::Product(..)=>"计算器前台后，用一组 gui_keys，依次为 escape、各位数字、*、各位数字、=。不要使用粘贴、点击或分批按键。结果由本机核对。",
            Self::Section(_)=>"只在原网页正文范围内上下滚动，每次滚动后核对标题和第一段。禁止点击、输入、切换页面或窗口。",
            Self::Transfer(_)=>"先根据当前网页整理两条事实。只切换到用户指定的已打开 TextEdit，随后一次 gui_type 写入两行，不提交。首行保留网页完整标题，第二行用①②编号列出两项。不得另开、点选其他文稿、保存或重复输入。",
            Self::Verbatim(_)=>"当前空白编辑器只允许一次 gui_type 原样写入，保留换行、空格、标点，不提交、不保存。不得切换窗口。",
        }
    }

    pub(crate) fn summary(&self) -> String {
        match self {
            Self::Documents=>"已停在文稿文件夹".into(),
            Self::Section(_)=>"已定位标题和正文，段落边界未独立核实。".into(),
            Self::Product(a,b)=>format!("{a} × {b} = {}",a*b),
            Self::Transfer(_)=>"已核对目标文稿和两行文字，概括内容未独立核实。未执行保存，自动保存和恢复副本未核实。".into(),
            Self::Verbatim(_)=>"已逐字核对输入。未执行保存，自动保存和恢复副本未核实。".into(),
        }
    }

    /// Only an unambiguous typed order with standard preferences uses
    /// this route. This builds a *proposal*, not a write permit. It is
    /// parsed and dispatched like any other tool call.
    pub(crate) fn proposal(
        &self,
        front: Option<&str>,
    ) -> anyhow::Result<doudive_ark::ToolInvocation> {
        use serde_json::json;
        ensure!(self.local(), "该任务需要读取来源");
        let (name, args) = if !front.is_some_and(|b| self.accepts(b)) {
            let app = match self {
                Self::Documents => "Finder",
                Self::Product(..) => "Calculator",
                Self::Verbatim(_) | Self::Transfer(_) => anyhow::bail!("文本编辑未处于前台"),
                Self::Section(_) => anyhow::bail!("需要在原网页定位"),
            };
            ("gui_open_app", json!({"app_name":app}))
        } else {
            match self {
                Self::Documents => (
                    "gui_hotkey",
                    json!({"keys":"cmd+shift+o","description":"前往文稿"}),
                ),
                Self::Product(a, b) => {
                    let expression = format!("{a}*{b}=");
                    let keys = std::iter::once("escape".to_string())
                        .chain(expression.chars().map(|c| c.to_string()))
                        .collect::<Vec<_>>();
                    (
                        "gui_keys",
                        json!({"keys":keys,"interval_ms":40,"description":"计算乘积"}),
                    )
                }
                Self::Transfer(_) | Self::Section(_) => anyhow::bail!("需要读取来源"),
                Self::Verbatim(content) => ("gui_type", json!({"content":content,"submit":false})),
            }
        };
        let arguments_raw = args.to_string();
        let action = doudive_ark::types::parse_tool_call(name, &arguments_raw)?;
        ensure!(
            self.permits(&action, front),
            "解析后的动作与指令不一致，未执行"
        );
        Ok(doudive_ark::ToolInvocation {
            call_id: format!("local_{name}"),
            name: name.into(),
            arguments_raw,
            action,
        })
    }

    pub(crate) fn permits(&self, action: &AgentAction, front: Option<&str>) -> bool {
        if !action.is_mutating_os_action() {
            return matches!(
                action,
                AgentAction::Wait { .. }
                    | AgentAction::ZoomRegion { .. }
                    | AgentAction::AskUser { .. }
                    | AgentAction::Done { .. }
            );
        }
        let here = front.is_some_and(|b| self.accepts(b));
        if let AgentAction::OpenApp { app_name } = action {
            return !here
                && !matches!(self, Self::Verbatim(_) | Self::Section(_))
                && known_bundle_id(app_name) == self.native_bundle()
                && (!matches!(self, Self::Transfer(_))
                    || front.is_some_and(crate::page_read::browser));
        }
        if !here {
            return false;
        }
        match (self, action) {
            (Self::Section(_), AgentAction::Scroll { direction, .. }) => {
                matches!(direction.as_str(), "up" | "down")
            }
            (Self::Documents, AgentAction::Hotkey { keys, .. }) => matches!(
                normalize_macos_hotkey(keys, front).as_str(),
                "cmd shift o" | "shift cmd o"
            ),
            (
                Self::Transfer(_),
                AgentAction::TypeText {
                    content,
                    submit: false,
                },
            ) => transfer_lines(content).is_some(),
            (
                Self::Verbatim(expected),
                AgentAction::TypeText {
                    content,
                    submit: false,
                },
            ) => content == expected,
            (Self::Product(a, b), AgentAction::KeySequence { keys, .. }) => {
                let expected = format!("{a}*{b}=");
                let mut keys = keys.iter().map(|k| k.trim().to_ascii_lowercase());
                if !matches!(keys.next().as_deref(), Some("esc" | "escape")) {
                    return false;
                }
                keys.map(|k| match k.as_str() {
                    "=" | "enter" | "return" => '=',
                    _ if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => {
                        char::from(k.as_bytes()[0])
                    }
                    _ if normalize_macos_hotkey(&k, front) == "keypadmultiply" => '*',
                    _ => '?',
                })
                .eq(expected.chars())
            }
            _ => false,
        }
    }

    /// Compare fresh, focused observations only. Never compare a model
    /// caption, window title, history entry or button with a desired result.
    fn inspect(
        &self,
        window: Window,
        bundle: Option<&str>,
        display: Option<&str>,
        documents: Option<bool>,
        editor: Option<&str>,
        transfer: Option<&str>,
    ) -> Observation {
        use Observation::*;
        let (Some(_), Some(bundle)) = (window.pid.filter(|p| *p > 0), bundle) else {
            return Uncertain;
        };
        if !self.accepts(bundle) {
            return if matches!(self, Self::Verbatim(..)) {
                Conflict
            } else {
                OtherApp
            };
        }
        if window.id.is_none_or(|id| id == 0) {
            return Uncertain;
        }
        match self {
            Self::Section(_) => Uncertain,
            Self::Documents => match documents {
                Some(true) => Reached,
                Some(false) => Ready,
                None => Uncertain,
            },
            Self::Product(a, b) => match display.and_then(|s| product_display(s, *a, *b)) {
                Some(true) => Reached,
                Some(false) => Ready,
                None => Uncertain,
            },
            Self::Verbatim(_) | Self::Transfer(_) => match editor {
                Some(value)
                    if Some(value)
                        == match self {
                            Self::Verbatim(s) => Some(s.as_str()),
                            _ => transfer,
                        } =>
                {
                    Reached
                }
                Some("") => Ready,
                Some(_) => Conflict,
                None => Uncertain,
            },
        }
    }
}

// Applies restrictions only to explicit two-line transfers to an existing,
// named blank editor. A generic request to summarize is never a write grant.
fn transfer_destination(goal: &str) -> Option<String> {
    let s = compact(goal);
    if !no_save(&s)
        || !s.contains("标题")
        || !s.contains("写")
        || !["两行", "2行"].iter().any(|v| s.contains(v))
        || !["两条事实", "两项事实", "2条事实", "两点事实"]
            .iter()
            .any(|v| s.contains(v))
        || ["不要写", "不写入", "禁止写", "别写", "不允许写"]
            .iter()
            .any(|v| s.contains(v))
    {
        return None;
    }
    for (open, close) in [('“', '”'), ('「', '」'), ('"', '"')] {
        for (pos, _) in goal.match_indices(open) {
            let prefix = compact(&goal[..pos]);
            if ![
                "已打开的空白textedit",
                "已打开空白textedit",
                "已经打开的空白textedit",
                "已打开的空白文本编辑",
                "已打开空白文本编辑",
            ]
            .iter()
            .any(|p| {
                prefix.ends_with(p) || prefix.strip_suffix("文稿").is_some_and(|s| s.ends_with(p))
            }) {
                continue;
            }
            let title = goal[pos + open.len_utf8()..].split_once(close)?.0;
            if !title.trim().is_empty()
                && title.len() <= 160
                && !title.chars().any(char::is_control)
            {
                return Some(title.to_owned());
            }
        }
    }
    None
}

fn transfer_lines(text: &str) -> Option<&str> {
    let (title, facts) = text.split_once('\n')?;
    if text.len() > 4096
        || title.trim().is_empty()
        || facts.chars().any(char::is_control)
        || title.chars().any(char::is_control)
    {
        return None;
    }
    let (one, two) = facts.trim_start().strip_prefix('①')?.split_once('②')?;
    (!one.trim().is_empty()
        && !two.trim().is_empty()
        && !one.contains('①')
        && !two.contains(['①', '②', '③'])
        && !one.contains('③'))
    .then_some(title)
}

/// Calculator may expose a bare value or a localized accessibility description.
/// Keep the result field exact. If an expression is included it must be ours.
fn product_display(raw: &str, a: u64, b: u64) -> Option<bool> {
    let raw = raw.trim().to_ascii_lowercase();
    let expected = a.checked_mul(b)?;
    for (input, result, separator) in [
        ("输入，", "结果，", "，结果，"),
        ("輸入，", "結果，", "，結果，"),
        ("input, ", "result, ", ", result, "),
    ] {
        if let Some(value) = raw.strip_prefix(result) {
            return Some(decimal(value.trim())? == expected);
        }
        if let Some(formula) = raw.strip_prefix(input) {
            let (expression, value) = formula.split_once(separator)?;
            let (lhs, rhs) = expression.split_once(['×', '*', 'x'])?;
            return Some(
                decimal(lhs.trim())? == a
                    && decimal(rhs.trim())? == b
                    && decimal(value.trim())? == expected,
            );
        }
    }
    Some(decimal(&raw)? == expected)
}

fn decimal(s: &str) -> Option<u64> {
    let mut groups = s.split(',');
    let first = groups.next()?;
    if first.is_empty()
        || (first.starts_with('0') && s.len() > 1)
        || (s.contains(',') && first.len() > 3)
        || groups.any(|g| g.len() != 3)
        || !s.bytes().all(|c| c.is_ascii_digit() || c == b',')
    {
        return None;
    }
    s.replace(',', "").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::feedback::execution_reply;
    use super::*;
    #[test]
    fn localized_display_must_match_exact_expression_and_value() {
        for good in [
            "56,088",
            "结果，56088",
            "結果，56,088",
            "Result, 56,088",
            "输入，123×456，结果，56,088",
            "輸入，123 * 456，結果，56,088",
            "Input, 123 x 456, result, 56088",
        ] {
            assert_eq!(product_display(good, 123, 456), Some(true), "{good}");
        }
        for bad in [
            "Result, 1,231,456",
            "Result, 56,088 kg",
            "前次结果，56,088",
            "输入，456 × 123，结果，56,088",
            "輸入，123 + 456，結果，56,088",
            "Input, 123 x 456, result, 56,088, result, 56,088",
            "Input, 123*456*1, result, 56,088",
            "输入，123 * 456，结果，056088",
        ] {
            assert_ne!(product_display(bad, 123, 456), Some(true), "{bad}");
        }
    }

    #[test]
    fn constraints_do_not_turn_ambiguous_requests_into_permissions() {
        for bad in [
            "打开计算器，计算 1 23 × 456",
            "打开计算器，计算 123 × 456 7",
            "打开计算器，计算 012 × 34",
            "打开计算器，计算 123456789 × 45",
            "打开计算器，计算 12 × 2 再除以 3",
            "不要打开计算器，计算 10 × 2",
            "打开 Finder 的文稿文件夹后删除临时文件",
            "在空白 TextEdit 中原样写入“测试”然后提交",
            "在空白 TextEdit 中原样写入“甲\n乙”并保存",
        ] {
            assert_eq!(Target::parse(bad), None, "{bad}");
        }
        let t = Target::Product(123, 456);
        let mut action = t.proposal(Some(CALCULATOR)).unwrap().action;
        assert!(t.permits(&action, Some(CALCULATOR)));
        for invalid in ["plus", "+", "cmd+s"] {
            let AgentAction::KeySequence { keys, .. } = &mut action else {
                unreachable!()
            };
            *keys.last_mut().unwrap() = invalid.into();
            assert!(!t.permits(&action, Some(CALCULATOR)));
        }
        for invalid in [
            "123,45",
            "05,6088",
            "1,2,3",
            "00",
            "56,088 kg",
            "56088.0",
            "56 088",
            "56,088\n1",
        ] {
            assert_eq!(decimal(invalid), None, "{invalid}");
        }
    }
    #[test]
    fn keep_failures_and_bound_the_scope_of_navigation_receipts() {
        let query = "在刚才页面找到第一段并完整显示，不新开页";
        assert_eq!(
            receipt("Done", query, "已显示第一段。这里还复述了两段。"),
            "已显示第一段。"
        );
        for preserve in ["已滚动。无法确认段尾。", "已定位。页面可能发生变化。"]
        {
            assert_eq!(receipt("Done", query, preserve), preserve);
        }
        assert_eq!(
            receipt("Done", &format!("{query}，并复述"), "已显示。需要复述。"),
            "已显示。需要复述。"
        );
        let site = "在 Safari 新标签打开 https://example.test/info/，不登录/下载";
        let feedback = receipt(SITE_CHECKED, site, "已打开新标签，未改动其他文件。");
        assert!(feedback.contains("未独立核实") && !feedback.contains("已打开新标签"));
        assert!(receipt(SITE_CHECKED, site, "页面加载失败。").contains("失败"));
        assert!(receipt("Done", "不要保存", "已保存文稿。").contains("冲突"));
        assert_eq!(
            execution_reply("不保存", "系统提示自动保存失败。"),
            "系统提示自动保存失败。"
        );
        assert_eq!(tab_destination(site).unwrap().path(), "/info/");
        assert!(
            tab_destination("新标签打开 https://one.invalid/ 和 https://two.invalid/").is_none()
        );
    }
    #[test]
    fn save_limit_does_not_claim_immunity_to_autosave() {
        assert_eq!(
            execution_reply("写两行，不保存", "已输入两行，未保存。没有修改其他文件。"),
            "已输入两行。手动保存、自动保存及恢复副本均未独立核实。"
        );
        assert_eq!(
            execution_reply("打开文稿", "已到达文稿，未改动文件。"),
            "已到达文稿。文件改动和保存状态未独立核实。"
        );
        assert_eq!(execution_reply("打开文稿", "已到达文稿。"), "已到达文稿。");
        assert!(Target::Verbatim("甲".into())
            .summary()
            .contains("恢复副本未核实"));
        let named="读取上述第一段，在已打开空白 TextEdit“未命名2”写两行：页面标题及该段两条事实的中文概括；禁止编辑其他文稿、手动保存、登录/下载。";
        assert_eq!(
            Target::parse(named),
            Some(Target::Transfer("未命名2".into()))
        );
        for unchanged in [
            "已在不同目录保存。",
            "修改失败，请检查权限。",
            "未知原因，保存失败。",
            "未命名2 的修改已显示。",
        ] {
            assert_eq!(execution_reply("查看状态", unchanged), unchanged);
        }
        for claim in [
            "未进行任何修改",
            "没有改动",
            "没有做任何修改",
            "未被修改",
            "无任何修改",
            "没有手动保存",
            "未保存",
            "没有保存",
            "不会被修改",
        ] {
            assert_eq!(
                execution_reply("查看状态", claim),
                "文件改动和保存状态未独立核实。",
                "{claim}"
            );
        }
    }
}
