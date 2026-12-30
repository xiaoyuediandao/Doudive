//! Scope navigation and persistence claims to the available evidence.
use super::{compact, no_save, AgentAction};

// Only attach a negation to a nearby predicate. In particular, neither
// “未命名2” nor “不同” negates a later report such as “保存失败”.
fn negated(mut prefix: &str) -> bool {
    for _ in 0..=3 {
        if [
            "不",
            "未",
            "没",
            "无",
            "从未",
            "没有",
            "不会",
            "不曾",
            "不涉及",
            "未曾",
        ]
        .iter()
        .any(|p| prefix.ends_with(p))
        {
            return true;
        }
        let Some(rest) = [
            "手动", "自动", "任何", "发生", "进行", "执行", "直接", "主动", "被", "额外", "实际",
            "过", "做出", "做", "产生", "作", "有",
        ]
        .iter()
        .find_map(|p| prefix.strip_suffix(p)) else {
            return false;
        };
        prefix = rest;
    }
    false
}

pub(crate) const SITE_CHECKED: &str = "Done · 已核对站点";

/// Only a new-tab request with a single literal address. Never save or
/// forward the URL as a status label.
pub(crate) fn tab_destination(goal: &str) -> Option<url::Url> {
    if !["新标签", "新选项卡", "新建标签", "新建选项卡"]
        .iter()
        .any(|p| goal.contains(p))
    {
        return None;
    }
    let mut parts = goal.match_indices("https://");
    let (at, _) = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let name = goal[at..]
        .split(|c: char| c.is_whitespace() || "，。；”」".contains(c))
        .next()?;
    url::Url::parse(name)
        .ok()
        .filter(|url| url.has_host() && url.username().is_empty() && url.password().is_none())
}

fn only_tab_navigation(goal: &str) -> bool {
    if tab_destination(goal).is_none() {
        return false;
    }
    let Some((before, address)) = goal.split_once("https://") else {
        return false;
    };
    let prefix = compact(before);
    if !matches!(
        prefix.as_str(),
        "新标签打开"
            | "在新标签打开"
            | "在新标签页打开"
            | "在safari新标签打开"
            | "safari新标签打开"
            | "在safari新标签页打开"
            | "在safari的新标签页打开"
            | "在safari新建标签页打开"
    ) {
        return false;
    }
    let tail = address
        .trim()
        .split_once(|c: char| c.is_whitespace() || "，。；”」".contains(c))
        .map_or("", |(_, s)| s);
    compact(tail)
        .split(['。', '，', ',', '、', '；', ';'])
        .all(|s| {
            matches!(
                s,
                "" | "不登录/下载"
                    | "不登录或下载"
                    | "不登录"
                    | "不下载"
                    | "不改文稿"
                    | "不要修改文稿"
                    | "不修改文稿"
            )
        })
}

/// A single literal Safari request cannot license a different browser,
/// typing in another app, a substituted address, or a second open. Keep
/// the URL in the user's original goal, not in logs, labels or receipts.
pub(crate) fn safari_order(goal: &str) -> bool {
    goal.split_once("https://")
        .is_some_and(|(prefix, _)| prefix.to_ascii_lowercase().contains("safari"))
        && only_tab_navigation(goal)
}

pub(crate) fn safari_action(goal: &str, action: &AgentAction) -> bool {
    let AgentAction::OpenUrl {
        url,
        browser: Some(browser),
    } = action
    else {
        return false;
    };
    if !browser.trim().eq_ignore_ascii_case("safari") {
        return false;
    }
    tab_destination(goal).is_some_and(|requested| {
        doudive_macos_sys::input::validate_url(url).ok() == Some(requested)
    })
}

pub(crate) fn receipt(label: &str, goal: &str, summary: &str) -> String {
    let problem = [
        "未能",
        "错误",
        "无法",
        "失败",
        "尚未",
        "不能确定",
        "未找到",
        "不确定",
        "可能",
        "受阻",
        "未核实",
        "异常",
        "风险",
        "需确认",
        "登录",
        "下载",
        "保存",
        "弹出",
        "授权",
        "受限",
        "权限",
        "等候",
        "中断",
        "取消",
        "超时",
        "但",
        "注意",
        "提醒",
        "警告",
    ]
    .iter()
    .any(|k| summary.contains(k));
    if label == SITE_CHECKED && !problem && only_tab_navigation(goal) {
        return "已核对网站来源。完整地址、标签页隔离和后台改动未独立核实。".into();
    }
    let result = execution_reply(goal, summary);
    // Display-only scrolling should leave the paragraph itself readable.
    // Preserve actual answers, requested summaries and failure details.
    if !problem
        && goal.contains("完整显示")
        && (goal.contains("第一段") || goal.contains("首段"))
        && ![
            "解释",
            "说明",
            "复述",
            "翻译",
            "总结",
            "概括",
            "摘录",
            "列出",
            "告诉我",
            "写入",
            "抄录",
        ]
        .iter()
        .any(|k| goal.contains(k))
        && !result.contains("未独立核实")
        && result.starts_with('已')
    {
        if let Some(line) = result
            .split_inclusive(['。', '\n'])
            .next()
            .filter(|s| s.chars().count() <= 54)
        {
            return line.trim().to_owned();
        }
    }
    result
}

/// A tool receipt does not establish a negative about every file, drafts
/// or recovery copies. Only filter execution summaries, never document
/// content, a quoted payload being typed, or an informational answer.
pub(crate) fn execution_reply(goal: &str, summary: &str) -> String {
    let denied = no_save(goal);
    let mut uncertain = false;
    let mut text = String::new();
    for clause in summary.split_inclusive(['。', '！', '\n', '，', '；', ',', ';']) {
        let s = compact(clause);
        let claim = [
            "改动",
            "修改",
            "更改",
            "变更",
            "删除",
            "保存",
            "存储",
            "存盘",
            "持久化",
            "写盘",
            "写入磁盘",
            "动过",
            "恢复副本",
            "被改",
        ]
        .iter()
        .any(|verb| s.match_indices(verb).any(|(idx, _)| negated(&s[..idx])));
        let english = [
            "notsaved",
            "notmodified",
            "nochangesto",
            "nofileswere",
            "didnotsave",
            "withoutmodifying",
            "withoutsaving",
            "didnotmodify",
        ]
        .iter()
        .any(|p| s.contains(p));
        let possible_save = denied && ["保存", "存盘", "持久化"].iter().any(|p| s.contains(p));
        if claim || english {
            uncertain = true;
        } else if possible_save
            && ![
                "错误",
                "失败",
                "没有权限",
                "无法",
                "未核实",
                "尚不确定",
                "可能",
            ]
            .iter()
            .any(|p| s.contains(p))
        {
            uncertain = true;
            if [
                "已保存",
                "已手动保存",
                "执行了保存",
                "已经保存",
                "保存成功",
                "已存盘",
            ]
            .iter()
            .any(|p| s.contains(p))
            {
                text.push_str("回复中出现与要求冲突的保存提示，请核对文稿。");
            }
        } else {
            text.push_str(clause);
        }
    }
    if !uncertain {
        return summary.trim().to_owned();
    }
    let first = text
        .trim()
        .trim_end_matches(['，', '；', ',', ';', '。', '！'])
        .trim_end();
    let suffix = if denied {
        "手动保存、自动保存及恢复副本均未独立核实。"
    } else {
        "文件改动和保存状态未独立核实。"
    };
    if first.is_empty() {
        suffix.to_owned()
    } else {
        format!("{first}。{suffix}")
    }
}
