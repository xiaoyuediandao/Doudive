//! An explicit copy is a transfer of visible text, not a request to
//! regenerate it. The planner selects destinations. The local executor
//! alone reads the unabridged source, and only from the same web page.
#[path = "continuation.rs"]
mod continuation;
use super::{AgentAction, AxSnapshot, DisplayGeometry, FieldEdit, ReadableElement};
use anyhow::{ensure, Context, Result};
pub(in crate::orchestrator) use continuation::{prepare, preview_sequence, tail as detail_tail};
use doudive_macos_sys::{ax::LiteralIdentity, WebPage};
use serde_json::{json, Value};

#[derive(Clone)]
pub(crate) struct Binding {
    pid: i32,
    destination: ReadableElement,
    proposed: bool,
    label: ReadableElement,
    source: ReadableElement,
    nodes: Option<[LiteralIdentity; 2]>,
    text: String,
}

fn explicit(goal: &str) -> bool {
    [
        "逐字",
        "原样",
        "照抄",
        "抄录",
        "原封不动",
        "复制",
        "一字不改",
        "verbatim",
        "copy exactly",
        "word for word",
    ]
    .iter()
    .any(|k| goal.contains(k))
}

// “把 A 和 B 填到 …” can also request an exact transfer. Admit only
// identifier labels in the grammatical object of that instruction. The
// source and destination must additionally be paired and live-read.
fn identifiers(goal: &str) -> Option<&str> {
    let start = goal.rsplit_once(['把', '将'])?.1;
    let (names, dest) = ["填到", "填进", "填入", "录入到", "写入", "写到", "抄进"]
        .iter()
        .find_map(|w| start.split_once(w))?;
    let dest = dest.trim_start();
    if dest.is_empty()
        || dest.starts_with(['，', '。', ',', '；', ';'])
        || names.chars().count() > 60
        || goal.contains(['勿', '禁', '？', '?'])
        || [
            "不要",
            "除非",
            "如果",
            "无需",
            "别把",
            "别将",
            "先问",
            "不要把",
            "不能",
            "不把",
            "不可",
            "暂时",
            "一部分",
            "后四",
            "前四",
            "末尾",
            "开头",
            "改为",
            "去掉",
            "去除",
            "拼接",
            "加上",
            "追加",
            "合并",
            "生成",
            "算出",
            "提取",
        ]
        .iter()
        .any(|w| goal.contains(w))
        || !names.split(['、', '和', '与', '及', '跟']).all(|name| {
            let name = name.trim();
            name.chars().count() >= 2
                && name.chars().all(char::is_alphabetic)
                && !name.contains(['不', '别', '除'])
                && [
                    "编号",
                    "代码",
                    "编码",
                    "货号",
                    "单号",
                    "序号",
                    "序列号",
                    "批号",
                    "型号",
                    "批次",
                    "标识符",
                    "件号",
                    "文号",
                    "代号",
                    "id",
                ]
                .iter()
                .any(|ending| name.ends_with(ending))
        })
    {
        return None;
    }
    Some(names)
}
// A reference such as "fill the two blanks from the other pane" does
// not have to enumerate the labels. This is only a signal to look for
// exact counterparts, never a way to infer a name or authorize a write.
fn refers_to_group(goal: &str) -> bool {
    let has = |values: &[&str]| values.iter().any(|v| goal.contains(v));
    has(&[
        "参照",
        "照着",
        "对照",
        "按照",
        "根据左",
        "按左",
        "从左",
        "照原件",
        "照原文",
        "from the left",
        "from the right",
    ]) && has(&["填", "补齐", "补全", "录入", "抄到", "填满", "fill", "copy"])
        && has(&[
            "空", "编号", "编码", "代码", "资料", "信息", "字段", "栏位", "blank", "fields",
            "codes",
        ])
        && !has(&[
            "不填",
            "不要填",
            "不用填",
            "不要补",
            "别填",
            "勿填",
            "别补",
            "除非",
            "如果",
            "先问",
            "仅填",
            "只填",
            "跳过",
            "代替",
            "生成",
            "拼接",
            "去掉",
            "后四",
            "合并",
            "instead",
            "except",
            "do not fill",
            "don't fill",
        ])
}

pub(crate) fn wanted(goal: &str) -> bool {
    let goal = goal.to_ascii_lowercase();
    (explicit(&goal) || identifiers(&goal).is_some() || refers_to_group(&goal))
        && ![
            "改写",
            "改成",
            "替换",
            "润色",
            "概括",
            "总结",
            "转成",
            "翻译",
            "纠错",
            "删减",
            "扩写",
            "缩写",
            "压缩",
            "rewrite",
            "translate",
        ]
        .iter()
        .any(|k| goal.contains(k))
}
fn requested(goal: &str, name: &str) -> bool {
    if name.chars().count() < 2 || name.contains('…') || !wanted(goal) {
        return false;
    }
    let goal = goal.to_ascii_lowercase();
    if !explicit(&goal) {
        let name = name.to_ascii_lowercase();
        return identifiers(&goal).is_some_and(|names| {
            names
                .split(['、', '和', '与', '及', '跟'])
                .any(|k| k.trim() == name)
                && goal.matches(&name).count() == 1
        });
    }
    // The model can choose a subset, but a sentence reserving a field is
    // never a source of authority. Leave ambiguous instructions to review.
    let mut positive = false;
    for clause in goal.split(['，', '。', '！', '？', '；', ',', ';', '\n']) {
        if !clause.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        if [
            "不动",
            "别动",
            "不要",
            "不用",
            "别改",
            "不改",
            "不变",
            "保持",
            "保留",
            "除了",
            "跳过",
            "勿",
            "无需",
            "except",
            "unchanged",
            "don't",
            "do not",
        ]
        .iter()
        .any(|k| clause.contains(k))
        {
            return false;
        }
        positive = true;
    }
    positive
}

fn whole(page: &WebPage, e: &ReadableElement) -> bool {
    let [l, t, r, b] = page.bounds;
    l <= e.x1 && e.x1 < e.x2 && e.x2 <= r && t <= e.y1 && e.y1 < e.y2 && e.y2 <= b
}

// Allow opaque all-letter codes only for explicit identifier captions,
// with an uppercase prefix and a separate value. Plain words, names
// and actions must never satisfy an unnamed group request.
fn identifier(caption: &str, text: &str) -> bool {
    if text.is_empty()
        || text.len() > 64
        || !text.is_ascii()
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return false;
    }
    if text.bytes().any(|v| v.is_ascii_digit()) {
        return true;
    }
    let Some((prefix, suffix)) = text.split_once(['-', '_']) else {
        return false;
    };
    (2..=8).contains(&prefix.len())
        && (6..=42).contains(&suffix.len())
        && prefix
            .bytes()
            .chain(suffix.bytes())
            .all(|v| v.is_ascii_uppercase())
        && [
            "编号", "编码", "代码", "代号", "型号", "序号", "货号", "标识", "id", "code",
        ]
        .iter()
        .any(|k| caption.to_ascii_lowercase().ends_with(k))
        && !super::matching::sensitive(caption)
}

// A label and a short literal can share one static accessibility
// element (e.g. "Document ID: RPT-203"). Do not split natural prose,
// chopped strings, instructions, multiple values or different captions.
fn inline<'a>(caption: &str, line: &'a str) -> Option<&'a str> {
    let rest = line.strip_prefix(caption)?;
    if !rest.starts_with([':', '：', ' ', '\u{3000}']) {
        return None;
    }
    let text = rest.trim_start_matches([' ', '\u{3000}']);
    let after = text
        .strip_prefix([':', '：'])
        .map(|s| s.trim_start_matches([' ', '\u{3000}']));
    let value = after.unwrap_or(text);
    (value.chars().next().is_some_and(|v| v.is_alphanumeric())
        && value.chars().count() <= 96
        && value
            .chars()
            .all(|v| v.is_alphanumeric() || "._-".contains(v))
        && !value.ends_with('.')
        && (after.is_some() || identifier(caption, value))
        && value != caption)
        .then_some(value)
}

/// Accept a single visible caption followed by a value in the opposite
/// column. Never take an adjacent record, clipped paragraph, second
/// possible match, text in a modal, or a value from a different window.
fn pair<'s>(
    s: &'s AxSnapshot,
    target: &ReadableElement,
) -> Option<(&'s ReadableElement, &'s ReadableElement)> {
    let page = s.web.as_ref()?;
    let editor = |e: &&ReadableElement| {
        matches!(e.role.as_str(), "AXTextField" | "AXTextArea") && e.title == target.title
    };
    if page.in_dialog
        || !target.enabled
        || target.value == "[secure]"
        || !whole(page, target)
        || s.elements.iter().filter(editor).count() != 1
    {
        return None;
    }
    let mut names = s.elements.iter().enumerate().filter(|(_, e)| {
        e.role == "AXStaticText"
            && (e.title == target.title || inline(&target.title, &e.title).is_some())
            && (e.x2 + 8 < target.x1 || e.x1 > target.x2 + 8)
    });
    let (index, label) = names.next()?;
    if names.next().is_some() {
        return None;
    }
    if label.title != target.title {
        return (whole(page, label) && !label.occluded).then_some((label, label));
    }
    let value = s.elements.get(index + 1)?;
    let aligned = ((label.x1 - value.x1).abs() <= 9 && (-3..=34).contains(&(value.y1 - label.y2)))
        || ((label.cy - value.cy).abs() <= 10 && (0..=85).contains(&(value.x1 - label.x2)));
    (value.role == "AXStaticText"
        && !value.title.is_empty()
        && value.title != target.title
        && whole(page, label)
        && whole(page, value)
        && aligned
        && ((label.x2 < target.x1 && value.x2 + 8 < target.x1)
            || (label.x1 > target.x2 && value.x1 > target.x2 + 8))
        && !s.elements.iter().any(|other| {
            other.id != target.id
                && matches!(other.role.as_str(), "AXTextField" | "AXTextArea")
                && other.title == value.title
        }))
    .then_some((label, value))
}

// A copied paragraph can have embedded line feeds. Only a real multiline
// destination may receive them. Never turn tabs, CR or other control
// characters from a website into navigation keys.
fn allowed_text(role: &str, text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 4096
        && !text.ends_with('…')
        && !text.ends_with("...")
        && text
            .chars()
            .all(|ch| !ch.is_control() || (role == "AXTextArea" && ch == '\n'))
}

fn read_source(
    pid: i32,
    label: &ReadableElement,
    source: &ReadableElement,
    caption: &str,
    geom: DisplayGeometry,
) -> Option<(String, [LiteralIdentity; 2])> {
    if label.id.is_empty() || source.id.is_empty() {
        return None;
    }
    let (live, first) = LiteralIdentity::read(pid, label, geom)?;
    if label.id == source.id {
        let text = inline(caption, &live)?;
        return Some((text.to_owned(), [first.clone(), first]));
    }
    if live != caption {
        return None;
    }
    let (value, second) = LiteralIdentity::read(pid, source, geom)?;
    (!first.matches(&second)).then_some((value, [first, second]))
}

// In a spoken list the service can spell one field name differently.
// Only *offer* a candidate when its own complete source and editor have
// already been paired. Never change a target ID, the user's instruction,
// or any text to be inserted. Selection still belongs to the planner.
fn listed_sibling(s: &AxSnapshot, goal: &str, name: &str, confirmed: &[Binding]) -> bool {
    let han = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    if !(4..=14).contains(&name.chars().count())
        || !name.chars().all(han)
        || goal.contains(name)
        || super::matching::sensitive(name)
        || confirmed.is_empty()
    {
        return false;
    }
    let head = &name[..name.len() - 3]; // all characters above are 3-byte Hanzi
    if goal.matches(head).count() != 1
        || s.elements.iter().any(|e| {
            e.title != name
                && e.title.starts_with(head)
                && e.title.chars().count() <= name.chars().count() + 2
        })
    {
        return false;
    }
    let Some(pos) = goal.find(head) else {
        return false;
    };
    let Some(spelling) = goal.get(pos..pos + name.len()) else {
        return false;
    };
    if !spelling.chars().all(han) || !requested(goal, spelling) {
        return false;
    }
    let after = &goal[pos + name.len()..];
    if ![
        "和",
        "及",
        "、",
        "与",
        "还有",
        "逐字",
        "原样",
        "一字不改",
        "复制",
        "照抄",
        "抄录",
    ]
    .iter()
    .any(|v| after.starts_with(v))
    {
        return false;
    }
    goal.split(['，', '。', '；', ',', ';', '\n'])
        .any(|clause| {
            clause.contains(spelling)
                && clause.contains(['和', '及', '、', '与'])
                && !clause.contains(['不', '别', '勿', '除', '禁'])
                && confirmed
                    .iter()
                    .any(|b| !b.proposed && clause.contains(&b.destination.title))
        })
}

// Unknown field names are offered only as an all-or-nothing set of
// short identifiers, each with one exact "label: literal" elsewhere on
// the same page. A form with extra blanks, free text, an unrelated value
// or any occlusion must go through ordinary visual planning.
fn group_targets<'a>(s: &'a AxSnapshot, goal: &str) -> Option<Vec<&'a ReadableElement>> {
    let goal = goal.to_ascii_lowercase();
    if !refers_to_group(&goal)
        || !wanted(&goal)
        || !super::advance::valid(s)
        || s.web.as_ref()?.in_dialog
    {
        return None;
    }
    let mut fields = Vec::new();
    for e in s.elements.iter().filter(|e| {
        matches!(e.role.as_str(), "AXTextField" | "AXTextArea")
            && s.web
                .as_ref()
                .is_some_and(|p| p.contains(e.cx.into(), e.cy.into()))
    }) {
        if super::dictation::asks_to_keep(&goal, &e.title) {
            continue;
        }
        if e.role != "AXTextField"
            || e.occluded
            || e.title.chars().count() < 2
            || e.title.is_empty()
            || super::matching::sensitive(&e.title)
        {
            return None;
        }
        let (label, source) = pair(s, e)?;
        if label.id != source.id {
            return None;
        }
        let text = inline(&e.title, &label.title)?;
        if !identifier(&e.title, text) || (!e.value.is_empty() && e.value != text) {
            return None;
        }
        fields.push(e);
    }
    if !(2..=8).contains(&fields.len()) {
        return None;
    }
    for (token, count) in [
        ("一", 1),
        ("两", 2),
        ("二", 2),
        ("三", 3),
        ("四", 4),
        ("五", 5),
        ("六", 6),
        ("七", 7),
        ("八", 8),
    ] {
        if count != fields.len()
            && ["个空", "处空", "个编号", "个编码", "个字段", "个栏位"]
                .iter()
                .any(|noun| {
                    goal.contains(&format!("{token}{noun}"))
                        || goal.contains(&format!("{count}{noun}"))
                })
        {
            return None;
        }
    }
    Some(fields)
}

/// Evidence survives only for the two fields, original document and
/// unmodified values seen by both readings. It is never serialized or
/// handed to the planner.
pub(in crate::orchestrator) struct Transfer {
    document: std::sync::Arc<doudive_macos_sys::ax::Document>,
    alternate: String,
    bindings: Vec<Binding>,
    handles: Vec<doudive_macos_sys::ax::ControlIdentity>,
}

fn unchanged(
    a: &[Binding],
    b: &[Binding],
    same: impl Fn(usize, &Binding, &Binding) -> bool,
) -> bool {
    a.len() == 2
        && b.len() == 2
        && a[0].destination.id != a[1].destination.id
        && a[0].destination.title != a[1].destination.title
        && a[0].source.id != a[1].source.id
        && b[0].destination.id != b[1].destination.id
        && b[0].source.id != b[1].source.id
        && a.iter().enumerate().all(|(id, first)| {
            b.iter().any(|now| {
                first.pid == now.pid
                    && first.destination.title == now.destination.title
                    && first.destination.role == now.destination.role
                    && first.destination.value == now.destination.value
                    && now.destination.enabled
                    && !now.destination.occluded
                    && first.label.title == now.label.title
                    && first.text == now.text
                    && first.proposed == now.proposed
                    && same(id, first, now)
            })
        })
}

impl Transfer {
    // e42 is an ID in one AX snapshot, never a cross-frame identity.
    // Bind every source and target to its original macOS object. Compare
    // the current values independently and execute with the NEW IDs.
    pub(in crate::orchestrator) fn valid(
        &self,
        s: &AxSnapshot,
        items: &[Binding],
        ax: &doudive_macos_sys::AxEngine,
    ) -> bool {
        if items.len() != 2 || self.handles.len() != 2 {
            return false;
        }
        !s.incomplete
            && s.web.as_ref().is_some_and(|w| !w.in_dialog)
            && s.document
                .as_ref()
                .is_some_and(|d| d.same_page(&self.document))
            && !s
                .elements
                .iter()
                .any(|e| e.title.contains(&self.alternate) || e.value.contains(&self.alternate))
            && unchanged(&self.bindings, items, |idx, prior, next| {
                self.handles[idx].matches(ax, &next.destination)
                    && prior.same_source(next.nodes.as_ref())
            })
            && self.document.is_current()
    }
    pub(in crate::orchestrator) fn permits(&self, action: &AgentAction, items: &[Binding]) -> bool {
        if self.bindings.len() != items.len() {
            return false;
        }
        let AgentAction::CopyFields { ids } = action else {
            return false;
        };
        let mut pending = items
            .iter()
            .filter(|b| !b.current())
            .map(Binding::id)
            .collect::<Vec<_>>();
        pending.sort();
        let mut requested = ids.iter().map(String::as_str).collect::<Vec<_>>();
        requested.sort();
        !pending.is_empty() && pending == requested
    }
}

/// Both interpretations must already mean exactly the same visible
/// transfer, including all source and destination identities.
pub(in crate::orchestrator) fn same_transfer(
    s: &AxSnapshot,
    original: &str,
    confirmed: &str,
    alternate: &str,
    label: &str,
    geom: DisplayGeometry,
    ax: &doudive_macos_sys::AxEngine,
) -> Option<Transfer> {
    let document = s.document.as_ref()?;
    if s.incomplete
        || s.web.as_ref()?.in_dialog
        || !document.is_current()
        || !s
            .unique_control(label, true)
            .is_some_and(|e| e.role == "AXTextArea" && e.enabled && !e.occluded)
        || super::matching::sensitive(label)
    {
        return None;
    }
    let fields = |text: &str| bind(s, &super::protected::clauses(Some(s), text), geom, true);
    let bindings = fields(original);
    let checked = fields(confirmed);
    #[cfg(feature = "desktop-check")]
    eprintln!(
        "RECOVERY pairs={} reviewed={}",
        bindings.len(),
        checked.len()
    );
    if bindings.len() != 2
        || !bindings
            .iter()
            .any(|b| b.destination.title == label && !b.proposed)
    {
        return None;
    }
    let handles = bindings
        .iter()
        .map(|b| ax.control_identity(&b.destination))
        .collect::<Option<Vec<_>>>()?;
    let proof = Transfer {
        handles,
        document: document.clone(),
        alternate: alternate.to_owned(),
        bindings,
    };
    proof.valid(s, &checked, ax).then_some(proof)
}

pub(crate) fn bind(
    snapshot: &AxSnapshot,
    goal: &str,
    geom: DisplayGeometry,
    spoken: bool,
) -> Vec<Binding> {
    if snapshot.document.is_none() || snapshot.web.is_none() {
        return vec![];
    }
    let group = group_targets(snapshot, goal);
    let mut out = vec![];
    let mut editors = snapshot
        .elements
        .iter()
        .filter(|e| matches!(e.role.as_str(), "AXTextField" | "AXTextArea"))
        .map(|e| {
            (
                e,
                !group
                    .as_ref()
                    .is_some_and(|items| items.iter().any(|&v| std::ptr::eq(e, v)))
                    && !requested(goal, &e.title),
            )
        })
        .collect::<Vec<_>>();
    if editors.len() > 48 {
        return vec![];
    }
    editors.sort_by_key(|(_, proposed)| *proposed);
    for (target, proposed) in editors {
        if out.len() == 12 {
            break;
        }
        if proposed
            && (group.is_some() || !spoken || !listed_sibling(snapshot, goal, &target.title, &out))
        {
            continue;
        }
        let Some((label, source)) = pair(snapshot, target) else {
            continue;
        };
        let pid = snapshot.app_pid;
        let Some((text, nodes)) = read_source(pid, label, source, &target.title, geom) else {
            continue;
        };
        if !allowed_text(&target.role, &text)
            || group.is_some() && inline(&target.title, &label.title) != Some(text.as_str())
        {
            continue;
        }
        out.push(Binding {
            pid,
            proposed,
            destination: target.clone(),
            label: label.clone(),
            source: source.clone(),
            nodes: Some(nodes),
            text,
        });
    }
    if group.is_some_and(|g| g.len() != out.len()) {
        return Vec::new();
    }
    out
}

impl Binding {
    // If a verb was corroborated from the original PCM, require
    // unambiguous inline, explicitly named, initially blank pairs.
    pub(super) fn reviewed_literal(&self) -> Option<(String, String)> {
        (!self.proposed
            && self.destination.role == "AXTextField"
            && (self.destination.value.is_empty() || self.current())
            && self.label.id == self.source.id
            && inline(&self.destination.title, &self.label.title) == Some(self.text.as_str())
            && self.text.len() <= 96)
            .then(|| self.literal())
    }
    pub(super) fn literal(&self) -> (String, String) {
        (self.destination.title.clone(), self.text.clone())
    }
    pub(in crate::orchestrator) fn current(&self) -> bool {
        self.destination.value == self.text
    }
    fn same_source(&self, nodes: Option<&[LiteralIdentity; 2]>) -> bool {
        self.nodes
            .as_ref()
            .zip(nodes)
            .is_some_and(|(was, now)| was[0].matches(&now[0]) && was[1].matches(&now[1]))
    }
    pub(super) fn validates(&self, geom: DisplayGeometry) -> bool {
        read_source(
            self.pid,
            &self.label,
            &self.source,
            &self.destination.title,
            geom,
        )
        .is_some_and(|(text, nodes)| text == self.text && self.same_source(Some(&nodes)))
    }

    // Acquiring focus may momentarily hide static AX content in WebKit.
    // Retry only an absent read. A different value is final and a write
    // can never be retried from here.
    fn after_focus(&self, geom: DisplayGeometry, aborted: &std::sync::atomic::AtomicBool) -> bool {
        for delay in [0, 16, 38] {
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay))
            }
            if aborted.load(std::sync::atomic::Ordering::Acquire) {
                return false;
            }
            if let Some((text, nodes)) = read_source(
                self.pid,
                &self.label,
                &self.source,
                &self.destination.title,
                geom,
            ) {
                return text == self.text && self.same_source(Some(&nodes));
            }
        }
        false
    }

    pub(in super::super) fn can_assign(&self, a: &AgentAction) -> bool {
        let e = &self.destination;
        // Even one posted keystroke can go missing in a newly focused
        // editor. Prefer assignment with readback for every exact binding.
        matches!(e.role.as_str(), "AXTextArea" | "AXTextField")
            && e.enabled
            && allowed_text(&e.role, &self.text)
            && matches!(a,AgentAction::Fill{content,target,x,y,replace:true}
                if *content==self.text && *target==e.title && *x==f64::from(e.cx) && *y==f64::from(e.cy))
    }

    /// A confirmed assignment is never replayed. Only an unsupported AX
    /// attribute on a single line may fall back to verified keyboard input.
    pub(in super::super) fn assign(
        &self,
        ax: &doudive_macos_sys::AxEngine,
        geom: DisplayGeometry,
        pid: i32,
        aborted: &std::sync::atomic::AtomicBool,
    ) -> Result<bool> {
        let e = &self.destination;
        ensure!(
            pid == self.pid
                && matches!(e.role.as_str(), "AXTextArea" | "AXTextField")
                && allowed_text(&e.role, &self.text)
                && self.validates(geom),
            "原文位置或内容已变化"
        );
        let (x, y) = geom.norm_to_logical(e.cx as f64, e.cy as f64);
        ax.focus_verified_editor(e, (x, y, pid), aborted)?;
        ensure!(
            self.after_focus(geom, aborted),
            "原文位置或内容已变化，未写入"
        );
        let refreshed = ax
            .check_field_for_edit(e, x, y, aborted)
            .map_err(|reason| anyhow::anyhow!("目标控件已变化，{reason}"))?;
        if refreshed {
            ensure!(
                self.after_focus(geom, aborted),
                "原文位置或内容已变化，未写入"
            );
        }
        let expected = ax.target_info(&e.id)?;
        ensure!(
            expected.pid == pid && expected.role == e.role && expected.label.trim() == e.title,
            "目标控件已变化，未复制文字"
        );
        if ax.set_focused_value_checked(&e.id, &self.text, &expected, aborted, Some(&e.value))? {
            return Ok(true);
        }
        ensure!(
            !self.text.contains('\n'),
            "此多行框不支持直接复制，未模拟回车"
        );
        ensure!(
            self.after_focus(geom, aborted),
            "原文位置或内容已变化，未写入"
        );
        Ok(false)
    }

    pub(super) fn id(&self) -> &str {
        &self.destination.id
    }
}

pub(crate) fn hint(bindings: &[Binding]) -> String {
    if bindings.is_empty() {
        return String::new();
    }
    let mut out=String::from("\n[同页原文] 下列目标 id 已与另一栏同名原文配对。用户要求参照原文补齐空栏、照抄或把这些编号填写到目标时，对需更新项一次调用 gui_copy_fields，将所有需复制的目标 id 放入 ids。不要重打、改写、补字或截短。只复制用户要求的栏位。");
    if bindings.iter().any(|b| b.proposed) {
        out.push_str("「待确认」仅为语音候选。核对口述目标、可见标签和来源，明确是同一项才将该 id 与其他需复制的栏一起传入，不明确则不要改。");
    }
    for b in bindings {
        out.push_str(&format!(
            "\n{} {:?} · {} 字 · {}",
            b.id(),
            b.destination.title,
            b.text.chars().count(),
            if b.current() {
                "已逐字一致"
            } else if b.proposed {
                "待确认"
            } else {
                "待复制"
            }
        ));
    }
    out
}

pub(crate) fn tool(bindings: &[Binding], finish: Option<&str>) -> Option<Value> {
    let ids: Vec<_> = bindings
        .iter()
        .filter(|b| !b.current())
        .map(Binding::id)
        .collect();
    if ids.is_empty() {
        return None;
    }
    let mut tool = json!({
        "type":"function","name":"gui_copy_fields",
        "description":"把已核实的同名原文完整复制到本轮目标栏，覆盖旧值，不改其他栏，不使用剪贴板，不提交。传目标栏的 ids。",
        "parameters":{"type":"object","properties":{"ids":{"type":"array","items":{"type":"string","enum":ids}}},"required":["ids"],"additionalProperties":false}
    });
    if let Some(id) = finish {
        tool["description"]=json!("逐字复制所有已配对的待更新栏位，ids 一次列全。复制后若只剩用户明确要求的最后一次预览或核对，请在同一次调用中用 after 指定该按钮 id。本机会先复核原文与所有输入。若尚有其他步骤或不确定，省略 after。");
        tool["parameters"]["properties"]["after"] = json!({"type":"string","enum":[id,""]});
    }
    Some(tool)
}

/// Decode only this frame's bindings. A previous frame or another
/// conversation cannot supply new text or select another destination.
pub(crate) fn resolve(action: &mut AgentAction, bindings: &[Binding]) -> Result<()> {
    if let AgentAction::CopyFields { ids } = action {
        let mut fields = Vec::with_capacity(ids.len());
        for id in ids {
            let b = bindings
                .iter()
                .find(|b| b.id() == id && !b.current())
                .context("目标控件已变化，原文或目标栏不再可用，请重新观察")?;
            fields.push(FieldEdit {
                id: id.clone(),
                value: b.text.clone(),
            });
        }
        *action = AgentAction::Form { fields };
    }
    // Preserve a verified literal even if the planner picks the ordinary
    // coordinate or AX tool. Route matches through the form executor, which
    // rechecks the source AND the destination before each write. An implicit
    // keyboard insertion cannot guarantee a whole-field replacement.
    let retry = "原文待复核，请用 gui_copy_fields 复制同名栏位，不要改写、截短或提交";
    for b in bindings {
        let dest = &b.destination;
        let contains = |x: f64, y: f64| {
            (dest.x1 as f64..=dest.x2 as f64).contains(&x)
                && (dest.y1 as f64..=dest.y2 as f64).contains(&y)
        };
        let whole = match &*action {
            AgentAction::Form { fields } => {
                ensure!(
                    fields.iter().all(|e| e.id != b.id() || e.value == b.text),
                    "{retry}"
                );
                false
            }
            AgentAction::Fill {
                x,
                y,
                content,
                replace,
                ..
            } if contains(*x, *y) => {
                ensure!(*replace && *content == b.text, "{retry}");
                true
            }
            AgentAction::AxSetValue {
                element_id,
                value,
                fallback_x,
                fallback_y,
                ..
            } if element_id == b.id()
                || fallback_x
                    .zip(*fallback_y)
                    .is_some_and(|(x, y)| contains(x, y)) =>
            {
                ensure!(element_id == b.id() && *value == b.text, "{retry}");
                true
            }
            AgentAction::TypeText { .. } if dest.focused => anyhow::bail!("{retry}"),
            _ => false,
        };
        if whole {
            *action = AgentAction::Form {
                fields: vec![FieldEdit {
                    id: b.id().to_owned(),
                    value: b.text.clone(),
                }],
            };
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;

    #[test]
    fn literal_can_share_its_label_but_never_guess_the_boundary() {
        for input in [
            "批次 02-011",
            "批次：02-011",
            "批次: 02-011",
            "批次　02-011",
        ] {
            assert_eq!(inline("批次", input), Some("02-011"));
        }
        for input in [
            "批次",
            "批次编号：78",
            "原批次：132",
            "批次 无需填",
            "批次 00 和 08",
            "批次：别填…",
            "批次 1...",
            "批次\t18",
            "批次\n02",
            "批次：A; 其他：B",
        ] {
            assert!(inline("批次", input).is_none(), "{input}");
        }
        let label = control("AXStaticText", "批次 02-011", 185, 220);
        let to = control("AXTextField", "批次", 612, 250);
        let mut s = view(vec![label, to.clone()]);
        let (first, second) = pair(&s, &to).unwrap();
        assert_eq!(first.id, second.id);
        s.elements
            .push(control("AXStaticText", "批次：12-001", 234, 430));
        assert!(pair(&s, &to).is_none());
    }

    #[test]
    fn nonnumeric_codes_are_bound_to_identifier_captions() {
        assert!(identifier("器材代码", "KIT-FNWUXQDH"));
        assert!(identifier("仪器编号", "SP_UECVVR"));
        assert!(!identifier("资料名称", "KIT-FNWUXQDH"));
        for invalid in [
            "A-BC",
            "RandomValue",
            "KID-NoteText",
            "AST",
            "ABC-",
            "ABC-TEST TEST",
            "AA-CLIENT-KEY",
            "OPEN:SETTINGS",
            "AB｜XYZ",
        ] {
            assert!(!identifier("货品型号", invalid));
        }
    }

    #[test]
    fn copy_line_breaks_only_to_a_multiline_field() {
        assert!(allowed_text("AXTextArea", "编号  1\n\n下一行。"));
        assert!(!allowed_text("AXTextField", "编号  1\n下一行"));
        for text in ["说明\t另一栏", "说明\r\n", "x\u{1b}", "引文…", "a\0"] {
            assert!(!allowed_text("AXTextArea", text));
        }
    }

    #[test]
    fn unnamed_group_must_account_for_all_unprotected_fields() {
        let g = "按左边的信息补齐右边两个空，保留主题";
        let mut s = view(vec![
            control("AXStaticText", "归档号：Q-724", 210, 250),
            control("AXStaticText", "样品代码：SV-108", 210, 295),
            control("AXTextField", "归档号", 620, 240),
            control("AXTextField", "样品代码", 620, 300),
            control("AXTextField", "主题", 620, 365),
        ]);
        s.elements[4].value = "旧主题".to_owned();
        assert_eq!(group_targets(&s, g).unwrap().len(), 2);
        assert!(group_targets(&s, &g.replace("两", "三")).is_none());
        assert!(group_targets(&s, "按左面的信息补齐两个空并去掉前缀，保留主题").is_none());
        assert!(group_targets(&s, "把编号改成自定义名称").is_none());
        s.elements[2].value = "Q-724".into();
        assert_eq!(group_targets(&s, g).unwrap().len(), 2);
        s.elements[2].value = "Q-725".into();
        assert!(group_targets(&s, g).is_none());
        s.elements[2].value = String::new();
        s.elements[3].occluded = true;
        assert!(group_targets(&s, g).is_none());
        s.elements[3].occluded = false;
        s.elements[1].title = "样品代码：到网站提交".into();
        assert!(group_targets(&s, g).is_none());
    }
    #[test]
    fn literal_copy_only_for_named_requested_fields() {
        let goal = "把左边原件的地址和维护说明逐字复制到右边，费用保持原样。";
        assert!(requested(goal, "地址"));
        assert!(requested(goal, "维护说明"));
        assert!(!requested(goal, "费用"));
        assert!(!requested(goal, "联系人"));
        assert!(!requested("复制后把维护说明润色一下", "维护说明"));
        assert!(!requested("写一段维护说明", "维护说明"));
        let transfer = "进详情把订单编号跟配送代码填到右边的汇总单里，保留名称。";
        assert!(requested(transfer, "订单编号"));
        assert!(requested(transfer, "配送代码"));
        assert!(!requested(transfer, "编号"));
        assert!(!requested(transfer, "名称"));
        for goal in [
            "把订单编号填为 0123",
            "不要把订单编号写到表里",
            "若有，把订单编号后四位填到表里",
            "把订单编号填到表里，订单编号不要动",
            "把订单编号和名称填到表里",
            "把订单编号填到表里并转成小写",
        ] {
            assert!(!requested(goal, "订单编号"), "{goal}");
        }
    }

    #[test]
    fn full_caption_and_whole_text_must_be_unambiguous() {
        let label = control("AXStaticText", "登记编码", 130, 290);
        let body = control("AXStaticText", "KL-0087.01", 130, 317);
        let to = control("AXTextField", "登记编码", 650, 307);
        let mut s = view(vec![label.clone(), body, to.clone()]);
        assert_eq!(pair(&s, &to).unwrap().1.title, "KL-0087.01");
        s.elements.push(label);
        assert!(pair(&s, &to).is_none());
        s.elements.pop();
        s.elements[1].x2 = 651;
        assert!(pair(&s, &to).is_none());
        s.elements[1].x2 = 170;
        s.elements[1].y2 = 1020;
        assert!(pair(&s, &to).is_none());
        assert!(resolve(&mut AgentAction::CopyFields { ids: vec![to.id] }, &[]).is_err());
    }

    #[test]
    fn spoken_lists_must_have_an_exact_sibling_and_no_ambiguity() {
        let mut s = super::super::tests::view(vec![control("AXTextField", "存放地址", 500, 300)]);
        let others = [Binding {
            nodes: None,
            pid: 99,
            proposed: false,
            destination: control("AXTextField", "库位", 600, 400),
            label: control("AXStaticText", "库位", 200, 400),
            source: control("AXStaticText", "B15", 200, 426),
            text: "B15".into(),
        }];
        let goal = "把存放地止和库位逐字复制到右侧";
        assert!(listed_sibling(&s, goal, "存放地址", &others));
        for ambiguous in [
            "存放地止保持原样，复制库位",
            "复制库位和存放地止，不要碰存放地址",
            "库位和存放地止都不要复制",
            "复制存放地止，核对库位",
        ] {
            assert!(!listed_sibling(&s, ambiguous, "存放地址", &others))
        }
        assert!(!listed_sibling(&s, goal, "存放地址", &[]));
        s.elements
            .push(control("AXTextField", "存放地区", 500, 440));
        assert!(!listed_sibling(&s, goal, "存放地址", &others));
    }
    #[test]
    fn interrupted_copy_does_not_migrate_across_rows_or_overwrite_new_ink() {
        let field = |name: &str, index: i32| {
            let mut destination = control("AXTextField", name, 510, 360 + index);
            let mut source = control("AXStaticText", "图纸已核对", 120, 365 + index);
            destination.id = format!("d{index}");
            source.id = format!("s{index}");
            Binding {
                nodes: None,
                pid: 105,
                proposed: false,
                destination,
                label: source.clone(),
                source,
                text: "图纸已核对".to_owned(),
            }
        };
        let a = field("检查记录", 0);
        let b = field("复验内容", 43);
        let first = [a.clone(), b.clone()];
        let same = |value: &Binding| {
            unchanged(&first, &[b.clone(), value.clone()], |_, old, new| {
                old.source.id == new.source.id && old.destination.id == new.destination.id
            })
        };
        assert!(same(&a));
        let mut fresh = a.clone();
        fresh.destination.id = "e904".into();
        fresh.source.id = "e965".into();
        assert!(unchanged(&first, &[b.clone(), fresh.clone()], |_, _, _| {
            true
        }));
        assert!(!unchanged(&first, &[b.clone(), fresh], |i, _, _| i != 0));
        assert!(!same(&b));
        let mut other = a.clone();
        other.destination.value = "人工修改".to_owned();
        assert!(!same(&other));
        other = a.clone();
        other.destination.occluded = true;
        assert!(!same(&other));
        other = a.clone();
        other.source.id = "other".to_owned();
        assert!(!same(&other));
        other = a.clone();
        other.text.push('。');
        assert!(!same(&other));
        other = a.clone();
        other.destination.title = "复验内容".into();
        assert!(!same(&other));
        other = a.clone();
        other.proposed = true;
        assert!(!same(&other));
    }

    #[test]
    fn assignment_requires_a_whole_literal_at_the_original_editor() {
        let mut b = Binding {
            nodes: None,
            proposed: false,
            pid: 103,
            destination: control("AXTextField", "活动编号", 500, 445),
            label: control("AXStaticText", "活动编号", 120, 390),
            source: control("AXStaticText", "原文", 120, 417),
            text: "A".repeat(20),
        };
        let make = |value: &str, x, replace| AgentAction::Fill {
            x,
            y: 445.,
            target: "活动编号".into(),
            content: value.into(),
            replace,
        };
        assert!(b.can_assign(&make(&b.text, 500., true)));
        b.destination.enabled = false;
        assert!(!b.can_assign(&make(&b.text, 500., true)));
        b.destination.enabled = true;
        b.text.push('🚀');
        assert!(b.can_assign(&make(&b.text, 500., true)));
        assert!(!b.can_assign(&make(&b.text, 501., true)));
        assert!(!b.can_assign(&make(&b.text, 500., false)));
        assert!(!b.can_assign(&make(&"A".repeat(20), 500., true)));
        b.text.push('\n');
        assert!(!b.can_assign(&make(&b.text, 500., true)));
        b.destination.role = "AXTextArea".into();
        assert!(b.can_assign(&make(&b.text, 500., true)));
        b.text.push('\r');
        assert!(!b.can_assign(&make(&b.text, 500., true)));
    }
    #[test]
    fn all_direct_writes_to_bound_fields_recheck_the_same_source() {
        let mut destination = control("AXTextArea", "说明", 640, 230);
        destination.focused = true;
        let id = destination.id.clone();
        let bindings = [Binding {
            nodes: None,
            proposed: false,
            pid: 99,
            destination,
            label: control("AXStaticText", "说明", 110, 195),
            source: control("AXStaticText", "原文。", 110, 218),
            text: "原文。".into(),
        }];
        let fill = |content: &str, replace| AgentAction::Fill {
            x: 634.,
            y: 230.,
            target: "说明".into(),
            content: content.into(),
            replace,
        };
        let ax = |value: &str| AgentAction::AxSetValue {
            element_id: id.clone(),
            value: value.into(),
            target: "说明".into(),
            fallback_x: None,
            fallback_y: None,
        };
        for mut action in [
            fill("原文。", true),
            ax("原文。"),
            AgentAction::CopyFields {
                ids: vec![id.clone()],
            },
        ] {
            resolve(&mut action, &bindings).unwrap();
            assert!(
                matches!(action,AgentAction::Form{fields} if fields.len()==1&&fields[0].id==id&&fields[0].value=="原文。")
            );
        }
        for mut action in [
            fill("原文", true),
            fill("原文。", false),
            ax("原文"),
            AgentAction::TypeText {
                content: "原文。".into(),
                submit: true,
            },
        ] {
            assert!(resolve(&mut action, &bindings).is_err());
        }
        let mut other = AgentAction::Fill {
            x: 500.,
            y: 450.,
            target: "名称".into(),
            content: "名字".into(),
            replace: true,
        };
        resolve(&mut other, &bindings).unwrap();
        assert!(matches!(other, AgentAction::Fill { .. }));
    }
}
