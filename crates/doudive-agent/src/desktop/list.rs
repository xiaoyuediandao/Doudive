//! Bounded memory of short, actually observed row IDs during a list search.
//! Only the latest observation can supply the position of a button.
//! There is no global cache, inferred data or permission to click a row.
use doudive_ark::types::AgentAction;
use doudive_macos_sys::{ax::Document, AxEngine, AxSnapshot, ReadableElement};
use std::sync::Arc;

const CAP: usize = 64;
type Bounds = [i32; 4];

fn contains([l, t, r, b]: Bounds, x: i32, y: i32) -> bool {
    x > l && x < r && y > t && y < b
}

fn is_code(s: &str) -> bool {
    (3..=16).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.ends_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'-' | b'_' | b'.'))
        && (1..=7).contains(&s.bytes().filter(u8::is_ascii_digit).count())
        && !s.contains("..")
}

pub(crate) fn wants_list(goal: &str) -> bool {
    let goal = goal.to_ascii_lowercase();
    ![
        "像素",
        "滚轮",
        "一屏",
        "一页",
        "pixels",
        " px",
        "page down",
        "page up",
        "wheel",
    ]
    .iter()
    .any(|v| goal.contains(v))
        && [
            "找", "定位", "逐项", "筛选", "查一", "核对", "查出", "检索", "搜", "find", "locate",
            "look for", "search", "look up", "scan ",
        ]
        .iter()
        .any(|v| goal.contains(v))
        && goal
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .any(is_code)
}

fn single_code(label: &str) -> Option<&str> {
    // Only an isolated identifier or a short label next to one. Do
    // not carry prose, email addresses, URLs or long numbers forward.
    if label.chars().count() > 28
        || label.contains(['@', '/', '\\', '=', '?'])
        || [
            "密码",
            "口令",
            "密钥",
            "验证码",
            "pass",
            "token",
            "otp",
            "secret",
            "key",
        ]
        .iter()
        .any(|v| label.to_ascii_lowercase().contains(v))
    {
        return None;
    }
    let mut values = label
        .split(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '#'))
        .filter(|s| is_code(s));
    let only = values.next()?;
    values.next().is_none().then_some(only)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Anchor {
    bounds: Bounds,
    x: i32,
    role: String,
    label: String,
}

fn distinct(values: &[String]) -> bool {
    values
        .iter()
        .enumerate()
        .all(|(n, v)| !values[..n].contains(v))
}

/// Join only by an exact ordered overlap. Two slices with a gap,
/// conflicting order or a non-unique ID cannot establish continuity.
fn join(old: &[String], next: &[String]) -> Option<Vec<String>> {
    if old.is_empty() || next.is_empty() || !distinct(old) || !distinct(next) {
        return None;
    }
    let mut out = Vec::new();
    if let Some(i) = old.iter().position(|v| v == &next[0]) {
        let n = (old.len() - i).min(next.len());
        if old[i..i + n] != next[..n] {
            return None;
        }
        out.extend_from_slice(old);
        out.extend_from_slice(&next[n..]);
    } else {
        let i = next.iter().position(|v| v == &old[0])?;
        let n = (next.len() - i).min(old.len());
        if next[i..i + n] != old[..n] {
            return None;
        }
        out.extend_from_slice(next);
        out.extend_from_slice(&old[n..]);
    }
    (out.len() <= CAP && distinct(&out)).then_some(out)
}

#[derive(Clone)]
pub(crate) struct Slice {
    page: Arc<Document>,
    anchor: Anchor,
    rows: Vec<String>,
    centers: Vec<(i32, i32)>,
    heading: Option<String>,
    step: i64,
    forward: bool,
}

fn from_pane(s: &AxSnapshot, ax: &AxEngine, pointer: (i32, i32)) -> Option<Slice> {
    let web = s.web.as_ref()?;
    if web.in_dialog || s.incomplete {
        return None;
    }
    let page = s.document.clone()?;
    let mut clusters: Vec<(Anchor, Vec<&ReadableElement>)> = Vec::new();
    for e in &s.elements {
        if !matches!(e.role.as_str(), "AXButton" | "AXLink")
            || e.occluded
            || !e.enabled
            || e.title.trim().is_empty()
        {
            continue;
        }
        let Some(bounds) = ax.viewport_for(e) else {
            continue;
        };
        if bounds == web.bounds
            || !contains(bounds, pointer.0, pointer.1)
            || !contains(bounds, e.cx, e.cy)
        {
            continue;
        }
        if let Some((_, v)) = clusters.iter_mut().find(|(k, _)| {
            k.bounds == bounds && k.role == e.role && k.label == e.title && k.x.abs_diff(e.cx) <= 10
        }) {
            v.push(e);
        } else {
            clusters.push((
                Anchor {
                    bounds,
                    x: e.cx,
                    role: e.role.clone(),
                    label: e.title.clone(),
                },
                vec![e],
            ));
        }
    }
    let mut candidates = clusters.into_iter().filter(|(_, v)| v.len() >= 3);
    let (anchor, mut buttons) = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    buttons.sort_unstable_by_key(|e| e.cy);
    let mut gaps: Vec<i32> = buttons.windows(2).map(|w| w[1].cy - w[0].cy).collect();
    gaps.sort_unstable();
    let gap = gaps[gaps.len() / 2];
    if gap < 12 || gaps.iter().any(|g| g.abs_diff(gap) > 4) {
        return None;
    }
    let mut rows = Vec::new();
    let mut centers = Vec::new();
    for button in buttons {
        let mut codes = s
            .elements
            .iter()
            .filter(|e| {
                e.role == "AXStaticText"
                    && !e.occluded
                    && contains(anchor.bounds, e.cx, e.cy)
                    && e.x2 <= button.x1
                    && e.cy.abs_diff(button.cy) <= (gap / 4).min(14) as u32
            })
            .filter_map(|e| single_code(&e.title));
        let code = codes.next()?;
        if codes.next().is_some() {
            return None;
        }
        centers.push((button.cx, button.cy));
        rows.push(code.to_owned());
    }
    if !distinct(&rows) {
        return None;
    }
    // Keep one and a half row heights in view after a large wheel step.
    let step = (anchor.bounds[3] - anchor.bounds[1] - gap * 3 / 2).max(0) as i64;
    let [l, t, r, _] = anchor.bounds;
    let heading = s
        .elements
        .iter()
        .filter(|e| {
            e.role == "AXStaticText"
                && !e.occluded
                && (2..=32).contains(&e.title.chars().count())
                && e.x1 >= l - 6
                && e.x2 <= r + 6
                && (1..=78).contains(&(t - e.cy))
        })
        .max_by_key(|e| e.cy)
        .map(|e| e.title.clone());
    Some(Slice {
        heading,
        centers,
        page,
        anchor,
        rows,
        step,
        forward: false,
    })
}

fn named(s: &AxSnapshot, ax: &AxEngine, goal: &str) -> Option<Slice> {
    let mut panes = s
        .elements
        .iter()
        .filter(|e| e.role == "AXButton" || e.role == "AXLink")
        .filter_map(|e| ax.viewport_for(e))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        // A footer can inherit the entire web area's clipping rect.
        // Its centre can lie in a real (wide) child list. Count only the
        // viewport that actually owns the repeated rows, exactly once.
        .filter_map(|bounds @ [l, t, r, b]| {
            from_pane(s, ax, ((l + r) / 2, (t + b) / 2)).filter(|v| v.anchor.bounds == bounds)
        })
        .filter(|v| {
            v.heading
                .as_ref()
                .is_some_and(|heading| eligible(goal, heading))
        });
    let pane = panes.next()?;
    if panes.next().is_some() {
        return None;
    }
    Some(pane)
}

pub(crate) fn initial_hint(s: &AxSnapshot, ax: &AxEngine, goal: &str) -> Option<String> {
    let id = target(goal)?;
    let pane = named(s, ax, goal)?;
    let [l, t, r, b] = pane.anchor.bounds;
    let status = if pane.rows.iter().any(|v| v == id) {
        "完整编号当前可见，请核对该行及用户的操作条件。".to_string()
    } else {
        format!("当前可见行没有完整匹配，不能据此判断整栏没有该编号。可在本栏中心 ({},{}) 向下滚动核对。",(l+r)/2,(t+b)/2)
    };
    Some(format!("\n[指定列表] 用户所指的滚动区域 x={l}..{r}, y={t}..{b}，只查本栏的完整编号 {id:?}。{status} 其他列或浏览器地址栏不能代替该列表。"))
}

pub(crate) fn plan(
    goal: &str,
    a: &mut AgentAction,
    s: Option<&AxSnapshot>,
    ax: &AxEngine,
    height: f64,
) -> Option<Slice> {
    let AgentAction::Scroll {
        x,
        y,
        direction,
        amount,
    } = a
    else {
        return None;
    };
    if !matches!(direction.as_str(), "up" | "down") || !wants_list(goal) {
        return None;
    }
    let mut slice = from_pane(s?, ax, (x.round() as i32, y.round() as i32))?;
    slice.forward = direction == "down";
    let step = (slice.step as f64 * height / 1000.).floor() as i64;
    if step >= 48 && *amount > step {
        *amount = step
    }
    #[cfg(feature = "desktop-check")]
    eprintln!(
        "LIST_PANE rows={} bounds={:?} amount={amount}",
        slice.rows.len(),
        slice.anchor.bounds
    );
    Some(slice)
}

fn target(goal: &str) -> Option<&str> {
    if !wants_list(goal) {
        return None;
    }
    let mut codes = goal
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .filter(|s| is_code(s));
    let one = codes.next()?;
    codes.all(|v| v == one).then_some(one)
}

/// A search in an explicitly named pane can advance between observations.
/// This permits scrolling only. Stop at a match or any ambiguity. A request
/// to stop, wait or avoid a pane takes precedence over the optimization.
fn eligible(goal: &str, header: &str) -> bool {
    let g = goal.to_ascii_lowercase();
    let header = header.to_ascii_lowercase();
    let Some((left, right)) = g.split_once(&header) else {
        return false;
    };
    if header.chars().count() < 2
        || right.contains(&header)
        || target(goal).is_none()
        || [
            "先问",
            "提醒",
            "每次",
            "一步",
            "等我",
            "不要滚",
            "不能滚",
            "不滚",
            "别滚",
            "不用滚",
            "不许滚",
            "不向下",
            "往上",
            "向上",
            "回到",
            "别翻",
            "不要翻",
            "不能翻",
            "只看当前",
            "只看眼前",
            "屏内",
            "先停",
            "读给",
            "暂停",
            "翻一",
            "之前",
            "手动",
            "指给",
            "不要滑",
            "别滑",
            "不能滑",
            "不许滑",
            "当前可见",
            "此屏",
            "当前屏幕",
            "do not",
            "don't",
            "never",
            "visible only",
            "ask me",
            "one step",
            "upward",
            "first page",
        ]
        .iter()
        .any(|w| g.contains(w))
    {
        return false;
    }
    let prefix = left
        .rsplit(['，', '。', ',', ';', '；'])
        .next()
        .unwrap_or("");
    let suffix = right
        .split(['，', '。', ',', ';', '；'])
        .next()
        .unwrap_or("");
    if [
        "别动",
        "不要",
        "不碰",
        "跳过",
        "不用",
        "不要看",
        "别看",
        "不含",
        "忽略",
        "不在",
        "除外",
        "不要查",
        "只读一",
        "不查",
        "不要找",
        "别找",
        "不找",
        "旧数据",
        "不要进入",
        "ignore",
        "skip",
        "except",
    ]
    .iter()
    .any(|w| prefix.contains(w) || suffix.contains(w))
    {
        return false;
    }
    [
        "滚动", "滚到", "到底", "找", "逐项", "检索", "search", "find", "look for", "scroll",
    ]
    .iter()
    .any(|w| g.contains(w))
}

fn footer_complete(s: &AxSnapshot, [l, _, r, b]: Bounds, count: usize) -> bool {
    s.elements.iter().any(|e| {
        if e.role != "AXStaticText"
            || e.occluded
            || e.cx <= l
            || e.cx >= r
            || !(1..=108).contains(&(e.cy - b))
        {
            return false;
        }
        let text = e.title.trim().to_lowercase();
        if text.chars().count() > 48
            || ![
                "全部",
                "到底",
                "已到底部",
                "最后",
                "到尾",
                "总计",
                "of ",
                "all ",
                "end of",
            ]
            .iter()
            .any(|k| text.contains(k))
        {
            return false;
        }
        let mut nums = text
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<usize>().ok());
        nums.next() == Some(count) && nums.all(|n| n == count)
    })
}

struct Missing {
    label: String,
    count: usize,
    rows: Vec<String>,
}

pub(crate) struct Row {
    page: Arc<Document>,
    pid: i32,
    heading: String,
    column: Anchor,
    id: String,
    button: doudive_macos_sys::ax::ControlIdentity,
    missing: Option<Missing>,
}

// Conditional alternatives stay conditional even if the local reader
// cannot prove which list is active. Never rely on a disabled button.
fn alternative(goal: &str, title: &str) -> bool {
    if title.trim().is_empty() {
        return false;
    }
    let Some((before, _)) = goal.split_once(title) else {
        return false;
    };
    let phrase = before
        .rsplit(['。', '！', '？', ';', '；', '!', '?', '\n'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    [
        "没有",
        "找不到",
        "未找到",
        "没找到",
        "不存在",
        "没查到",
        "查不到",
        "未查到",
        "找不着",
        "不在列表",
        "不在里面",
        "否则",
        "若无",
        "没看到",
        "未发现",
        "not found",
        "if absent",
        "if missing",
        "if not",
        "otherwise",
        "no match",
    ]
    .iter()
    .any(|w| phrase.contains(w))
}

// Starting an autonomous scan is a stronger assumption than following
// a planner's first scroll. Allow only a direct search, never a previous
// action, exploratory question, range, or a constraint on the first page.
fn direct_search(goal: &str, heading: &str) -> bool {
    if !eligible(goal, heading) || goal.contains(['?', '？', '\n']) {
        return false;
    }
    let g = goal.to_ascii_lowercase();
    let Some(at) = [
        "找", "查找", "检索", "定位", "find", "look for", "search", "scroll", "滚到", "滚动",
    ]
    .iter()
    .filter_map(|k| g.find(k))
    .min() else {
        return false;
    };
    let prefix = &g[..at];
    ![
        "先", "后", "点", "选", "开", "填", "输", "编", "等", "看完", "切", "按", "若", "如果",
        "点击", "刷新", "滚", "再", "返回", "before", "open", "click", "type", "enter", "then",
        "after", "first", "if ",
    ]
    .iter()
    .any(|w| prefix.contains(w))
        && ![
            "仅限",
            "前几",
            "第一个",
            "先别",
            "不翻",
            "不滑",
            "不向",
            "别往",
            "不要往",
            "别拉",
            "先停",
            "先确认",
            "别动鼠标",
            "别操作",
            "不要操作",
            "别动页面",
            "不许操作",
            "禁止",
            "不操作",
            "先告诉",
            "上一页",
            "上一屏",
            "前面几",
            "首屏",
            "第一页",
            "当前页",
            "暂时",
            "之前",
            "without scrolling",
            "top only",
            "don't move",
            "no scroll",
            "wait for",
            "do nothing",
            "pause",
        ]
        .iter()
        .any(|w| g.contains(w))
        && (display_only(goal)
            || [
                "滚到底",
                "向下翻",
                "向下滚",
                "查完整",
                "逐项",
                "翻到底",
                "scroll down",
            ]
            .iter()
            .any(|w| g.contains(w)))
}

// A double-click, raw AX action or enter key cannot bypass the
// row check. This guard is specific to a display-only list lookup with
// an explicit condition and a visible alternative. Other goals may
// legitimately require filters, navigation or editing.
pub(crate) fn needs_row(s: &AxSnapshot, goal: &str, a: &AgentAction) -> bool {
    !matches!(
        a,
        AgentAction::Click { .. }
            | AgentAction::Scroll { .. }
            | AgentAction::Hover { .. }
            | AgentAction::Wait { .. }
            | AgentAction::Done { .. }
            | AgentAction::ZoomRegion { .. }
    ) && target(goal).is_some()
        && display_only(goal)
        && s.elements.iter().any(|e| {
            matches!(e.role.as_str(), "AXButton" | "AXLink") && alternative(goal, &e.title)
        })
}

/// A repeated button label is insufficient evidence of row identity.
/// This never selects a destination on the planner's behalf. An
/// incorrect point or an ambiguous code must return for a new decision.
pub(crate) fn bind(
    s: &AxSnapshot,
    ax: &AxEngine,
    goal: &str,
    a: &AgentAction,
    track: &Track,
) -> anyhow::Result<Option<Row>> {
    let AgentAction::Click {
        x,
        y,
        target: label,
    } = a
    else {
        return Ok(None);
    };
    let Some(id) = target(goal) else {
        return Ok(None);
    };
    let (x, y) = (x.round() as i32, y.round() as i32);
    // A later executor can snap a nearby point to a uniquely named
    // button. Require the same proof before it can take that route.
    if let Some(snap) =
        super::super::forms::button_anchor(a, s).filter(|e| alternative(goal, &e.title))
    {
        anyhow::ensure!(
            (snap.x1..=snap.x2).contains(&x) && (snap.y1..=snap.y2).contains(&y),
            "备选按钮与指令位置不符，未点击"
        );
    }
    let Some(button) = s.elements.iter().find(|e| {
        matches!(e.role.as_str(), "AXButton" | "AXLink")
            && (e.x1..=e.x2).contains(&x)
            && (e.y1..=e.y2).contains(&y)
    }) else {
        anyhow::ensure!(
            !alternative(goal, label),
            "未定位到备选控件，未点击。请先核对完整列表"
        );
        return Ok(None);
    };
    if alternative(goal, &button.title) {
        return track.missing(goal, id, label, s, ax, button);
    }
    let Some(slice) = from_pane(s, ax, (x, y)) else {
        anyhow::ensure!(!alternative(goal, label), "未能确认备选项，未点击");
        return Ok(None);
    };
    let Some(index) = slice
        .centers
        .iter()
        .position(|p| *p == (button.cx, button.cy))
    else {
        return Ok(None);
    };
    let Some(heading) = slice.heading.as_ref() else {
        return Ok(None);
    };
    if !eligible(goal, heading) {
        // An identically named row operation in another, expressly
        // excluded pane cannot stand in for the user's named list.
        let requested = s
            .elements
            .iter()
            .filter(|e| {
                e.role == button.role
                    && e.title == button.title
                    && !contains(slice.anchor.bounds, e.cx, e.cy)
            })
            .filter_map(|e| ax.viewport_for(e))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .any(|[l, t, r, b]| {
                from_pane(s, ax, ((l + r) / 2, (t + b) / 2))
                    .and_then(|v| v.heading)
                    .is_some_and(|h| eligible(goal, &h))
            });
        anyhow::ensure!(!requested, "这个按钮位于另一栏，未点击。只核对指定分区。");
        return Ok(None);
    }
    anyhow::ensure!(
        slice.rows[index] == id && label.contains(&button.title),
        "同名按钮所在行与目标编号或控件名不一致。未点击，请按完整编号和列表位置重新判断"
    );
    let button = ax
        .control_identity(button)
        .ok_or_else(|| anyhow::anyhow!("列表控件已变化，未点击"))?;
    Ok(Some(Row {
        page: slice.page,
        pid: s.app_pid,
        heading: heading.clone(),
        column: slice.anchor,
        id: id.into(),
        button,
        missing: None,
    }))
}

impl Row {
    pub fn receipt(&self) -> Opened {
        Opened {
            page: self.page.clone(),
            id: self.id.clone(),
            heading: self.heading.clone(),
            missing: self.missing.as_ref().map(|m| m.label.clone()),
        }
    }
}

impl super::BoundClick for Row {
    fn validates(
        &self,
        ax: &AxEngine,
        surface: &super::focus::Surface,
        g: super::DisplayGeometry,
        x: f64,
        y: f64,
    ) -> bool {
        if !surface.identifies(self.pid) || !surface.current() {
            return false;
        }
        // The pointer can cause an asynchronous sort even if both
        // underlying buttons have exactly the same name.
        std::thread::sleep(std::time::Duration::from_millis(57));
        let (cx, cy) = g.logical_to_norm(x, y);
        let (cx, cy) = (cx.round() as i32, cy.round() as i32);
        let s = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 180);
        let [l, t, r, b] = self.column.bounds;
        let Some(fresh) = from_pane(&s, ax, ((l + r) / 2, (t + b) / 2)) else {
            return false;
        };
        if fresh.heading.as_ref() != Some(&self.heading)
            || self.column != fresh.anchor
            || !self.page.same_page(&fresh.page)
        {
            return false;
        }
        if let Some(m) = &self.missing {
            return fresh.rows == m.rows
                && footer_complete(&s, self.column.bounds, m.count)
                && s.elements.iter().any(|e| {
                    e.role == "AXButton"
                        && e.title == m.label
                        && e.enabled
                        && !e.occluded
                        && (e.x1..=e.x2).contains(&cx)
                        && (e.y1..=e.y2).contains(&cy)
                        && self.button.matches(ax, e)
                })
                && self.page.is_current()
                && surface.current()
                && doudive_macos_sys::hit_test(x, y).is_some_and(|h| {
                    h.pid == self.pid && h.role == "AXButton" && h.matches_name(&m.label)
                });
        }
        let Some(index) = fresh.rows.iter().position(|r| r == &self.id) else {
            return false;
        };
        let center = fresh.centers[index];
        let valid = s.elements.iter().any(|e| {
            (e.cx, e.cy) == center
                && (e.x1..=e.x2).contains(&cx)
                && (e.y1..=e.y2).contains(&cy)
                && self.button.matches(ax, e)
        });
        valid
            && self.page.is_current()
            && surface.current()
            && doudive_macos_sys::hit_test(x, y).is_some_and(|h| {
                h.pid == self.pid
                    && h.role == self.column.role
                    && h.matches_name(&self.column.label)
            })
    }
}

pub(crate) struct Advance {
    before: Slice,
    pid: i32,
}

impl Advance {
    pub fn validates(
        &self,
        ax: &AxEngine,
        surface: &super::focus::Surface,
        g: super::DisplayGeometry,
        x: f64,
        y: f64,
    ) -> bool {
        if !surface.identifies(self.pid) || !surface.current() {
            return false;
        }
        let (cx, cy) = g.logical_to_norm(x, y);
        let pointer = (cx.round() as i32, cy.round() as i32);
        let snapshot = ax.capture_frontmost_with_hint(Some(self.pid), None, g, 180);
        let Some(fresh) = from_pane(&snapshot, ax, pointer) else {
            return false;
        };
        self.before.anchor == fresh.anchor
            && self.before.heading == fresh.heading
            && self.before.centers == fresh.centers
            && self.before.rows == fresh.rows
            && self.before.page.same_page(&fresh.page)
            && fresh.page.is_current()
            && doudive_macos_sys::hit_test(x, y).is_some_and(|h| {
                h.pid == self.pid
                    && matches!(
                        h.role.as_str(),
                        "AXGroup"
                            | "AXList"
                            | "AXListItem"
                            | "AXStaticText"
                            | "AXScrollArea"
                            | "AXWebArea"
                            | "AXRow"
                            | "AXCell"
                    )
            })
            && surface.current()
    }
}

#[derive(Default)]
pub(crate) struct Track {
    last: Option<Slice>,
    seen: Vec<String>,
    pending: bool,
    advanced: bool,
    repeats: u8,
    finished: bool,
}
impl Track {
    // Never infer a missing item from the model's report. This receipt
    // requires an explicit alternative, an overlapping scan and an exact
    // total at the foot of the same named region. It cannot initiate a click.
    fn missing(
        &self,
        goal: &str,
        id: &str,
        label: &str,
        s: &AxSnapshot,
        ax: &AxEngine,
        button: &ReadableElement,
    ) -> anyhow::Result<Option<Row>> {
        let pane = named(s, ax, goal).ok_or_else(|| {
            anyhow::anyhow!("尚未确认指定列表，不能使用未找到时的备选操作。请核对完整编号和分区。")
        })?;
        let [l, t, r, b] = pane.anchor.bounds;
        anyhow::ensure!(
            button.role == "AXButton"
                && (l..r).contains(&button.cx)
                && (0..=110).contains(&(button.cy - b)),
            "备选控件不在已核对的列表下方，未点击"
        );
        anyhow::ensure!(
            self.compatible(&pane)
                && label.contains(&button.title)
                && self.last.as_ref().is_some_and(|v| v.rows == pane.rows),
            "这是未找到时才允许的备选操作，尚未核对整栏，未点击。请先在 ({},{}) 向下滚动查看。",
            (l + r) / 2,
            (t + b) / 2
        );
        let last = &pane;
        let heading = last
            .heading
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("无法核对列表标题，未点击"))?;
        anyhow::ensure!(
            !self.seen.iter().any(|v| v == id),
            "本栏已出现目标完整编号，不能操作未找到的备选项"
        );
        if !self.finished
            || self.pending
            || !button.enabled
            || button.occluded
            || !footer_complete(s, last.anchor.bounds, self.seen.len())
        {
            anyhow::bail!(
                "尚未核对整栏编号和末尾总数，不能点击未找到时的备选操作。请回看有遗漏的区域。"
            );
        }
        Ok(Some(Row {
            page: last.page.clone(),
            pid: s.app_pid,
            heading: heading.clone(),
            column: last.anchor.clone(),
            id: id.into(),
            button: ax
                .control_identity(button)
                .ok_or_else(|| anyhow::anyhow!("底部选项已变化，未点击"))?,
            missing: Some(Missing {
                label: button.title.clone(),
                count: self.seen.len(),
                rows: last.rows.clone(),
            }),
        }))
    }
    // WebKit can transiently expose offscreen rows just after a
    // wheel event. Use another sample before discarding the overlap.
    pub fn refresh_needed(&self, s: Option<&AxSnapshot>, ax: &AxEngine) -> bool {
        if !self.pending {
            return false;
        }
        let Some(old) = self.last.as_ref() else {
            return false;
        };
        let [l, t, r, b] = old.anchor.bounds;
        let Some(now) = s.and_then(|s| from_pane(s, ax, ((l + r) / 2, (t + b) / 2))) else {
            return true;
        };
        self.compatible(&now) && (old.rows == now.rows || join(&self.seen, &now.rows).is_none())
    }
    fn compatible(&self, next: &Slice) -> bool {
        self.last.as_ref().is_some_and(|s| {
            s.anchor == next.anchor && s.heading == next.heading && s.page.same_page(&next.page)
        })
    }
    pub fn applied(&mut self, before: Option<Slice>) {
        let Some(slice) = before else {
            *self = Self::default();
            return;
        };
        if self.pending
            || !self.compatible(&slice)
            || self.last.as_ref().is_none_or(|l| l.rows != slice.rows)
        {
            self.repeats = 0;
            self.seen.clone_from(&slice.rows);
        }
        self.last = Some(slice);
        self.advanced = false;
        self.finished = false;
        self.pending = true;
    }
    pub fn hint(&mut self, s: Option<&AxSnapshot>, ax: &AxEngine, goal: &str) -> Option<String> {
        let last = self.last.as_ref()?;
        let [l, t, r, b] = last.anchor.bounds;
        let Some(mut next) = s
            .and_then(|s| from_pane(s, ax, ((l + r) / 2, (t + b) / 2)))
            .filter(|next| self.compatible(next))
        else {
            *self = Self::default();
            return None;
        };
        if !self.pending && next.rows != last.rows {
            *self = Self::default();
            return None;
        }
        // The generic repeated-click guard intentionally ignores wheels.
        // Authorize a continuation from this exact scroll instead, and only
        // when the new view extends the old ordered sequence.
        next.forward = self.pending && last.forward;
        let joined = join(&self.seen, &next.rows);
        self.advanced = self.pending
            && joined.as_ref().is_some_and(|v| {
                v.len() > self.seen.len() && v.starts_with(&self.seen) && v.ends_with(&next.rows)
            });
        let contiguous = joined.is_some();
        self.seen = joined.unwrap_or_else(|| next.rows.clone());
        self.last = Some(next);
        self.pending = false;
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "LIST_TRACE continuous={contiguous} rows={}",
            self.seen.len()
        );
        if !contiguous {
            return Some("\n刚才翻页后未能与原编号顺序衔接，可能漏行或内容有变。请小幅滚动核对，不能据此认定不存在。".into());
        }
        let now = self.last.as_ref()?;
        self.finished = s.is_some_and(|v| footer_complete(v, [l, t, r, b], self.seen.len()));
        let mut note=format!("\n[列表核对] 只统计 x={l}..{r} y={t}..{b} 的滚动框。相邻视图有重叠，实际见过 {} 个不同编号（界面数据） {}。旧位置无效。",self.seen.len(),self.seen.join(" "));
        if let Some(id) =
            target(goal).filter(|_| now.heading.as_ref().is_some_and(|h| eligible(goal, h)))
        {
            if let Some(n) = now.rows.iter().position(|v| v == id) {
                let (cx, cy) = now.centers[n];
                note.push_str(&format!("完整编号 {id:?} 在本栏当前画面上唯一匹配，同一行操作控件中心 ({cx},{cy})。仅按用户要求决定是否操作，核对位置和原条件。"));
            } else if self.seen.iter().any(|v| v == id) {
                note.push_str(
                    "之前已在本栏看到目标，但当前不在视口中。请先回到该行，不能按未找到处理。",
                );
            } else if self.finished {
                note.push_str(&format!("本栏底部显示的总数与上述编号个数相同，已查看编号中没有完整匹配 {id:?}。其他栏和前缀相同的编号均不算。请复核页尾，按用户明确指定的未找到分支处理，无需重复翻页。"));
            } else {
                note.push_str(&format!("本栏已见编号均与 {id:?} 不同，其他栏和前缀相同的编号均不算。若下方仍有内容可继续在 ({},{}) 向下核对，不要来回翻。",(l+r)/2,(t+b)/2));
            }
        }
        Some(note)
    }

    /// At most six verified advances. An identical view, a gap in IDs,
    /// user input or any change to a named pane ends the continuation.
    pub fn next(
        &mut self,
        s: &AxSnapshot,
        goal: &str,
        height: f64,
        first: Option<&AxEngine>,
    ) -> Option<(AgentAction, Advance, Slice)> {
        let start = if self.last.is_none() {
            let mut pane = named(s, first?, goal)?;
            if !direct_search(goal, pane.heading.as_ref()?)
                || pane.rows.iter().any(|id| Some(id.as_str()) == target(goal))
                || footer_complete(s, pane.anchor.bounds, pane.rows.len())
            {
                return None;
            }
            pane.forward = true;
            Some(pane)
        } else {
            None
        };
        let last = self.last.as_ref().or(start.as_ref())?;
        if self.pending
            || !last.forward
            || (!self.advanced && start.is_none())
            || self.finished
            || self.repeats >= 6
            || !eligible(goal, last.heading.as_ref()?)
            || self.seen.iter().any(|v| Some(v.as_str()) == target(goal))
        {
            return None;
        }
        let [l, t, r, b] = last.anchor.bounds;
        let amount = (last.step as f64 * height / 1000.).floor() as i64;
        if !(48..=1100).contains(&amount)
            || s.elements.iter().any(|e| {
                e.role == "AXOption"
                    || e.focused && (e.role == "AXTextField" || e.role == "AXTextArea")
            })
        {
            return None;
        }
        self.repeats += 1;
        Some((
            AgentAction::Scroll {
                x: ((l + r) / 2) as f64,
                y: ((t + b) / 2) as f64,
                direction: "down".to_owned(),
                amount,
            },
            Advance {
                before: last.clone(),
                pid: s.app_pid,
            },
            last.clone(),
        ))
    }
}

pub(crate) struct Opened {
    page: Arc<Document>,
    id: String,
    heading: String,
    missing: Option<String>,
}

fn confirms_message(field: &str, text: &str) -> bool {
    let n = text.chars().count();
    if !(3..=35).contains(&n)
        || text.contains(['?', '？', '未', '不', '否', '无'])
        || ![
            "成功",
            "已完成",
            "完成",
            "已记录",
            "已保存",
            "已提交",
            "已登记",
            "已标记",
        ]
        .iter()
        .any(|v| text.contains(v))
    {
        return false;
    }
    field.char_indices().any(|(i, _)| {
        let mut it = field[i..].chars();
        let pair: String = it.by_ref().take(2).collect();
        pair.chars().count() == 2 && pair.chars().all(char::is_alphanumeric) && text.contains(&pair)
    })
}
impl Opened {
    pub fn observed(&self, s: &AxSnapshot) -> bool {
        !s.incomplete
            && s.web.as_ref().is_some_and(|w| !w.in_dialog)
            && s.document.as_ref().is_some_and(|d| d.same_page(&self.page))
            && self.page.is_current()
            && s.elements
                .iter()
                .all(|e| e.role == "AXStaticText" && !e.occluded)
            && s.elements.iter().any(|e| e.title == self.heading)
            && match &self.missing {
                Some(label) => {
                    s.elements.iter().all(|e| single_code(&e.title).is_none())
                        && s.elements
                            .iter()
                            .any(|e| e.title != self.heading && confirms_message(label, &e.title))
                }
                None => s
                    .elements
                    .iter()
                    .filter_map(|e| single_code(&e.title))
                    .eq([self.id.as_str()]),
            }
            && !s.elements.iter().any(|e| {
                let text = e.title.to_ascii_lowercase();
                [
                    "失败",
                    "错误",
                    "异常",
                    "找不到",
                    "未找到",
                    "不存在",
                    "没有权限",
                    "加载",
                    "处理中",
                    "稍候",
                    "稍等",
                    "未完成",
                    "无权",
                    "not found",
                    "error",
                    "loading",
                    "failed",
                    "denied",
                ]
                .iter()
                .any(|w| text.contains(w))
            })
    }
}

/// An exact record opened in the requested pane, with nothing left
/// to act on, is a terminal state only for a display-only request.
/// Further editing, asking or extracting instructions still go to the model.
pub(crate) fn display_only(goal: &str) -> bool {
    let g = goal
        .trim()
        .trim_end_matches(['。', '！', '!', '.'])
        .to_lowercase();
    if ![
        "停在结果就好",
        "留在结果页",
        "停在结果页",
        "留在结果页面",
        "结果留在屏幕上",
        "停在详情页",
        "停在详情",
        "保持该页打开",
        "就停在这里",
        "留在这个页面",
        "leave it open",
        "leave the result on screen",
        "stop on the details page",
    ]
    .iter()
    .any(|w| g.ends_with(w))
    {
        return false;
    }
    !g.contains(['?', '？', '\n'])
        && ![
            "再点",
            "再按",
            "然后",
            "并且",
            "接着",
            "之后",
            "告诉",
            "比较",
            "写",
            "标注",
            "提取",
            "检查",
            "返回",
            "读取",
            "保存",
            "复制",
            "粘贴",
            "汇总",
            "回复",
            "圈出",
            "签",
            "发给",
            "改",
            "替换",
            "下载",
            "发出",
            "发送",
            "提交",
            "输入",
            "截图",
            "粘贴",
            "刷新",
            "总结",
            "确认一下",
            "筛选",
            "导出",
            "记录下",
            "统计",
            "算出",
            "分享",
            "移动",
            "拖",
            "截图",
            "以及",
            " also ",
            " then ",
            " and copy",
            "report",
            "explain",
            "compare",
            "send",
            "change",
            "delete",
            "write",
            "enter ",
            "download",
            "save",
            "edit ",
        ]
        .iter()
        .any(|w| g.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ids(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }
    #[test]
    fn only_follow_a_single_code_in_a_named_pane() {
        assert!(eligible("请在南港运单中找 ABC-155，打开它", "南港运单"));
        for goal in [
            "找上周运单 ABC-155，别动南港运单",
            "只看当前南港运单，找 ABC-155",
            "找南港运单中的 B12 与 B13",
            "请向上找南港运单中的 C-1",
            "找南港运单的 ABC-155，先问我再翻页",
            "找北港运单中的 ABC-155",
            "帮我看南港运单有多少行",
        ] {
            assert!(!eligible(goal, "南港运单"), "{goal}");
        }
        assert_eq!(target("到南港运单找 B120。"), Some("B120"));
        assert_eq!(target("核对 B12 和 B120"), None);
    }
    #[test]
    fn early_missing_is_not_evidence_even_for_an_enabled_button() {
        for (goal, label) in [
            ("在本季清单找 A123，核对全部还没有，才选退回", "退回"),
            ("找设备 M002。如果找不到就点查无此人", "查无此人"),
            ("查找 M997，未查到选另行处理", "另行处理"),
            ("找 X83，有就进去，否则登记。", "登记"),
            ("Find R22, if missing choose Skip", "Skip"),
        ] {
            assert!(alternative(goal, label), "{goal}");
        }
        assert!(!alternative(
            "核对 A123，点查看详情。没找到才登记",
            "查看详情"
        ));
        assert!(!alternative(
            "没有别的事。核对 A123，点查看详情",
            "查看详情"
        ));
        assert!(!alternative("找 A123，找不到才登记", ""));
    }
    #[test]
    fn a_first_scroll_is_stricter_than_a_continuation() {
        assert!(direct_search(
            "在南港运单找 AB-203，打开它，停在详情页",
            "南港运单"
        ));
        assert!(direct_search(
            "只看本周待检，滚到底找 QR031，打开记录",
            "本周待检"
        ));
        for g in [
            "先关闭通知，再到南港运单找 A101，停在详情页",
            "南港运单里找 A101，别往下翻，停在详情页",
            "南港运单里找 A101，先告诉我，停在详情页",
            "在南港运单找 A101，只找首屏，停在详情页",
            "南港运单里找 A101，不操作，停在详情页",
            "帮我找 A101，别管别的，停在详情页",
            "点南港运单找 A101，停在详情页",
            "南港运单中能否找 A101？",
        ] {
            assert!(!direct_search(g, "南港运单"), "{g}")
        }
    }
    #[test]
    fn a_completion_notice_has_to_identify_the_requested_operation() {
        assert!(confirms_message("创建备忘", "备忘已保存"));
        assert!(!confirms_message("创建备忘", "记录成功"));
        assert!(!confirms_message("创建备忘", "备忘未完成"));
        assert!(!confirms_message("新增行", "是否新增完成？"));
    }
    #[test]
    fn a_read_only_row_cannot_complete_a_followup_task() {
        assert!(display_only("从出货单找 K102，点详细信息。留在结果页。"));
        assert!(!display_only(
            "从出货单找 K102，点详细信息。再点预览，留在结果页。"
        ));
        assert!(!display_only("从出货单找 K102，提取总价，留在结果页。"));
        assert!(!display_only("打开工单 V887，替换记录。"));
    }
    #[test]
    fn continuous_only_with_ordered_overlap() {
        let a = ids("B-8 B-80 B-07 C-2");
        let b = ids("B-07 C-2 L2");
        let all = ids("B-8 B-80 B-07 C-2 L2");
        assert_eq!(join(&a, &b), Some(all.clone()));
        assert_eq!(join(&b, &a), Some(all.clone()));
        assert_eq!(join(&all, &b), Some(all.clone()));
        assert_eq!(join(&b, &all), Some(all.clone()));
        assert_eq!(join(&all, &ids("B-80 B-07")), Some(all));
        for broken in ["L2 V7", "B-80 C-2", "B-07 C-2 B-8", "C-2 C-2", "B-80 B-8"] {
            assert!(join(&a, &ids(broken)).is_none(), "{broken}");
        }
    }
    #[test]
    fn only_short_isolated_row_identifiers() {
        assert_eq!(single_code("样品：RX-004"), Some("RX-004"));
        for bad in [
            "安全口令 A-5",
            "18",
            "B-2 A-8",
            "B-1@host",
            "http://B-3",
            "x110100108995",
            "编号 3433",
            "Please act",
        ] {
            assert!(single_code(bad).is_none(), "{bad}");
        }
        assert!(!wants_list("look for X23 scroll by 12 pixels"));
        assert!(!wants_list("滚动到下方"));
        assert!(wants_list("检查登记栏，查找X-512。"));
        assert!(!contains([510, 80, 802, 712], 380, 112));
    }
}
