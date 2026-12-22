//! A gui_select is already a request for one specific option. Some
//! searchable lists are populated after the synchronous AX scan returns.
//! Only carry that exact request across a single observation. No typing,
//! fuzzy matching, opening other lists or pressing a submit button.
use super::*;
use doudive_macos_sys::ax::{ControlIdentity, Document};

pub(crate) struct Pending {
    pid: i32,
    page: Arc<Document>,
    web: [i32; 4],
    trigger: ReadableElement,
    identity: ControlIdentity,
    requested: String,
}

pub(super) fn unquote(name: &str) -> &str {
    [
        ('"', '"'),
        ('“', '”'),
        ('「', '」'),
        ('『', '』'),
        ('\'', '\''),
    ]
    .into_iter()
    .find_map(|(l, r)| name.strip_prefix(l)?.strip_suffix(r))
    .unwrap_or(name)
}

/// The option sometimes exposes only the width of its text, even though
/// the list responds to clicks on the whole row. A normal click has no
/// right to bypass the guarded menu path, even for an unrecognized label.
pub(crate) fn in_list(s: &AxSnapshot, x: f64, y: f64) -> bool {
    if !s.elements.iter().any(|e| e.role == "AXOption") {
        return false;
    }
    s.elements.iter().any(|row| {
        if row.role != "AXOption" || y < f64::from(row.y1 - 5) || y > f64::from(row.y2 + 5) {
            return false;
        }
        (f64::from(row.x1 - 5)..=f64::from(row.x2 + 5)).contains(&x)
            || s.elements.iter().any(|filter| {
                filter.focused
                    && matches!(
                        filter.role.as_str(),
                        "AXTextField" | "AXSearchField" | "AXComboBox"
                    )
                    && (filter.x1 - 6..=filter.x2 + 6).contains(&row.cx)
                    && (f64::from(filter.x1 - 6)..=f64::from(filter.x2 + 6)).contains(&x)
            })
    })
}

/// A planner may qualify an exact option name with its field. Only
/// strip that qualifier if it names this open list's focused filter.
/// Never collapse a prefix or suffix belonging to a real option.
pub(super) fn qualified<'a>(s: &AxSnapshot, target: &'a str, x: f64, y: f64) -> Option<&'a str> {
    if s.incomplete
        || s.web.as_ref()?.in_dialog
        || s.elements
            .iter()
            .any(|e| e.role == "AXOption" && e.title == target)
    {
        return None;
    }
    let (field, label) = target
        .split_once("选项 ")
        .or_else(|| target.split_once(" option "))?;
    let field = field.trim();
    if !(2..=32).contains(&field.chars().count()) || field.chars().any(char::is_control) {
        return None;
    }
    let label = unquote(label.trim());
    let filter_idx = s
        .elements
        .iter()
        .position(|e| e.role == "AXOption")?
        .checked_sub(1)?;
    let filter = s.elements.get(filter_idx)?;
    let trigger = s.elements.get(filter_idx.checked_sub(1)?)?;
    if !matches!(
        trigger.role.as_str(),
        "AXButton" | "AXComboBox" | "AXPopUpButton"
    ) || trigger.value == "[secure]"
        || !visible(s.web.as_ref()?, trigger)
    {
        return None;
    }
    let row = item(s, trigger, label)?;
    let name = filter.title.trim();
    let name = ["筛选", "过滤", "搜索", "Filter ", "Search "]
        .iter()
        .find_map(|v| name.strip_prefix(v))
        .unwrap_or(name)
        .trim();
    let same = name == field
        || name.strip_prefix(field).is_some_and(|rest| {
            // An extra parenthesized hint is allowed only when the field's
            // own visible caption independently agrees with the filter.
            let rest = rest.trim();
            ((rest.starts_with('(') && rest.ends_with(')'))
                || (rest.starts_with('（') && rest.ends_with('）')))
                && filter_idx
                    .checked_sub(2)
                    .and_then(|i| s.elements.get(i))
                    .is_some_and(|caption| {
                        caption.role == "AXStaticText"
                            && !caption.occluded
                            && caption.cx.abs_diff(trigger.cx) < 40
                            && (1..=100).contains(&(trigger.cy - caption.cy))
                            && caption
                                .title
                                .trim()
                                .trim_end_matches(['*', '＊', '：', ':'])
                                .trim()
                                == name
                    })
        });
    (same
        && (f64::from(row.x1 - 4)..=f64::from(row.x2 + 4)).contains(&x)
        && (f64::from(row.y1 - 4)..=f64::from(row.y2 + 4)).contains(&y))
    .then_some(label)
}

fn unique<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let value = iter.next()?;
    iter.next().is_none().then_some(value)
}
fn visible(web: &doudive_macos_sys::WebPage, e: &ReadableElement) -> bool {
    !e.occluded && e.enabled && web.contains(e.cx as f64, e.cy as f64)
}
fn trigger_at<'a>(s: &'a AxSnapshot, a: &AgentAction) -> Option<(&'a ReadableElement, String)> {
    let AgentAction::Select { x, y, option, .. } = a else {
        return None;
    };
    let web = s.web.as_ref()?;
    let option = option.trim();
    if s.incomplete
        || web.in_dialog
        || !web.contains(*x, *y)
        || !(2..=90).contains(&option.chars().count())
        || option.chars().any(char::is_control)
        || matching::sensitive(option)
        || s.elements.iter().any(|e| e.role == "AXOption")
    {
        return None;
    }
    let e = unique(s.elements.iter().filter(|e| {
        matches!(e.role.as_str(), "AXButton" | "AXComboBox" | "AXPopUpButton")
            && visible(web, e)
            && (e.x1 as f64..=e.x2 as f64).contains(x)
            && (e.y1 as f64..=e.y2 as f64).contains(y)
    }))?;
    if e.title.trim().is_empty() || e.value == "[secure]" || matching::sensitive(&e.title) {
        return None;
    }
    Some((e, option.into()))
}

fn item<'a>(
    s: &'a AxSnapshot,
    anchor: &ReadableElement,
    option: &str,
) -> Option<&'a ReadableElement> {
    let web = s.web.as_ref()?;
    if web.in_dialog || s.incomplete {
        return None;
    }
    // A newly focused filter and the option rows must be contiguous
    // with the original control. A second list or dialog disqualifies it.
    let index = s.elements.iter().position(|e| e.id == anchor.id)?;
    let filter = s.elements.get(index + 1)?;
    let aligned = |e: &ReadableElement| {
        e.cx.abs_diff(anchor.cx) <= 22 && e.x1 >= anchor.x1 - 24 && e.x2 <= anchor.x2 + 24
    };
    if !matches!(
        filter.role.as_str(),
        "AXTextField" | "AXSearchField" | "AXComboBox"
    ) || !filter.focused
        || !filter.value.is_empty()
        || !visible(web, filter)
        || !aligned(filter)
        || !(1..=112).contains(&(filter.cy - anchor.cy))
    {
        return None;
    }
    let rows = &s.elements[index + 2..];
    let count = rows.iter().take_while(|e| e.role == "AXOption").count();
    if count == 0
        || count > 48
        || count != s.elements.iter().filter(|e| e.role == "AXOption").count()
    {
        return None;
    }
    let rows = &rows[..count];
    let mut previous = filter.cy;
    for row in rows {
        if !aligned(row) || !(1..=110).contains(&(row.cy - previous)) || row.title.trim().is_empty()
        {
            return None;
        }
        previous = row.cy;
    }
    let row = unique(rows.iter().filter(|e| e.title.trim() == option))?;
    (visible(web, row) && row.y1 >= web.bounds[1] && row.y2 <= web.bounds[3]).then_some(row)
}

impl Pending {
    pub fn new(s: &AxSnapshot, a: &AgentAction, ax: &AxEngine) -> Option<Self> {
        let (trigger, requested) = trigger_at(s, a)?;
        Some(Self {
            pid: s.app_pid,
            page: s.document.clone()?,
            web: s.web.as_ref()?.bounds,
            trigger: trigger.clone(),
            identity: ax.control_identity(trigger)?,
            requested,
        })
    }

    fn locate<'a>(&self, s: &'a AxSnapshot, ax: &AxEngine) -> Option<&'a ReadableElement> {
        let web = s.web.as_ref()?;
        if s.app_pid != self.pid
            || web.bounds != self.web
            || !self.page.same_page(s.document.as_ref()?)
        {
            return None;
        }
        let anchor = unique(s.elements.iter().filter(|e| {
            e.role == self.trigger.role
                && e.title == self.trigger.title
                && e.value == self.trigger.value
                && e.cx.abs_diff(self.trigger.cx) <= 3
                && e.cy.abs_diff(self.trigger.cy) <= 3
                && visible(web, e)
        }))?;
        if !self.identity.matches(ax, anchor) {
            return None;
        }
        item(s, anchor, &self.requested)
    }

    pub fn bind(self, s: &AxSnapshot, ax: &AxEngine) -> Option<(AgentAction, Verified)> {
        let row = self.locate(s, ax)?;
        let identity = ax.control_identity(row)?;
        let action = AgentAction::Click {
            x: row.cx as f64,
            y: row.cy as f64,
            target: row.title.clone(),
        };
        Some((
            action,
            Verified {
                request: self,
                identity,
            },
        ))
    }
}

pub(crate) struct Verified {
    request: Pending,
    identity: ControlIdentity,
}
pub(crate) struct Choice {
    page: Arc<Document>,
    trigger: ControlIdentity,
    x: i32,
    y: i32,
    selected: String,
}

fn normalized(label: &str) -> String {
    label
        .trim()
        .trim_end_matches(['▾', '▼', '⌄', '▿', '˅'])
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// Only a single direct selection, never a conditional, a second task
/// or a screen-supplied instruction. The user must have given both the
/// field and value. All other goals stay with the planner.
fn selection_only(goal: &str, field: &str, selected: &str) -> bool {
    let g = goal.trim().trim_end_matches(['。', '！', '!', '.']);
    if field.chars().count() < 2
        || selected.chars().count() < 2
        || g.chars().count() > 72
        || g.contains(['。', '！', '!', '?', '？', '，', ',', '；', ';', '\n'])
    {
        return false;
    }
    let bare = g.trim_end_matches(['」', '”', '』', '"']);
    let Some(prefix) = bare.strip_suffix(selected) else {
        return false;
    };
    let prefix = prefix
        .trim_end()
        .trim_end_matches(['「', '“', '『', '"'])
        .trim_end()
        .trim_end_matches([':', '：'])
        .trim_end();
    let Some((place, tail)) = prefix.split_once(field) else {
        return false;
    };
    let rest = format!("{place}{tail}");
    let mut rest = rest.as_str();
    for prefix in ["请", "帮我", "在"] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest).trim_start();
    }
    let rest = rest.split_once("下拉").map_or(rest, |(_, after)| {
        after
            .trim_start_matches(['框', '列', '表', '菜', '单', '里', '中', '内', '的'])
            .trim_start()
    });
    matches!(
        rest,
        "选择" | "选" | "选中" | "设为" | "选为" | "设置为" | "改为" | "切换到"
    ) && ![
        "和", "还", "及", "再", "先", "别", "不", "等", "如果", "要是", "否则", "然后", "并",
        "确认", "保存", "提交", "点击", "核对", "记录", "复制", "查找", "对比", "输入", "删除",
        "填", "问", "告诉", "发", "全部", "同时", "其他", "自动",
    ]
    .iter()
    .any(|word| place.contains(word) || tail.contains(word))
}

impl Choice {
    /// Review only a popover we saw connected to the field. Neither a
    /// successful mouse-down nor the popover disappearing proves a value.
    pub fn before(s: &AxSnapshot, a: &AgentAction, ax: &AxEngine) -> Option<Self> {
        let row = super::option_anchor(a, s)?;
        let index = s.elements.iter().position(|e| e.id == row.id)?;
        let trigger = s.elements[..index]
            .iter()
            .rev()
            .skip_while(|e| e.role == "AXOption")
            .nth(1)?;
        if !matches!(
            trigger.role.as_str(),
            "AXPopUpButton" | "AXButton" | "AXComboBox"
        ) || trigger.value == "[secure]"
            || item(s, trigger, &row.title)?.id != row.id
        {
            return None;
        }
        Some(Self {
            page: s.document.clone()?,
            trigger: ax.control_identity(trigger)?,
            x: trigger.cx,
            y: trigger.cy,
            selected: row.title.clone(),
        })
    }

    fn locate<'a>(&self, s: &'a AxSnapshot, ax: &AxEngine) -> Option<&'a ReadableElement> {
        let web = s.web.as_ref()?;
        if s.incomplete
            || web.in_dialog
            || !self.page.same_page(s.document.as_ref()?)
            || s.elements.iter().any(|e| e.role == "AXOption")
        {
            return None;
        }
        unique(s.elements.iter().filter(|f| {
            visible(web, f)
                && self.x.abs_diff(f.cx) <= 3
                && self.y.abs_diff(f.cy) <= 3
                && f.value != "[secure]"
                && self.trigger.matches(ax, f)
        }))
    }

    pub fn needs_paint(&self, s: &AxSnapshot, ax: &AxEngine) -> bool {
        self.locate(s, ax).is_some_and(|f| {
            f.role == "AXPopUpButton"
                && f.value.is_empty()
                && normalized(&f.title) != normalized(&self.selected)
        })
    }

    pub fn sole_request(&self, s: &AxSnapshot, ax: &AxEngine, goal: &str) -> bool {
        self.locate(s, ax).is_some_and(|el| {
            selection_only(goal, &el.title, &self.selected)
                && s.elements
                    .iter()
                    .all(|e| e.id == el.id || e.role == "AXStaticText")
        })
    }

    pub async fn review(
        &self,
        s: &AxSnapshot,
        ax: &AxEngine,
        frame: &Arc<RawFrame>,
        goal: &str,
    ) -> Option<(String, bool)> {
        let el = self.locate(s, ax)?;
        let key = normalized(&self.selected);
        let mut ok = normalized(&el.title) == key || normalized(&el.value) == key;
        if !ok && el.role == "AXPopUpButton" && el.value.is_empty() {
            // WebKit can report only the external label for a
            // button with aria-haspopup. Read that same control's
            // pixels locally. Never add unknown OCR text to the prompt.
            let [l, t, r, b] = s.web.as_ref()?.bounds;
            if el.x1 < l
                || el.x2 > r
                || el.y1 < t
                || el.y2 > b
                || el.y2 - el.y1 > 115
                || el.x2 - el.x1 > 660
                || key.chars().count() < 4
            {
                return None;
            }
            let bounds = [el.x1, el.y1, el.x2, el.y2];
            let image = frame.clone();
            let lines = tokio::task::spawn_blocking(move || bridge::menu_text(&image, bounds))
                .await
                .ok()??;
            let mut parts = lines
                .iter()
                .map(|v| normalized(&v.text))
                .collect::<Vec<_>>();
            parts.retain(|v| !v.is_empty());
            ok = parts.concat() == key;
            #[cfg(feature = "desktop-check")]
            eprintln!("CHOICE optical_match={ok} fragments={}", parts.len());
        }
        if ok && self.page.is_current() {
            let end = self.sole_request(s, ax, goal);
            Some((format!("\n[本机已核对] 列表已收起，原控件当前显示 {:?}。此项已选中，不再点击。若只需选择这一项，请直接 done。",self.selected),end))
        } else {
            Some(("\n已点击完整的目标选项，列表现已收起。原控件尚未能读回显示值，核对当前画面，别盲目重复选择。".into(),false))
        }
    }
}

impl BoundClick for Verified {
    fn menu_option(&self) -> Option<(i32, &str)> {
        Some((self.request.pid, &self.request.requested))
    }
    fn validates(
        &self,
        _ax: &AxEngine,
        surface: &focus::Surface,
        _g: DisplayGeometry,
        lx: f64,
        ly: f64,
    ) -> bool {
        let request = &self.request;
        if !surface.identifies(request.pid) || !surface.current() {
            return false;
        }
        request.page.is_current()
            && request.identity.verify_live(
                &request.trigger.role,
                &request.trigger.title,
                &request.trigger.value,
                request.trigger.checked,
                false,
            )
            && self
                .identity
                .matches_option_hit(lx, ly, request.pid, &request.requested)
            && surface.current()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn require_a_single_requested_selection() {
        let decide = |g| selection_only(g, "承运人", "青屿航班");
        assert!(decide("在订票下拉菜单中选择承运人「青屿航班」。"));
        assert!(!decide("请只描述如何把承运人设为青屿航班。"));
        assert!(decide("承运人设为青屿航班。"));
        for g in [
            "如果有票请选择承运人「青屿航班」。",
            "先选承运人青屿航班",
            "承运人设为青屿航班，继续",
            "下拉菜单选择青屿航班",
            "承运人设为青屿航班1",
            "别在下拉栏选承运人青屿航班",
        ] {
            assert!(!decide(g), "{g}");
        }
    }
    fn sample() -> AxSnapshot {
        let mut filter = control("AXTextField", "过滤", 515, 205);
        filter.focused = true;
        view(vec![
            control("AXButton", "请选择", 515, 155),
            filter,
            control("AXOption", "后勤 12", 515, 255),
            control("AXOption", "后勤 123", 515, 302),
        ])
    }
    #[test]
    fn quoted_labels_cannot_downgrade_to_ordinary_clicks() {
        let mut s = sample();
        for target in [
            "Option \"后勤 12\"",
            "选项 「后勤 12」",
            "AXOption 后勤 12",
            "后勤 12",
        ] {
            let click = AgentAction::Click {
                x: 512.,
                y: 255.,
                target: target.into(),
            };
            assert_eq!(super::super::option_anchor(&click, &s).unwrap().cy, 255);
        }
        s.elements[2].x2 = 518;
        assert!(in_list(&s, 553., 251.));
        assert!(!in_list(&s, 548., 205.));
        assert!(!in_list(&s, 836., 258.));
        assert_ne!(normalized("后勤 12 ▼"), normalized("后勤 123"));
    }

    #[test]
    fn a_qualified_option_requires_the_correct_field_and_row() {
        let mut s = sample();
        s.elements[1].title = "搜索接收部门".into();
        let read = |s: &AxSnapshot, label: &str, y| {
            super::super::option_anchor(
                &AgentAction::Click {
                    x: 512.,
                    y,
                    target: label.into(),
                },
                s,
            )
            .map(|e| e.cy)
        };
        assert_eq!(read(&s, "接收部门选项 后勤 12", 255.), Some(255));
        assert_eq!(read(&s, "发货部门选项 后勤 12", 255.), None);
        assert_eq!(read(&s, "接收部门选项 后勤 1", 255.), None);
        assert_eq!(read(&s, "接收部门选项 后勤 123", 255.), None);
        assert_eq!(read(&s, "接收部门选项 后勤 12", 302.), None);
        s.elements[1].focused = false;
        assert_eq!(read(&s, "接收部门选项 后勤 12", 255.), None);
        s.elements[1].focused = true;
        s.elements[1].title.push_str(" (支持搜索)");
        assert_eq!(read(&s, "接收部门选项 后勤 12", 255.), None);
        s.elements
            .insert(0, control("AXStaticText", "接收部门 (支持搜索)*", 515, 110));
        assert_eq!(read(&s, "接收部门选项 后勤 12", 255.), Some(255));
        s.elements[0].title = "接收科室 (支持搜索)*".into();
        assert_eq!(read(&s, "接收部门选项 后勤 12", 255.), None);
    }
    #[test]
    fn needs_one_exact_row_of_the_newly_focused_list() {
        let s = sample();
        let resolves = |s: &AxSnapshot| item(s, &s.elements[0], "后勤 12").is_some();
        assert!(resolves(&s));
        assert!(item(&s, &s.elements[0], "后勤 1").is_none());
        for n in 0..9 {
            let mut changed = s.clone();
            match n {
                0 => changed.web.as_mut().unwrap().in_dialog = true,
                1 => changed.elements[1].focused = false,
                2 => changed.elements[1].cx = 272,
                3 => changed.elements[2].enabled = false,
                4 => changed.elements[3].title = "后勤 12".into(),
                5 => changed.elements[2].occluded = true,
                6 => changed.elements.push(control("AXOption", "前厅", 830, 349)),
                7 => changed.incomplete = true,
                _ => changed.elements[1].value = "新筛选".into(),
            }
            assert!(!resolves(&changed), "{n}");
        }
    }
    #[test]
    fn unrelated_open_list_and_sensitive_options_cannot_arm() {
        let mut s = sample();
        let action = |name: &str| AgentAction::Select {
            x: 510.,
            y: 160.,
            target: "部门".into(),
            option: name.into(),
        };
        assert!(trigger_at(&s, &action("后勤 12")).is_none());
        s.elements.truncate(1);
        assert!(trigger_at(&s, &action("后勤 12")).is_some());
        assert!(trigger_at(&s, &action("删除资料")).is_none());
        s.elements[0].cx = 160;
        s.elements[0].x2 = 170;
        assert!(trigger_at(&s, &action("后勤 12")).is_none());
    }
}
