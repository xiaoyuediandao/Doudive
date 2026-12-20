//! Invalidate a prediction when the *meaning* of the screen changes.
//! No action is taken here. In particular, observing a new window does not
//! transfer the current task to it.
use super::*;
use doudive_macos_sys::ReadableElement;

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub(in crate::orchestrator) enum Change {
    Revised,
    Replaced,
}

fn actionable(e: &ReadableElement) -> bool {
    matches!(
        e.role.as_str(),
        "AXButton"
            | "AXLink"
            | "AXTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXComboBox"
            | "AXPopUpButton"
            | "AXMenuItem"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSwitch"
            | "AXTab"
            | "AXSlider"
    )
}

fn visible(s: &AxSnapshot) -> impl Iterator<Item = &ReadableElement> {
    s.elements.iter().filter(|e| {
        s.web
            .as_ref()
            .is_none_or(|w| w.contains(e.cx as f64, e.cy as f64))
    })
}

// AX may report an entire inline label for a checkbox. The hit test
// refines cx to the indicator when its time budget allows. A different
// point INSIDE the same measured control is not a new target. Use the
// original rect for identity and the hit-tested point for dispatch.
fn same_position(a: &ReadableElement, b: &ReadableElement) -> bool {
    let inside = |e: &ReadableElement| {
        e.x1 < e.x2 && e.y1 < e.y2 && (e.x1..=e.x2).contains(&e.cx) && (e.y1..=e.y2).contains(&e.cy)
    };
    if matches!(a.role.as_str(), "AXCheckBox" | "AXRadioButton") && inside(a) && inside(b) {
        return a.x1.abs_diff(b.x1) <= 4
            && a.x2.abs_diff(b.x2) <= 4
            && a.y1.abs_diff(b.y1) <= 4
            && a.y2.abs_diff(b.y2) <= 4;
    }
    a.cx.abs_diff(b.cx) <= 9 && a.cy.abs_diff(b.cy) <= 9
}

pub(in crate::orchestrator) fn compare(old: &AxSnapshot, new: &AxSnapshot) -> Option<Change> {
    compare_during(old, new, None)
}

// An increasing elapsed-time indicator at the very top of a page can
// change more often than a model can answer. Don't discard the whole
// prediction for that tick alone. Treat countdowns, measurements in a
// table, deadlines, other changes and user requests about time strictly.
fn permits_tick(goal: &str) -> bool {
    let lower = goal.to_ascii_lowercase();
    !goal.trim().is_empty()
        && !effect::clock_requested(goal)
        // Observing a time value is still sensitive to ticks even
        // when the user never asked for a deliberate delay.
        && !goal.contains('秒') && !goal.contains("时钟")
        && ![
            "时长", "时间", "计时", "用时", "耗时", "同步", "定时", "clock", "timer", "duration",
            "elapsed", "time ",
        ]
        .iter()
        .any(|k| lower.contains(k))
}
fn timer(text: &str) -> Option<(&str, &str, u64)> {
    let lower = text.trim();
    let label = [
        "运行时长",
        "已运行",
        "运行时间",
        "同步",
        "已用时",
        "已用",
        "用时",
        "耗时",
        "计时",
        "Elapsed",
        "Running",
        "Sync",
        "Uptime",
    ]
    .into_iter()
    .find(|p| lower.starts_with(p))?;
    let part = lower
        .strip_prefix(label)?
        .trim_start_matches([' ', ':', '：']);
    let unit = ["ms", "秒", "s"].into_iter().find(|u| part.ends_with(u))?;
    let v = part.strip_suffix(unit)?.trim_end();
    let (integer, decimal) = v.split_once('.').unwrap_or((v, ""));
    if integer.is_empty()
        || integer.len() > 7
        || decimal.len() > 3
        || !integer
            .bytes()
            .chain(decimal.bytes())
            .all(|c| c.is_ascii_digit())
        || v.ends_with('.')
    {
        return None;
    }
    let whole = integer.parse::<u64>().ok()?;
    let ms = if unit == "ms" {
        if !decimal.is_empty() {
            return None;
        }
        whole
    } else {
        whole * 1000 + decimal.parse::<u64>().unwrap_or(0) * 10u64.pow(3 - decimal.len() as u32)
    };
    Some((label, unit, ms))
}
fn clock_reading(s: &AxSnapshot) -> Option<(&str, &str, u64, i32, i32, i32)> {
    let web = s.web.as_ref()?;
    if web.in_dialog || s.incomplete {
        return None;
    }
    let [_, top, _, bottom] = web.bounds;
    let mut clocks = visible(s)
        .filter(|e| e.role == "AXStaticText" && e.cy <= top + (bottom - top) / 5)
        .filter_map(|e| {
            let content = if e.title.is_empty() {
                &e.value
            } else if e.value.is_empty() || e.value == e.title {
                &e.title
            } else {
                return None;
            };
            let (name, unit, t) = timer(content)?;
            Some((name, unit, t, e.x1, e.x2, e.cy))
        });
    let one = clocks.next()?;
    clocks.next().is_none().then_some(one)
}
fn just_tick(old: &AxSnapshot, new: &AxSnapshot, elapsed: u64) -> bool {
    let Some(((la, ua, a, x1, x2, y), (lb, ub, b, u, v, w))) =
        clock_reading(old).zip(clock_reading(new))
    else {
        return false;
    };
    if la != lb
        || ua != ub
        || a >= b
        || b - a > elapsed.saturating_add(1200)
        || elapsed > 30000
        || y.abs_diff(w) > 4
        || x1.abs_diff(u).min(x2.abs_diff(v)) > 7
    {
        return false;
    }
    let unchanged = |s: &AxSnapshot| {
        let mut facts = visible(s)
            .filter(|e| e.role == "AXStaticText")
            .filter(|e| {
                let value = if e.title.is_empty() {
                    &e.value
                } else {
                    &e.title
                };
                let upper = s
                    .web
                    .as_ref()
                    .is_some_and(|p| e.cy <= p.bounds[1] + (p.bounds[3] - p.bounds[1]) / 5);
                !(upper
                    && timer(value).is_some()
                    && (e.value.is_empty() || e.title.is_empty() || e.title == e.value))
            })
            .map(|e| (e.title.clone(), e.value.clone()))
            .collect::<Vec<_>>();
        facts.sort_unstable();
        facts
    };
    // Result pages often contain only a title and a receipt. Require
    // some stable evidence there, not a clickable element.
    let rest = unchanged(old);
    !rest.is_empty() && rest == unchanged(new)
}

fn compare_during(old: &AxSnapshot, new: &AxSnapshot, elapsed: Option<u64>) -> Option<Change> {
    if old.app_pid <= 0 || new.app_pid <= 0 {
        return None;
    }
    if old.app_pid != new.app_pid
        || old
            .document
            .as_ref()
            .zip(new.document.as_ref())
            .is_some_and(|(a, b)| !a.same_page(b))
    {
        return Some(Change::Replaced);
    }
    if let (Some(p), Some(q)) = (&old.web, &new.web) {
        if p.origin != q.origin {
            return Some(Change::Replaced);
        }
        if p.in_dialog != q.in_dialog {
            return Some(Change::Revised);
        }
    }
    if new.elements.is_empty() {
        return None;
    }
    let targets = |view: &AxSnapshot| visible(view).filter(|e| actionable(e)).count();
    let (before, after) = (targets(old), targets(new));
    // AX can return a partial prefix on timeout. Don't interpret that
    // prefix as a complete replacement screen. Input checks still apply.
    if new.elapsed_ms > 150. && new.elements.len() < old.elements.len() && after < before {
        return None;
    }
    if before != after {
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "DIFF actionable={before}→{after} total={}→{} AX={:.0}→{:.0}ms",
            old.elements.len(),
            new.elements.len(),
            old.elapsed_ms,
            new.elapsed_ms
        );
        return Some(Change::Revised);
    }
    // IDs are deliberately different on every read. A blink, small
    // layout jitter or the order in which a browser reports nodes is
    // not a transition. Swapped controls and changed values are.
    let equal = |a: &ReadableElement, b: &ReadableElement| {
        a.role == b.role
            && a.title == b.title
            && a.value == b.value
            && a.checked == b.checked
            // Occlusion is computed opportunistically inside a tight
            // AX budget. It guards dispatch, not semantic revision.
            && (a.enabled || a.occluded)==(b.enabled || b.occluded)
            && same_position(a, b)
    };
    if let Some(_el) = visible(old)
        .filter(|e| actionable(e))
        .find(|e| !visible(new).any(|other| equal(e, other)))
    {
        #[cfg(feature = "desktop-check")]
        {
            let near = visible(new).find(|c| {
                c.role == _el.role && (c.cx - _el.cx).abs() <= 9 && (c.cy - _el.cy).abs() <= 9
            });
            eprintln!("DIFF active={before} role={} at={},{} diffs(title,value,checked,enabled)={:?} AX={:.0}→{:.0}",_el.role,_el.cx,_el.cy,near.map(|c|(c.title!=_el.title,c.value!=_el.value,c.checked!=_el.checked,c.enabled!=_el.enabled)),old.elapsed_ms,new.elapsed_ms);
        }
        return Some(Change::Revised);
    }
    // A new short prompt inside a panel can require the *opposite*
    // decision even when no button moved. Ignore moving page chrome.
    if before <= 24 {
        let facts = |s: &AxSnapshot| {
            let mut list = visible(s)
                .filter(|e| {
                    e.role == "AXStaticText" && (!e.title.is_empty() || !e.value.is_empty())
                })
                .map(|e| (e.title.clone(), e.value.clone()))
                .collect::<Vec<_>>();
            list.sort_unstable();
            list
        };
        if facts(old) != facts(new) {
            if elapsed.is_some_and(|ms| just_tick(old, new, ms)) {
                return None;
            }
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "DIFF static buttons={before} total={}→{}",
                old.elements.len(),
                new.elements.len()
            );
            return Some(Change::Revised);
        }
    }
    None
}

/// Last check for a small decision surface. Between a server reply and
/// mouse-down, a hover handler may change only the question or replace the
/// control with an identically labelled one. A point hit alone cannot tell.
pub(in crate::orchestrator) struct Commit {
    previous: AxSnapshot,
    capture_ms: Option<u64>,
    control: ReadableElement,
    identity: doudive_macos_sys::ax::ControlIdentity,
    surface: focus::Surface,
    reader: AxEngine,
    pixels: Option<visual::Proof>,
}

fn at(s: &AxSnapshot, x: f64, y: f64) -> Option<&ReadableElement> {
    let mut hits = visible(s).filter(|e| {
        e.enabled
            && !e.id.is_empty()
            && !e.title.is_empty()
            && matches!(e.role.as_str(), "AXButton" | "AXLink" | "AXTab")
            && x >= f64::from(e.x1)
            && x <= f64::from(e.x2)
            && y >= f64::from(e.y1)
            && y <= f64::from(e.y2)
    });
    let one = hits.next()?;
    hits.next().is_none().then_some(one)
}

/// Lightweight guard for a named control in a dense tree. Unlike the
/// full Commit this only proves local identity, not surrounding content.
pub(in crate::orchestrator) struct Point {
    surface: focus::Surface,
    document: Option<Arc<doudive_macos_sys::ax::Document>>,
    identity: doudive_macos_sys::ax::ControlIdentity,
    role: String,
    title: String,
}

impl Point {
    pub fn prepare(job: &Execution, x: f64, y: f64) -> Option<Self> {
        let surface = job.active_task.lock().surface.clone()?;
        let view = job.observation.lock();
        let s = view.as_ref().filter(|s| surface.identifies(s.app_pid))?;
        let e = at(s, x, y).or_else(|| {
            // A nameless control cannot use Commit's title proof. Always
            // retain and verify the observed object through mouse-down.
            let mut icons = visible(s).filter(|e| {
                e.enabled
                    && !e.occluded
                    && e.role == "AXButton"
                    && e.title.is_empty()
                    && e.covers(x, y)
            });
            let one = icons.next()?;
            icons.next().is_none().then_some(one)
        })?;
        Some(Self {
            surface,
            document: s.document.clone(),
            identity: job.ax.control_identity(e)?,
            role: e.role.clone(),
            title: e.title.clone(),
        })
    }
    pub fn validates(&self, x: f64, y: f64) -> bool {
        self.surface.current()
            && self.document.as_ref().is_none_or(|doc| doc.is_current())
            && self.identity.matches_hit(x, y, &self.role, &self.title)
    }
}

impl Commit {
    pub fn native_button(&self) -> bool {
        self.previous.web.is_none()
            && self.previous.document.is_none()
            && !self.previous.incomplete
            && self.control.role == "AXButton"
    }

    pub fn names(&self, title: &str) -> bool {
        self.control.title == title
    }

    pub fn prepare(job: &Execution, x: f64, y: f64) -> Option<Self> {
        let (surface, allow_tick) = {
            let task = job.active_task.lock();
            (
                task.surface.clone()?,
                task.goal.as_deref().is_some_and(permits_tick),
            )
        };
        let capture_ms = job
            .decision_frame
            .lock()
            .as_ref()
            .filter(|_| allow_tick)
            .map(|f| f.captured_at_ms);
        let view = job.observation.lock();
        let s = view.as_ref()?;
        if s.elements.len() > 64
            || !surface.identifies(s.app_pid)
            || visible(s).filter(|e| actionable(e)).count() > 24
        {
            return None;
        }
        let control = at(s, x, y)?.clone();
        Some(Self {
            previous: s.clone(),
            capture_ms,
            pixels: visual::Proof::read(job, s, &surface),
            identity: job.ax.control_identity(&control)?,
            surface,
            reader: job.ax.isolated_read(),
            control,
        })
    }

    pub fn validates(&self, g: DisplayGeometry, lx: f64, ly: f64) -> bool {
        self.validates_timed(g, lx, ly, &mut Default::default())
    }

    pub fn validates_timed(
        &self,
        g: DisplayGeometry,
        lx: f64,
        ly: f64,
        timing: &mut doudive_macos_sys::ax::ReadTimings,
    ) -> bool {
        if !self.surface.current() {
            return false;
        }
        let pid = self.previous.app_pid;
        let (fresh, elapsed_read) =
            self.reader
                .timed_retry(Some(pid), Some(&self.previous.app_name), g, 168);
        *timing = elapsed_read;
        let (x, y) = g.logical_to_norm(lx, ly);
        let elapsed = self.capture_ms.and_then(|before| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            now.checked_sub(before)
        });
        if fresh.incomplete
            || self.previous.web.is_some() != fresh.web.is_some()
            || self.previous.document.is_some() != fresh.document.is_some()
            || self.previous.elements.len() > fresh.elements.len()
            || compare_during(&self.previous, &fresh, elapsed).is_some()
        {
            return false;
        }
        let Some(el) = at(&fresh, x, y) else {
            return false;
        };
        el.title == self.control.title
            && el.role == self.control.role
            && self.identity.matches(&self.reader, el)
            && self.pixels.as_ref().is_none_or(|p| p.current(&fresh))
            && self.surface.current()
            && doudive_macos_sys::hit_test(lx, ly).is_some_and(|hit| {
                hit.pid == pid
                    && (hit.role == el.role || hit.role == "AXStaticText")
                    && hit.matches_name(&el.title)
            })
    }
}

/// Only watches speculation. Once the first tool has been dispatched
/// the normal receipt and pre-input guards own recovery. Never relaunch
/// a request which might already have posted a keyboard/mouse event.
pub(in crate::orchestrator) struct Revisions {
    events: watch::Receiver<Option<Arc<Scene>>>,
    visual: visual::Changes,
    base: Option<AxSnapshot>,
    frame: Arc<RawFrame>,
    since: Instant,
    allow_tick: bool,
}

impl Revisions {
    pub fn from_view(
        desktop: &Desktop,
        base: Option<AxSnapshot>,
        frame: Arc<RawFrame>,
        since: Instant,
        goal: &str,
    ) -> Self {
        Self {
            events: desktop.subscribe(),
            allow_tick: permits_tick(goal),
            visual: desktop.visual.subscribe(frame.seq),
            base,
            frame,
            since,
        }
    }

    pub async fn changed(&mut self) -> Result<Change> {
        loop {
            // The feed may already be newer when inference starts. A
            // cloned cursor may have consumed that notification as well.
            let since = self.since;
            tokio::select! {
                event=self.events.wait_for(|item| item.as_ref().is_some_and(|s| s.began > since))=>{
                    event.context("桌面观察已中断")?;
                }
                event=self.visual.changed()=>{
                    event?;
                    #[cfg(feature="desktop-check")]
                    eprintln!("DIFF vision text");
                    return Ok(Change::Revised);
                }
            }
            let Some(current) = self.events.borrow_and_update().clone() else {
                continue;
            };
            self.since = current.began;
            if !same_display(&self.frame, &current.frame) {
                return Ok(Change::Replaced);
            }
            if let (Some(old), Some(new)) = (&self.base, &current.controls) {
                let elapsed = current
                    .frame
                    .captured_at_ms
                    .checked_sub(self.frame.captured_at_ms)
                    .filter(|_| self.allow_tick);
                if let Some(change) = compare_during(old, new, elapsed) {
                    return Ok(change);
                }
                if visual::new_pixels(&self.frame, &current) {
                    #[cfg(feature = "desktop-check")]
                    eprintln!("VISION changed before text read seq={}", current.frame.seq);
                    return Ok(Change::Revised);
                }
            } else if self.base.is_none()
                && doudive_vision::luma_diff_ratio(&self.frame.luma_sig, &current.frame.luma_sig)
                    > 0.16
            {
                return Ok(Change::Revised);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page() -> AxSnapshot {
        serde_json::from_value(serde_json::json!({
          "app_name":"Web", "app_pid":100, "elapsed_ms":10.0,
          "web":{"origin":"https://example.invalid","title":"A","bounds":[20,100,900,900]},
          "elements":[
            {"id":"e1","role":"AXStaticText","title":"Select 47","value":"","focused":false,"x1":20,"y1":135,"x2":420,"y2":178,"cx":220,"cy":152},
            {"id":"e2","role":"AXButton","title":"47","value":"","focused":false,"x1":100,"y1":185,"x2":190,"y2":210,"cx":145,"cy":198},
            {"id":"e3","role":"AXButton","title":"74","value":"","focused":false,"x1":400,"y1":185,"x2":490,"y2":210,"cx":445,"cy":198}
          ]
        })).unwrap()
    }
    #[test]
    fn live_elapsed_time_is_not_a_new_request() {
        let mut old = page();
        old.elements[0].title = "Elapsed: 2.1 s".into();
        let mut heading = old.elements[0].clone();
        heading.title = "库存".into();
        old.elements.push(heading);
        let mut new = old.clone();
        new.elements[0].title = "Elapsed: 2.5 s".into();
        assert_eq!(compare(&old, &new), Some(Change::Revised));
        assert_eq!(compare_during(&old, &new, Some(410)), None);
        for text in [
            "Elapsed: 2.0 s",
            "Elapsed: 30 s",
            "Elapsed: 2.5 ms",
            "Elapsed: 3 s 失效",
            "已运行 3 s",
            "记录 2.5 s",
        ] {
            new.elements[0].title = text.into();
            assert_eq!(compare_during(&old, &new, Some(410)), Some(Change::Revised));
        }
        new.elements[0].title = "Elapsed: 2.6 s".into();
        new.elements[1].enabled = false;
        assert_eq!(compare_during(&old, &new, Some(410)), Some(Change::Revised));
        new.elements[1].enabled = true;
        let mut line = old.elements[0].clone();
        line.title = "报价 75".into();
        old.elements.push(line.clone());
        line.title = "报价 77".into();
        new.elements.push(line);
        assert_eq!(compare_during(&old, &new, Some(410)), Some(Change::Revised));
        assert!(permits_tick("打开筛选"));
        assert!(!permits_tick("等一秒再点"));
        assert!(!permits_tick("只观察每秒处理量"));
        assert!(!permits_tick("按耗时从长到短排"));
    }
    #[test]
    fn clock_does_not_reset_a_read_only_receipt() {
        let mut before = page();
        before.elements[0].title = "已用 4.2 秒".into();
        before.elements[1].role = "AXStaticText".into();
        before.elements[1].title = "核对结果 17 项".into();
        let mut after = before.clone();
        after.elements[0].title = "已用 4.8 秒".into();
        assert_eq!(compare_during(&before, &after, Some(510)), None);
        after.elements[1].title = "核对结果 16 项".into();
        assert_eq!(
            compare_during(&before, &after, Some(510)),
            Some(Change::Revised)
        );
        before.elements.truncate(1);
        after.elements.truncate(1);
        assert_eq!(
            compare_during(&before, &after, Some(510)),
            Some(Change::Revised)
        );
    }

    #[test]
    fn changed_request_with_identical_buttons_invalidates_prediction() {
        let old = page();
        let mut new = page();
        new.elements[0].title = "Select 74".into();
        assert_eq!(compare(&old, &new), Some(Change::Revised));
        new.app_pid = 300;
        assert_eq!(compare(&old, &new), Some(Change::Replaced));
    }
    #[test]
    fn indicator_and_inline_label_center_are_the_same_if_the_bounds_and_state_agree() {
        for role in ["AXCheckBox", "AXRadioButton"] {
            let mut old = page();
            old.elements[1].role = role.into();
            let mut new = old.clone();
            new.elements[1].cx = 112;
            assert_eq!(compare(&old, &new), None);
            assert_eq!(compare(&new, &old), None);
            new.elements[1].checked = Some(true);
            assert_eq!(compare(&old, &new), Some(Change::Revised));
            new.elements[1].checked = None;
            new.elements[1].x1 -= 10;
            assert_eq!(compare(&old, &new), Some(Change::Revised));
            new.elements[1].x1 += 10;
            new.elements[1].cx = 93;
            assert_eq!(compare(&old, &new), Some(Change::Revised));
        }
    }
    #[test]
    fn occlusion_is_a_preflight_result_never_an_input_permission() {
        let a = page();
        let mut b = a.clone();
        b.elements[1].enabled = false;
        assert_eq!(compare(&a, &b), Some(Change::Revised));
        b.elements[1].occluded = true;
        assert_eq!(compare(&a, &b), None);
        assert!(at(&b, 145., 198.).is_none());
        b.elements[1].title = "[遮挡，请先滚动] 47".into();
        assert_eq!(compare(&a, &b), Some(Change::Revised));
        b.elements[1].occluded = false;
        assert_eq!(compare(&a, &b), Some(Change::Revised));
    }
    #[test]
    fn distinguish_motion_and_blocking_modal_from_ax_refresh() {
        let old = page();
        let mut new = page();
        new.elements[1].id = "e2417".into();
        new.elements[1].cx += 2;
        new.elements.reverse();
        assert_eq!(compare(&old, &new), None);
        new.web.as_mut().unwrap().in_dialog = true;
        assert_eq!(compare(&old, &new), Some(Change::Revised));
        new.web.as_mut().unwrap().in_dialog = false;
        new.elements[1].cx += 80;
        assert_eq!(compare(&old, &new), Some(Change::Revised));
    }
}
