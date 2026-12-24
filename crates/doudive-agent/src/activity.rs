//! Brief, read-only follow-ups about the last confirmed operation.
//! Do not forward an objection such as "why did you click ..." to a
//! planner with input tools. Never retain typed text, URLs or field values.
use super::*;

/// One stable caption for the *admitted task*. Use a finite vocabulary:
/// never display raw speech, labels read from the screen, typed values,
/// generated text, URLs or document names in this always-on-top window.
pub(super) fn caption(goal: &str, mode: OperatingMode) -> Option<&'static str> {
    let s = goal.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let has = |terms: &[&str]| terms.iter().any(|term| s.contains(term));
    if mode == OperatingMode::DryRun {
        return Some("预演操作");
    }
    if mode == OperatingMode::Guide || guide::requested(goal).is_some() {
        return Some("标出屏幕位置");
    }
    if has(&[
        "word",
        "文稿",
        "文档",
        "文件",
        "段落",
        "正文",
        "标书",
        "全文",
        "文书",
        "docx",
        "document",
        "paragraph",
    ]) && document::requested(goal)
    {
        return Some(if has(&["替换", "replace"]) {
            "替换文稿内容"
        } else if has(&["复制", "copy"]) {
            "复制文稿段落"
        } else {
            "修订文稿副本"
        });
    }
    let preview = has(&["预览", "preview"]);
    let source = forms::verbatim::wanted(goal);
    let lookup = has(&[
        "搜索", "查询", "查找", "找出", "找到", "检索", "search", "look up", "find ",
    ]);
    let select = has(&[
        "挑",
        "选择",
        "筛选",
        "选出",
        "最便宜",
        "费用最低",
        "最早",
        "最晚",
        "选最",
        "choose",
        "select ",
        "cheapest",
    ]);
    let edit = has(&["填", "登记", "录入", "抄录", "fill", "transcribe"]);
    let days = has(&[
        "最新",
        "更新",
        "发布",
        "新模型",
        "release",
        "latest",
        "update",
    ]);
    Some(if preview && (select || lookup) {
        "筛选并核对预览"
    } else if source && preview {
        "复制原文并预览"
    } else if has(&["拖", "排序", "换位", "调整顺序", "reorder", "drag"]) && !edit {
        "调整排列顺序"
    } else if source && has(&["核对", "校验", "检查", "verify", "check"]) {
        "复制并核对原文"
    } else if source {
        "复制原文"
    } else if days && (lookup || has(&["官网", "网站", "浏览器", "web", "safari", "chrome"]))
    {
        "查看网站更新"
    } else if edit && preview {
        "填写并预览"
    } else if edit {
        "填写资料"
    } else if select {
        "比较并筛选"
    } else if lookup {
        "查找页面内容"
    } else if has(&[
        "依次",
        "然后",
        "再点击",
        "接着",
        "下一步",
        "then click",
        "in order",
    ]) {
        "依次操作"
    } else if has(&["打开网页", "官网", "访问", "网址", "open the site"]) {
        "打开网页"
    } else if has(&["修改", "润色", "撰写", "整理", "revise", "rewrite"]) {
        "编辑内容"
    } else {
        return None;
    })
}

#[derive(Debug, PartialEq)]
pub(super) enum FollowUp {
    Progress,
    Previous,
    Challenge,
}

pub(super) fn followup(text: &str) -> Option<FollowUp> {
    let text = text
        .trim_matches(|c: char| c.is_whitespace() || "。？！.!?".contains(c))
        .to_lowercase();
    let t = text
        .trim_start_matches("请问")
        .trim_start_matches(['，', ',', ' ']);
    if t.is_empty() || t.chars().count() > 120 {
        return None;
    }
    // A correction with an explicit new instruction must remain actionable.
    if t.split(['。', '？', '!', '！', '?', '，', ',', '；', ';'])
        .skip(1)
        .any(|part| {
            [
                "请",
                "帮我",
                "现在",
                "重新",
                "接着",
                "继续",
                "应该",
                "应该是",
                "我要",
                "我说的是",
                "是让你",
                "再",
                "打开",
                "改",
                "把",
                "你去",
                "点击",
                "去点",
                "点一下",
                "输入",
                "instead ",
                "now ",
            ]
            .iter()
            .any(|s| part.trim_start().starts_with(s))
        })
    {
        return None;
    }
    if [
        "你在做什么",
        "你在干嘛",
        "你在干什么",
        "你现在在干什么",
        "你现在在做什么",
        "做到哪了",
        "做到哪一步了",
        "进行到哪了",
        "进度如何",
        "进度怎么样",
        "还在做吗",
        "做完了吗",
        "what are you doing",
        "how far along are you",
    ]
    .contains(&t)
    {
        return Some(FollowUp::Progress);
    }
    if [
        "为什么停了",
        "怎么停了",
        "怎么没动",
        "怎么不动了",
        "为什么不动了",
        "你卡住了吗",
        "卡住了吗",
        "出什么错了",
        "你点错了吧",
        "你是不是点错了",
        "what happened",
    ]
    .contains(&t)
    {
        return Some(FollowUp::Challenge);
    }
    if [
        "你为什么",
        "你为啥",
        "你怎么",
        "刚才你为什么",
        "刚才为什么",
        "你刚才为什么",
        "你刚刚为什么",
        "你刚才怎么",
        "你是不是",
        "为什么要",
        "为什么点",
        "为什么没",
        "怎么又",
        "怎么会",
        "why did you ",
        "why are you ",
        "why didn't you ",
    ]
    .iter()
    .any(|p| t.starts_with(p))
        && [
            "点",
            "选",
            "开",
            "填",
            "输入",
            "鼠标",
            "地址栏",
            "滚动",
            "删除",
            "拖",
            "改了",
            "没反应",
            "停",
            "操作",
            "执行",
            "click",
            "type",
            "edit",
            "open",
            "scroll",
            "stop",
            "select",
        ]
        .iter()
        .any(|p| t.contains(p))
    {
        return Some(FollowUp::Challenge);
    }
    if [
        "你刚才",
        "刚才你",
        "你刚刚",
        "刚刚你",
        "上一步",
        "你上一步",
        "刚才点",
        "你点了",
        "你改了",
        "what did you ",
        "where did you ",
        "did you just ",
    ]
    .iter()
    .any(|p| t.starts_with(p))
        && [
            "哪",
            "什么",
            "多少",
            "啥",
            "吗",
            "么",
            "是不是",
            "了没",
            "did you",
        ]
        .iter()
        .any(|p| t.contains(p))
    {
        return Some(FollowUp::Previous);
    }
    None
}

/// Keep button labels short. Do not copy addresses, account numbers, or
/// free-form input from the main task into this local status.
fn control(target: &str) -> String {
    let target = target.trim();
    if target.is_empty()
        || target.chars().count() > 21
        || target.contains(['@', '/', '\\', '\n', '\r', ':'])
        || target.chars().filter(char::is_ascii_digit).count() >= 4
        || target.contains("[secure]")
    {
        "目标控件".into()
    } else {
        format!("「{target}」")
    }
}

fn describe(a: &AgentAction) -> Option<String> {
    Some(match a {
        AgentAction::Click { target, .. } | AgentAction::AxPress { target, .. } => {
            format!("点击了{}", control(target))
        }
        AgentAction::DoubleClick { target, .. } => format!("双击了{}", control(target)),
        AgentAction::RightClick { target, .. } => format!("右键点击了{}", control(target)),
        AgentAction::LongPress {
            target,
            duration_ms,
            right_button,
            ..
        } => format!(
            "{}长按了{} ({duration_ms}ms)",
            if *right_button { "右键" } else { "" },
            control(target)
        ),
        AgentAction::ModifierClick {
            target, modifiers, ..
        } => format!("按住 {} 点击了{}", modifiers.join("+"), control(target)),
        AgentAction::Hover { target, .. } => format!("把指针移到了{}", control(target)),
        AgentAction::Drag { target, .. } => format!("拖动了{}", control(target)),
        AgentAction::Scroll { direction, .. } => format!(
            "向{}滚动了页面",
            match direction.as_str() {
                "up" => "上",
                "left" => "左",
                "right" => "右",
                _ => "下",
            }
        ),
        AgentAction::Fill { content, .. } | AgentAction::TypeText { content, .. } => {
            format!("在输入框写入了 {} 个字符", content.chars().count())
        }
        AgentAction::AxSetValue { value, .. } => {
            format!("更新了输入框，共 {} 个字符", value.chars().count())
        }
        AgentAction::Select { .. } => "操作了下拉列表".into(),
        AgentAction::OpenUrl { .. } => "打开了网页".into(),
        AgentAction::Hotkey { .. } => "按下了按键".into(),
        AgentAction::KeyHold { hold_ms, .. } => format!("长按了按键 ({hold_ms}ms)"),
        AgentAction::KeySequence { keys, .. } => format!("连续按下了 {} 个键", keys.len()),
        AgentAction::OpenApp { app_name } => format!("打开了{}", control(app_name)),
        _ => return None,
    })
}

impl DoudiveRuntime {
    pub(super) fn remember(&self, note: String) {
        *self.last_operation.lock() = Some((Instant::now(), note));
    }
    pub(super) fn record_action(&self, a: &AgentAction, goal: &str) {
        if let Some(mut note) = describe(a) {
            if let AgentAction::Click { target, .. } = a {
                if target.chars().count() >= 2
                    && goal.contains(target)
                    && control(target) != "目标控件"
                {
                    note.push_str("，名称与指令中的目标一致");
                }
            }
            self.remember(note)
        }
    }
    pub(super) fn answer_activity(&self, goal: &str) -> bool {
        let Some(which) = followup(goal) else {
            return false;
        };
        // Read-only: a progress check or challenge must not abort work.
        let running = self.is_task_running();
        let note = self
            .last_operation
            .lock()
            .clone()
            .filter(|(when, _)| when.elapsed() < Duration::from_secs(600))
            .map(|v| v.1);
        let status = if self.pending_confirm.lock().is_some() {
            "正在等你确认，尚未执行这一步。".into()
        } else if let Some(reason) = self.last_error() {
            brief_tip(&format!("已停止 · {reason}"))
        } else if running && which == FollowUp::Progress {
            note.map_or_else(
                || "正在查看界面，还没有执行操作。".into(),
                |s| format!("还在执行，最近一步{s}。"),
            )
        } else if let Some(s) = note {
            format!("最近一步{s}。")
        } else {
            "没有近期操作记录。".into()
        };
        self.tip(&status);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captions_are_stable_and_never_quote_private_content() {
        for (instruction, expected) in [
            (
                "用 Safari 打开官网，看看最近发布了什么新模型",
                "查看网站更新",
            ),
            (
                "站内搜索「项目-8311」，选出最新的一项，点预览就停",
                "筛选并核对预览",
            ),
            (
                "把密封件 PX-102 的编号逐字复制到右边，再核对草稿",
                "复制并核对原文",
            ),
            ("把姓名填为李某，点预览就停", "填写并预览"),
            ("将内部表格拖动换位", "调整排列顺序"),
        ] {
            assert_eq!(caption(instruction, OperatingMode::Live), Some(expected));
        }
        assert_eq!(caption("输入 165670", OperatingMode::Live), None);
        assert_eq!(caption("李某", OperatingMode::Guide), Some("标出屏幕位置"));
    }
    #[test]
    fn a_challenge_is_not_another_click() {
        for q in [
            "你刚才为什么点击地址栏？",
            "你怎么点到浏览器上去了",
            "你为什么打开这个网页",
            "你为什么输入错了",
            "why did you click that?",
        ] {
            assert_eq!(followup(q), Some(FollowUp::Challenge), "{q}");
        }
        assert_eq!(followup("你刚才填了什么？"), Some(FollowUp::Previous));
        assert_eq!(followup("做到哪一步了？"), Some(FollowUp::Progress));
        for t in [
            "点击右上角",
            "在文本框输入你刚才点了哪里",
            "打开这个页面看看",
            "为什么天空是蓝的",
            "你刚才点错了，帮我点击站内搜索框",
            "你为什么点了地址栏？请重新点网页搜索框",
        ] {
            assert!(followup(t).is_none(), "{t}");
        }
    }
    #[test]
    fn no_user_content_in_short_history() {
        let note = describe(&AgentAction::TypeText {
            content: "敏感信息".into(),
            submit: false,
        })
        .unwrap();
        assert!(note.contains('4') && !note.contains("敏感"));
        assert_eq!(control("name@company.com"), "目标控件");
        assert_eq!(control("账号 572839"), "目标控件");
        assert!(describe(&AgentAction::Done {
            summary: "已做完".into()
        })
        .is_none());
    }
}
