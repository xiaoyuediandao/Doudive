//! Check the user's requested stopping point against the live UI.
//! Only a confirmed input can arm this check. A destination heading alone
//! is never evidence that the work preceding it was done correctly.
use super::{forms, handbook::receipt::State, AgentAction};
use doudive_macos_sys::{ax::Document, AxSnapshot};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Destination(Option<Transition>);

struct Transition {
    page: Arc<Document>,
    name: String,
    stop: String,
    ordered: bool,
    prior_titles: Vec<String>,
}

fn normalize(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !"「」“”\"'《》".contains(*c))
        .collect()
}

fn simple(value: &str) -> bool {
    (2..=48).contains(&value.chars().count())
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || "·-_".contains(c))
}

fn prefix<'a>(value: &'a str, verbs: &[&str]) -> Option<&'a str> {
    verbs.iter().find_map(|p| value.strip_prefix(p))
}
fn strip_decorations(value: &str) -> &str {
    let v = prefix(
        value,
        &[
            "点击", "点开", "点", "打开", "进入", "查看", "显示", "click", "open", "view", "show",
        ],
    )
    .unwrap_or(value);
    ["界面", "页面", "窗口", "页", "page", "screen"]
        .iter()
        .find_map(|p| v.strip_suffix(p))
        .unwrap_or(v)
}

fn destination(goal: &str) -> Option<String> {
    let last = goal
        .trim()
        .trim_end_matches(['。', '.', '!', '！'])
        .rsplit(['。', '，', ',', ';', '；', '\n'])
        .next()?;
    let plain = normalize(last);
    let request = prefix(
        &plain,
        &[
            "并停留在",
            "停留在",
            "并停在",
            "停在",
            "留在",
            "保持在",
            "stopatthe",
            "stopat",
            "stayonthe",
            "stayon",
            "leaveopen",
        ],
    )?;
    let name = strip_decorations(request);
    simple(name).then(|| name.to_string())
}

fn title_matches(button: &str, heading: &str, stop: &str) -> bool {
    let label = strip_decorations(button);
    let title = strip_decorations(heading);
    let qualified = title
        .rsplit_once(['·', '|', '｜', '—'])
        .is_some_and(|(section, end)| simple(section) && end == label && end == stop);
    simple(title)
        && (label == title && (title == stop || title.starts_with(stop) || title.ends_with(stop))
            || label
                .strip_prefix(stop)
                .is_some_and(|rest| !rest.is_empty() && title.strip_suffix(stop) == Some(rest))
            || label
                .strip_suffix(stop)
                .is_some_and(|rest| !rest.is_empty() && title.strip_prefix(stop) == Some(rest)))
        || qualified
}

// A stop request is often followed by one or more exclusions. Strip
// only a complete negative clause. An affirmative step or a qualifier
// such as "don't send until I approve" must remain visible.
pub(super) fn exclusion(clause: &str) -> bool {
    let Some(rest) = prefix(
        clause,
        &["不要再", "不要", "不再", "别再", "别", "勿", "禁止", "不"],
    ) else {
        return false;
    };
    !rest.is_empty()
        && rest.split(['或', '和', '、', '及']).all(|v| {
            matches!(
                v,
                "下载"
                    | "发送"
                    | "提交"
                    | "发布"
                    | "上传"
                    | "保存"
                    | "付款"
                    | "下单"
                    | "预订"
                    | "预定"
                    | "预约"
                    | "购买"
                    | "结账"
                    | "报名"
                    | "支付订单"
                    | "订购"
                    | "订票"
                    | "确认"
                    | "分享"
                    | "转发"
                    | "关闭"
                    | "继续"
                    | "执行"
                    | "支付"
                    | "打印"
                    | "导出"
            )
        })
}

// A spoken "don't book" may be written with either homophone.
// Confine this convention to a final exclusion attached to a preview.
pub(super) fn preview_exclusion(clause: &str) -> bool {
    exclusion(clause) || matches!(clause, "别订" | "别定" | "不要订" | "不要定")
}
pub(super) fn preview_stop(goal: &str) -> Option<String> {
    let normalized = normalize(goal.trim_end_matches(['。', '.', '!', '！', ' ']));
    let end = [
        "withoutsubmittinganything",
        "withoutsubmitting",
        "withoutpublishing",
        "withoutsaving",
    ]
    .into_iter()
    .find_map(|suffix| normalized.strip_suffix(suffix))
    .unwrap_or(&normalized);
    let last = end
        .rsplit(['。', '.', '，', ',', ';', '；', '！', '!'])
        .find(|v| !v.is_empty() && !preview_exclusion(v))?;
    let direct = [
        "后就停",
        "就停",
        "后停止",
        "即可",
        "就好",
        "就行",
        "就可以了",
        "就好了",
        "就行了",
        "为止",
        "就结束",
        "然后停止",
        "后停下",
        "就停下",
    ]
    .into_iter()
    .filter_map(|tail| last.strip_suffix(tail))
    .find_map(|head| {
        prefix(
            head,
            &[
                "点一下",
                "然后点击",
                "然后点",
                "最后点击",
                "最后点",
                "再点击",
                "再点",
                "点击",
                "点开",
                "点",
                "打开",
                "进入",
                "查看",
                "到",
                "只看",
            ],
        )
    });
    // An explicit preview followed solely by exclusions is terminal
    // ("点一下预览，不要发送"). A bare request or an ambiguous suffix
    // remains observation-only, with no authority to advance a form.
    let excluded = end
        .strip_suffix(['。', '.', '，', ',', ';', '；', '！', '!'])
        .unwrap_or(end)
        .rsplit(['。', '.', '，', ',', ';', '；', '！', '!'])
        .find(|s| !s.is_empty())
        .is_some_and(preview_exclusion);
    let name = if let Some(target) = direct {
        target
    } else if matches!(last, "最后只看预览" | "最后只看预览页")
        || (excluded
            && matches!(
                last,
                "点一下预览"
                    | "点预览"
                    | "点击预览"
                    | "打开预览"
                    | "查看预览"
                    | "进入预览"
                    | "给我看预览"
                    | "给我看看预览"
                    | "让我看预览"
            ))
    {
        "预览"
    } else if let Some(leave) = prefix(last, &["leave", "keep"]) {
        let target = leave.strip_suffix("open")?;
        target.strip_prefix("the").unwrap_or(target)
    } else {
        prefix(
            last,
            &[
                "并停留在",
                "停留在",
                "并停在",
                "停在",
                "留在",
                "保持在",
                "stopatthe",
                "stopat",
                "stayonthe",
                "stayon",
            ],
        )?
    };
    let name = prefix(name, &["最终的", "最终", "最后的", "final"]).unwrap_or(name);
    let name = strip_decorations(name);
    (simple(name) && (name.ends_with("预览") || name.ends_with("preview")))
        .then(|| name.to_string())
}
// Only restrict control after a real press. This wider test must never
// grant a shortcut, mark success, or activate a button on its own. Speech
// punctuation can omit the boundary before the final request.
pub(super) fn observed_end(goal: &str) -> Option<String> {
    let normalized = normalize(goal);
    let mut last = normalized
        .rsplit(['。', '.', '，', ',', ';', '；', '！', '!'])
        .find(|v| !v.is_empty() && !preview_exclusion(v))?;
    // Missing spoken pause. Only runs after a real press, and cannot
    // offer any button to the policy. Keep every non-exclusion verb.
    if let Some((before, tail)) = last.rsplit_once("预览") {
        if preview_exclusion(tail) {
            last = &last[..before.len() + "预览".len()];
        }
    }
    let stem = [
        "就好",
        "就停",
        "就好了",
        "就行",
        "就行了",
        "就可以了",
        "即可",
        "后就停",
        "为止",
    ]
    .iter()
    .find_map(|p| last.strip_suffix(p))
    .unwrap_or(last);
    let before = stem
        .strip_suffix("预览页面")
        .or_else(|| stem.strip_suffix("预览页"))
        .or_else(|| stem.strip_suffix("预览"))?;
    let prefix = [
        "点一下",
        "点击",
        "点开",
        "打开",
        "点",
        "进入",
        "到",
        "查看",
        "停在",
        "停留在",
        "只看",
        "给我看",
        "让我看",
        "看一下",
    ]
    .iter()
    .find_map(|p| before.strip_suffix(p))?;
    (!prefix.ends_with(['不', '别', '勿', '禁'])
        && ![
            "不要",
            "不能",
            "不许",
            "禁止",
            "如果",
            "除非",
            "先问",
            "无需",
            "不需要",
        ]
        .iter()
        .any(|p| prefix.contains(p)))
    .then(|| "预览".to_string())
}

pub(super) fn at_preview(goal: &str, button: &str, s: &AxSnapshot) -> bool {
    preview_stop(goal).is_some_and(|stop| arrived(s, &normalize(button), &stop, goal, &[]))
}

// A qualified preview must name the object the user actually asked to see.
fn qualified(goal: &str, name: &str, title: &str, stop: &str) -> bool {
    if name != stop || !matches!(stop, "预览" | "preview") {
        return false;
    }
    let Some(subject) = title.strip_suffix(stop) else {
        return false;
    };
    simple(subject)
        && ![
            "失败",
            "错误",
            "无法",
            "过期",
            "旧",
            "上次",
            "未",
            "历史",
            "草案已修改",
            "previous",
            "old",
            "expired",
        ]
        .iter()
        .any(|v| subject.contains(v))
        && goal.contains(subject)
}

// Only the form just shown can qualify a generic "preview". This
// identity check is in addition to the content proof after the press.
pub(super) fn prior_headings(s: &AxSnapshot, name: &str, button_y: i32) -> Vec<String> {
    if matches!(name, "预览" | "preview") {
        s.elements
            .iter()
            .filter(|e| {
                e.role == "AXStaticText"
                    && !e.occluded
                    && s.web
                        .as_ref()
                        .is_some_and(|w| w.contains(e.cx.into(), e.cy.into()))
                    && e.cy < button_y
            })
            .map(|e| normalize(&e.title))
            .filter(|s| simple(s))
            .collect()
    } else {
        Vec::new()
    }
}
// Some headings change the document type between editing and
// preview. Only the copy verifier may use this fallback: it has already
// proved >=2 exact label/value pairs, all prior fields and attachments.
// Require the same subject independently in the goal and a prior heading.
pub(super) fn copy_arrived(s: &AxSnapshot, name: &str, goal: &str, prior: &[String]) -> bool {
    if name != "预览" {
        return false;
    }
    let goal = normalize(goal);
    let titles: Vec<_> = s
        .elements
        .iter()
        .filter(|e| e.role == "AXStaticText" && !e.occluded)
        .filter_map(|e| {
            let title = normalize(&e.title);
            let subject = title.strip_suffix(name)?;
            let stem = ["清单", "表单", "登记表", "单据", "单", "表", "卡"]
                .iter()
                .find_map(|v| subject.strip_suffix(v))?;
            if !simple(stem)
                || !goal.contains(stem)
                || ["项目", "当前", "所有", "文件", "全部"].contains(&stem)
            {
                return None;
            }
            prior
                .iter()
                .any(|v| {
                    v.strip_prefix(stem).is_some_and(|tail| {
                        matches!(
                            tail,
                            "原件"
                                | "原文"
                                | "资料"
                                | "草稿"
                                | "草案"
                                | "记录"
                                | "内容"
                                | "详情"
                                | "表单"
                                | "申请"
                                | "卡"
                                | "表"
                                | "单"
                        )
                    })
                })
                .then(|| subject.to_string())
        })
        .collect();
    titles.len() == 1 && arrived(s, name, name, &goal, &titles)
}

pub(super) fn arrived(
    s: &AxSnapshot,
    name: &str,
    stop: &str,
    goal: &str,
    prior: &[String],
) -> bool {
    let Some(web) = s.web.as_ref() else {
        return false;
    };
    if web.in_dialog {
        return false;
    }
    let top = web.bounds[1] + (web.bounds[3] - web.bounds[1]) * 2 / 5;
    let mut heading = false;
    let goal = normalize(goal);
    for el in &s.elements {
        if !web.contains(el.cx as f64, el.cy as f64) {
            continue;
        }
        let title = normalize(&el.title);
        if el.role == "AXButton" && title == name {
            return false;
        }
        if el.role == "AXStaticText" {
            if [
                "失败",
                "无法",
                "错误",
                "缺少",
                "无效",
                "重试",
                "未完成",
                "invalid",
                "failed",
                "error",
                "incomplete",
                "retry",
            ]
            .iter()
            .any(|w| title.contains(w))
            {
                return false;
            }
            if el.cy <= top
                && (title_matches(name, &title, stop)
                    || qualified(&goal, name, &title, stop)
                    || title.strip_suffix(stop).is_some_and(|subject| {
                        prior.iter().any(|v| v == subject) && qualified(subject, name, &title, stop)
                    }))
            {
                heading = true;
            }
        }
    }
    heading
}

impl Destination {
    pub fn applied(
        &mut self,
        goal: &str,
        action: &AgentAction,
        s: &AxSnapshot,
        list: Option<&forms::reorder::List>,
    ) {
        if !action.is_mutating_os_action() {
            return;
        }
        self.0 = None;
        let (Some(page), Some(button)) = (s.document.clone(), forms::button_anchor(action, s))
        else {
            return;
        };
        let name = normalize(&button.title);
        let Some(stop) = destination(goal)
            .or_else(|| preview_stop(goal))
            .filter(|s| name.contains(s))
            .or_else(|| observed_end(goal))
        else {
            return;
        };
        if !simple(&name)
            || !name.contains(&stop)
            || !normalize(goal).contains(&name)
            || s.elements.iter().any(|e| {
                e.role == "AXStaticText" && title_matches(&name, &normalize(&e.title), &stop)
            })
        {
            return;
        }
        let ordered = list.is_some_and(|l| l.covers_request(goal, &button.title));
        let prior_titles = if !ordered {
            prior_headings(s, &name, button.cy)
        } else {
            Vec::new()
        };
        self.0 = Some(Transition {
            prior_titles,
            page,
            name,
            stop,
            ordered,
        });
    }
    pub fn check(&self, goal: &str, s: &AxSnapshot, list: Option<&forms::reorder::List>) -> State {
        let Some(event) = &self.0 else {
            return State::Unrelated;
        };
        if !s.document.as_ref().is_some_and(|d| event.page.same_page(d))
            || !arrived(s, &event.name, &event.stop, goal, &event.prior_titles)
        {
            return State::Unrelated;
        }
        if event.ordered && list.is_some_and(|l| l.covers_request(goal, &event.name)) {
            State::Verified
        } else {
            State::ReadOnly
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_a_concrete_terminal_clause() {
        for (s, t) in [
            ("打开账单，停在账单页。", "账单"),
            (
                "View the projects, stay on the project list page.",
                "projectlist",
            ),
            ("把物料重新排列，点开预览，停留在预览页面", "预览"),
        ] {
            assert_eq!(destination(s).as_deref(), Some(t))
        }
        for s in [
            "别停在账单页",
            "停在账单页，随后发送",
            "如果有时间停在首页",
            "停在这里？",
            "stay on the page",
        ] {
            assert!(destination(s).is_none(), "{s}");
        }
    }
    #[test]
    fn permit_only_a_terminal_preview_and_an_explicit_exclusion() {
        assert_eq!(
            preview_stop("点击价格预览，停在最终的价格预览，别提交。").as_deref(),
            Some("价格预览")
        );
        assert_eq!(
            preview_stop("Choose two. Leave the final preview open without saving.").as_deref(),
            Some("preview")
        );
        assert_eq!(
            preview_stop("Stay on the invoice preview.").as_deref(),
            Some("invoicepreview")
        );
        for goal in [
            "填单，点预览就停。不要下载或发送。",
            "点击预览后就停，勿发布，别提交。",
            "然后点预览即可。禁止支付或确认。",
            "点预览就停。不要预订。",
            "停在预览。别预约或付款。",
            "点一下预览，不要预定。",
            "点击预览，不要提交或保存。",
            "只看预览就好，别继续。",
            "保留产品名，给我看预览，别订。",
            "别改参考号，最后只看预览。",
            "填好备注，让我看预览，不要发送。",
            "停在预览。不要发送、提交和保存",
        ] {
            assert_eq!(preview_stop(goal).as_deref(), Some("预览"), "{goal}");
        }
        for x in [
            "不要点预览就停",
            "点预览就停，别发送直到我确认",
            "点预览就停。不要下载或发送，回到列表。",
            "如果看到按钮就点预览就停",
            "点预览就停。别预约，返回列表。",
            "点预览就停。不要预订直到我同意。",
            "点预览就停。别发送然后点草稿",
            "停在预览，核算后打开邮件",
            "不要给我看预览，别订",
            "给我看预览，别订直到我同意",
            "如果他们回来，才给我看预览，别订",
            "最后只看预览再回到表单",
            "点击预览",
            "点击预览，",
            "点击预览，不要发送直到我确认",
            "点击预览。别预约，返回列表。",
            "Don't leave the preview open",
            "如果可以就停在预览",
            "Stop at the preview. Continue to purchase",
            "Leave preview open without submitting the wrong option",
        ] {
            assert_eq!(preview_stop(x), None, "{x}");
        }
    }
    #[test]
    fn final_request_can_restrict_but_cannot_authorize_advance() {
        for goal in [
            "重新整理点一下预览，不要发送",
            "把报告核对完到预览就行",
            "保留价格给我看预览别提交",
            "给我看预览别订",
            "点击预览",
        ] {
            assert_eq!(observed_end(goal).as_deref(), Some("预览"));
            assert_eq!(preview_stop(goal), None);
        }
        for goal in [
            "把报告核对完不要点预览",
            "别点预览",
            "点击预览然后回到开头",
            "点一下预览，继续写正文",
            "如果有空点击预览",
        ] {
            assert_eq!(observed_end(goal), None);
        }
    }
    #[test]
    fn related_copy_preview_needs_a_matching_source_and_goal() {
        use super::super::forms::tests::{control, view};
        let screen = |h| view(vec![control("AXStaticText", h, 320, 205)]);
        let label = "退货申请单预览";
        let prev = vec!["退货申请草稿".into()];
        assert!(copy_arrived(
            &screen(label),
            "预览",
            "按照退货申请卡里的原件填完，只看预览",
            &prev
        ));
        assert!(!copy_arrived(
            &screen("退货申请历史单预览"),
            "预览",
            "按照退货申请卡里的原件填完，只看预览",
            &prev
        ));
        assert!(!copy_arrived(&screen(label), "预览", "完成收货申请", &prev));
        assert!(!copy_arrived(
            &screen(label),
            "预览",
            "完成退货申请",
            &["退货申请旧草稿".into()]
        ));
    }
    #[test]
    fn need_matching_heading_and_button() {
        assert!(qualified(
            "把收据复制到交接单，点预览就停",
            "预览",
            "交接单预览",
            "预览"
        ));
        assert!(!qualified(
            "把收据复制到交接单，点预览就停",
            "预览",
            "归档记录预览",
            "预览"
        ));
        assert!(!qualified(
            "审阅旧记录，点预览就停",
            "预览",
            "旧记录预览",
            "预览"
        ));
        assert!(title_matches("预览流程", "流程预览", "预览"));
        assert!(title_matches("预览", "采购申请·预览", "预览"));
        assert!(!title_matches("预览", "采购申请·预览结果", "预览"));
        assert!(!title_matches("预览", "预览·采购申请", "预览"));
        assert!(title_matches("打开汇总", "汇总", "汇总"));
        assert!(title_matches("showdetails", "details", "details"));
        for heading in ["预览将在这里显示", "当前预览无效", "预览结果", "无关内容"]
        {
            assert!(!title_matches("预览表格", heading, "预览"))
        }
    }
}
