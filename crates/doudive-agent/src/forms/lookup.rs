//! Start a literal in-page lookup without a planner round trip. The only
//! possible effects are filling the one empty, labelled web search field
//! and, if present, pressing its adjacent Search button after readback.
//! A normal observation and the original goal are required for anything else.
use super::*;

fn strip<'a>(s: &'a str, phrases: &[&str]) -> Option<&'a str> {
    phrases
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .map(str::trim_start)
}

fn chinese(s: &str) -> Option<&str> {
    let s = strip(s, &["请帮我", "帮我", "请"]).unwrap_or(s);
    let s = s.strip_prefix('先').unwrap_or(s);
    let verbs = [
        "站内搜索",
        "站内查找",
        "站内查询",
        "在站内搜索",
        "在站内查找",
    ];
    if let Some(query) = strip(s, &verbs) {
        return Some(query);
    }
    let s = strip(s, &["在", "用", "通过"])?;
    let s = strip(
        s,
        &[
            "当前网页",
            "当前网站",
            "当前页面",
            "这个页面",
            "这个网站",
            "这个网页",
            "网站",
            "网页",
            "页面",
            "本站",
            "本页",
            "本站点",
            "这里",
        ],
    )?;
    let s = strip(s, &["的"]).unwrap_or(s);
    let s = strip(
        s,
        &[
            "右上角",
            "左上角",
            "顶部",
            "上方",
            "右上方",
            "左上方",
            "里",
            "中",
        ],
    )
    .unwrap_or(s);
    let s = strip(s, &["的"]).unwrap_or(s);
    let s = strip(s, &["站内搜索框", "搜索框", "搜索栏", "检索框"]).unwrap_or(s);
    let s = strip(s, &["里", "中"]).unwrap_or(s);
    strip(
        s,
        &[
            "站内搜索",
            "站内查找",
            "搜索一下",
            "搜索",
            "查询",
            "检索",
            "查找",
            "搜",
            "查",
        ],
    )
}

fn term(goal: &str) -> Option<&str> {
    let first = goal.split(['，', '。', ',', '；', ';']).next()?.trim();
    let lower = goal.to_ascii_lowercase();
    if goal.len() > 1500
        || goal.contains(['?', '？', '\n', '\r'])
        || grounding::wants_address(goal)
        || crate::safety::ask_each(goal)
        || lower.split(['，', '。', ',', '；', ';']).any(|clause| {
            let n = clause.trim();
            // Only unrelated end-of-task exclusions such as "don't
            // download or send" leave authority to issue an early query.
            let final_only = destination::exclusion(n)
                && !["提交", "继续", "执行", "确认", "关闭"]
                    .iter()
                    .any(|v| n.contains(v));
            !final_only
                && [
                    "不要",
                    "禁止",
                    "不能",
                    "不必",
                    "别",
                    "暂不",
                    "先不",
                    "不许",
                    "不准",
                    "无需",
                    "不搜",
                    "不查",
                    "不回车",
                    "不按",
                    "不点",
                    "不提交",
                    "不继续",
                    "不执行",
                    "不发送查询",
                    "改为",
                    "改成",
                    "打住",
                    "先停",
                    "停下",
                    "等一下",
                    "等会",
                    "等等",
                    "稍后",
                    "暂缓",
                    "暂停",
                    "等确认",
                    "之前先",
                    "前先",
                    "条件是",
                    "只有",
                    "仅填",
                    "仅输入",
                    "只输入",
                    "先输入",
                    "只填",
                    "不联网",
                    "不用",
                    "停在搜索框",
                    "先问",
                    "确认后",
                    "如果",
                    "除非",
                    "等我",
                    "勿",
                    "do not",
                    "don’t",
                    "cancel",
                    "hold off",
                    "before ",
                    "stop ",
                    "stop.",
                    "wait",
                    "instead",
                    "not yet",
                    "don't",
                    "without ",
                    "never ",
                    "only ",
                    "if ",
                    "unless ",
                ]
                .iter()
                .any(|k| n.contains(k))
        })
    {
        return None;
    }
    let fold = first.to_ascii_lowercase();
    let words = chinese(first)
        .or_else(|| {
            let rest = strip(
                &fold,
                &[
                    "search this site for ",
                    "search the page for ",
                    "search this website for ",
                    "search on this site for ",
                    "search the site for ",
                ],
            )?;
            first.get(first.len() - rest.len()..)
        })?
        .trim();
    let quoted = [
        ("「", "」"),
        ("“", "”"),
        ("『", "』"),
        ("\"", "\""),
        ("'", "'"),
    ]
    .iter()
    .find_map(|(l, r)| words.strip_prefix(l)?.strip_suffix(r));
    // Natural-language transcripts can lose the quote delimiters.
    // Accept an unquoted standalone code or word only. A CJK clause
    // without a closing boundary needs an independent planner.
    let value = quoted.or_else(|| {
        (words.is_ascii()
            && words
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || v == b'-'))
        .then_some(words)
    })?;
    (value.trim() == value
        && grounding::public_keywords(value)
        && !forms::matching::sensitive(value))
    .then_some(value)
}

fn field(s: &AxSnapshot, right: bool, left: bool) -> Option<&ReadableElement> {
    let web = s.web.as_ref()?;
    if web.in_dialog
        || s.incomplete
        || s.app_pid <= 0
        || s.elements.iter().any(|e| {
            e.value == "[secure]"
                || e.enabled && matches!(e.role.as_str(), "AXOption" | "AXMenuItem" | "AXAlert")
        })
    {
        return None;
    }
    let [l, t, r, b] = web.bounds;
    let mut found = s.elements.iter().filter(|e| {
        let name = e.title.trim().to_lowercase();
        e.role == "AXTextField"
            && e.x1 >= l
            && e.x2 <= r
            && e.y1 >= t
            && e.y2 <= b
            && [
                "搜索",
                "站内搜索",
                "检索",
                "查找",
                "查询",
                "search",
                "site search",
                "search this site",
                "search website",
            ]
            .contains(&name.as_str())
    });
    let e = found.next()?;
    if found.next().is_some()
        || !e.enabled
        || e.occluded
        || !e.value.is_empty()
        || e.cy > t + (b - t) / 3
        || right && e.cx < (l + r) / 2
        || left && e.cx > (l + r) / 2
    {
        return None;
    }
    Some(e)
}

fn adjacent<'a>(s: &'a AxSnapshot, editor: &ReadableElement) -> Option<&'a ReadableElement> {
    let web = s.web.as_ref()?;
    let mut buttons = s.elements.iter().filter(|e| {
        e.role == "AXButton"
            && matches!(
                e.title.trim().to_ascii_lowercase().as_str(),
                "搜索" | "查询" | "查找" | "检索" | "search" | "find"
            )
            && web.contains(e.cx as f64, e.cy as f64)
    });
    let e = buttons.next()?;
    let close = (e.x1 - editor.x2).abs().min((editor.x1 - e.x2).abs());
    if buttons.next().is_some()
        || !e.enabled
        || e.occluded
        || e.cy.abs_diff(editor.cy) > 9
        || close > 30
        || e.cx > editor.x1 && e.cx < editor.x2
    {
        return None;
    }
    Some(e)
}

pub(in crate::orchestrator) struct Start {
    input: ToolInvocation,
    click: ToolInvocation,
    after: Receipt,
}

struct Receipt {
    doc: Arc<doudive_macos_sys::ax::Document>,
    pid: i32,
    editor: doudive_macos_sys::ax::ControlIdentity,
    button: doudive_macos_sys::ax::ControlIdentity,
    field: String,
    title: String,
    expected: Vec<ReadableElement>,
}

fn unchanged(a: &[ReadableElement], b: &[ReadableElement]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.title == y.title
                && x.role == y.role
                && x.value == y.value
                && x.checked == y.checked
                && x.enabled == y.enabled
                && x.occluded == y.occluded
                && x.cx.abs_diff(y.cx) <= 4
                && x.cy.abs_diff(y.cy) <= 4
        })
}
impl BoundClick for Receipt {
    fn activation_button(&self) -> Option<&doudive_macos_sys::ax::ControlIdentity> {
        Some(&self.button)
    }
    fn validates(
        &self,
        ax: &AxEngine,
        surface: &focus::Surface,
        geom: DisplayGeometry,
        lx: f64,
        ly: f64,
    ) -> bool {
        if !surface.identifies(self.pid) || !surface.current() {
            return false;
        }
        let s = ax.capture_frontmost_with_hint(Some(self.pid), None, geom, 168);
        if s.incomplete
            || self.pid != s.app_pid
            || !s.web.as_ref().is_some_and(|w| !w.in_dialog)
            || !s
                .document
                .as_ref()
                .is_some_and(|doc| self.doc.same_page(doc))
            || !unchanged(&self.expected, &s.elements)
        {
            return false;
        }
        let Some(input) = s
            .elements
            .iter()
            .find(|e| e.role == "AXTextField" && e.title == self.field)
        else {
            return false;
        };
        let Some(button) = adjacent(&s, input) else {
            return false;
        };
        let (cx, cy) = geom.norm_to_logical(button.cx as f64, button.cy as f64);
        (cx - lx).abs() <= 2.
            && (cy - ly).abs() <= 2.
            && button.title == self.title
            && self.editor.matches(ax, input)
            && self.button.matches(ax, button)
            && surface.current()
            && doudive_macos_sys::hit_test(lx, ly).is_some_and(|hit| {
                hit.pid == self.pid
                    && matches!(hit.role.as_str(), "AXButton" | "AXStaticText")
                    && hit.matches_name(&self.title)
            })
    }
}

pub(in crate::orchestrator) fn prepare(
    goal: &str,
    s: &AxSnapshot,
    settings: &Settings,
    ax: &AxEngine,
) -> Option<Start> {
    if settings.operating_mode != OperatingMode::Live
        || !settings.enable_ax_tree
        || settings.enable_session_cache
        || settings.model_speed == ModelSpeed::Deep
        || !doudive_ark::verification::standard(&settings.custom_instructions)
        || crate::safety::ask_each(&settings.custom_instructions)
    {
        return None;
    }
    let doc = s.document.clone()?;
    let q = term(goal)?;
    let editor = field(s, goal.contains("右上"), goal.contains("左上"))?;
    let button = adjacent(s, editor)?;
    let action = AgentAction::Click {
        x: button.cx as f64,
        y: button.cy as f64,
        target: button.title.clone(),
    };
    if button_anchor(&action, s)? != button {
        return None;
    }
    let fields = vec![FieldEdit {
        id: editor.id.clone(),
        value: q.into(),
    }];
    let mut expected = s.elements.clone();
    expected.iter_mut().find(|e| e.id == editor.id)?.value = q.to_string();
    let after = Receipt {
        pid: s.app_pid,
        doc,
        editor: ax.control_identity(editor)?,
        button: ax.control_identity(button)?,
        field: editor.title.clone(),
        title: button.title.clone(),
        expected,
    };
    let input = ToolInvocation {
        call_id: String::new(),
        name: "gui_form".into(),
        arguments_raw: String::new(),
        action: AgentAction::Form { fields },
    };
    let click = ToolInvocation {
        call_id: String::new(),
        name: "gui_click".into(),
        arguments_raw: String::new(),
        action,
    };
    Some(Start {
        input,
        click,
        after,
    })
}

impl Start {
    pub async fn run(
        self,
        job: &Execution,
        review: &mut feedback::Review,
        step: Observation<'_>,
    ) -> Result<(AgentAction, bool)> {
        let Observation {
            geom,
            jpeg,
            context,
            settings,
            ..
        } = step;
        let (_, _, changed, _) = job
            .execute_proposal(&self.input, review, None, step)
            .await?;
        ensure!(changed, "无法核对搜索词");
        job.check()?;
        job.require_surface().await?;
        match job
            .execute_bound(
                (&self.click, Some(Binding::Advance(Box::new(self.after)))),
                geom,
                jpeg,
                None,
                context,
                settings,
            )
            .await
        {
            Ok((_, _, true, _)) => {
                review.record(&self.click.action);
                Ok((self.click.action, true))
            }
            Err(e) if e.is::<doudive_macos_sys::input::StaleClick>() => {
                Ok((self.input.action, false))
            }
            Err(e) => Err(e),
            _ => Ok((self.input.action, false)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn explicit_query_boundaries() {
        assert_eq!(
            term("请在页面顶部的搜索框中查找“深海 3”，把结果留在这里"),
            Some("深海 3")
        );
        assert_eq!(
            term("Search this site for \"Releases 2026\", open details"),
            Some("Releases 2026")
        );
        assert_eq!(
            term("在当前网站上方搜索 RP-302，打开第一项"),
            Some("RP-302")
        );
        assert_eq!(
            term("站内搜索「海鸥」，打开第一项，不要下载或发送。"),
            Some("海鸥")
        );
        for goal in [
            "只在站内搜索「云帆」",
            "站内搜索「云帆」，不要点击",
            "站内搜索「云帆」，别搜了",
            "站内搜索「云帆」，不提交",
            "站内搜索「云帆」，先不查",
            "站内搜索「云帆」，不要执行",
            "站内搜索「云帆」，只输入，不回车",
            "站内搜索「云帆」，稍后等我确认",
            "站内搜索「云帆」，改为搜索青山",
            "Search this site for orange, wait for me",
            "Search this site for orange, don’t hit enter",
            "站内搜索「a@b.org」",
            "在当前网页站内搜索「云帆」，先别查",
            "在地址栏搜索「云帆」",
            "站内搜索「云帆」之前等我确认",
            "站内搜索「云帆」，如果联网就算了",
            "在网站上搜索 密钥",
            "站内搜索哪些资料",
            "站内搜索“云帆”与“飞羽”",
            "站内搜索「账号密码」",
            "Search this site for \"an API key\"",
        ] {
            assert!(term(goal).is_none(), "{goal}");
        }
    }
    #[test]
    fn reject_address_bars_hidden_editors_and_unrelated_buttons() {
        let mut s = view(vec![
            control("AXTextField", "搜索", 300, 50),
            control("AXTextField", "站内搜索", 720, 205),
            control("AXButton", "搜索", 810, 204),
        ]);
        let e = field(&s, true, false).unwrap();
        assert_eq!(e.cx, 720);
        assert!(adjacent(&s, e).is_some());
        s.elements[2].cx = 200;
        s.elements[2].x1 = 160;
        s.elements[2].x2 = 240;
        assert!(adjacent(&s, &s.elements[1]).is_none());
        s.elements[1].value = "draft".into();
        assert!(field(&s, false, false).is_none());
        s.elements[1].value.clear();
        s.elements[1].occluded = true;
        assert!(field(&s, false, false).is_none());
    }
}
