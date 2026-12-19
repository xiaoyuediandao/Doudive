//! Reorder only a fully visible list with an explicit, unambiguous order
//! in the user's own request. The model still chooses to start a drag.
//! Drop on the correct side of the target row, not its center divider.
use super::DisplayGeometry;
use super::{AgentAction, AxSnapshot, ReadableElement};
use doudive_macos_sys::ax::visible_literal;

#[derive(Clone)]
struct Row {
    handle: ReadableElement,
    label: ReadableElement,
    index: usize,
}

#[derive(Clone)]
pub(crate) struct List {
    pid: i32,
    page: Option<std::sync::Arc<doudive_macos_sys::ax::Document>>,
    rows: Vec<Row>,
    // source, destination; None means that the whole order was verified.
    next: Option<(usize, usize)>,
    gap: i32,
}

fn handle(e: &ReadableElement) -> bool {
    matches!(e.role.as_str(), "AXStaticText" | "AXButton")
        && matches!(
            e.title.trim(),
            "☰" | "≡" | "⋮⋮" | "⠿" | "⠶" | "⇅" | "↕" | "拖动" | "拖拽" | "Drag handle"
        )
}
fn advances(goal: &str) -> bool {
    [
        "排序", "拖动", "排成", "排为", "拖拽", "排列", "顺序", "先后", "次序", "reorder", "sort",
        "arrange", "sequence",
    ]
    .iter()
    .any(|s| goal.contains(s))
}
fn between(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 38
        && s.contains([
            '→', '>', '、', '，', ',', '➜', '⇒', '➡', '›', '\n', ';', '；',
        ])
        && s.chars().all(|c| {
            c.is_ascii_digit() || c.is_whitespace() || "→>-、，,➜⇒➡›;；.、()（）第".contains(c)
        })
}
// For n distinct rows, n minus the longest increasing subsequence is
// the minimum number of insertions. Keep the sequence in a fixed buffer:
// only short, wholly visible lists reach this function.
fn stable(order: &[usize]) -> usize {
    let mut tails = [0; 12];
    let mut count = 0;
    for &x in order {
        let p = tails[..count].partition_point(|&t| t < x);
        tails[p] = x;
        count = count.max(p + 1);
    }
    count
}

fn next_move(order: &[usize]) -> Option<(usize, usize)> {
    let n = order.len();
    let keep = stable(order);
    if keep == n {
        return None;
    }
    let mut best = None;
    let mut max_key = None;
    let mut current = order.to_vec();
    for from in 0..n {
        for to in 0..n {
            if from == to {
                continue;
            }
            let item = current.remove(from);
            current.insert(to, item);
            if stable(&current) > keep {
                let leading = current
                    .iter()
                    .enumerate()
                    .take_while(|(i, t)| *i == **t)
                    .count();
                let matched = current
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| *i == **t)
                    .count();
                let key = (leading, matched, from > to, n - from.abs_diff(to));
                if Some(key) > max_key {
                    max_key = Some(key);
                    best = Some((from, to));
                }
            }
            let item = current.remove(to);
            current.insert(from, item);
        }
    }
    best
}
pub(crate) fn observe(s: &AxSnapshot, goal: &str) -> Option<List> {
    let page = s.web.as_ref()?;
    if page.in_dialog || !advances(&goal.to_ascii_lowercase()) {
        return None;
    }
    let mut handles = s
        .elements
        .iter()
        .filter(|e| handle(e) && page.contains(e.cx as f64, e.cy as f64))
        .collect::<Vec<_>>();
    if !(2..=12).contains(&handles.len()) {
        return None;
    }
    handles.sort_by_key(|e| e.cy);
    let gap = handles.windows(2).map(|p| p[1].cy - p[0].cy).min()?;
    if !(23..=180).contains(&gap)
        || handles
            .windows(2)
            .any(|p| (p[1].cx - p[0].cx).abs() > 13 || p[1].cy - p[0].cy > gap * 3 / 2)
        || handles.first()?.cy - gap / 3 <= page.bounds[1]
        || handles.last()?.cy + gap / 3 >= page.bounds[3]
    {
        return None;
    }
    let mut rows = Vec::new();
    for h in handles {
        let mut labels = s.elements.iter().filter(|e| {
            e.role == "AXStaticText"
                && (e.cy - h.cy).abs() <= gap.min(30) / 3
                && e.cx > h.cx + 8
                && e.x1 - h.x2 < 360
                && page.contains(e.cx as f64, e.cy as f64)
                && (2..=84).contains(&e.title.chars().count())
                && !e.title.contains(['\n', '…'])
                && goal.contains(&e.title)
        });
        let label = labels.next()?;
        // Duplicated titles or a partial phrase elsewhere are ambiguous.
        if labels.next().is_some() || goal.matches(&label.title).count() != 1 {
            return None;
        }
        let index = goal.find(&label.title)?;
        rows.push(Row {
            handle: h.clone(),
            label: label.clone(),
            index,
        });
    }
    let mut order = rows
        .iter()
        .map(|r| (r.index, r.label.title.len()))
        .collect::<Vec<_>>();
    order.sort_unstable();
    let lead = goal[..order.first()?.0]
        .rsplit(['。', '！', '？', ';', '；', '\n'])
        .next()?
        .to_ascii_lowercase();
    let arrows = ['→', '>', '➜', '⇒', '➡', '›', '、'];
    let (last, len) = *order.last()?;
    if goal[last + len..].trim_start().starts_with(arrows)
        || lead
            .trim_end_matches(|c: char| {
                c.is_whitespace() || c.is_ascii_digit() || ".、()（）第".contains(c)
            })
            .ends_with(arrows)
        || !advances(&lead)
        || [
            "不改",
            "禁止",
            "暂不",
            "不要",
            "别动",
            "不要动",
            "别排",
            "勿",
            "不必",
            "不能",
            "保留原",
            "保持原",
            "无需",
            "示例",
            "当前顺序",
            "原顺序",
            "never",
            "do not",
            "don't",
            "example",
        ]
        .iter()
        .any(|m| lead.contains(m))
    {
        return None;
    }
    if !order
        .windows(2)
        .all(|w| goal.get(w[0].0 + w[0].1..w[1].0).is_some_and(between))
    {
        return None;
    }
    let permutation = rows
        .iter()
        .map(|r| order.iter().position(|a| a.0 == r.index))
        .collect::<Option<Vec<_>>>()?;
    let next = next_move(&permutation);
    Some(List {
        pid: s.app_pid,
        page: s.document.clone(),
        rows,
        next,
        gap,
    })
}
pub(crate) struct Expected {
    page: std::sync::Arc<doudive_macos_sys::ax::Document>,
    names: Vec<String>,
}
impl Expected {
    pub(crate) fn matches(&self, list: &List) -> bool {
        list.page.as_ref().is_some_and(|d| self.page.same_page(d))
            && self
                .names
                .iter()
                .eq(list.rows.iter().map(|r| &r.label.title))
    }
}
// An automatic completion receipt must account for the entire request,
// including any clauses before the first or after the last item. A less
// structured instruction can still be evaluated by the planner.
fn whole_sort(lead: &str, tail: &str, button: &str) -> bool {
    let lead = lead.trim().to_lowercase();
    if lead.chars().count() > 36
        || !advances(&lead)
        || lead.contains(['。', '；', ',', '，', ';', '!', '！', '？', '?', '\n', '、'])
        || [
            "填写", "发送", "修改", "再", "然后", "并", "另外", "顺便", "同时", "提交", "发布",
            "复制", "替换", "设置", "打开", "选择", "下载", "添加", "跳过", "删除", "检查", "确认",
            "核对", "标记", "保存", "导出", "更改", "生成", "之前", "条件", "如果", "点击", "和",
            " and ", " then ", "first ", "after ", "save ", "edit ", "fill ", "add ", "check ",
            "delete ", "publish ", "submit ",
        ]
        .iter()
        .any(|w| lead.contains(w))
    {
        return false;
    }
    let Some((command, end)) = tail
        .trim_start_matches(|c: char| c.is_whitespace() || "。，,.;；".contains(c))
        .split_once(['。', '，', ',', ';', '；', '\n'])
    else {
        return false;
    };
    let end = end
        .trim()
        .trim_end_matches(['。', '.', '！', '!'])
        .trim()
        .to_lowercase();
    if ![
        "停在",
        "停留在",
        "并停在",
        "并停留在",
        "留在",
        "保持在",
        "stay on ",
        "stop at ",
        "leave open ",
    ]
    .iter()
    .any(|p| end.starts_with(p))
        || end.contains(['。', '，', ',', ';', '；', '\n'])
    {
        return false;
    }
    let cmd = command.trim().to_lowercase();
    let cmd = ["完成后", "然后", "之后", "接着", "再", "并", "then "]
        .iter()
        .find_map(|p| cmd.strip_prefix(p))
        .unwrap_or(&cmd)
        .trim();
    let Some(name) = ["点击", "点开", "点", "打开", "进入", "click ", "open "]
        .iter()
        .find_map(|p| cmd.strip_prefix(p))
    else {
        return false;
    };
    let normalize = |s: &str| {
        s.trim_matches(|c: char| c.is_whitespace() || "「」“”\"'《》".contains(c))
            .to_lowercase()
            .split_whitespace()
            .collect::<String>()
    };
    normalize(name) == normalize(button)
}

impl List {
    pub(crate) fn covers_request(&self, goal: &str, button: &str) -> bool {
        if self.pending() {
            return false;
        }
        let (Some(first), Some(last)) = (self.rows.first(), self.rows.last()) else {
            return false;
        };
        let (Some(lead), Some(tail)) = (
            goal.get(..first.index),
            goal.get(last.index + last.label.title.len()..),
        ) else {
            return false;
        };
        whole_sort(lead, tail, button)
    }
    pub(crate) fn after_drag(&self) -> Option<Expected> {
        let (from, to) = self.next?;
        let page = self.page.clone()?;
        let mut names = self
            .rows
            .iter()
            .map(|r| r.label.title.clone())
            .collect::<Vec<_>>();
        let item = names.remove(from);
        names.insert(to, item);
        Some(Expected { page, names })
    }

    pub(crate) fn pending(&self) -> bool {
        self.next.is_some()
    }
    fn planned(&self) -> Option<AgentAction> {
        let (from, to) = self.next?;
        let (src, dest) = (&self.rows[from], &self.rows[to]);
        let shift = (self.gap / 4).clamp(5, 24);
        let dir = if from > to { -1 } else { 1 };
        Some(AgentAction::Drag {
            start_x: src.handle.cx as f64,
            start_y: src.handle.cy as f64,
            end_x: dest.handle.cx as f64,
            end_y: (dest.handle.cy + dir * shift) as f64,
            target: format!(
                "{} 移到 {} {}",
                src.label.title,
                dest.label.title,
                if from > to { "之前" } else { "之后" }
            ),
        })
    }
    pub(crate) fn hint(&self) -> String {
        let current = self
            .rows
            .iter()
            .map(|r| r.label.title.as_str())
            .collect::<Vec<_>>()
            .join(" → ");
        match self.planned(){
            Some(a)=>format!("\n[排序核对] 画面当前从上到下是 {current:?}，还未达到用户指定的顺序。下一次 gui_drag 应{}。一次只拖一个，松手后重新检查位置。",a.short_description()),
            None=>format!("\n[排序核对] 画面从上到下为 {current:?}，已和用户指定的顺序完全一致。不要再拖，继续其他要求。"),
        }
    }
    pub(crate) fn covers(&self, a: &AgentAction) -> bool {
        let AgentAction::Drag {
            start_x,
            start_y,
            end_x,
            end_y,
            ..
        } = a
        else {
            return false;
        };
        let left = self.rows[0].handle.x1 - 12;
        let right = self.rows.iter().map(|r| r.label.x2).max().unwrap_or(0) + 260;
        let on_list = |x: f64, y: f64| {
            (left as f64..=right as f64).contains(&x)
                && self
                    .rows
                    .iter()
                    .any(|r| (r.handle.cy as f64 - y).abs() <= self.gap as f64 * 0.48)
        };
        on_list(*start_x, *start_y) && on_list(*end_x, *end_y)
    }
    pub(crate) fn verify(&self, geom: DisplayGeometry) -> Option<AgentAction> {
        let (src, dest) = self.next?;
        if !self.page.as_ref()?.is_current() {
            return None;
        }
        for i in [src, dest] {
            let row = &self.rows[i];
            if visible_literal(self.pid, &row.label, geom).as_deref()
                != Some(row.label.title.as_str())
            {
                return None;
            }
            if row.handle.role == "AXStaticText"
                && visible_literal(self.pid, &row.handle, geom).as_deref()
                    != Some(row.handle.title.as_str())
            {
                return None;
            }
        }
        self.planned()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_complete_sort_request_can_finish_without_review() {
        assert!(super::whole_sort(
            "把工序拖动排序为",
            "。完成后点预览工单，停在预览页。",
            "预览工单"
        ));
        assert!(super::whole_sort(
            "Reorder the queue: ",
            ", then click Show summary, stay on the summary page.",
            "Show summary"
        ));
        for (a, b) in [
            ("先修改顺序，再排成", "。点预览，停在预览页"),
            ("把清单排序为", "。点预览，确认时间，停在预览页"),
            ("把清单排序为", "。点预览，停在预览页，再导出"),
            ("把项目顺序排成", "。点预览全部，停在预览页"),
            ("Sort and save ", ", click 预览, stay on the same page."),
        ] {
            assert!(!super::whole_sort(a, b, "预览"));
        }
    }
    use super::super::tests::{control, view};
    use super::*;
    fn example() -> AxSnapshot {
        let mut items = vec![];
        for (k, name) in ["打包", "质检", "收货", "分拣"].iter().enumerate() {
            let y = 250 + 55 * k as i32;
            items.push(control("AXStaticText", "☰", 200, y));
            items.push(control("AXStaticText", name, 335, y));
        }
        view(items)
    }
    #[test]
    fn order_comes_only_from_the_actual_instruction() {
        let s = example();
        let list = observe(&s, "拖动排序为 1.收货 → 2.打包 → 3.质检 → 4.分拣，再点预览").unwrap();
        assert!(list.pending());
        assert!(
            matches!(list.planned(),Some(AgentAction::Drag{start_y,end_y,..}) if start_y==360. && end_y<250. && end_y>224.)
        );
        let down = observe(&s, "排序为质检、收货、分拣、打包").unwrap();
        assert!(
            matches!(down.planned(),Some(AgentAction::Drag{start_y,end_y,..}) if start_y==250. && end_y>415. && end_y<439.)
        );
        assert!(!observe(&s, "排序为打包、质检、收货、分拣")
            .unwrap()
            .pending());
        for goal in [
            "不要排序为收货、分拣、质检、打包",
            "排序为收货、分拣、质检",
            "排序为收货 → 分拣 → 质检 → 打包 → 发货",
            "排序为1.签收 → 2.收货 → 3.分拣 → 4.质检 → 5.打包",
            "打包、质检、收货、分拣",
            "顺序为收货、质检后，取消打包和分拣",
            "排序为收货、分拣、质检、打包、打包",
        ] {
            assert!(observe(&s, goal).is_none(), "{goal}");
        }
    }
    #[test]
    fn arbitrary_permutations_converge_without_oscillating() {
        fn verify(v: &mut [usize], at: usize) {
            if at == v.len() {
                let mut p = v.to_vec();
                let mut count = 0;
                while let Some((from, to)) = next_move(&p) {
                    let item = p.remove(from);
                    p.insert(to, item);
                    count += 1;
                    assert!(count < p.len());
                }
                assert_eq!(count, v.len() - stable(v));
                assert!(p.iter().enumerate().all(|(i, n)| *n == i));
            } else {
                for i in at..v.len() {
                    v.swap(at, i);
                    verify(v, at + 1);
                    v.swap(at, i);
                }
            }
        }
        verify(&mut [0, 1, 2, 3, 4, 5, 6], 0);
    }
}
