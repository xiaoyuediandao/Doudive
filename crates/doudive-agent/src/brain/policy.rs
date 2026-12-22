//! Extra, task-scoped restrictions. Existing foreground checks, user
//! consent, edit/gesture budgets and OS permissions are always authoritative.
use super::*;
use doudive_macos_sys::AxSnapshot;

#[derive(PartialEq, Eq, Serialize)]
pub(super) struct ScopeKey {
    mode: OperatingMode,
    model: String,
    endpoint: String,
    custom: String,
    tree: bool,
    address: bool,
    steps: usize,
}
impl ScopeKey {
    pub fn new(s: &Settings) -> Self {
        Self {
            mode: s.operating_mode,
            model: s.effective_action_model().to_owned(),
            endpoint: s.effective_endpoint().to_owned(),
            custom: s.custom_instructions.clone(),
            tree: s.enable_ax_tree,
            address: s.require_wake_word,
            steps: s.max_steps_per_turn,
        }
    }
}

pub(super) fn any(text: &str, list: &[&str]) -> bool {
    list.iter().any(|v| text.contains(v))
}
pub(super) fn enabled(settings: &Settings, goal: &str) -> bool {
    settings.operating_mode == OperatingMode::Live
        && !crate::safety::ask_each(goal)
        && doudive_ark::verification::standard(&settings.custom_instructions)
        && !crate::safety::ask_each(&settings.custom_instructions)
        && focus::plain_request(goal)
        && !goal.contains(['\0', '\r'])
        && goal.chars().count() <= 1100
}

pub(in crate::orchestrator) fn sensitive(t: &str) -> bool {
    any(
        &t.to_ascii_lowercase(),
        &[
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
        ],
    )
}

/// Do not promote a qualified, conditional or negative request to an
/// executable shortcut. Such requests keep the full desktop context.
pub(in crate::orchestrator) fn positive(goal: &str) -> bool {
    let t = goal.to_ascii_lowercase().replace("分别", "逐项");
    unconditional(&t)
        && !any(
            &t,
            &[
                "不", "别", "禁止", "勿", "无需", "拒绝", "don't", "do not", "without ", "never ",
                " not ",
            ],
        )
}

/// A later limitation can still leave an explicit first action intact.
/// This is only a veto. It grants no permission to execute a prefix.
pub(super) fn unconditional(lower: &str) -> bool {
    !sensitive(lower)
        && !any(
            lower,
            &[
                "如果",
                "除非",
                "否则",
                "假设",
                "要是",
                "之前",
                "取消",
                "撤回",
                "算了",
                "cancel",
                "never mind",
                "如何",
                "怎么",
                "能否",
                "能不能",
                "可不可以",
                "可以吗",
                "能吗",
                "?",
                "？",
                "except ",
                "if ",
                "unless ",
                "instead ",
                "how to ",
                "can you ",
            ],
        )
}
// A URL path (e.g. /Downloads/report.md) may name the input document.
// It confers no permission to write and cannot choose the output format.
pub(super) fn instruction(goal: &str) -> std::borrow::Cow<'_, str> {
    if !goal.contains("https://") {
        return std::borrow::Cow::Borrowed(goal);
    }
    let mut rest = goal;
    let mut text = String::with_capacity(goal.len());
    while let Some((prefix, tail)) = rest.split_once("https://") {
        text.push_str(prefix);
        text.push(' ');
        rest = &tail[url_end(tail)..];
    }
    text.push_str(rest);
    std::borrow::Cow::Owned(text)
}

fn word(t: &str, token: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    t.match_indices(token)
        .any(|(i, _)| !t[..i].ends_with(part) && !t[i + token.len()..].starts_with(part))
}

fn markdown(t: &str) -> bool {
    word(t, "markdown") || word(t, "md")
}

// A question about the subject can contain an interrogative negation.
// Keep the stricter command policy for the delivery clause itself.
pub(super) fn report_positive(goal: &str) -> bool {
    if positive(goal) {
        return true;
    }
    let mut checked = String::new();
    for clause in goal.split_inclusive(['，', ',', '。', '；', ';', '？', '?', '\n']) {
        if !output_requested(clause)
            && !any(
                clause,
                &[
                    "写", "给我", "创建", "新建", "生成", "打开", "访问", "提交", "发送", "点击",
                    "上传", "删除",
                ],
            )
        {
            let info = clause
                .replace("主要是", "主要看")
                .replace("是不是", "是否")
                .replace("区别", "差异");
            checked.push_str(
                if info.contains("是否") || info.contains("什么") || info.contains("哪些") {
                    info.trim_end_matches(['？', '?'])
                } else {
                    &info
                },
            );
        } else {
            checked.push_str(clause);
        }
    }
    positive(&checked)
}

pub(super) fn explicit_save(goal: &str) -> bool {
    let t = instruction(goal).to_ascii_lowercase();
    let requested_copy = [
        "给我一份",
        "给我一个",
        "给一份",
        "留一份",
        "放一份",
        "出一份",
    ]
    .iter()
    .any(|verb| t.split_once(verb).is_some_and(|(_, tail)| markdown(tail)));
    (any(&t, &["下载目录", "下载文件夹"]) || word(&t, "downloads"))
        && markdown(&t)
        && report_positive(goal)
        && (requested_copy
            || any(
                &t,
                &[
                    "写", "保存", "生成", "导出", "存到", "存入", "另存", "创建", "新建", "输出",
                    "save ", "write ", "export ", "create ",
                ],
            ))
        && !t.contains(['/', '\\', '~', '“', '”', '「', '」', '"'])
        && !t.match_indices(".md").any(|(i, _)| {
            t[..i].ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        })
        && !any(
            &t,
            &[
                "覆盖",
                "替换",
                "删除",
                "追加",
                "改写",
                "命名",
                "文件名",
                "叫做",
                "名为",
                "已有",
                "现有",
                "只读",
                "找到原",
                "上传",
                "发送",
                "发给",
                "转发",
                "桌面",
                "为什么",
                "他说",
                "她说",
                "这句话",
                "overwrite",
                "replace ",
                "append ",
                "named ",
                "upload ",
                "send ",
                "email ",
            ],
        )
}

pub(super) fn output_requested(goal: &str) -> bool {
    let t = instruction(goal).to_ascii_lowercase();
    markdown(&t)
        || word(&t, "downloads")
        || any(
            &t,
            &[
                "保存",
                "存入",
                "存到",
                "下载目录",
                "下载文件夹",
                "写个文件",
                "写入文件",
                "导出",
                "另存",
                "save ",
                "export ",
                "write a file",
            ],
        )
}

/// An unlisted site is a candidate for an explicit confirmation only.
/// No deep links, ports, nonstandard domains or paths in this case.
pub(super) fn named_root(page: &Page, name: &str) -> bool {
    (2..=40).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " .+-_".contains(c))
        && page.label.len() <= 32
        && page.label.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && page.address == format!("https://{}/", page.label)
}
/// The public reader never follows embedded URLs. Anonymous service calls
/// are exclusively to the built-in public catalog. Other addresses need
/// literal user input or an explicit confirmation of each root domain.
pub(super) fn explicit_page(url: &str) -> Option<Page> {
    let parsed = doudive_macos_sys::input::validate_url(url).ok()?;
    let host = parsed.domain()?;
    if !host.contains('.')
        || host.ends_with('.')
        || host
            .split('.')
            .any(|s| s.starts_with("xn--") || s.len() > 48)
        || [
            ".local",
            ".internal",
            ".localhost",
            ".test",
            ".lan",
            ".corp",
            ".home",
        ]
        .iter()
        .any(|s| host.ends_with(s))
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || url.len() > 360
        || !parsed
            .path()
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/-._~".contains(&c))
        || url.contains("..")
        || url.contains('\\')
        || research::navigation(url, &None, false).is_none()
    {
        return None;
    }
    Some(Page {
        address: parsed.to_string(),
        label: host.to_owned(),
        original: None,
        query: None,
    })
}
fn url_end(part: &str) -> usize {
    part.find(|c: char| {
        !c.is_ascii() || c.is_whitespace() || ",;\"'<>()[{}".contains(c) || c == ']'
    })
    .unwrap_or(part.len())
}

pub(super) fn url_literals(goal: &str) -> impl Iterator<Item = &str> {
    goal.match_indices("https://").map(|(i, _)| {
        let part = &goal[i..];
        part[..url_end(part)].trim_end_matches('.')
    })
}

pub(super) fn urls(goal: &str) -> Option<Vec<Page>> {
    let mut result = Vec::new();
    for literal in url_literals(goal) {
        let page = explicit_page(literal)?;
        if result.contains(&page) || result.len() >= 8 {
            return None;
        }
        result.push(page);
    }
    Some(result)
}

/// A secure field or challenge is a handoff, not a target for a guess.
/// Ordinary "Sign in" links in public navigation do not trigger this.
pub(in crate::orchestrator) fn handoff(s: &AxSnapshot) -> bool {
    s.elements.iter().any(|e| {
        if e.occluded {
            return false;
        }
        e.role == "AXSecureTextField"
            || e.value == "[secure]"
            || (matches!(e.role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox")
                && sensitive(&e.title))
            || (matches!(e.role.as_str(), "AXStaticText" | "AXHeading")
                && [&e.value, &e.title].iter().any(|v| {
                    let t = v.trim().to_ascii_lowercase();
                    t.chars().count() <= 80
                        && any(
                            &t,
                            &[
                                "请完成安全验证",
                                "拖动滑块完成验证",
                                "请扫码登录",
                                "请验证您是人类",
                                "verify you are human",
                                "complete the captcha",
                                "输入支付密码",
                                "确认本次付款",
                            ],
                        )
                }))
    })
}

#[cfg_attr(not(test), allow(dead_code))]
pub(in crate::orchestrator) fn disclosure(action: &AgentAction, private: bool) -> Result<bool> {
    use AgentAction::*;
    // Inspect every literal, including those in a batch. Never resolve a
    // model-authored secret reference, even in an otherwise ordinary field.
    let mut protected = private;
    let mut check = |content: &str| -> Result<()> {
        ensure!(
            !content.to_ascii_lowercase().contains("{{vault:"),
            "不能使用模型提供的凭据占位符"
        );
        protected |= sensitive(content);
        Ok(())
    };
    match action {
        OpenUrl { url, .. } => check(url)?,
        Fill { content, .. } | TypeText { content, .. } => check(content)?,
        AxSetValue { value, .. } => check(value)?,
        Form { fields } => {
            for field in fields {
                check(&field.value)?;
            }
        }
        Edit { edit, .. } => {
            for change in &edit.changes {
                check(&change.find)?;
                check(&change.replacement)?;
            }
        }
        Plan { plan } => {
            for step in &plan.steps {
                if let Some(value) = &step.value {
                    check(value)?;
                }
            }
        }
        Select { option, .. } => check(option)?,
        _ => {}
    }
    let outbound = matches!(
        action,
        OpenUrl { .. }
            | TypeText { .. }
            | Fill { .. }
            | AxSetValue { .. }
            | Hotkey { .. }
            | SiteSearch { .. }
            | Form { .. }
            | Plan { .. }
            | Select { .. }
            | CopyFields { .. }
            | Edit { .. }
    ) || grounding::target_label(action).is_some_and(|t| {
        any(
            &t.to_ascii_lowercase(),
            &[
                "发送", "分享", "提交", "发布", "上传", "send", "share", "publish", "submit",
                "upload",
            ],
        )
    });
    Ok(protected && outbound)
}
