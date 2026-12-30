//! Read-only visual requests. Keep interpretation independent of the tool
//! stack: typed, transcribed, native AX and planner paths use these rules.
use super::MarkerStyle as Style;

pub(crate) fn has(text: &str, terms: &[&str]) -> bool {
    terms.iter().any(|p| text.contains(p))
}
pub(crate) fn literal_instruction(text: &str) -> bool {
    let mut t = text.trim();
    for _ in 0..3 {
        let Some(s) = [
            "请帮我",
            "麻烦你",
            "请你",
            "帮我",
            "麻烦",
            "请",
            "please ",
            "can you ",
            "could you ",
        ]
        .iter()
        .find_map(|p| t.strip_prefix(p)) else {
            break;
        };
        t = s.trim_start_matches([' ', '，', ',']);
    }
    // Only a control name *at the start* is a possible location
    // question. Quoted words inside a dictation cannot start an overlay.
    if [
        "输入框",
        "输入栏",
        "输入区",
        "搜索框",
        "搜索栏",
        "搜索按钮",
        "搜索入口",
        "粘贴按钮",
    ]
    .iter()
    .any(|w| t.starts_with(w))
    {
        return false;
    }
    if [
        "输入",
        "打字",
        "键入",
        "粘贴",
        "填写",
        "搜索",
        "检索",
        "写入",
        "发给",
        "打出",
        "搜一下",
        "type ",
        "enter ",
        "paste ",
        "write ",
        "search for ",
    ]
    .iter()
    .any(|s| t.starts_with(s))
    {
        return true;
    }
    if let Some((lead, _)) = t.split_once(['“', '「', '『', '"']) {
        return [
            "输入",
            "填入",
            "粘贴",
            "搜索",
            "输入内容",
            "替换成",
            "设置为",
            "改为",
            "写入",
            "写上",
            "填上",
            "type",
            "paste",
            "replace with",
        ]
        .iter()
        .any(|v| lead.trim_end_matches([' ', '：', ':']).ends_with(v));
    }
    false
}
pub(crate) fn clear_requested(text: &str) -> bool {
    let t = command(text).trim().to_ascii_lowercase();
    !literal_instruction(&t)
        && (has(
            &t,
            &[
                "清除", "清掉", "取消", "擦掉", "去掉", "收起", "移除", "隐藏", "clear ", "remove ",
            ],
        ) && has(
            &t,
            &[
                "屏幕标",
                "屏幕上的标",
                "屏幕上的圈",
                "屏幕上的对勾",
                "屏幕上的提示",
                "刚才的圈",
                "刚才的对勾",
                "刚才的提示",
                "刚才的标",
                "这些标",
                "这些圈",
                "那个圈",
                "你的标",
                "箭头",
                "标注",
                "高亮框",
                "annotations",
                "screen marks",
                "drawing",
            ],
        ) && !has(
            &t,
            &["文档", "段落", "幻灯片", "图片里", "文本里", "word", "文件"],
        ))
}

pub(crate) fn requested(text: &str) -> Option<Style> {
    if text.len() > 1600 {
        return None;
    }
    let s = command(text)
        .trim()
        .trim_end_matches(['?', '？', '。', '!', '！'])
        .to_ascii_lowercase();
    if literal_instruction(&s)
        || clear_requested(&s)
        || has(
            &s,
            &[
                "只用文字",
                "只说不画",
                "不用标注",
                "不要标注",
                "不用标记",
                "别标记",
                "不要指给我",
                "不用指给我",
                "只告诉我",
                "只需要文字",
                "文字回答",
                "不要画任何",
                "不要任何标记",
                "不要任何标注",
                "text only",
                "no annotations",
            ],
        )
    {
        return None;
    }
    // Do not let a declined style win over the actual request, or count
    // style names inside quoted labels as commands.
    let negated = |what: &str| {
        s.match_indices(what).any(|(i, _)| {
            [
                "不要",
                "不用",
                "别",
                "不需要",
                "不要用",
                "别用",
                "不要画",
                "别画",
                "不用画",
                "不要画个",
                "不用画个",
                "不画",
                "不用加",
                "别加",
                "不要加",
            ]
            .iter()
            .any(|no| {
                s[..i].trim_end().strip_suffix(no).is_some_and(|before| {
                    !no.starts_with('别') || !before.ends_with(['分', '区', '特', '类', '识'])
                })
            })
        })
    };
    let circle = !negated("圈")
        && !negated("圆圈")
        && has(
            &s,
            &[
                "圈起来",
                "圈上",
                "圈下",
                "圈一下这个",
                "圈出来",
                "圈一下",
                "圈出",
                "用圆圈",
                "画个圆圈",
                "画一个圆圈",
                "圈住",
                "圈选",
                "打个圈",
                "打个圆圈",
                "打圈",
                "画一个圈",
                "画个圈",
                "画圈",
                "circle ",
                "highlight ",
            ],
        );
    let arrow = !negated("箭头")
        && has(
            &s,
            &[
                "用箭头",
                "箭头标记",
                "箭头指出",
                "箭头就好",
                "画个箭头",
                "给个箭头",
                "来个箭头",
                "箭头就可以",
                "画一个箭头",
                "箭头指",
                "画箭头",
                "箭头标",
                "箭头就行",
                "一个箭头",
                "an arrow",
                "with arrow",
                "draw arrow",
            ],
        );
    let frame = !negated("框")
        && !negated("方框")
        && has(
            &s,
            &[
                "框出来",
                "框出",
                "画框标",
                "用方框",
                "用框",
                "用矩形",
                "方框标",
                "框选",
                "画个框",
                "画方框",
                "框起来",
                "框一下",
                "框住",
                "box around",
                "draw a box",
                "frame the ",
            ],
        );
    let point = has(
        &s,
        &[
            "指给我",
            "帮我指",
            "指一下",
            "指一指",
            "指出来",
            "指出位置",
            "在屏幕上指",
            "指向",
            "point to ",
            "show me where",
        ],
    ) || (has(&s, &["指出", "point out "])
        && !has(
            &s,
            &[
                "问题",
                "不足",
                "原因",
                "优缺点",
                "哪里不对",
                "错误",
                "区别",
                "缺点",
                "漏洞",
                "mistakes",
                "errors",
                "issues",
            ],
        ));
    let guide = has(
        &s,
        &[
            "在屏幕上画",
            "画出来给我看",
            "直接标出",
            "标出",
            "标注这",
            "标给我",
            "标一下",
            "标记一下",
            "标记出来",
            "标注一下",
            "标出来",
            "标出位置",
            "屏幕上标",
            "加个标注",
            "加个提示",
            "加一个提示",
            "显示一个提示",
            "旁边提示",
            "旁边写上",
            "旁边标上",
            "高亮一下",
            "mark the ",
        ],
    );
    let where_is = has(
        &s,
        &[
            "在哪里",
            "在哪儿",
            "在哪个位置",
            "哪个按钮",
            "应该点哪",
            "应该按哪",
            "该点哪",
            "该勾哪",
            "勾选哪",
            "在哪勾选",
            "怎么勾选",
            "哪里点",
            "哪里可以",
            "怎么打开这个",
            "怎么开启这个",
            "在哪边",
            "在哪呢",
            "在哪呀",
            "在哪个地方",
            "在哪里点",
            "从哪儿打开",
            "要点哪",
            "where is ",
            "where's ",
            "where do i ",
            "which button",
            "what do i click",
        ],
    ) || s
        .split(['，', ',', '。', '？', '?', '！', '!'])
        .any(|clause| {
            let q = clause.trim_end_matches(['啊', '嘛', '呢', '呀', '吧', ' ']);
            q.ends_with("在哪") || q.ends_with("哪一个") || q.ends_with("点哪")
        });
    let passive = has(
        &s,
        &[
            "别点",
            "不要点",
            "不要操作",
            "别操作",
            "不要替我",
            "不要动",
            "不用点",
            "别动",
            "不要输入",
            "只指",
            "只标",
            "只圈",
            "只用箭头",
            "do not click",
            "don't click",
            "without clicking",
        ],
    );
    let perform = has(
        &s,
        &[
            "帮我点击",
            "点一下",
            "点击它",
            "然后点",
            "找到并点",
            "并点击",
            "并打开",
            "然后打开",
            "打开后",
            "按下",
            "帮我打开",
            "帮我改",
            "并填写",
            "帮我输入",
            "然后输入",
            "再点",
            "再输入",
            "click on ",
            "then click",
            "and click",
            "then type",
            "and open ",
        ],
    );
    if perform && !passive {
        return None;
    }
    // A check drawn *beside* a control is a cue. A request to change
    // the state of a checkbox still belongs to the ordinary executor.
    if has(
        &s,
        &[
            "画个勾",
            "画一个勾",
            "画个对勾",
            "画一个对勾",
            "画对勾",
            "draw a checkmark",
        ],
    ) || (has(&s, &["旁边", "屏幕上", "标记", "标注"]) || passive)
        && has(&s, &["打个勾", "打个对勾", "打对勾", "打勾"])
    {
        return Some(Style::Check);
    }
    if frame && arrow && !circle {
        return Some(Style::FrameArrow);
    }
    if circle && arrow {
        return Some(Style::Both);
    }
    if arrow {
        return Some(Style::Arrow);
    }
    if circle {
        return Some(Style::Circle);
    }
    if frame {
        return Some(Style::Frame);
    }
    if has(
        &s,
        &[
            "不要画",
            "别画",
            "不用画",
            "不用标",
            "不要标",
            "别标",
            "不需要标",
        ],
    ) && !has(&s, &["只要", "只用", "改用", "换成"])
    {
        return None;
    }
    if (point || where_is)
        && !negated("箭头")
        && !has(
            &s,
            &[
                "文件存",
                "在哪些方面",
                "在哪里出生",
                "哪里人",
                "哪里有卖",
                "地址在哪",
                "公司在哪",
                "城市在哪",
                "哪里可以下载",
                "在哪里下载到",
                "附近有",
                "出生",
                "哪座城市",
                "哪一年",
                "去哪儿玩",
                "是哪里人",
            ],
        )
    {
        return Some(Style::Arrow);
    }
    guide.then_some(Style::Frame)
}

pub(crate) fn clip_label(text: &str) -> String {
    let value = text.trim();
    if value.contains("://")
        || value.contains('@')
        || value.chars().filter(char::is_ascii_digit).count() > 4
        || value.contains("[secure]")
    {
        return String::new();
    }
    value
        .chars()
        .filter(|c| !c.is_control() && !('\u{202a}'..='\u{202e}').contains(c))
        .take(32)
        .collect()
}

// Quoted control names and captions are data. A label may itself
// contain a command, the name of another button or a marker style.
pub(crate) fn quoted(text: &str) -> Option<(&str, &str, &str)> {
    let (start, left) = text
        .char_indices()
        .find(|(_, c)| matches!(c, '「' | '『' | '“' | '"' | '‘' | '«'))?;
    let right = match left {
        '「' => '」',
        '『' => '』',
        '“' => '”',
        '‘' => '’',
        '«' => '»',
        _ => left,
    };
    let (label, after) = text[start + left.len_utf8()..].split_once(right)?;
    Some((&text[..start], label, after))
}

pub(crate) fn command(text: &str) -> std::borrow::Cow<'_, str> {
    let Some((before, _, mut rest)) = quoted(text) else {
        return text.into();
    };
    // Preserve word boundaries even if an upstream voice or keyboard
    // parser trimmed trailing punctuation after a quoted label.
    let mut command = String::with_capacity(text.len());
    command.push_str(before);
    command.push('\u{fffc}');
    while let Some((prefix, _, after)) = quoted(rest) {
        command.push_str(prefix);
        command.push('\u{fffc}');
        rest = after;
    }
    command.push_str(rest);
    command.into()
}

/// A color request is about the marker, never a quoted label or caption.
/// Keep theme ink for unspecified arrows and red *targets*.
pub(crate) fn red_arrow(question: &str) -> bool {
    let text = command(question);
    text.split(['，', '。', '；', ',', ';', '\n'])
        .any(|clause| {
            let clause = clause
                .trim()
                .to_ascii_lowercase()
                .replace("红色的箭头", "红箭头")
                .replace("红色箭头", "红箭头");
            if has(
                &clause,
                &[
                    "不要", "不用", "别用", "别画", "不画", "无需", "禁止", "取消", "不是", "not ",
                    "don't ", "no ",
                ],
            ) {
                return false;
            }
            has(
                &clause,
                &[
                    "用红箭头",
                    "红箭头标",
                    "红箭头指",
                    "红箭头圈",
                    "画红箭头",
                    "画个红箭头",
                    "画一个红箭头",
                    "一支红箭头",
                    "use a red arrow",
                    "with a red arrow",
                    "draw a red arrow",
                ],
            )
        })
}

fn caption(question: &str) -> Option<(&str, &str, &str)> {
    let mut rest = question;
    while let Some((before, label, after)) = quoted(rest) {
        let lead = before.trim_end_matches([' ', '：', ':']);
        if [
            "写上",
            "标上",
            "旁边写",
            "旁边标",
            "旁注",
            "提示",
            "label it",
        ]
        .iter()
        .any(|marker| lead.ends_with(marker))
        {
            return Some((
                &question[..question.len() - rest.len() + before.len()],
                label,
                after,
            ));
        }
        rest = after;
    }
    None
}

pub(crate) fn instruction(question: &str) -> std::borrow::Cow<'_, str> {
    match caption(question) {
        Some((before, _, after)) => format!("{before} {after}").into(),
        None => question.into(),
    }
}

pub(crate) fn quoted_tip(question: &str) -> Option<String> {
    let (_, label, _) = caption(question)?;
    let tip = clip_label(label);
    (!tip.is_empty()).then_some(tip)
}
