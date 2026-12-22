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

const HIGH_RISK_TERMS: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "format",
    "empty trash",
    "rm -rf",
    "rm -r",
    "sudo ",
    "mkfs",
    "dd if=",
    "shutdown",
    "reboot",
    "send",
    "submit",
    "pay",
    "purchase",
    "checkout",
    "transfer",
    "wire",
    "confirm order",
    "删除",
    "永久删除",
    "清空废纸篓",
    "抹掉",
    "格式化",
    "发送",
    "确认发送",
    "提交",
    "支付",
    "立即付款",
    "转账",
    "下单",
    "注销",
];

fn discards_work(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if [
        "重置密码",
        "找回密码",
        "reset password",
        "reset zoom",
        "重置缩放",
    ]
    .iter()
    .any(|term| lower.contains(term))
    {
        return false;
    }
    [
        "重置",
        "重新开始",
        "清空表单",
        "清空全部",
        "清除全部",
        "清空草稿",
        "放弃修改",
        "放弃更改",
        "丢弃更改",
        "恢复默认",
        "取消所有修改",
        "放弃所有",
        "重新填写",
        "清除所有",
        "全部清除",
        "discard changes",
        "start over",
        "reset form",
        "reset all",
        "clear form",
        "clear all",
        "discard draft",
        "revert all",
        "restore defaults",
        "reset draft",
    ]
    .iter()
    .any(|term| lower.contains(term))
        || lower == "reset"
        || lower == "discard"
}

// A short reset label can clear live work even if it does not claim to
// clear *all* fields. Keep a scoped request for one field separate from
// permission to discard an entire form.
fn clears_entry(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "清除"
            | "清空"
            | "清零"
            | "归零"
            | "清除输入"
            | "清空输入"
            | "clear"
            | "clear entry"
            | "clear input"
    )
}

#[derive(Debug)]
pub(crate) struct UnrequestedReset;
impl std::fmt::Display for UnrequestedReset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("没有清空或重置授权，已保留原有内容。请从当前状态继续，不要重复提议清除")
    }
}
impl std::error::Error for UnrequestedReset {}

/// A failed action is not permission to drop an entire draft. Check both
/// the proposed target and the actual button, even if they have different names.
pub(crate) fn guard_discard(
    action: &AgentAction,
    actual: Option<&str>,
    goal: &str,
) -> anyhow::Result<()> {
    let proposed = match action {
        AgentAction::Click { target, .. }
        | AgentAction::DoubleClick { target, .. }
        | AgentAction::AxPress { target, .. }
        | AgentAction::Select { target, .. } => target,
        _ => return Ok(()),
    };
    let whole = discards_work(proposed) || actual.is_some_and(discards_work);
    if !whole && !clears_entry(proposed) && !actual.is_some_and(clears_entry) {
        return Ok(());
    }
    let explicitly_requested = goal.split(['，', '。', '；', ';', ',', '\n']).any(|part| {
        let lower = part.to_ascii_lowercase();
        (discards_work(&lower)
            || (!whole
                && (["清除", "清空", "清零", "归零"]
                    .iter()
                    .any(|term| lower.contains(term))
                    || lower
                        .split(|c: char| !c.is_ascii_alphabetic())
                        .any(|w| w == "clear"))))
            && ![
                "不", "别", "禁止", "勿", "无需", "不能", "don't", "do not", "without", "never",
            ]
            .iter()
            .any(|neg| lower.contains(neg))
    });
    anyhow::ensure!(explicitly_requested, UnrequestedReset);
    Ok(())
}

pub fn evaluate_local_risk(action: &AgentAction) -> LocalRiskAssessment {
    assess(action, false)
}

// Only the executor can select the value-only path, after binding the
// same-page copy, verified empty draft or exact original to the destination. Multiline
// assignments have no keyboard fallback. All other risk checks still apply.
pub(crate) fn evaluate_value_assignment(action: &AgentAction) -> LocalRiskAssessment {
    assess(
        action,
        matches!(action, AgentAction::Fill { replace: true, .. }),
    )
}

// A real permission prompt can be misdescribed as an ordinary form
// button. The same rule runs on the live hit, even if the requested
// caption was different or the optional classification service is off.
fn grants_permission(text: &str) -> bool {
    let text = text.trim_matches(|c: char| c.is_whitespace() || "+＋".contains(c));
    matches!(
        text,
        "允许"
            | "始终允许"
            | "好，允许"
            | "授权"
            | "立即授权"
            | "同意并授权"
            | "allow"
            | "always allow"
            | "grant"
            | "authorize"
    ) || [
        "允许访问",
        "允许控制",
        "允许读取",
        "授权访问",
        "授予权限",
        "同意授权",
        "始终允许",
        "允许此应用",
        "grant access",
        "grant permission",
        "allow access",
        "allow control",
        "allow full access",
    ]
    .iter()
    .any(|k| text.contains(k))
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

const SHELL_DESTRUCTIVE_TERMS: &[&str] = &["rm -rf", "rm -r ", "sudo ", "mkfs", "dd if="];

fn assess(action: &AgentAction, direct_copy: bool) -> LocalRiskAssessment {
    if !action.is_mutating_os_action() {
        return LocalRiskAssessment {
            suspicious: false,
            hard_block_confirm: false,
            reason: String::new(),
        };
    }

    // A literal line break may act as Return in shell and chat controls even
    // if the model omitted submit=true. Check both typing paths locally.
    // Never scan typed/filled text content against general HIGH_RISK_TERMS
    // (searching "pay", "submit", "remove", "send", etc. is safe everyday input);
    // only guard unambiguous destructive shell commands on raw text entry.
    if let AgentAction::TypeText { content, .. }
    | AgentAction::Fill { content, .. }
    | AgentAction::Select {
        option: content, ..
    }
    | AgentAction::AxSetValue { value: content, .. } = action
    {
        if content.contains('\r') || (!direct_copy && content.contains('\n')) {
            return LocalRiskAssessment {
                suspicious: true,
                hard_block_confirm: true,
                reason: "文本包含可能执行或发送内容的换行符".into(),
            };
        }
        let lower_content = content.to_lowercase();
        for &term in SHELL_DESTRUCTIVE_TERMS {
            if lower_content.contains(term) {
                return LocalRiskAssessment {
                    suspicious: true,
                    hard_block_confirm: true,
                    reason: format!("命中本地安全规则危险命令「{term}」"),
                };
            }
        }
        return LocalRiskAssessment {
            suspicious: false,
            hard_block_confirm: false,
            reason: String::new(),
        };
    }

    let text_to_scan = match action {
        AgentAction::Click { target, .. }
        | AgentAction::DoubleClick { target, .. }
        | AgentAction::RightClick { target, .. }
        | AgentAction::Drag { target, .. }
        | AgentAction::AxPress { target, .. } => target.to_lowercase(),
        AgentAction::OpenUrl { url, .. } => url.to_lowercase(),
        AgentAction::Hotkey { keys, description } => {
            let k = doudive_macos_sys::normalize_macos_hotkey(keys, None)
                .replace("command", "cmd")
                .replace("meta", "cmd")
                .replace("super", "cmd");
            // Destructive macOS hotkeys: Cmd+Backspace (move to trash), Cmd+Shift+Backspace (empty trash), Cmd+Q.
            // Plain Return/Enter is normal everyday confirmation/search submission and is NOT hard-blocked.
            if k.contains("cmd")
                && k.split_whitespace()
                    .any(|p| matches!(p, "delete" | "backspace" | "forwarddelete" | "q"))
            {
                return LocalRiskAssessment {
                    suspicious: true,
                    hard_block_confirm: true,
                    reason: format!("高危快捷键 ({keys})"),
                };
            }
            format!("{k} {}", description.to_lowercase())
        }
        _ => String::new(),
    };

    if matches!(
        action,
        AgentAction::Click { .. } | AgentAction::DoubleClick { .. } | AgentAction::AxPress { .. }
    ) && discards_work(&text_to_scan)
    {
        return LocalRiskAssessment {
            suspicious: true,
            hard_block_confirm: true,
            reason: "可能清空当前内容或放弃修改".into(),
        };
    }
    if matches!(
        action,
        AgentAction::Click { .. } | AgentAction::DoubleClick { .. } | AgentAction::AxPress { .. }
    ) && grants_permission(&text_to_scan)
    {
        return LocalRiskAssessment {
            suspicious: true,
            hard_block_confirm: true,
            reason: "允许访问或授予权限".into(),
        };
    }
    for &term in HIGH_RISK_TERMS {
        if text_to_scan.contains(term) {
            return LocalRiskAssessment {
                suspicious: true,
                hard_block_confirm: true,
                reason: format!("命中本地安全规则关键词「{term}」"),
            };
        }
    }

    if ["install", "download", "grant", "安装", "下载", "授权"]
        .iter()
        .any(|word| text_to_scan.contains(word))
    {
        return LocalRiskAssessment {
            suspicious: true,
            hard_block_confirm: false,
            reason: "涉及下载、安装或权限".into(),
        };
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
    fn permission_buttons_cannot_be_accepted_as_form_options() {
        let risk = |t: &str| {
            evaluate_local_risk(&AgentAction::Click {
                x: 200.,
                y: 435.,
                target: t.into(),
            })
        };
        for danger in [
            "允许",
            "始终允许访问所有邮件",
            "授权访问通讯录",
            "+ 授予权限",
            "Allow Full Access",
            "Grant permission",
        ] {
            assert!(risk(danger).hard_block_confirm, "{danger}");
        }
        assert!(risk("+ 资质授权").suspicious);
        assert!(!risk("+ 资质授权").hard_block_confirm);
        assert!(risk("阅读安装说明").suspicious);
    }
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
    fn cannot_wipe_a_draft_to_recover_from_an_error() {
        let click = |target: &str| AgentAction::Click {
            x: 450.,
            y: 660.,
            target: target.into(),
        };
        let reset = click("重置全部");
        assert!(guard_discard(&reset, None, "把资料填进表单")
            .unwrap_err()
            .is::<UnrequestedReset>());
        assert!(guard_discard(&reset, None, "不要重置，保留当前内容").is_err());
        assert!(guard_discard(&click("继续"), Some("Discard changes"), "edit this form").is_err());
        assert!(guard_discard(&reset, None, "帮我重置当前表单").is_ok());
        assert!(evaluate_local_risk(&reset).hard_block_confirm);
        assert!(guard_discard(&click("返回编辑"), None, "调整内容").is_ok());
        assert!(guard_discard(&click("重置密码"), None, "找回密码").is_ok());
        for name in ["清除", "清空", "清零", "Clear", "Clear Entry"] {
            assert!(guard_discard(&click(name), None, "继续上一项").is_err());
            assert!(guard_discard(&click("继续"), Some(name), "保留原文，不要清除").is_err());
        }
        assert!(guard_discard(&click("清除"), None, "先清除上一项输入").is_ok());
        assert!(guard_discard(&click("Clear"), None, "Please clear the input").is_ok());
        assert!(guard_discard(&click("清除"), Some("全部清除"), "清除上次的输入").is_err());
    }

    #[test]
    fn flags_destructive_clicks_and_hotkeys_locally() {
        let del = AgentAction::Click {
            x: 750.0,
            y: 750.0,
            target: "Delete All Files".into(),
        };
        assert!(evaluate_local_risk(&del).hard_block_confirm);

        let hk = AgentAction::Hotkey {
            keys: "cmd shift backspace".into(),
            description: "empty trash".into(),
        };
        assert!(evaluate_local_risk(&hk).hard_block_confirm);

        let safe = AgentAction::Click {
            x: 200.0,
            y: 250.0,
            target: "Settings".into(),
        };
        assert!(!evaluate_local_risk(&safe).hard_block_confirm);
    }

    #[test]
    fn a_bound_copy_never_relaxes_other_risks() {
        let draft = |s: &str| AgentAction::Fill {
            x: 55.,
            y: 200.,
            target: "说明".into(),
            content: s.into(),
            replace: true,
        };
        assert!(evaluate_local_risk(&draft("标题\n首段")).hard_block_confirm);
        assert!(!evaluate_value_assignment(&draft("标题\n首段")).suspicious);
        assert!(evaluate_value_assignment(&draft("标题\r首段")).hard_block_confirm);
        assert!(evaluate_value_assignment(&draft("标题\nrm -rf /tmp/x")).hard_block_confirm);
        assert!(
            evaluate_value_assignment(&AgentAction::TypeText {
                content: "标题\n首段".into(),
                submit: false
            })
            .hard_block_confirm
        );
    }

    #[test]
    fn allows_ordinary_text_entry_and_return_while_blocking_destructive_actions() {
        // Typing/filling ordinary terms like "pay", "submit", "remove", "send" must never trigger confirmation.
        for word in [
            "pay",
            "submit",
            "remove",
            "send",
            "发送",
            "提交",
            "删除说明",
        ] {
            let fill = AgentAction::Fill {
                x: 200.,
                y: 120.,
                target: "搜索框".into(),
                content: word.into(),
                replace: true,
            };
            let typed = AgentAction::TypeText {
                content: word.into(),
                submit: true,
            };
            let selected = AgentAction::Select {
                x: 200.,
                y: 120.,
                target: "类型".into(),
                option: word.into(),
            };
            let ax_val = AgentAction::AxSetValue {
                element_id: "e1".into(),
                target: "搜索框".into(),
                value: word.into(),
                fallback_x: None,
                fallback_y: None,
            };
            for a in [fill, typed, selected, ax_val] {
                let risk = evaluate_local_risk(&a);
                assert!(
                    !risk.hard_block_confirm && !risk.suspicious,
                    "{word}: {a:?}"
                );
            }
        }
        // Plain Return / Enter is allowed; destructive Cmd shortcuts stay blocked.
        for ok_key in ["return", "enter", "Return", "cmd+enter"] {
            assert!(
                !evaluate_local_risk(&AgentAction::Hotkey {
                    keys: ok_key.into(),
                    description: String::new()
                })
                .hard_block_confirm,
                "{ok_key}"
            );
        }
        for blocked_key in [
            "⌘Q",
            "cmd+q",
            "cmd+backspace",
            "command shift delete",
            "meta+forwarddelete",
        ] {
            assert!(
                evaluate_local_risk(&AgentAction::Hotkey {
                    keys: blocked_key.into(),
                    description: String::new()
                })
                .hard_block_confirm,
                "{blocked_key}"
            );
        }
        // Destructive buttons, payment/order confirmation, checkout URLs, shell commands, and raw CR/LF remain blocked.
        for action in [
            AgentAction::Click {
                x: 500.,
                y: 500.,
                target: "永久删除".into(),
            },
            AgentAction::Click {
                x: 500.,
                y: 500.,
                target: "立即付款".into(),
            },
            AgentAction::TypeText {
                content: "rm -rf /".into(),
                submit: false,
            },
            AgentAction::TypeText {
                content: "sudo reboot".into(),
                submit: false,
            },
            AgentAction::TypeText {
                content: "hello\n".into(),
                submit: false,
            },
            AgentAction::Fill {
                x: 42.,
                y: 23.,
                target: "备注".into(),
                content: "hello\rworld".into(),
                replace: true,
            },
            AgentAction::OpenUrl {
                url: "https://example.com/checkout".into(),
                browser: None,
            },
        ] {
            assert!(
                evaluate_local_risk(&action).hard_block_confirm,
                "{action:?}"
            );
        }
        assert!(
            !evaluate_local_risk(&AgentAction::TypeText {
                content: "测试 🎈".into(),
                submit: false
            })
            .suspicious
        );
    }
}
