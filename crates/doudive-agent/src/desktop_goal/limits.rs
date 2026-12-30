//! Explicit restrictions follow amendments and are checked before dispatch.
use super::{compact, normalize_macos_hotkey, AgentAction};

pub(crate) fn no_save(s: &str) -> bool {
    let s = compact(s);
    if s.split(['。', '；', ';', '！', '?', '？']).any(|c| {
        c.split_once("禁止").is_some_and(|(_, list)| {
            list.split(['、', '，', ',', '/'])
                .any(|piece| matches!(piece, "手动保存" | "保存" | "存盘"))
        })
    }) {
        return true;
    }
    [
        "别存",
        "不要保存",
        "先别保存",
        "不要手动保存",
        "禁止保存",
        "禁止手动保存",
        "不保存",
        "不手动保存",
        "不要存盘",
        "不存盘",
        "不允许保存",
        "donotsave",
        "don'tsave",
        "withoutsaving",
    ]
    .iter()
    .any(|k| s.contains(k))
}

// These are negative constraints, never capabilities. Recognize only
// explicit instructions. Persist them in the ledger across amendments so
// shorter later corrections cannot silently drop a prohibition.
pub(super) const STAY_IN_TAB: &str = "禁止新开标签或窗口";
pub(super) const NO_LOGIN: &str = "禁止登录";
pub(super) const NO_DOWNLOAD: &str = "禁止下载";

pub(crate) fn browser_limits(goal: &str, out: &mut Vec<String>) {
    let s = compact(goal);
    let held = |verb: &str| {
        s.split(['，', ',', '；', ';', '。']).any(|clause| {
            ["禁止", "不要", "不允许", "不得", "不能", "别", "不"]
                .iter()
                .any(|p| {
                    clause.rsplit_once(p).is_some_and(|(_, after)| {
                        after
                            .split(['、', '/', '或', '和'])
                            .any(|part| part.starts_with(verb))
                    })
                })
        })
    };
    if [
        "新开页",
        "新开标签",
        "开新标签",
        "新建标签",
        "新建窗口",
        "新开窗口",
        "另开",
        "打开新标签",
        "新开网页",
    ]
    .iter()
    .any(|v| held(v))
    {
        out.push(STAY_IN_TAB.into());
    }
    if held("登录") || held("登陆") || s.contains("donotlogin") {
        out.push(NO_LOGIN.into());
    }
    if held("下载") || s.contains("donotdownload") {
        out.push(NO_DOWNLOAD.into());
    }
}

fn is_save_control(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    ["保存", "存储", "存盘", "另存", "save", "导出", "export"]
        .iter()
        .any(|v| lower.contains(v))
}

pub(crate) fn blocked_control(rules: &[String], label: &str) -> Option<&'static str> {
    let s = compact(label);
    for rule in rules {
        match rule.as_str() {
            NO_LOGIN
                if ["登录", "登陆", "signin", "login", "使用账号登录"]
                    .iter()
                    .any(|v| s.contains(v)) =>
            {
                return Some(NO_LOGIN)
            }
            NO_DOWNLOAD if s.contains("下载") || s.contains("download") => {
                return Some(NO_DOWNLOAD)
            }
            STAY_IN_TAB
                if [
                    "新标签",
                    "新建标签",
                    "新窗口",
                    "新建窗口",
                    "新选项卡",
                    "newtab",
                    "newwindow",
                ]
                .iter()
                .any(|v| s.contains(v)) =>
            {
                return Some(STAY_IN_TAB)
            }
            "禁止保存/写入磁盘" | "禁止手动保存" if is_save_control(label) => {
                return Some("用户禁止手动保存，未执行")
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn blocked_action(
    rules: &[String],
    action: &AgentAction,
    bundle: Option<&str>,
) -> Option<&'static str> {
    use AgentAction::*;
    if rules.is_empty() {
        return None;
    }
    let held = |rule: &str| rules.iter().any(|p| p == rule);
    if (held("禁止保存/写入磁盘") || held("禁止手动保存")) && manual_save(action, bundle)
    {
        return Some("用户禁止手动保存，未执行");
    }
    let new_page = |keys: &str| {
        let normalized = normalize_macos_hotkey(keys, bundle);
        normalized
            .split_whitespace()
            .any(|p| matches!(p, "cmd" | "command" | "ctrl" | "control" | "meta"))
            && normalized
                .split_whitespace()
                .any(|p| matches!(p, "n" | "t"))
    };
    if held(STAY_IN_TAB)
        && match action {
            OpenUrl { .. } => true,
            Hotkey { keys, .. } | KeyHold { keys, .. } => new_page(keys),
            KeySequence { keys, .. } => keys.iter().any(|k| new_page(k)),
            ModifierClick { modifiers, .. } => modifiers.iter().any(|m| {
                matches!(
                    m.to_ascii_lowercase().as_str(),
                    "cmd" | "command" | "shift" | "⌘" | "⇧"
                )
            }),
            _ => false,
        }
    {
        return Some(STAY_IN_TAB);
    }
    match action {
        OpenUrl { url, .. } => url::Url::parse(url)
            .ok()
            .and_then(|u| blocked_control(rules, u.path())),
        MenuClick { path } => blocked_control(rules, path),
        Click { target, .. }
        | AxPress { target, .. }
        | DoubleClick { target, .. }
        | ModifierClick { target, .. }
        | LongPress { target, .. } => blocked_control(rules, target),
        _ => None,
    }
}

fn manual_save(action: &AgentAction, bundle: Option<&str>) -> bool {
    let shortcut = |s: &str| {
        let key = normalize_macos_hotkey(s, bundle);
        let cmd = key
            .split_whitespace()
            .any(|p| matches!(p, "cmd" | "command" | "meta" | "super"));
        cmd && key.split_whitespace().any(|p| p == "s")
    };
    match action {
        AgentAction::KeySequence { keys, .. } => keys.iter().any(|k| shortcut(k)),
        AgentAction::KeyHold { keys, .. } | AgentAction::Hotkey { keys, .. } => shortcut(keys),
        AgentAction::WordDocEdit { .. }
        | AgentAction::WebExcel { .. }
        | AgentAction::JdExcel { .. } => true,
        _ => false,
    }
}
