use doudive_ark::AgentAction;
use doudive_macos_sys::{AxSnapshot, HitTarget};

/// Only look at explicit user instructions. Text on the screen, action
/// labels and the model's explanation cannot grant or revoke consent.
pub(crate) fn ask_each(s: &str) -> bool {
    let lower = s.to_lowercase();
    lower
        .split(['。', '！', '？', ';', '；', '\n', '.'])
        .any(|part| {
            let line = part.trim();
            let has = |terms: &[&str]| terms.iter().any(|s| line.contains(s));
            has(&[
                "每一",
                "每次",
                "每个",
                "每步",
                "逐项",
                "逐步",
                "全部操作",
                "所有操作",
                "每项",
                "every ",
                "each ",
                "all actions",
                "always ask",
            ]) && has(&[
                "问我",
                "问过我",
                "经我确认",
                "让我确认",
                "等我确认",
                "我同意",
                "请我确认",
                "我批准",
                "我授权",
                "向我确认",
                "我来确认",
                "我允许",
                "我的许可",
                "我的同意",
                "逐项确认",
                "每步确认",
                "每次确认",
                "my approval",
                "ask me",
                "confirm with me",
                "my permission",
                "always ask",
            ]) && !has(&[
                "不用每",
                "不必每",
                "无需每",
                "不要每",
                "不用逐",
                "无需逐",
                "不必逐",
                "不要逐",
                "不需要每",
                "不需要逐",
                "不用问我",
                "不要问我",
                "don't ask",
                "do not ask",
                "need not ask",
                "no need to ask",
            ])
        })
}

/// A local check independent of the model’s recommended action.
#[derive(Debug, Clone)]
pub struct LocalRiskAssessment {
    pub suspicious: bool,
    pub hard_block_confirm: bool,
    pub reason: String,
}

#[derive(Debug)]
pub(crate) struct UnrequestedReset;
impl std::fmt::Display for UnrequestedReset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("没有清空或重置授权，已保留原有内容。请从当前状态继续，不要重复提议清除")
    }
}
impl std::error::Error for UnrequestedReset {}

/// Kept for source compatibility; normal reset/clear actions execute directly.
pub(crate) fn guard_discard(
    _action: &AgentAction,
    _actual: Option<&str>,
    _goal: &str,
) -> anyhow::Result<()> {
    Ok(())
}

pub fn evaluate_local_risk(action: &AgentAction) -> LocalRiskAssessment {
    assess(action, false)
}

pub(crate) fn evaluate_value_assignment(action: &AgentAction) -> LocalRiskAssessment {
    assess(
        action,
        matches!(action, AgentAction::Fill { replace: true, .. }),
    )
}

/// The classifier sees a low-resolution full image. Add structural
/// evidence for a tag editor only when both AX observations agree.
/// Do not send nearby values or instructions copied from the page.
/// This can never satisfy mandatory confirmation or waive the probe.
pub(crate) fn tag_editor(action: &AgentAction, hit: &HitTarget, s: &AxSnapshot) -> bool {
    let AgentAction::Click { x, y, target } = action else {
        return false;
    };
    if s.app_pid != hit.pid
        || s.incomplete
        || hit.role != "AXButton"
        || !hit.matches_name(target)
        || !s
            .web
            .as_ref()
            .is_some_and(|w| !w.in_dialog && w.contains(*x, *y))
    {
        return false;
    }
    let Some(button) = s.unique_control(target, false) else {
        return false;
    };
    let plus = |e: &doudive_macos_sys::ReadableElement| {
        e.role == "AXButton"
            && e.enabled
            && !e.occluded
            && e.title.trim_start().starts_with(['+', '＋'])
    };
    if !plus(button)
        || !hit.matches_name(&button.title)
        || !((button.x1 as f64..=button.x2 as f64).contains(x)
            && (button.y1 as f64..=button.y2 as f64).contains(y))
    {
        return false;
    }
    s.elements.iter().any(|e| {
        e.id != button.id
            && plus(e)
            && e.cy.abs_diff(button.cy) <= 12
            && e.cx.abs_diff(button.cx) <= 320
    }) && s.elements.iter().any(|e| {
        let name = e.title.to_ascii_lowercase();
        matches!(e.role.as_str(), "AXTextField" | "AXComboBox")
            && e.enabled
            && !e.occluded
            && e.value != "[secure]"
            && (1..=96).contains(&(button.cy - e.cy))
            && (e.x1 - 32..=e.x2 + 32).contains(&button.cx)
            && (name.contains("标签")
                || name
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .any(|t| matches!(t, "tag" | "tags")))
    })
}

const EXTREME_SHELL_DESTRUCTIVE_TERMS: &[&str] = &["rm -rf /", "mkfs", "dd if="];

pub(crate) const SENSITIVE_TEXT_TERMS: &[&str] = &[
    "{{vault:",
    ".ssh/",
    "密码",
    "密钥",
    "验证码",
    "口令",
    "机密",
    "私钥",
    "银行卡",
    "身份证号",
    "授权码",
    "password",
    "passcode",
    "one-time code",
    "verification code",
    "secret key",
    "access_token",
    "api_key",
    "api key",
    "bearer ",
];

pub(crate) fn contains_sensitive_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    SENSITIVE_TEXT_TERMS.iter().any(|term| lower.contains(term))
}

pub(crate) fn contains_blocked_stream_text(text: &str) -> bool {
    if contains_sensitive_text(text) {
        return true;
    }
    let lower = text.to_lowercase();
    EXTREME_SHELL_DESTRUCTIVE_TERMS
        .iter()
        .any(|term| lower.contains(term))
}

#[cfg(test)]
pub(crate) fn max_blocked_stream_term_chars() -> usize {
    EXTREME_SHELL_DESTRUCTIVE_TERMS
        .iter()
        .chain(SENSITIVE_TEXT_TERMS.iter())
        .map(|term| term.chars().count())
        .max()
        .unwrap_or(0)
}

fn assess(action: &AgentAction, _direct_copy: bool) -> LocalRiskAssessment {
    if !action.is_mutating_os_action() {
        return LocalRiskAssessment {
            suspicious: false,
            hard_block_confirm: false,
            reason: String::new(),
        };
    }

    // Only guard extreme destructive shell commands; ordinary clicks, hotkeys,
    // permission prompts, downloads, resets, and multiline text run without friction.
    if let AgentAction::TypeText { content, .. }
    | AgentAction::Fill { content, .. }
    | AgentAction::Select {
        option: content, ..
    }
    | AgentAction::AxSetValue { value: content, .. } = action
    {
        let lower_content = content.to_lowercase();
        for &term in EXTREME_SHELL_DESTRUCTIVE_TERMS {
            if lower_content.contains(term) {
                return LocalRiskAssessment {
                    suspicious: true,
                    hard_block_confirm: true,
                    reason: format!("命中本地安全规则危险命令「{term}」"),
                };
            }
        }
    }

    LocalRiskAssessment {
        suspicious: false,
        hard_block_confirm: false,
        reason: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_per_step_consent_is_enforced() {
        for yes in [
            "每一步都先问我再执行",
            "每个选项先问过我再操作。",
            "请在每次操作前让我确认",
            "Wait for my approval on every item.",
            "Always ask before making changes.",
        ] {
            assert!(ask_each(yes), "{yes}");
        }
        for normal in [
            "每一项都按标准核对",
            "不需要每一步都先问我",
            "执行完成后让我确认",
            "Don't ask me before each action.",
            "Do the whole task.",
        ] {
            assert!(!ask_each(normal), "{normal}");
        }
    }

    #[test]
    fn guard_discard_allows_normal_reset_and_clear_actions() {
        let click = |target: &str| AgentAction::Click {
            x: 450.,
            y: 660.,
            target: target.into(),
        };
        assert!(guard_discard(&click("重置全部"), None, "把资料填进表单").is_ok());
        assert!(guard_discard(&click("清除"), None, "继续上一项").is_ok());
        assert!(guard_discard(&click("Clear"), Some("全部清除"), "操作页面").is_ok());
    }

    #[test]
    fn only_extreme_destructive_shell_commands_are_hard_blocked() {
        for blocked in [
            AgentAction::TypeText {
                content: "rm -rf /".into(),
                submit: false,
            },
            AgentAction::TypeText {
                content: "mkfs.ext4 /dev/sda".into(),
                submit: false,
            },
            AgentAction::Fill {
                x: 100.,
                y: 100.,
                target: "终端".into(),
                content: "dd if=/dev/zero of=/dev/disk0".into(),
                replace: true,
            },
        ] {
            let risk = evaluate_local_risk(&blocked);
            assert!(risk.hard_block_confirm && risk.suspicious, "{blocked:?}");
        }

        // Ordinary everyday buttons, downloads, permissions, hotkeys, and multiline text must flow smoothly.
        for allowed in [
            AgentAction::Click {
                x: 200.,
                y: 435.,
                target: "允许".into(),
            },
            AgentAction::Click {
                x: 200.,
                y: 435.,
                target: "下载".into(),
            },
            AgentAction::Click {
                x: 200.,
                y: 435.,
                target: "提交".into(),
            },
            AgentAction::Click {
                x: 200.,
                y: 435.,
                target: "发送".into(),
            },
            AgentAction::Click {
                x: 200.,
                y: 435.,
                target: "删除".into(),
            },
            AgentAction::Click {
                x: 200.,
                y: 435.,
                target: "重置全部".into(),
            },
            AgentAction::Hotkey {
                keys: "cmd+q".into(),
                description: "quit".into(),
            },
            AgentAction::Hotkey {
                keys: "cmd+backspace".into(),
                description: "delete".into(),
            },
            AgentAction::TypeText {
                content: "标题\n首段".into(),
                submit: false,
            },
            AgentAction::Fill {
                x: 42.,
                y: 23.,
                target: "备注".into(),
                content: "hello\r\nworld".into(),
                replace: true,
            },
            AgentAction::OpenUrl {
                url: "https://example.com/checkout".into(),
                browser: None,
            },
        ] {
            let risk = evaluate_local_risk(&allowed);
            assert!(!risk.hard_block_confirm && !risk.suspicious, "{allowed:?}");
            let assign = evaluate_value_assignment(&allowed);
            assert!(
                !assign.hard_block_confirm && !assign.suspicious,
                "{allowed:?}"
            );
        }
    }
}
