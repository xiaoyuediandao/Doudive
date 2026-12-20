//! Continue a user-requested, bounded sequence of visible exact matches.
//! The model makes the first selection. Each later click needs an independent
//! progress increment, a stable layout and vocabulary, a single current
//! reference, and a fresh hit test after pointer movement. Never predict
//! which identifier will appear next.
use super::{AgentAction, AxSnapshot, DisplayGeometry, ReadableElement};
use doudive_macos_sys::ax::{visible_literal, Document};
use std::sync::Arc;

fn contains_any(s: &str, values: &[&str]) -> bool {
    values.iter().any(|v| s.contains(v))
}

pub(crate) fn sensitive(s: &str) -> bool {
    restricted_data(s) || contains_any(&s.to_ascii_lowercase(), &["确认", "confirm"])
}

/// Confirmation words sometimes occur inside a reference to a previously
/// observed value. They remain restricted for every proposed action.
pub(crate) fn restricted_data(s: &str) -> bool {
    private_context(s)
        || contains_any(
            &s.to_ascii_lowercase(),
            &[
                "提交", "发布", "删除", "发送", "移除", "保存", "重置", "submit", "delete",
                "reset", "send",
            ],
        )
}

/// Requests for a read-only assessment carry the full instruction and
/// already admissible observations. Distinguish private contexts from
/// verbs that still bar automatic execution on the corresponding target.
pub(crate) fn private_context(s: &str) -> bool {
    contains_any(
        &s.to_ascii_lowercase(),
        &[
            "授权",
            "验证",
            "验证码",
            "登录",
            "密码",
            "付款",
            "支付",
            "转账",
            "下单",
            "购买",
            "转出",
            "充值",
            "审批",
            "签署",
            "交易",
            "同意",
            "password",
            "verify",
            "verification",
            "captcha",
            "login",
            "sign in",
            "authorize",
            "purchase",
            "payment",
            "approve",
            "checkout",
            "transfer",
            "order now",
        ],
    )
}

/// Bounds come only from a single explicit user instruction, never from
/// the reference or other text on the page.
pub(crate) fn requested(text: &str) -> Option<usize> {
    let goal = text.to_lowercase();
    let has = |t: &[&str]| contains_any(&goal, t);
    // A numeric token in an identifier, conditional stop or a request
    // to explain a loop must not authorize unattended repeated clicks.
    let conditional = goal.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
        matches!(
            word,
            "if" | "unless"
                | "except"
                | "skip"
                | "pause"
                | "never"
                | "avoid"
                | "when"
                | "not"
                | "without"
                | "whether"
                | "instead"
                | "otherwise"
                | "why"
                | "how"
                | "would"
                | "could"
                | "should"
                | "wait"
                | "abort"
                | "stop"
                | "until"
        )
    });
    if goal.chars().count() > 200
        || conditional
        || sensitive(&goal)
        || has(&[
            "不",
            "别",
            "勿",
            "禁",
            "停用",
            "暂缓",
            "暂停",
            "停在",
            "中止",
            "遇到",
            "碰到",
            "一旦",
            "发现",
            "当有",
            "若",
            "出现",
            "否则",
            "或是",
            "等待",
            "等我",
            "例外",
            "以外",
            "除非",
            "如果",
            "只有",
            "仅当",
            "怎么",
            "如何",
            "跳过",
            "之前",
            "之后再",
            "？",
            "?",
            "是否",
            "不要",
            "而非",
            "否",
            "先问",
            "don't",
            "don’t",
        ])
        || !has(&[
            "每", "逐", "依次", "连续", "重复", "repeat", "each ", "every ",
        ])
        || !has(&[
            "匹配",
            "相同",
            "一样",
            "一致",
            "相符",
            "same ",
            "match",
            "identical",
        ])
        || !has(&["点", "选中", "按下", "click", "press", "select "])
        || !has(&[
            "编号",
            "代码",
            "代号",
            "标签",
            "标号",
            "字符",
            "数字",
            "编码",
            "标识",
            "identifier",
            "code",
            "label",
            "number",
        ])
    {
        return None;
    }
    let mut nums = goal
        .split(|c: char| !c.is_ascii_digit())
        .filter(|v| !v.is_empty());
    let numeral = nums.next()?;
    let n = numeral.parse().ok()?;
    // Don't treat a product number, deadline or percentage as a count.
    let (prefix, tail) = goal.split_once(numeral)?;
    if prefix.trim_end().ends_with(['第', '-', '#', '.', '_'])
        || prefix.ends_with(|c: char| c.is_ascii_alphabetic())
        || numeral.starts_with('0')
    {
        return None;
    }
    let unit = tail.trim_start();
    let count = unit.starts_with([
        '次', '组', '条', '件', '张', '个', '行', '轮', '份', '项', '箱', '包',
    ]) || [
        "rounds", "times", "items", "entries", "rows", "cards", "labels", "codes", "packages",
    ]
    .iter()
    .any(|t| {
        unit.strip_prefix(t)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic()))
    });
    ((2..=20).contains(&n) && nums.next().is_none() && count).then_some(n)
}

fn identifier(s: &str) -> bool {
    (2..=20).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        && s.bytes().any(|c| c.is_ascii_digit())
        && !sensitive(s)
}

// A planner can include a noun from the current caption alongside
// the complete code. Both the code and the point must still be exact.
fn identified(s: &str, code: &str, captions: &[String]) -> bool {
    let target = super::without_id(s);
    if target == code {
        return true;
    }
    let mut words = target.split_whitespace();
    let (Some(a), Some(b), None) = (words.next(), words.next(), words.next()) else {
        return false;
    };
    let noun = if a == code {
        b
    } else if b == code {
        a
    } else {
        return false;
    };
    (2..=18).contains(&noun.chars().count())
        && noun.chars().all(char::is_alphabetic)
        && !sensitive(noun)
        && captions.iter().any(|text| text.contains(noun))
}

/// An independent, named progress display (e.g. "Processed 3 / 12").
fn progress(s: &str, n: usize) -> Option<(&str, usize)> {
    let (head, total) = s.rsplit_once('/')?;
    if total.trim().parse::<usize>().ok()? != n || head.contains('/') {
        return None;
    }
    let head = head.trim_end();
    let label = head.trim_end_matches(|c: char| c.is_ascii_digit());
    let value = head[label.len()..].parse().ok()?;
    let label = label.trim();
    (value <= n && !label.is_empty() && label.chars().any(char::is_alphabetic))
        .then_some((label, value))
}

fn unique<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

#[derive(Clone, PartialEq, Debug)]
struct Layout {
    slots: Vec<[i32; 4]>,
    labels: Vec<String>,
    other: Vec<String>,
    toolbar: Vec<(String, i32, i32)>,
    caption: String,
    limit: usize,
}

#[derive(Clone)]
struct Scene {
    layout: Layout,
    at: usize,
    marker: ReadableElement,
    source: ReadableElement,
    target: ReadableElement,
}

impl Scene {
    fn read(s: &AxSnapshot, n: usize) -> Option<Self> {
        let page = s.web.as_ref()?;
        if page.in_dialog || sensitive(&page.title) || sensitive(&page.origin) {
            return None;
        }
        let mut plain = Vec::new();
        let mut controls = Vec::new();
        let mut outside = Vec::new();
        for el in &s.elements {
            if !page.contains(el.cx as f64, el.cy as f64) {
                continue;
            }
            if el.title.contains('…') || sensitive(&el.title) {
                return None;
            }
            match el.role.as_str() {
                "AXStaticText" => plain.push(el),
                "AXButton"
                    if el.enabled
                        && identifier(&el.title)
                        && el.value.is_empty()
                        && page.contains(el.x1 as f64, el.y1 as f64)
                        && page.contains(el.x2 as f64, el.y2 as f64) =>
                {
                    controls.push(el)
                }
                "AXButton"
                    if el.enabled
                        && !el.title.is_empty()
                        && !identifier(&el.title)
                        && el.value.is_empty() =>
                {
                    outside.push(el)
                }
                _ => return None,
            }
        }
        if !(2..=24).contains(&controls.len()) {
            return None;
        }
        let (marker, (caption, at)) = unique(
            plain
                .iter()
                .filter_map(|e| Some((*e, progress(&e.title, n)?))),
        )?;
        if at >= n {
            return None;
        }
        // Navigational buttons may be in the progress header. They
        // cannot participate in matching. Retain their exact identity
        // in the layout so an intervening change ends the sequence.
        let mut toolbar = Vec::new();
        for el in outside {
            if (el.cy - marker.cy).abs() > 14
                || !page.contains(el.x1 as f64, el.y1 as f64)
                || !page.contains(el.x2 as f64, el.y2 as f64)
                || toolbar.len() >= 3
                || !(el.x1 >= marker.x2 || el.x2 <= marker.x1)
                || controls.iter().any(|e| e.y1 <= el.y2)
            {
                return None;
            }
            toolbar.push((el.title.clone(), el.cx, el.cy));
        }
        let mut slots = Vec::new();
        let mut labels = Vec::new();
        for el in &controls {
            let rect = [el.x1, el.y1, el.x2, el.y2];
            if labels.contains(&el.title)
                || slots.iter().any(|r: &[i32; 4]| {
                    r[0] < el.x2 && r[1] < el.y2 && r[2] > el.x1 && r[3] > el.y1
                })
            {
                return None;
            }
            slots.push(rect);
            labels.push(el.title.clone());
        }
        slots.sort();
        labels.sort();
        let source = unique(plain.iter().copied().filter(|e| labels.contains(&e.title)))?;
        // No accessible child of a button can be the independent cue.
        if [source, marker].iter().any(|e| {
            slots
                .iter()
                .any(|r| r[0] <= e.x2 && r[2] >= e.x1 && r[1] <= e.y2 && r[3] >= e.y1)
        }) {
            return None;
        }
        let target = controls.into_iter().find(|b| b.title == source.title)?;
        let other = plain
            .into_iter()
            .filter(|e| *e != source && *e != marker)
            .map(|e| e.title.clone())
            .collect();
        let layout = Layout {
            slots,
            toolbar,
            labels,
            other,
            caption: caption.to_owned(),
            limit: n,
        };
        Some(Self {
            layout,
            at,
            marker: marker.clone(),
            source: source.clone(),
            target: target.clone(),
        })
    }

    fn in_transition(&self, s: &AxSnapshot) -> bool {
        let mut present = 0;
        let mut reference = 0;
        let mut old_cue = false;
        let mut old_target = false;
        let mut count = None;
        let Some(page) = s.web.as_ref().filter(|p| !p.in_dialog) else {
            return false;
        };
        for e in &s.elements {
            if !page.contains(e.cx as f64, e.cy as f64) {
                continue;
            }
            if sensitive(&e.title) {
                return false;
            }
            match e.role.as_str() {
                "AXStaticText" => {
                    if let Some((label, n)) = progress(&e.title, self.layout.limit) {
                        if label != self.layout.caption || count.replace(n).is_some() {
                            return false;
                        }
                    }
                    if self.layout.labels.contains(&e.title) {
                        reference += 1;
                        old_cue |= e.title == self.source.title;
                    }
                }
                "AXButton" if !e.enabled => {}
                "AXButton"
                    if self
                        .layout
                        .toolbar
                        .iter()
                        .any(|(title, x, y)| title == &e.title && *x == e.cx && *y == e.cy) => {}
                "AXButton" if self.layout.labels.contains(&e.title) => {
                    present += 1;
                    old_target |= self.same_selection(e);
                }
                _ => return false,
            }
        }
        match count {
            Some(n) if n == self.at => true,
            Some(n) if n == self.at + 1 && n < self.layout.limit => {
                // Some applications increment progress immediately but
                // leave the previous code and enabled button displayed
                // while fetching the next item. Never click through it.
                present < self.layout.slots.len() || reference == 0 || (old_cue && old_target)
            }
            _ => false,
        }
    }

    fn same_selection(&self, other: &ReadableElement) -> bool {
        other.title == self.target.title && other.cx == self.target.cx && other.cy == self.target.cy
    }

    fn advances(&self, prev: &Self) -> bool {
        self.at == prev.at + 1
            && !prev.same_selection(&self.target)
            && self.layout == prev.layout
            && [
                (self.source.cy - prev.source.cy).abs(),
                (self.source.cx - prev.source.cx).abs(),
                (self.marker.cx - prev.marker.cx).abs(),
                (self.marker.cy - prev.marker.cy).abs(),
            ]
            .iter()
            .all(|d| *d <= 24)
    }
}

/// Read-only support for transient app states, including first paint after
/// an interaction. Do not delay or acknowledge dialogs automatically.
pub(crate) fn updating(s: &AxSnapshot) -> bool {
    if s.web.as_ref().is_none_or(|p| p.in_dialog) {
        return false;
    }
    let mut disabled = 0;
    let mut busy = false;
    for e in &s.elements {
        if e.role == "AXStaticText" {
            let marker = e
                .title
                .trim()
                .trim_end_matches(['…', '.'])
                .to_ascii_lowercase();
            busy |= matches!(
                marker.as_str(),
                "加载中"
                    | "正在加载"
                    | "读取中"
                    | "正在读取"
                    | "更新中"
                    | "处理中"
                    | "正在查询"
                    | "loading"
                    | "updating"
                    | "fetching"
                    | "processing"
                    | "please wait"
            );
        } else if e.enabled {
            return false;
        } else if e.role == "AXButton" {
            disabled += 1;
        }
    }
    busy && disabled > 0
}

#[derive(Clone)]
pub(crate) struct Match {
    doc: Arc<Document>,
    scene: Scene,
    pid: i32,
}

impl Match {
    pub(crate) fn read(s: &AxSnapshot, n: usize) -> Option<Self> {
        Some(Self {
            doc: s.document.clone()?,
            scene: Scene::read(s, n)?,
            pid: s.app_pid,
        })
    }

    pub(crate) fn starts(&self, action: &AgentAction, previous: Option<&Self>) -> bool {
        self.names_target(action)
            && match previous {
                None => self.scene.at == 0,
                Some(old) => self.follows(old),
            }
    }

    pub(crate) fn same_document(&self, s: &AxSnapshot) -> bool {
        self.pid == s.app_pid && s.document.as_ref().is_some_and(|d| self.doc.same_page(d))
    }

    pub(crate) fn names_target(&self, action: &AgentAction) -> bool {
        let button = &self.scene.target;
        matches!(action, AgentAction::Click{x,y,target}
          if identified(target,&button.title,&self.scene.layout.other)
          && (button.x1 as f64..=button.x2 as f64).contains(x)
          && (button.y1 as f64..=button.y2 as f64).contains(y))
    }

    /// A tree walk is not atomic. The progress label, cue and controls can
    /// land on different frames. Waiting here only permits another read.
    pub(crate) fn in_transition(&self, s: &AxSnapshot) -> bool {
        if self.pid != s.app_pid
            || !s.document.as_ref().is_some_and(|d| self.doc.same_page(d))
            || s.web.as_ref().is_none_or(|page| page.in_dialog)
        {
            return false;
        }
        self.scene.in_transition(s)
    }

    pub(crate) fn follows(&self, prev: &Self) -> bool {
        self.pid == prev.pid && self.doc.same_page(&prev.doc) && self.scene.advances(&prev.scene)
    }

    pub(crate) fn click(&self) -> AgentAction {
        let target = &self.scene.target;
        AgentAction::Click {
            x: target.cx as f64,
            y: target.cy as f64,
            target: target.title.clone(),
        }
    }
    pub(crate) fn completed(&self) -> usize {
        self.scene.at + 1
    }

    /// Also used immediately before the model's first click. Both the
    /// reference and its destination can move during pointer travel.
    pub(crate) fn validates(&self, geom: DisplayGeometry, x: f64, y: f64) -> bool {
        self.doc.is_current()
            && [&self.scene.marker, &self.scene.source]
                .into_iter()
                .all(|v| visible_literal(self.pid, v, geom).as_deref() == Some(v.title.as_str()))
            && doudive_macos_sys::hit_test(x, y).is_some_and(|h| {
                h.pid == self.pid && h.role == "AXButton" && h.label == self.scene.target.title
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;

    fn board() -> AxSnapshot {
        view(vec![
            control("AXStaticText", "已匹配 0 / 12", 760, 130),
            control("AXStaticText", "当前标签", 250, 220),
            control("AXStaticText", "M22", 580, 220),
            control("AXButton", "M21", 330, 480),
            control("AXButton", "M22", 510, 480),
            control("AXButton", "M23", 690, 480),
        ])
    }

    #[test]
    fn require_positive_bounded_user_intent() {
        for goal in [
            "逐个点击标签完全一致的按钮，做 12 次",
            "For each code, click the matching button, 12 rounds",
            "For each of 12 cards, select the same code. Read it before selecting.",
        ] {
            assert_eq!(requested(goal), Some(12));
        }
        for goal in [
            "点一下编号相同的项",
            "在第12张表里选中当前一项",
            "不要连续点击编号相同的按钮，做12次",
            "怎么连续选中12个一样的标签？",
            "先点编号相同的 12 次，再点第 3 项",
            "每栏点击与 R-12 相同的代码",
            "逐一点击标签相同的按钮，停在第 3 条",
            "逐个点击相同编号，限 5 分钟",
            "每次点代码一致的按钮，支付12笔",
            "连续点编号相同的按钮，做210次",
            "依次点击12个一样的代码，然后提交",
            "Repeat for 12 items, click each matching code unless I stop you",
            "逐个点击相同编号，做12次，遇到黄色先停一下",
            "连续点相同代码12轮，一旦提示需要复核就等我",
            "每次点击代码相同的 X12件",
            "Repeat for 12 items, click each matching code if blue",
            "How could I click the matching code for each of 12 cards",
            "For each code click the matching button, 12 roundsheets",
            "Don't click each matching code for 12 items",
        ] {
            assert_eq!(requested(goal), None, "{goal}");
        }
    }

    #[test]
    fn progress_and_new_label_drive_a_unique_choice() {
        let mut page = board();
        let first = Scene::read(&page, 12).unwrap();
        assert_eq!(first.target.cx, 510);
        assert!(!first.advances(&first));
        page.elements[0].title = "已匹配 1 / 12".into();
        page.elements[2].title = "M21".into();
        page.elements[3].title = "M22".into();
        page.elements[4].title = "M23".into();
        page.elements[5].title = "M21".into();
        let next = Scene::read(&page, 12).unwrap();
        assert!(next.advances(&first));
        assert_eq!(next.target.cx, 690);
        page.elements[0].title = "已匹配 2 / 12".into();
        assert!(!Scene::read(&page, 12).unwrap().advances(&first));
        page.elements[0].title = "已匹配 12 / 12".into();
        assert!(Scene::read(&page, 12).is_none());
        page.elements[0].title = "已匹配 1 / 13".into();
        assert!(Scene::read(&page, 12).is_none());
    }

    #[test]
    fn preserve_layout_and_decline_ambiguous_or_changed_views() {
        let page = board();
        let first = Scene::read(&page, 12).unwrap();
        for kind in 0..13 {
            let mut s = page.clone();
            s.elements[0].title = "已匹配 1 / 12".into();
            match kind {
                0 => s.elements[3].title = "M22".into(),
                1 => s.elements[2].cy = 480,
                2 => s.elements[4].enabled = false,
                3 => s.elements.push(control("AXStaticText", "M23", 620, 110)),
                4 => s.web.as_mut().unwrap().in_dialog = true,
                5 => s.elements[1].title = "用户验证".into(),
                6 => s.elements.push(control("AXCheckBox", "自动生效", 510, 720)),
                7 => s.elements[0].title = "已退回 1 / 12".into(),
                8 => s.elements[3].title = "M99".into(),
                9 => s.elements[3].y1 += 5,
                10 => s.elements[4].role = "AXLink".into(),
                11 => s.elements[2].title = "m22".into(),
                _ => s
                    .elements
                    .push(control("AXStaticText", "通过 2 / 12", 120, 170)),
            }
            assert!(
                !Scene::read(&s, 12).is_some_and(|v| v.advances(&first)),
                "case {kind}"
            );
        }
    }

    #[test]
    fn separate_header_buttons_are_not_candidates() {
        let mut s = board();
        let before = Scene::read(&s, 12).unwrap();
        let location = before.marker.cy;
        s.elements
            .push(control("AXButton", "查看记录", 820, location));
        assert!(Scene::read(&s, 12).is_none(), "overlap with progress");
        s.elements.pop();
        s.elements
            .push(control("AXButton", "查看记录", 900, location));
        let toolbar = Scene::read(&s, 12).unwrap();
        assert_ne!(before.layout, toolbar.layout);
        assert_eq!(before.target, toolbar.target);
        s.elements.last_mut().unwrap().title = "付款".into();
        assert!(Scene::read(&s, 12).is_none());
        s.elements.pop();
        s.elements
            .push(control("AXButton", "其他", 820, location + 90));
        assert!(Scene::read(&s, 12).is_none());
    }

    #[test]
    fn count_alone_does_not_authorize_a_repeat_but_new_slots_can() {
        let mut s = board();
        let previous = Scene::read(&s, 12).unwrap();
        s.elements[0].title = "已匹配 1 / 12".into();
        assert!(previous.in_transition(&s));
        // The same code can be a new item when it visibly switches slots.
        s.elements[3].title = "M22".into();
        s.elements[4].title = "M21".into();
        assert!(!previous.in_transition(&s));
        let item = Scene::read(&s, 12).unwrap();
        assert!(item.advances(&previous));
        assert_eq!(item.target.cx, 330);
    }

    #[test]
    fn mixed_update_waits_for_an_entire_new_observation() {
        let mut s = board();
        let current = Scene::read(&s, 12).unwrap();
        assert!(current.in_transition(&s));
        s.elements[0].title = "已匹配 1 / 12".into();
        assert!(current.in_transition(&s));
        assert!(!Scene::read(&s, 12).unwrap().advances(&current));
        s.elements[2].title = "M21".into();
        assert!(!current.in_transition(&s));
        s.elements[3].enabled = false;
        assert!(current.in_transition(&s));
        s.elements[2].title = "正在读取…".into();
        s.elements[3].enabled = true;
        assert!(current.in_transition(&s));
        s.elements[4].title = "BX11".into();
        assert!(!current.in_transition(&s));
        s.elements[4].title = "M22".into();
        s.elements[0].title = "已匹配 2 / 12".into();
        assert!(!current.in_transition(&s));
        s.elements[0].title = "已匹配 1 / 12".into();
        s.web.as_mut().unwrap().in_dialog = true;
        assert!(!current.in_transition(&s));
    }

    #[test]
    fn wait_only_with_visible_busy_state_and_no_active_control() {
        let mut s = board();
        s.elements[2].title = "Loading...".into();
        assert!(!updating(&s));
        for e in &mut s.elements[3..] {
            e.enabled = false;
        }
        assert!(updating(&s));
        s.elements[2].title = "完成".into();
        assert!(!updating(&s));
        s.elements[2].title = "正在查询…".into();
        s.web.as_mut().unwrap().in_dialog = true;
        assert!(!updating(&s));
    }
}

#[cfg(test)]
mod identity_tests {
    #[test]
    fn require_one_code_and_a_visible_noun() {
        let matches = |s| {
            super::identified(
                s,
                "N-341",
                &["当前货架号".to_string(), "货架列表".to_string()],
            )
        };
        for s in ["N-341", "货架 N-341", "e19 N-341 货架"] {
            assert!(matches(s), "{s}");
        }
        for s in [
            "N-341 N-143",
            "N-3410",
            "N-341 左边",
            "N-341 货架 列表",
            "N-341 删除",
            "N-143 货架",
            "N-341 34",
        ] {
            assert!(!matches(s), "{s}");
        }
    }
}
