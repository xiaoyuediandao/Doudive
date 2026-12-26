//! Routing and browser boundaries. Text comes from the user or Seed's
//! server transcript. There is no local speech recognition or OS action synthesis.
use doudive_ark::AgentAction;
use doudive_macos_sys::{AxSnapshot, HitTarget};

fn mentions(value: &str, words: &[&str]) -> bool {
    let value = value.to_lowercase();
    words.iter().any(|word| value.contains(word))
}

pub(super) fn asks_for_information(goal: &str) -> bool {
    mentions(
        goal,
        &[
            "查一下",
            "查一查",
            "想知道",
            "发布了什么",
            "发布了哪些",
            "查查",
            "了解",
            "搜一下",
            "查找",
            "查询",
            "搜索一下",
            "搜搜",
            "最近",
            "最新",
            "比一比",
            "汇总",
            "总结",
            "调研",
            "比较",
            "对比",
            "列出",
            "有哪些",
            "有几",
            "有没有",
            "是什么",
            "哪个",
            "多少钱",
            "告诉我",
            "帮我查",
            "检索",
            "look up",
            "find out",
            "research",
            "latest",
            "compare",
            "what is",
            "what are",
            "summariz",
        ],
    )
}

/// Decide where to present an output, never what to click or write.
/// "查一下有多少条" normally asks for an on-screen result. An explicit
/// request for an explanation/answer is the exception.
pub(super) fn wants_reply(goal: &str) -> bool {
    if super::activity::followup(goal).is_some() {
        return true;
    }
    // An instruction to put “tell me ...” inside an editor does not
    // authorize a second copy of the answer on the overlay.
    let mut request = goal.trim().to_lowercase();
    for (open, close) in [
        ('“', '”'),
        ('「', '」'),
        ('『', '』'),
        ('"', '"'),
        ('‘', '’'),
    ] {
        while let Some(start) = request.find(open) {
            let after = start + open.len_utf8();
            let Some(end) = request[after..].find(close) else {
                break;
            };
            request.replace_range(start..after + end + close.len_utf8(), " ");
        }
    }
    if ["输入", "键入", "写入", "填写", "type ", "write "]
        .iter()
        .any(|verb| request.starts_with(verb))
    {
        return false;
    }
    if mentions(
        &request,
        &[
            "不要回复",
            "不用回复",
            "不用告诉我",
            "不必告诉我",
            "不要回答",
            "不用回答",
            "不用汇报",
            "别说话",
            "别回复",
            "无需说明",
            "静默",
            "默默",
            "no reply",
            "don't reply",
            "do not answer",
        ],
    ) {
        return false;
    }
    if mentions(
        &request,
        &[
            "告诉我",
            "回复我",
            "回答我",
            "解释给我",
            "汇报一下",
            "说一下",
            "给我个结论",
            "向我说明",
            "请解释",
            "解释一下",
            "总结给我",
            "总结一下",
            "概括一下",
            "介绍一下",
            "讲一下",
            "讲讲",
            "给个建议",
            "怎么操作",
            "怎么填",
            "先别动",
            "先别点",
            "只看看",
            "讲了什么",
            "讲了啥",
            "写了什么",
            "写了啥",
            "说了什么",
            "说了啥",
            "什么意思",
            "是什么意思",
            "干嘛的",
            "做什么的",
            "合理吗",
            "翻译一下",
            "翻译成",
            "帮我分析",
            "分析一下",
            "tell me",
            "answer me",
            "explain why",
            "explain ",
            "summarize",
            "what happened",
        ],
    ) {
        return true;
    }
    if mentions(
        &request,
        &[
            "输入",
            "写进",
            "写入",
            "填写",
            "修改",
            "润色",
            "改为",
            "替换",
            "复制",
            "粘贴",
            "打开",
            "点击",
            "拖动",
            "拖到",
            "翻到",
            "找出",
            "找一下",
            "查一下",
            "看看",
            "看一下",
            "搜一下",
            "帮我看看",
            "定位",
            "搜索",
            "显示",
            "展示",
            "type ",
            "write ",
            "paste ",
            "copy ",
            "click ",
            "open ",
            "edit ",
            "replace ",
            "show ",
            "find ",
        ],
    ) {
        return false;
    }
    mentions(
        &request,
        &[
            "想知道",
            "发布了什么",
            "发布了哪些",
            "为什么",
            "为啥",
            "怎么回事",
            "咋回事",
            "哪一步",
            "你刚才",
            "你在做什么",
            "怎么了",
            "出错",
            "解释",
            "你确定",
            "你是不是",
            "对不对",
            "说说",
            "进展",
            "进度如何",
            "多少",
            "几个",
            "有几个",
            "有哪些",
            "有啥",
            "是什么",
            "什么",
            "怎么",
            "哪",
            "能不能",
            "怎么做",
            "总结",
            "概括",
            "分析",
            "推荐",
            "建议",
            "区别",
            "请问",
            "how ",
            "what ",
            "why ",
            "which ",
            "where ",
            "?",
            "？",
        ],
    ) || request
        .trim_end_matches(['。', '！', '!'])
        .ends_with(['吗', '么', '呢', '啥'])
}

#[path = "gesture.rs"]
pub(super) mod gesture;

/// Only bind a task-wide gesture allowance when no separate workflow
/// is requested. A quantity in one step of an edit or navigation plan
/// is not a limit on the other steps.
fn standalone_gesture(goal: &str) -> bool {
    if entry_requested(goal) || super::forms::verbatim::wanted(goal) || goal.contains(['？', '?'])
    {
        return false;
    }
    let actions = goal.matches("点击").count() + goal.matches("click ").count();
    if actions > 1 && mentions(goal, &["然后", "接着", "依次", "顺序", " then ", " and "]) {
        return false;
    }
    !mentions(
        goal,
        &[
            "打开",
            "提交",
            "删除",
            "刷新",
            "翻页",
            "切换",
            "预览",
            "保存",
            "复制",
            "发送",
            "回车",
            "再点",
            "后再",
            "下一步",
            "点完",
            "之后",
            "然后点",
            "回到",
            "暂停",
            "等待",
            "先问",
            "等我",
            "按键",
            " and ",
            " then ",
            " after ",
            "open ",
            "submit",
            "type ",
            "fill ",
            "wait ",
        ],
    )
}

/// Independent from any 'final' flag. Depleting an allowance can
/// prohibit more input even if the user still expects an answer.
pub(super) fn gesture_is_result(goal: &str) -> bool {
    !wants_reply(goal)
        && !asks_for_information(goal)
        && !super::decision::requested(goal)
        && !mentions(
            goal,
            &[
                "检查", "核对", "验证", "确认", "反馈", "告诉", "verify", "review", "tell me",
            ],
        )
}

/// Evidence can require a second look. It can never supply edit content,
/// nominate a destination, or grant permission to type.
pub(super) fn entry_requested(goal: &str) -> bool {
    let lower = goal.to_lowercase();
    mentions(&lower, &["填入", "填写", "键入", "写入", "type ", "enter "])
        || lower
            .match_indices("输入")
            .any(|(i, s)| !lower[i + s.len()..].starts_with('框'))
}

pub(super) fn needs_observation(goal: &str) -> bool {
    if super::decision::requested(goal)
        || super::desktop::list::wants_list(goal)
            && mentions(
                goal,
                &[
                    "列表",
                    "清单",
                    "逐行",
                    "逐项",
                    "没找到",
                    "找不到",
                    "不存在",
                    "到底",
                    "in the list",
                    "in this list",
                    "if missing",
                    "if absent",
                ],
            )
    {
        return true;
    }
    // A batching command like "click the field then type X" remains on the
    // direct path. For compound goals the realtime model may emit only
    // the first step or an abbreviated task. Preserve the complete request.
    let nav = mentions(
        goal,
        &[
            "打开",
            "浏览",
            "进入",
            "访问",
            "网站",
            "官网",
            "网页",
            "页面",
            "浏览器",
            "open ",
            "browse",
            "visit ",
        ],
    );
    let sequence = mentions(
        goal,
        &[
            "之后",
            "接着",
            "下一步",
            "然后",
            "并且",
            "再把",
            "并将",
            "并在",
            "顺便",
            "最后",
            " and then",
            " then ",
        ],
    );
    let literal = entry_requested(goal);
    // A single realtime call may omit later clauses. Small commands like
    // "click X and type Y" can run as a batch. A transfer, decision or
    // requested end state must be checked against the changing document.
    let transfer = super::forms::verbatim::wanted(goal);
    let bounded = mentions(
        goal,
        &[
            "预览",
            "停在",
            "停留",
            "保留",
            "别动",
            "不改",
            "不要提交",
            "preview",
            "leave open",
            "unchanged",
            "without submitting",
        ],
    );
    let condition = mentions(
        goal,
        &[
            "至少",
            "不超过",
            "最便宜",
            "最早",
            "最低",
            "最高",
            "最晚",
            "最大",
            "最近的",
            "最小",
            "cheapest",
            "lowest",
            "earliest",
            "highest",
            "latest",
        ],
    );
    let length = goal.chars().filter(|c| !c.is_whitespace()).count();
    let extended = length >= 30
        && goal
            .chars()
            .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
            .count()
            >= 20
        || goal.split_whitespace().count() >= 16;
    (asks_for_information(goal) || sequence) && (nav || !literal)
        || transfer && (sequence || bounded || nav || length >= 15)
        || bounded && (nav || sequence || length >= 16 && !literal)
        || condition && (nav || bounded || length >= 17 && !literal)
        || extended && !literal
}

pub(super) fn wants_address(goal: &str) -> bool {
    if super::activity::followup(goal).is_some() {
        return false;
    }
    mentions(
        goal,
        &[
            "地址栏",
            "网址栏",
            "网址输入",
            "浏览器的搜索栏",
            "浏览器搜索栏",
            "address bar",
            "url bar",
            "omnibox",
            "cmd l",
            "command l",
            "⌘l",
        ],
    ) && !mentions(
        goal,
        &[
            "不要点地址",
            "不要用地址",
            "不要在地址",
            "不要去地址",
            "不要把地址",
            "不是地址",
            "不用地址",
            "别用地址",
            "别点地址",
            "别在地址",
            "don't use the address",
            "do not use the address",
            "站内",
            "网页内",
            "站点内",
            "not the address",
        ],
    )
}

pub(super) fn address_name(label: &str) -> bool {
    mentions(
        label,
        &[
            "地址栏",
            "智能搜索栏",
            "智能搜索字段",
            "网址栏",
            "输入网址",
            "输入网站名称",
            "地址和搜索",
            "地址及搜索",
            "搜索或输入",
            "address bar",
            "search or enter",
            "search or type",
            "smart search field",
            "omnibox",
            "address and search",
            "url bar",
        ],
    )
}
fn browser_name(name: &str) -> bool {
    mentions(
        name,
        &[
            "safari",
            "chrome",
            "firefox",
            "microsoft edge",
            "brave browser",
            "chromium",
            "vivaldi",
            "arc browser",
            "浏览器",
        ],
    )
}
/// A request to operate a list or form can be page-local even when
/// the user never says "browser". No model-supplied label can grant
/// permission to turn a local identifier into a browser query.
fn document_operation(goal: &str) -> bool {
    mentions(
        goal,
        &[
            "列表",
            "清单",
            "表单",
            "表格",
            "下拉",
            "筛选",
            "表中",
            "这一栏",
            "这栏",
            "这一列",
            "这一行",
            "左栏",
            "右栏",
            "这张表",
            "检索框",
            "查询框",
            "本页",
            "本栏",
            "当前页",
            "查找框",
            "记录里",
            "in the list",
            "in this list",
            "on this form",
            "in this table",
            "in the table",
            "filter by",
            "drop-down",
            "dropdown",
            "in the column",
            "in the row",
            "scroll through",
        ],
    ) || super::desktop::list::wants_list(goal)
}

pub(super) fn page_request(goal: &str) -> bool {
    !wants_address(goal)
        && (document_operation(goal)
            || mentions(
                goal,
                &[
                    "网页",
                    "站内",
                    "页面",
                    "搜索框",
                    "搜索栏",
                    "网站",
                    "官网",
                    "搜索按钮",
                    "search box",
                    "web page",
                    "on the page",
                    "on this site",
                    "in-page",
                    "search field",
                ],
            ))
}

pub(super) fn address_only(snapshot: &AxSnapshot) -> bool {
    snapshot.web.is_none()
        && (browser_name(&snapshot.app_name)
            || snapshot.elements.iter().any(|e| address_name(&e.title)))
}

pub(super) fn target_label(action: &AgentAction) -> Option<&str> {
    match action {
        AgentAction::Click { target, .. }
        | AgentAction::DoubleClick { target, .. }
        | AgentAction::Fill { target, .. }
        | AgentAction::Select { target, .. }
        | AgentAction::RightClick { target, .. }
        | AgentAction::LongPress { target, .. }
        | AgentAction::ModifierClick { target, .. }
        | AgentAction::Hover { target, .. }
        | AgentAction::AxPress { target, .. }
        | AgentAction::AxSetValue { target, .. } => Some(target),
        _ => None,
    }
}

/// Accessibility-only fallback for custom input buttons with an animated
/// example query. A full vertical cycle of repeated placeholders must be
/// aligned with the site's navigation, not a list of links or a carousel.
pub(super) fn rotating_search(
    s: &AxSnapshot,
    geom: doudive_vision::DisplayGeometry,
) -> Option<(f64, f64)> {
    let web = s.web.as_ref()?;
    let nav: Vec<_> = s
        .elements
        .iter()
        .filter(|e| {
            (e.role == "AXLink" || e.role == "AXButton")
                && e.enabled
                && web.contains(e.cx as f64, e.cy as f64)
                && ((e.cy - web.bounds[1]) as f64 * geom.logical_height / 1000.) < 105.
        })
        .collect();
    let mut choices = s.elements.iter().filter(|e| {
        if e.role != "AXStaticText"
            || e.title.chars().count() < 3
            || e.cx < web.bounds[0]
            || e.cx >= web.bounds[2]
            || nav
                .iter()
                .filter(|item| (e.cy - item.cy).abs() < 12 && item.x1 > e.x2)
                .count()
                < 2
            || nav
                .iter()
                .any(|item| (e.cy - item.cy).abs() < 12 && item.x1 <= e.cx && item.x2 >= e.cx)
        {
            return false;
        }
        let mut column = s
            .elements
            .iter()
            .filter(|r| r.role == "AXStaticText" && (r.x1 - e.x1).abs() <= 3 && r.cy >= e.cy)
            .collect::<Vec<_>>();
        column.sort_by_key(|r| r.cy);
        if column.len() < 4 || column[0].title != e.title {
            return false;
        }
        let step = column[1].cy - e.cy;
        if !(20.0..=66.).contains(&(step as f64 * geom.logical_height / 1000.)) {
            return false;
        }
        let duplicate = (2..=6.min(column.len() - 2)).find(|&i| {
            column[i].title == e.title
                && column[i + 1].title == column[1].title
                && column[1].title != e.title
        });
        duplicate.is_some_and(|i| {
            column[..=i + 1]
                .windows(2)
                .all(|a| (a[1].cy - a[0].cy - step).abs() <= 4)
        })
    });
    let first = choices.next()?;
    choices
        .next()
        .is_none()
        .then_some((first.cx as f64, first.cy as f64))
}

/// A native search field is ideal. Some sites use an outlined div
/// containing a cyclic set of suggestions until the first click. Require
/// both a matching outline and a search label or rotating placeholder.
/// Never use this routine alone to authorize text entry.
pub(super) fn header_search(
    frame: &doudive_vision::RawFrame,
    s: &AxSnapshot,
) -> Option<(f64, f64)> {
    let web = s.web.as_ref()?;
    let named = |t: &str| {
        mentions(
            t,
            &[
                "搜索",
                "检索",
                "查找",
                "搜寻",
                "搜尋",
                "找一找",
                "search",
                "suche",
            ],
        )
    };
    let inside = |e: &&doudive_macos_sys::ReadableElement| {
        e.enabled
            && web.contains(e.cx as f64, e.cy as f64)
            && (e.cy - web.bounds[1]) as f64 * frame.geometry.logical_height < 145000.
    };
    let mut native = s.elements.iter().filter(inside).filter(|e| {
        (e.role == "AXSearchField"
            || (e.role == "AXTextField" || e.role == "AXComboBox") && named(&e.title))
            && e.value.is_empty()
            && !address_name(&e.title)
    });
    if let Some(e) = native.next() {
        return native
            .next()
            .is_none()
            .then_some((e.cx as f64, e.cy as f64));
    }
    let mut boxes = doudive_vision::header_boxes(frame, web.bounds)
        .into_iter()
        .filter(|b| {
            let contains = |e: &&doudive_macos_sys::ReadableElement| b.contains(e.cx, e.cy);
            let inside = s.elements.iter().filter(contains);
            if inside
                .clone()
                .any(|e| e.role != "AXStaticText" && !named(&e.title))
            {
                return false;
            }
            let ratio = (b.width * frame.geometry.logical_width)
                / (b.height * frame.geometry.logical_height);
            inside.clone().any(|e| named(&e.title))
                || ratio >= 4.0
                    && inside
                        .filter(|e| e.role == "AXStaticText" && e.title.chars().count() >= 2)
                        .any(|e| {
                            let duplicate = s.elements.iter().any(|r| {
                                r.role == "AXStaticText"
                                    && (r.cx - e.cx).abs() <= 8
                                    && e.title == r.title
                                    && (r.cy - e.cy).abs() as f64 >= 1.5 * b.height
                                    && (r.cy - e.cy).abs() as f64 <= 6. * b.height
                            });
                            let next = s.elements.iter().any(|r| {
                                r.role == "AXStaticText"
                                    && r.title != e.title
                                    && (r.x1 - e.x1).abs() <= 8
                                    && ((r.cy - e.cy).abs() as f64 - b.height).abs()
                                        < 0.42 * b.height
                            });
                            duplicate && next
                        })
        });
    let Some(b) = boxes.next() else {
        return rotating_search(s, frame.geometry);
    };
    boxes.next().is_none().then_some((b.x, b.y))
}

pub(super) fn site_search_click(goal: &str, action: &AgentAction) -> bool {
    let AgentAction::Click { target, .. } = action else {
        return false;
    };
    !wants_address(goal)
        && (mentions(
            goal,
            &[
                "搜索框",
                "搜索栏",
                "搜索输入框",
                "检索框",
                "search box",
                "search field",
                "search bar",
            ],
        ) || mentions(
            target,
            &[
                "搜索框",
                "搜索栏",
                "检索框",
                "search field",
                "search box",
                "search bar",
            ],
        ))
        && !mentions(
            goal,
            &["底部", "左下", "右下", "下方", "末尾", "bottom", "footer"],
        )
}

/// Correct small visual drift around a named search field, including
/// predictions just above the viewport. A toolbar, distant control, or two
/// plausible fields never win by guessing. Input is the model's tool target.
pub(super) fn search_anchor<'a>(
    action: &AgentAction,
    s: &'a AxSnapshot,
) -> Option<&'a doudive_macos_sys::ReadableElement> {
    let (x, y, target) = match action {
        AgentAction::Click { x, y, target } | AgentAction::Fill { x, y, target, .. } => {
            (*x, *y, target)
        }
        _ => return None,
    };
    let web = s.web.as_ref()?;
    if !super::valid_point(x, y)
        || address_name(target)
        || !mentions(
            target,
            &[
                "搜索框",
                "搜索栏",
                "搜索输入",
                "检索框",
                "搜索字段",
                "搜寻栏",
                "search box",
                "search field",
                "search bar",
            ],
        )
    {
        return None;
    }
    let mut nearby = s
        .elements
        .iter()
        .filter_map(|e| {
            if !e.enabled
                || !matches!(
                    e.role.as_str(),
                    "AXTextField" | "AXSearchField" | "AXComboBox"
                )
                || e.value == "[secure]"
                || e.x2 <= e.x1
                || e.y2 <= e.y1
                || address_name(&e.title)
                || !(e.role == "AXSearchField"
                    || mentions(
                        &e.title,
                        &["搜索", "找一找", "检索", "搜尋", "search", "查找"],
                    ))
                || !web.contains(e.cx as f64, e.cy as f64)
            {
                return None;
            }
            let (bx1, bx2) = (e.x1.min(e.x2) as f64, e.x1.max(e.x2) as f64);
            let (by1, by2) = (e.y1.min(e.y2) as f64, e.y1.max(e.y2) as f64);
            let dx = (x - x.clamp(bx1, bx2)).abs();
            let dy = (y - y.clamp(by1, by2)).abs();
            let distance = dx.hypot(dy);
            (distance <= 88.).then_some((distance, e))
        })
        .collect::<Vec<_>>();
    nearby.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (dist, first) = *nearby.first()?;
    if dist > 66. || nearby.get(1).is_some_and(|(second, _)| second - dist < 22.) {
        return None;
    }
    Some(first)
}

/// An explicit page action may not be redirected into browser chrome even
/// when no document controls were exposed on the first AX scan.
pub(super) fn wrong_surface(
    goal: &str,
    action: &AgentAction,
    snapshot: Option<&AxSnapshot>,
    hit: Option<&HitTarget>,
) -> bool {
    if wants_address(goal) {
        return false;
    }
    let label = target_label(action).unwrap_or_default();
    let page = page_request(goal)
        || (asks_for_information(goal)
            && !mentions(
                goal,
                &[
                    "浏览器菜单",
                    "新标签页",
                    "切换标签",
                    "打开新标签",
                    "切换窗口",
                    "切换到",
                    "new tab",
                    "switch tab",
                ],
            ));
    let search = mentions(
        label,
        &["搜索框", "搜索栏", "搜索按钮", "search field", "search box"],
    );
    let address = address_name(label) || hit.is_some_and(|h| address_name(&h.label));
    if address
        && (page
            || search
            || !mentions(
                goal,
                &[
                    "打开网站",
                    "打开网址",
                    "访问网站",
                    "新标签页",
                    "浏览器搜索",
                    "导航到",
                    "搜索引擎",
                    "打开网页",
                    "go to ",
                    "navigate to ",
                    "new tab",
                    "open the site",
                    "open the url",
                    "web search",
                ],
            ))
    {
        return true;
    }
    if !page && !search {
        return false;
    }
    if let AgentAction::Hotkey { keys, .. } = action {
        let k = doudive_macos_sys::normalize_macos_hotkey(keys, None);
        return matches!(k.as_str(), "cmd l" | "command l" | "cmd k")
            && snapshot.is_some_and(|s| s.web.is_some() || browser_name(&s.app_name));
    }
    let Some(s) = snapshot else { return false };
    if let AgentAction::AxPress { element_id, .. } | AgentAction::AxSetValue { element_id, .. } =
        action
    {
        return s.elements.iter().any(|e| {
            e.id == *element_id
                && (address_name(&e.title)
                    || s.web
                        .as_ref()
                        .is_some_and(|w| !w.contains(e.cx as f64, e.cy as f64)))
        });
    }
    match action {
        AgentAction::Click { x, y, .. }
        | AgentAction::RightClick { x, y, .. }
        | AgentAction::DoubleClick { x, y, .. }
        | AgentAction::LongPress { x, y, .. }
        | AgentAction::ModifierClick { x, y, .. }
        | AgentAction::Fill { x, y, .. }
        | AgentAction::Select { x, y, .. }
        | AgentAction::Hover { x, y, .. } => {
            if let Some(web) = &s.web {
                !web.contains(*x, *y)
            } else {
                s.elements.iter().any(|e| {
                    address_name(&e.title)
                        && *x >= e.x1 as f64
                        && *x <= e.x2 as f64
                        && *y >= e.y1 as f64
                        && *y <= e.y2 as f64
                })
            }
        }
        AgentAction::Drag {
            start_x,
            start_y,
            end_x,
            end_y,
            ..
        } => s
            .web
            .as_ref()
            .is_some_and(|w| !w.contains(*start_x, *start_y) || !w.contains(*end_x, *end_y)),
        AgentAction::TypeText { .. } => s
            .elements
            .iter()
            .any(|e| e.focused && address_name(&e.title)),
        _ => false,
    }
}

/// A public website request must stand on its own. Never use the desktop,
/// document contents, or past turns to form an external search query.
pub(super) fn public_keywords(s: &str) -> bool {
    (2..=52).contains(&s.chars().count())
        && s.chars()
            .all(|c| c.is_alphanumeric() || " .-、".contains(c))
        && !s.split_whitespace().any(|s| s.is_ascii() && s.len() > 20)
        && s.chars().filter(char::is_ascii_digit).count() <= 8
        && !mentions(
            s,
            &[
                "localhost",
                "token",
                "密码",
                "账号",
                "密钥",
                "api key",
                "access key",
                "secret",
            ],
        )
}
pub(super) fn public_request(goal: &str) -> bool {
    if !asks_for_information(goal)
        || !(mentions(
            goal,
            &[
                "官网",
                "官方网站",
                "网站",
                "official site",
                "website",
                "官方网页",
            ],
        ) || super::research::spoken_site(goal))
        || goal.len() > 480
        || goal
            .trim_end_matches(['?', '？'])
            .contains(['@', '?', '&', '\n', '\r', '='])
        || goal.chars().filter(char::is_ascii_digit).count() > 8
        || mentions(
            goal,
            &[
                "个人中心",
                "手机号",
                "邮箱",
                "别联网",
                "不要访问",
                "不要打开",
                "不用搜索",
                "别打开",
                "无需联网",
                "机票",
                "订单",
                "余额",
                "后台",
                "剪贴板",
                "这个网站",
                "这个官网",
                "当前网站",
                "当前网页",
                "收藏夹",
                "从页面",
                "在页面",
                "站内搜索",
                "搜索框",
                "点击",
                "填写",
                "输入框",
                "保存",
                "第三个",
                "第二个",
                "点开链接",
                "登录态",
                "屏幕上",
                "我的",
                "公司内部",
                "my account",
                "sign in",
                "my order",
                "don't open",
                "without search",
                "intranet",
                "内网",
                "内部",
                "登录",
                "账号",
                "账户",
                "密码",
                "机密",
                "私有",
                "密钥",
                "token",
                "secret",
                "api key",
                "api_key",
                "财务",
                "手机号码",
                "身份证",
                "别搜",
                "不要搜索",
                "不要联网",
                "不联网",
                "仅使用",
                "只使用",
                "只用浏览器",
                "不要用搜索",
                "private",
                "offline",
                "do not search",
            ],
        )
    {
        return false;
    }
    true
}

pub(super) fn public_domain(goal: &str, url: &str) -> Option<String> {
    if !public_request(goal) {
        return None;
    }
    let u = doudive_macos_sys::input::validate_url(url).ok()?;
    let host = u.domain()?;
    let domain = host.strip_prefix("www.").unwrap_or(host);
    if u.scheme() != "https"
        || !doudive_macos_sys::ax::public_route(&u)
        || u.port().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/"
        || !domain.contains('.')
        || domain.ends_with('.')
        || domain
            .split('.')
            .any(|p| p.starts_with("xn--") || p.len() > 48)
        || [
            ".local",
            ".internal",
            ".localhost",
            ".test",
            ".lan",
            ".home",
            ".corp",
        ]
        .iter()
        .any(|s| domain.ends_with(s))
    {
        return None;
    }
    Some(domain.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use doudive_macos_sys::WebPage;
    #[test]
    fn explicit_one_click_limit_does_not_shorten_a_multi_step_request() {
        let terminal = |goal: &str| gesture::read(goal, None).is_some() && gesture_is_result(goal);
        let long = "根据左侧指示灯的状态做决定，常亮点右边的落地按钮，否则点待机，只点一次。";
        assert!(needs_observation(long));
        assert!(terminal(long));
        assert!(terminal(
            "Click the full name shown above, only click once."
        ));
        for text in [
            "先打开清单然后点击记录，只点一次",
            "点击后告诉我余额，只点一次",
            "点击三角形，检查返回值，只点一次",
            "点右边，付款键只点一次",
            "点任务，然后点预览，只点一次",
            "看见两个同名的时候点击第二个，确认前只点一次",
            "点一下左边的标签，检查变化",
        ] {
            assert!(!terminal(text), "{text}");
        }
    }
    #[test]
    fn a_carousel_is_only_a_candidate_aligned_with_header_navigation() {
        let item = |title: &str, cx: i32, cy: i32, role: &str| doudive_macos_sys::ReadableElement {
            occluded: false,
            id: title.into(),
            role: role.into(),
            title: title.into(),
            value: String::new(),
            checked: None,
            focused: false,
            enabled: role != "AXStaticText",
            cx,
            cy,
            x1: cx - 19,
            x2: cx + 19,
            y1: cy - 10,
            y2: cy + 10,
        };
        let mut s = AxSnapshot {
            app_name: "Safari".into(),
            app_pid: 1,
            document: None,
            incomplete: false,
            elapsed_ms: 0.,
            web: Some(WebPage {
                in_dialog: false,
                bounds: [0, 80, 1000, 1000],
                origin: String::new(),
                title: String::new(),
            }),
            elements: vec![
                item("导览", 800, 130, "AXLink"),
                item("登录", 885, 130, "AXButton"),
            ],
        };
        let g = doudive_vision::DisplayGeometry {
            logical_height: 1000.,
            logical_width: 1400.,
            ..Default::default()
        };
        for (i, title) in ["产品说明", "入门手册", "产品说明", "入门手册"]
            .into_iter()
            .enumerate()
        {
            s.elements
                .push(item(title, 665, 130 + i as i32 * 35, "AXStaticText"));
        }
        assert!(rotating_search(&s, g).is_some());
        s.elements[1].cy += 20;
        assert!(rotating_search(&s, g).is_none());
        s.elements[1].cy -= 20;
        s.elements[5].title = "版本记录".into();
        assert!(rotating_search(&s, g).is_none());
    }
    #[test]
    fn public_search_excludes_account_and_local_tasks() {
        for (g, u) in [
            ("查一下官网的我的账号", "https://test.cn"),
            ("查一下官网动态", "http://localhost"),
            ("查一下官网动态", "https://127.0.0.1"),
            ("查一下官网动态", "https://wiki.corp"),
            ("查一下官网动态", "https://console.example.org"),
            ("查一下官网动态", "https://billing.example.org"),
            ("查一下最近邮件", "https://mail.org"),
        ] {
            assert_eq!(public_domain(g, u), None);
        }
        assert_eq!(
            public_domain("帮我看看官网有哪些新产品", "https://www.example.org/").as_deref(),
            Some("example.org")
        );
    }
    #[test]
    fn a_spoken_list_search_is_not_a_single_click_or_query() {
        assert!(needs_observation("找列表中的资料 K-124"));
        assert!(needs_observation("找 K124，没找到就退回"));
        assert!(!needs_observation("搜索框输入K-124"));
    }
    #[test]
    fn document_and_browser_occupy_distinct_regions() {
        let s = AxSnapshot {
            app_name: "Safari".into(),
            app_pid: 1,
            elements: vec![],
            incomplete: false,
            elapsed_ms: 0.,
            document: None,
            web: Some(WebPage {
                in_dialog: false,
                title: "".into(),
                origin: "".into(),
                bounds: [150, 140, 800, 850],
            }),
        };
        let click = |y| AgentAction::Click {
            x: 590.,
            y,
            target: "搜索框".into(),
        };
        assert!(wrong_surface("在站内搜索", &click(70.), Some(&s), None));
        assert!(!wrong_surface("点击地址栏", &click(70.), Some(&s), None));
        assert!(!wrong_surface("站内搜索", &click(172.), Some(&s), None));
        let fill = AgentAction::Fill {
            x: 520.,
            y: 70.,
            content: "AC501".to_string(),
            target: "输入框".into(),
            replace: true,
        };
        let shortcut = AgentAction::Hotkey {
            keys: "cmd l".into(),
            description: "查询".into(),
        };
        for goal in [
            "只在出库列表里找货物 AC501",
            "在左侧找单号 AC501",
            "find AC501 in this table",
            "表单里填运单号码",
            "右侧筛选，不要在地址栏输入",
        ] {
            assert!(wrong_surface(goal, &fill, Some(&s), None), "{goal}");
            assert!(wrong_surface(goal, &shortcut, Some(&s), None), "{goal}");
            assert!(!wrong_surface(goal, &click(211.), Some(&s), None), "{goal}");
        }
        assert!(!wrong_surface("去地址栏输入网址", &fill, Some(&s), None));
        let hit = HitTarget {
            pid: 1,
            role: "AXTextField".into(),
            label: "Smart Search Field".into(),
        };
        assert!(wrong_surface(
            "网页右侧搜索框",
            &click(140.),
            None,
            Some(&hit)
        ));
        assert!(wrong_surface(
            "站内搜索，不要点地址栏",
            &click(80.),
            Some(&s),
            None
        ));
    }
    #[test]
    fn search_drift_requires_one_nearby_document_field() {
        let mut s = AxSnapshot {
            app_name: "Safari".into(),
            app_pid: 1,
            elements: vec![],
            incomplete: false,
            elapsed_ms: 0.,
            document: None,
            web: Some(WebPage {
                in_dialog: false,
                title: String::new(),
                origin: String::new(),
                bounds: [0, 90, 1000, 1000],
            }),
        };
        let field = |y| doudive_macos_sys::ReadableElement {
            occluded: false,
            id: format!("e{y}"),
            role: "AXTextField".into(),
            title: "搜索专题".into(),
            value: String::new(),
            enabled: true,
            focused: false,
            checked: None,
            cx: 820,
            cy: y,
            x1: 760,
            x2: 880,
            y1: y - 12,
            y2: y + 12,
        };
        let click = |y| AgentAction::Click {
            x: 800.,
            y,
            target: "站内搜索框".into(),
        };
        s.elements = vec![field(44), field(134), field(670)];
        assert_eq!(search_anchor(&click(78.), &s).unwrap().cy, 134);
        assert!(search_anchor(&click(440.), &s).is_none());
        s.elements.push(field(184));
        assert!(search_anchor(&click(160.), &s).is_none());
        assert!(search_anchor(
            &AgentAction::Click {
                x: 820.,
                y: 75.,
                target: "地址栏或搜索框".into()
            },
            &s
        )
        .is_none());
    }
    #[test]
    fn present_the_result_in_the_requested_surface() {
        for command in [
            "用浏览器打开官网看看最近发布了什么新内容？",
            "查一下最新公告有多少条",
            "把报价改为 2500",
            "把为什么选我们这一段润色后写入正文",
            "不用告诉我，直接打开就行",
            "点击这个",
            "点击标题然后输入“告诉我为什么”",
            "输入告诉我天气",
        ] {
            assert!(!wants_reply(command), "{command}");
        }
        for q in [
            "你刚才为什么点那里？",
            "你刚才为什么点击地址栏？",
            "找一下公告，告诉我有几条",
            "为什么停了",
            "卡住了吗",
            "发布了哪些？",
            "我想知道这次火山引擎发布了什么的额内容。",
            "这次发布了什么新模型",
            "帮我看看这个新闻讲了什么",
            "看看这页写了啥",
            "看看这个报价合理吗",
            "总结一下这页内容",
            "哪条是商业航天",
            "怎么设置代理",
            "先别点，讲讲这个按钮",
            "What happened?",
        ] {
            assert!(wants_reply(q), "{q}");
        }
    }
    #[test]
    fn commands_with_unseen_results_need_another_observation() {
        assert!(needs_observation("打开预订网站看看周末有几班车"));
        assert!(needs_observation(
            "我想知道这次火山引擎发布了什么的额内容。"
        ));
        assert!(needs_observation(
            "Open the browser and then compare prices"
        ));
        assert!(!needs_observation("点击网页右上角搜索框"));
        assert!(!needs_observation("点击标题框然后输入最新进度"));
        assert!(needs_observation(
            "给我挑最便宜的那款打开详情把序列号复制到申请单上，停在预览"
        ));
        assert!(needs_observation(
            "筛选下周可用的选项，保留已有资料，填好只看预览"
        ));
        assert!(needs_observation(
            "Pick the cheapest item, open the details and copy exactly. Leave the preview open."
        ));
        assert!(!needs_observation("点击预览"));
        assert!(!needs_observation(
            "点击输入框然后输入这段文字让所有的句子连续显示在同一个输入框里并换行"
        ));
        // Casual colloquial "我看一下" / "给我看" on direct homepage open or
        // visible link click must stay on the fast direct path.
        assert!(!needs_observation("呃，打开央视的官网，我看一下新闻"));
        assert!(!public_request("呃，打开央视的官网，我看一下新闻"));
        assert!(!needs_observation("你打开央视的官网给我看一下"));
        assert!(!public_request("你打开央视的官网给我看一下"));
        assert!(!needs_observation("那个以色列那个新闻点开我看一下"));
        assert!(!needs_observation("我看一下以色列那个新闻"));
        assert!(!needs_observation("你点这个大国制造给我看"));
        // Explicit site search still goes through full observation.
        assert!(needs_observation("你搜一下那个商业航天相关的新闻给我看"));
    }
}
