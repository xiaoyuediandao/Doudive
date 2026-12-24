//! Reconcile a field proposal against a complete observation before
//! travelling. A name on its own is not authority to cross another field,
//! a browser boundary, or replace a control that no longer exists.
use super::*;
use doudive_macos_sys::{ax::HitTarget, input::InputBarrier};

/// A placeholder or adornment can consume the centre of a native field.
/// Inspect a bounded number of interior positions without moving the
/// pointer. Neither a similar caption nor another editor is a substitute.
pub(in crate::orchestrator) struct Interior {
    field: ReadableElement,
    pid: i32,
    points: Vec<(f64, f64)>,
}

impl Interior {
    pub fn new(
        s: &AxSnapshot,
        action: &AgentAction,
        hit: &HitTarget,
        bounds: [i32; 4],
    ) -> Option<Self> {
        let AgentAction::Fill { x, y, target, .. } = action else {
            return None;
        };
        if s.web.is_some()
            || !view::eligible(s)
            || s.app_pid != hit.pid
            || !matches!(
                hit.role.as_str(),
                "AXGroup" | "AXStaticText" | "AXScrollArea"
            )
        {
            return None;
        }
        let mut fields = s
            .elements
            .iter()
            .filter(|e| e.is_text_editor() && e.covers(*x, *y));
        let e = fields.next()?;
        let (id, name) = id_title(target);
        if fields.next().is_some()
            || !view::inside(s, e)
            || (f64::from(e.cx) - x).abs() > 1.
            || (f64::from(e.cy) - y).abs() > 1.
            || id.is_some_and(|id| e.id != id)
            || !(target.trim() == e.id || !e.title.is_empty() && name == e.title)
        {
            return None;
        }
        let [left, top, right, bottom] = bounds;
        let width = e.x2.saturating_sub(e.x1);
        if width < 12 || e.x1 < left || e.x2 >= right || e.y1 < top || e.y2 >= bottom {
            return None;
        }
        let points = [0.28, 0.72]
            .into_iter()
            .map(|q| (f64::from(e.x1) + q * f64::from(width), *y))
            .filter(|&(x, y)| {
                valid_point(x, y)
                    && e.covers(x, y)
                    && !s
                        .elements
                        .iter()
                        .any(|other| other.id != e.id && other.covers(x, y))
            })
            .collect::<Vec<_>>();
        (!points.is_empty()).then(|| Self {
            field: e.clone(),
            pid: s.app_pid,
            points,
        })
    }

    pub fn probe(
        self,
        ax: &doudive_macos_sys::AxEngine,
        geom: DisplayGeometry,
        center: (f64, f64),
    ) -> Option<(f64, f64, doudive_macos_sys::ax::PointAnchor)> {
        let _pass = bridge::PillPassThrough::acquire();
        // Trust an existing verified ancestor. Do not probe around an
        // actual identity change, busy app, stale field or edit.
        match ax.field_at(&self.field, center.0, center.1) {
            Err("命中了另一类控件" | "弹层或空白处遮挡") => {}
            _ => return None,
        }
        for (x, y) in self.points {
            let (lx, ly) = geom.norm_to_logical(x, y);
            let hit = doudive_macos_sys::ax::hit_anchor(lx, ly)?;
            if hit.hit.pid != self.pid {
                return None;
            }
            if hit.hit.role == self.field.role
                && ax.field_at(&self.field, lx, ly).is_ok()
                && hit.at(lx, ly)
            {
                return Some((lx, ly, hit));
            }
        }
        None
    }
}

// The tree and point lookup can describe different levels of one
// control. Only a live object match may reconcile them. Keep the reason
// categorical: never log text, titles, raw application roles or handles.
pub(in crate::orchestrator) fn editor_hit(
    expected: &ReadableElement,
    pid: i32,
    hit: Option<&HitTarget>,
    owner: impl FnOnce() -> std::result::Result<(), &'static str>,
) -> std::result::Result<(), &'static str> {
    let hit = hit.ok_or("命中点无响应")?;
    if hit.pid != pid {
        return Err("命中其他应用");
    }
    if hit.role == expected.role
        && (expected.title.is_empty() || hit.label.is_empty() || hit.matches_name(&expected.title))
    {
        return Ok(());
    }
    match hit.role.as_str() {
        "AXGroup" | "AXScrollArea" | "AXStaticText" => owner(),
        _ if hit.role == expected.role => owner(),
        "AXTextField" if expected.role == "AXSearchField" => owner(),
        "AXToolbar" => Err("命中工具栏"),
        "AXWindow" | "AXApplication" => Err("仅命中窗口"),
        "AXButton" | "AXMenuButton" => Err("命中按钮"),
        "AXImage" => Err("命中图像"),
        _ => Err("命中其他类型的控件"),
    }
}

// Consult the hit under the pointer independently of the model-facing
// tree. A partial tree cannot authorize clicking a different named
// control. Unlabelled custom canvases still use the normal visual path.
pub(in crate::orchestrator) fn check_native_hit(
    action: &AgentAction,
    pid: i32,
    bounds: Option<[i32; 4]>,
    hit: Option<&HitTarget>,
) -> std::result::Result<(), InputBarrier> {
    let (x, y) = match action {
        AgentAction::Click { x, y, .. }
        | AgentAction::DoubleClick { x, y, .. }
        | AgentAction::RightClick { x, y, .. }
        | AgentAction::LongPress { x, y, .. }
        | AgentAction::ModifierClick { x, y, .. }
        | AgentAction::Fill { x, y, .. }
        | AgentAction::Select { x, y, .. } => (*x, *y),
        _ => return Ok(()),
    };
    let inside = bounds
        .is_none_or(|[l, t, r, b]| x >= l as f64 && x < r as f64 && y >= t as f64 && y < b as f64);
    let menu = hit.is_some_and(|h| {
        h.pid == pid
            && matches!(
                h.role.as_str(),
                "AXMenuBarItem" | "AXMenuItem" | "AXMenu" | "AXOption" | "AXListBoxOption"
            )
    });
    if !inside && !menu || bounds.is_none() && hit.is_none_or(|h| h.pid != pid) {
        return Err(InputBarrier::OutsideWindow);
    }
    // Inside the window another owner's hit is handled by guard_cover.
    let Some(h) = hit.filter(|v| v.pid == pid && !v.label.trim().is_empty()) else {
        return Ok(());
    };
    if matches!(
        action,
        AgentAction::Click { .. } | AgentAction::DoubleClick { .. }
    ) && matches!(
        h.role.as_str(),
        "AXButton" | "AXRadioButton" | "AXTab" | "AXSwitch" | "AXCheckBox"
    ) {
        let (_, name) = id_title(grounding::target_label(action).unwrap_or_default());
        if !h.matches_name(name) {
            return Err(InputBarrier::ConflictingControl);
        }
    }
    Ok(())
}

// A result row often has no button. A correct title paired with the
// coordinates of its neighbour must not turn a read into a different
// selection. This is a veto only: never guess a row or move a click.
pub(in crate::orchestrator) fn check_row(
    action: &AgentAction,
    s: &AxSnapshot,
    hit: Option<&HitTarget>,
) -> std::result::Result<(), InputBarrier> {
    let (x, y, target) = match action {
        AgentAction::Click { x, y, target } | AgentAction::DoubleClick { x, y, target } => {
            (*x, *y, target.as_str())
        }
        _ => return Ok(()),
    };
    if s.web.is_some() || !view::eligible(s) || !valid_point(x, y) {
        return Ok(());
    }
    let row_role = |r: &str| matches!(r, "AXStaticText" | "AXCell" | "AXRow");
    if hit.is_some_and(|h| {
        h.pid != s.app_pid
            || !(row_role(&h.role)
                || matches!(
                    h.role.as_str(),
                    "AXGroup" | "AXScrollArea" | "AXList" | "AXTable"
                ))
    }) {
        return Ok(());
    }
    let rows = || {
        s.elements
            .iter()
            .filter(|e| row_role(&e.role) && !e.title.trim().is_empty() && view::visible(s, e))
    };
    let (id, name) = id_title(target);
    let id = id.or_else(|| bare_id(target).then_some(target.trim()));
    let named = |e: &ReadableElement| {
        if let Some(id) = id {
            return e.id == id;
        }
        // Whole words only. A shorter prefix in a longer name is not
        // an independent reference. A suffix may describe the UI role.
        let t = e.title.trim();
        t.eq_ignore_ascii_case(name)
            || t.chars().count() >= 2
                && name
                    .split_whitespace()
                    .any(|part| part.eq_ignore_ascii_case(t))
    };
    // A details pane can repeat the selected row's title. Bind the
    // reference only within the proposed column, never across panes.
    let mut candidates = rows().filter(|e| x >= e.x1 as f64 && x <= e.x2 as f64 && named(e));
    let Some(wanted) = candidates.next() else {
        return Ok(());
    };
    if candidates.next().is_some() {
        return Ok(());
    }
    let other = rows().any(|e| {
        e.role == wanted.role
            && e.covers(x, y)
            && !e.title.eq_ignore_ascii_case(&wanted.title)
            && (e.y2 <= wanted.y1 || wanted.y2 <= e.y1)
    });
    // The live hit can also reveal a list that changed after observation.
    let replaced = wanted.covers(x, y)
        && hit.is_some_and(|h| {
            h.role == wanted.role
                && !h.label.trim().is_empty()
                && !h.label.trim().eq_ignore_ascii_case(wanted.title.trim())
        });
    if other || replaced {
        return Err(InputBarrier::ConflictingControl);
    }
    Ok(())
}

// Preserve only the type of contradiction, never the other control's
// text, other process name or editor contents.
pub(in crate::orchestrator) fn mismatch(
    s: &AxSnapshot,
    expected: &ReadableElement,
    hit: Option<&HitTarget>,
) -> InputBarrier {
    let Some(hit) = hit else {
        return InputBarrier::MissingHit;
    };
    if hit.pid != s.app_pid {
        return InputBarrier::CoveredPoint;
    }
    if expected.role == hit.role && !hit.label.trim().is_empty() {
        return InputBarrier::ConflictingControl;
    }
    if expected.role == "AXButton"
        && s.web.is_none()
        && s.elements
            .iter()
            .any(|e| e.focused && e.is_text_editor() && !e.occluded)
    {
        return InputBarrier::FocusedEditorBehindAction;
    }
    InputBarrier::ContainerHit
}

fn gap(p: f64, lo: i32, hi: i32) -> f64 {
    (p - p.clamp(f64::from(lo), f64::from(hi))).abs()
}

pub(in crate::orchestrator) fn id_title(target: &str) -> (Option<&str>, &str) {
    let text = target.trim();
    let name = forms::without_id(text);
    let id = (name != text).then(|| {
        text.split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_matches(['[', ']', ':', '：'])
    });
    (id, name)
}

fn editor(s: &AxSnapshot, x: f64, y: f64, target: &str) -> Result<Option<(f64, f64)>> {
    let (id, name) = id_title(target);
    // The actor can quote an AX_TREE row verbatim, with its focus star,
    // role and quoted title. Do not let that syntax turn a stale reference
    // into an unrestricted coordinate proposal.
    let raw = target.trim();
    let head = raw.split_whitespace().next().unwrap_or_default();
    let starred = head.strip_suffix('*').filter(|h| bare_id(h));
    let id = id.or(starred);
    // A field without a name can still be grounded in the current
    // observation. Its value is never used as an identity. Do not repair
    // a stale id by choosing a lookalike or crossing a sibling control.
    if s.web.is_none() && (bare_id(target) || id.is_some()) {
        let requested = id.unwrap_or_else(|| target.trim());
        let mut candidates = s.elements.iter().filter(|e| e.id == requested);
        let e = candidates
            .next()
            .context("原输入框编号已失效，未操作，请核对这一帧")?;
        let printed = if starred.is_some() {
            raw[head.len()..].trim_start()
        } else {
            name
        };
        let row = printed.split_once(' ').is_some_and(|(role, caption)| {
            e.role.strip_prefix("AX") == Some(role)
                && caption.strip_prefix('"').and_then(|t| t.strip_suffix('"'))
                    == Some(e.title.as_str())
        });
        ensure!(
            valid_point(x, y)
                && candidates.next().is_none()
                && view::eligible(s)
                && e.is_text_editor()
                && view::inside(s, e)
                && (starred.is_none() || e.focused)
                && (id.is_none()
                    || row
                    || !e.title.is_empty() && printed == e.title
                    || printed.is_empty()),
            "输入框编号与当前对象不一致，请按最新标识核对"
        );
        let center = (f64::from(e.cx), f64::from(e.cy));
        let distance = gap(x, e.x1, e.x2).hypot(gap(y, e.y1, e.y2));
        let height = f64::from(e.y2.saturating_sub(e.y1));
        ensure!(
            distance <= (height * 0.7).clamp(8., 28.)
                && !s.elements.iter().any(|other| other.id != e.id
                    && other.role != "AXStaticText"
                    && (other.covers(x, y) || other.covers(center.0, center.1))),
            "输入框编号与位置冲突，未操作，请重新核对"
        );
        return Ok(Some(center));
    }
    if name.chars().count() < 2
        || name.chars().any(char::is_control)
        || !valid_point(x, y)
        || !view::eligible(s)
    {
        return Ok(None);
    }
    // Read only actual editor titles. The current value, placeholder text
    // printed somewhere else and OCR cannot nominate a destination.
    let mut exact = s
        .elements
        .iter()
        .filter(|e| e.is_text_editor() && e.title == name);
    let Some(e) = exact.next() else {
        return Ok(None);
    };
    if exact.next().is_some() {
        // A proposal already inside a uniquely hit, enabled editor retains
        // all normal hit/focus checks. Never pick between duplicate names.
        ensure!(
            s.elements.iter().any(|v| v.is_text_editor()
                && v.title == name
                && v.covers(x, y)
                && id.is_none_or(|t| t == v.id)
                && view::inside(s, v)),
            "输入框名称有重复，请从当前控件中重新定位"
        );
        return Ok(None);
    }
    ensure!(
        id.is_none_or(|t| t == e.id) && view::inside(s, e),
        "输入框已变化或不可见，已拦截这次填写"
    );
    if e.covers(x, y) {
        return Ok(None);
    }
    ensure!(
        !s.elements
            .iter()
            .any(|other| other.id != e.id && other.covers(x, y) && other.role != "AXStaticText"),
        "名称和指向的控件不一致，需要重新定位"
    );
    let height = f64::from(e.y2.saturating_sub(e.y1));
    let distance = gap(x, e.x1, e.x2).hypot(gap(y, e.y1, e.y2));
    ensure!(
        s.web.as_ref().is_none_or(|p| p.contains(x, y))
            && distance <= (height * 2.).clamp(25., 85.),
        "输入位置已偏离对应控件，请按最新画面重新定位"
    );
    Ok(Some((f64::from(e.cx), f64::from(e.cy))))
}

/// Only the current frame can supply a reference. An id paired with a
/// different live hit is a conflict, even if both controls are clickable.
pub(in crate::orchestrator) fn bare_id(t: &str) -> bool {
    t.trim()
        .strip_prefix('e')
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}

fn anonymous(s: &AxSnapshot, x: f64, y: f64, target: &str) -> Result<Option<(f64, f64)>> {
    let id = target.trim();
    if !bare_id(id)
        || s.elements
            .iter()
            .any(|e| e.role == "AXButton" && e.title == id)
    {
        return Ok(None);
    }
    let e = s
        .elements
        .iter()
        .find(|e| e.id == id)
        .context("按钮编号已失效，请查看当前画面")?;
    // A valid id without a title can never redirect a named action.
    ensure!(
        view::eligible(s)
            && view::inside(s, e)
            && e.role == "AXButton"
            && e.title.is_empty()
            && valid_point(x, y)
            && s.web.as_ref().is_none_or(|w| w.contains(x, y)),
        "无法从当前画面确认无文字按钮"
    );
    let center = (f64::from(e.cx), f64::from(e.cy));
    let dx = gap(x, e.x1, e.x2);
    let dy = gap(y, e.y1, e.y2);
    let radius = 0.75 * f64::from(e.x2.saturating_sub(e.x1).max(e.y2.saturating_sub(e.y1)));
    ensure!(
        dx.hypot(dy) <= radius.min(45.)
            && !s.elements.iter().any(|v| v.id != e.id
                && v.role != "AXStaticText"
                && (v.covers(x, y) || v.covers(center.0, center.1))),
        "建议的位置与按钮编号冲突，需要重新核对"
    );
    Ok(Some(center))
}

// A native grid can have several one-character buttons within a few
// pixels. Never let a coordinate prediction for a named item operate
// its neighbour. Use the current observation, then the live hit check
// at pointer dispatch. Repeated names always require a consistent hit.
fn native_button(s: &AxSnapshot, x: f64, y: f64, target: &str) -> Result<Option<(f64, f64)>> {
    if s.web.is_some() || !valid_point(x, y) {
        return Ok(None);
    }
    let (id, name) = id_title(target);
    if name.is_empty() || name.chars().any(char::is_control) {
        return Ok(None);
    }
    let named = |e: &ReadableElement| {
        matches!(e.role.as_str(), "AXButton" | "AXRadioButton" | "AXTab") && e.title == name
    };
    let mut matches = s.elements.iter().filter(|e| named(e));
    let Some(e) = matches.next() else {
        // A made-up or obsolete name must not silently become a coordinate
        // click on a different named control. Leave custom canvases, raw
        // IDs and unlabeled controls to their existing resolution paths.
        if !bare_id(name) && view::eligible(s) {
            ensure!(
                !s.elements.iter().any(|e| {
                    matches!(e.role.as_str(), "AXButton" | "AXRadioButton" | "AXTab")
                        && !e.title.trim().is_empty()
                        && !e.occluded
                        && (e.covers(x, y) || id == Some(e.id.as_str()))
                }),
                "指定名称与当前位置的实际按钮冲突，请重新读取完整名称和编号"
            );
        }
        return Ok(None);
    };
    if matches.next().is_some() {
        let mut exact = s.elements.iter().filter(|p| {
            named(p) && id.is_none_or(|k| k == p.id) && view::inside(s, p) && p.covers(x, y)
        });
        ensure!(
            exact.next().is_some() && exact.next().is_none(),
            "存在多个同名按钮，未点击"
        );
        return Ok(None);
    }
    ensure!(
        view::eligible(s) && view::inside(s, e) && id.is_none_or(|k| k == e.id),
        "具名按钮已变化或不可用，需要重新观察"
    );
    let center = (f64::from(e.cx), f64::from(e.cy));
    ensure!(
        !s.elements
            .iter()
            .any(|v| v.id != e.id && v.role != "AXStaticText" && v.covers(center.0, center.1)),
        "原生按钮被其他控件遮住，未点击"
    );
    if !e.covers(x, y) {
        let distance = gap(x, e.x1, e.x2).hypot(gap(y, e.y1, e.y2));
        let radius = f64::from((e.x2 - e.x1).max(e.y2 - e.y1));
        let risk = evaluate_local_risk(&AgentAction::Click {
            x: center.0,
            y: center.1,
            target: name.into(),
        });
        ensure!(
            distance <= (1.5 * radius).clamp(30., 110.)
                && !risk.suspicious
                && !risk.hard_block_confirm,
            "按钮位置与名称不一致，请重新观察当前控件"
        );
    }
    Ok(Some(center))
}

pub(in crate::orchestrator) fn resolve(
    action: &mut AgentAction,
    s: &AxSnapshot,
    enlarged: bool,
) -> Result<()> {
    // Also check when the window does not support a live pointer pin.
    // Do this before any geometry correction, never by choosing a row.
    check_row(action, s, None)?;
    match action {
        AgentAction::Fill { x, y, target, .. } => {
            if let Some((cx, cy)) = editor(s, *x, *y, target)? {
                (*x, *y) = (cx, cy);
                #[cfg(feature = "desktop-check")]
                eprintln!("BIND role=editor corrected=true");
            }
            Ok(())
        }
        AgentAction::Click { x, y, target } => {
            if let Some((cx, cy)) =
                native_button(s, *x, *y, target)?.or(anonymous(s, *x, *y, target)?)
            {
                (*x, *y) = (cx, cy);
                Ok(())
            } else {
                forms::locate_button(action, s, enlarged)
            }
        }
        _ => Ok(()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::forms::tests::{control, view as frame};
    #[test]
    fn give_the_actor_a_preflight_reason_without_the_neighbour_contents() {
        let mut s = sample();
        let mut h = HitTarget {
            pid: s.app_pid,
            role: "AXGroup".into(),
            label: String::new(),
        };
        assert_eq!(mismatch(&s, &s.elements[2], None), InputBarrier::MissingHit);
        assert_eq!(
            mismatch(&s, &s.elements[2], Some(&h)),
            InputBarrier::ContainerHit
        );
        s.elements[0].focused = true;
        assert_eq!(
            mismatch(&s, &s.elements[2], Some(&h)),
            InputBarrier::FocusedEditorBehindAction
        );
        h.role = "AXButton".into();
        h.label = "Other control".into();
        assert_eq!(
            mismatch(&s, &s.elements[2], Some(&h)),
            InputBarrier::ConflictingControl
        );
        h.pid += 1;
        assert_eq!(
            mismatch(&s, &s.elements[2], Some(&h)),
            InputBarrier::CoveredPoint
        );
    }
    #[test]
    fn result_rows_use_whole_titles_without_guessing_an_alternate_click() {
        let mut s = frame(vec![
            control("AXStaticText", "Cove", 330, 370),
            control("AXStaticText", "Covenant", 330, 395),
            control("AXStaticText", "Bay", 440, 395),
            control("AXStaticText", "Cove", 660, 495),
        ]);
        s.web = None;
        for e in &mut s.elements {
            e.enabled = false;
        }
        assert!(view::visible(&s, &s.elements[0]));
        assert!(!view::inside(&s, &s.elements[0]));
        let click = |x, y, label: &str| AgentAction::Click {
            x,
            y,
            target: label.to_owned(),
        };
        let twice = |label: &str| AgentAction::DoubleClick {
            x: 330.,
            y: 395.,
            target: label.to_owned(),
        };
        let mismatch = Err(InputBarrier::ConflictingControl);
        assert_eq!(check_row(&twice("Cove 结果"), &s, None), mismatch);
        for mut wrong in [twice("Cove"), click(330., 395., "Cove")] {
            let before = wrong.clone();
            let rejected = resolve(&mut wrong, &s, false).unwrap_err();
            assert_eq!(
                rejected.downcast_ref::<InputBarrier>(),
                Some(&InputBarrier::ConflictingControl)
            );
            assert_eq!(wrong, before);
        }
        assert!(resolve(&mut twice("Covenant"), &s, false).is_ok());
        assert_eq!(check_row(&click(330., 395., "Cove"), &s, None), mismatch);
        assert_eq!(check_row(&twice("Covenant"), &s, None), Ok(()));
        assert_eq!(check_row(&twice("Covenants"), &s, None), Ok(()));
        assert_eq!(
            check_row(&click(330., 395., "e330370 Cove"), &s, None),
            mismatch
        );
        assert_eq!(check_row(&click(440., 395., "Cove"), &s, None), Ok(()));
        let changed = HitTarget {
            pid: s.app_pid,
            role: "AXStaticText".into(),
            label: "Covenant".into(),
        };
        assert_eq!(
            check_row(&click(330., 370., "Cove"), &s, Some(&changed)),
            mismatch
        );
        s.incomplete = true;
        assert_eq!(check_row(&twice("Cove"), &s, None), Ok(()));
        s.incomplete = false;
        s.elements[0].occluded = true;
        assert_eq!(check_row(&twice("Cove"), &s, None), Ok(()));
    }
    #[test]
    fn pin_only_the_requested_window_and_keep_menus_and_custom_views_working() {
        let check = |y, label: &str, hit: Option<&HitTarget>| {
            check_native_hit(
                &AgentAction::Click {
                    x: 202.,
                    y,
                    target: label.into(),
                },
                16,
                Some([100, 71, 520, 708]),
                hit,
            )
        };
        let live = |pid, role: &str, name: &str| HitTarget {
            pid,
            role: role.into(),
            label: name.into(),
        };
        assert_eq!(check(970., "返回", None), Err(InputBarrier::OutsideWindow));
        assert_eq!(
            check(970., "程序", Some(&live(40, "AXDockItem", "程序"))),
            Err(InputBarrier::OutsideWindow)
        );
        assert_eq!(
            check(22., "文件", Some(&live(16, "AXMenuBarItem", "文件"))),
            Ok(())
        );
        assert_eq!(
            check(22., "文件", Some(&live(50, "AXMenuItem", "文件"))),
            Err(InputBarrier::OutsideWindow)
        );
        for role in [
            "AXRadioButton",
            "AXTab",
            "AXButton",
            "AXSwitch",
            "AXCheckBox",
        ] {
            let h = live(16, role, "轮廓");
            assert_eq!(check(98., "轮廓", Some(&h)), Ok(()));
            assert_eq!(check(98., "e41 轮廓", Some(&h)), Ok(()));
            assert_eq!(
                check(98., "形状", Some(&h)),
                Err(InputBarrier::ConflictingControl)
            );
        }
        assert_eq!(
            check(108., "蓝色三角形", Some(&live(16, "AXGroup", "图层"))),
            Ok(())
        );
        assert_eq!(check(108., "e9", Some(&live(16, "AXButton", ""))), Ok(()));
    }

    fn sample() -> AxSnapshot {
        let mut s = frame(vec![
            control("AXTextField", "Campaign", 330, 410),
            control("AXTextArea", "Notes", 520, 400),
            control("AXButton", "Select", 320, 375),
        ]);
        s.web = None;
        s
    }
    #[test]
    fn inner_positions_need_one_verified_native_editor_inside_the_window() {
        let mut s = sample();
        let action = |name: &str| AgentAction::Fill {
            x: 330.,
            y: 410.,
            target: name.into(),
            content: "word".into(),
            replace: true,
        };
        let bounds = [90, 200, 560, 490];
        let mut hit = HitTarget {
            pid: s.app_pid,
            role: "AXGroup".into(),
            label: String::new(),
        };
        let find =
            |s: &AxSnapshot, hit: &HitTarget| Interior::new(s, &action("Campaign"), hit, bounds);
        let plan = find(&s, &hit).unwrap();
        assert_eq!(plan.points.len(), 2);
        assert!(plan.points.iter().all(|&(x, y)| s.elements[0].covers(x, y)));
        assert!(Interior::new(&s, &action("e184 Campaign"), &hit, bounds).is_none());
        assert!(Interior::new(&s, &action("Campaign"), &hit, [90, 200, 350, 490]).is_none());
        hit.pid += 1;
        assert!(find(&s, &hit).is_none());
        hit.pid -= 1;
        hit.role = "AXButton".into();
        assert!(find(&s, &hit).is_none());
        hit.role = "AXStaticText".into();
        let mut other = control("AXButton", "Submit", 312, 410);
        other.x2 = 325;
        s.elements.push(other);
        let got = find(&s, &hit).unwrap();
        assert_eq!(got.points.len(), 1);
        assert!(got.points[0].0 > 330.);
        s.elements[0].occluded = true;
        assert!(find(&s, &hit).is_none());
        s.elements[0].occluded = false;
        s.elements[0].value = "[secure]".into();
        assert!(find(&s, &hit).is_none());
        s.elements[0].value.clear();
        s.elements.push(control("AXMenuItem", "Option", 402, 400));
        assert!(find(&s, &hit).is_none());
        s.elements.pop();
        s.elements.push(control("AXTextArea", "Campaign", 335, 410));
        assert!(find(&s, &hit).is_none());
        assert!(find(&frame(sample().elements), &hit).is_none());
    }
    #[test]
    fn a_child_or_different_caption_requires_the_same_live_editor() {
        let expected = &sample().elements[0];
        let mut hit = HitTarget {
            pid: 88,
            role: "AXGroup".into(),
            label: "private-label".into(),
        };
        for role in ["AXGroup", "AXScrollArea", "AXStaticText", "AXTextField"] {
            hit.role = role.into();
            assert!(editor_hit(expected, 88, Some(&hit), || Ok(())).is_ok());
            assert_eq!(
                editor_hit(expected, 88, Some(&hit), || Err("字段内容已变")),
                Err("字段内容已变")
            );
        }
        for role in [
            "AXToolbar",
            "AXButton",
            "AXWindow",
            "AXTextArea",
            "private-role",
        ] {
            hit.role = role.into();
            let reason = editor_hit(expected, 88, Some(&hit), || panic!()).unwrap_err();
            assert!(!reason.contains("private"));
        }
        hit.role = expected.role.clone();
        hit.label = expected.title.clone();
        assert!(editor_hit(expected, 88, Some(&hit), || panic!()).is_ok());
        assert!(editor_hit(expected, 63, Some(&hit), || panic!()).is_err());
        assert!(editor_hit(expected, 88, None, || panic!()).is_err());
    }
    #[test]
    fn field_refs_are_bound_to_one_visible_editor_and_cannot_cross_a_neighbour() {
        let mut s = sample();
        s.elements[0].title.clear();
        s.elements[0].id = "e248".into();
        s.elements[1].id = "e512".into();
        s.elements[2].id = "e313".into();
        assert_eq!(editor(&s, 330., 410., "e248").unwrap(), Some((330., 410.)));
        assert!(editor(&s, 330., 410., "e247").is_err());
        assert!(editor(&s, 330., 410., "e512").is_err());
        assert!(editor(&s, 520., 400., "e512: Screen Title").is_err());
        assert!(editor(&s, 320., 375., "e313").is_err());
        s.elements[0].occluded = true;
        assert!(editor(&s, 330., 410., "e248").is_err());
        s.elements[0].occluded = false;
        s.elements[0].value = "[secure]".into();
        assert!(editor(&s, 330., 410., "e248").is_err());
    }
    #[test]
    fn unknown_or_renamed_controls_do_not_degrade_to_unverified_coordinates() {
        let mut s = sample();
        s.elements = vec![
            control("AXButton", "Export", 210, 420),
            control("AXTab", "Details", 301, 420),
        ];
        assert!(native_button(&s, 210., 420., "Preview").is_err());
        assert!(native_button(&s, 301., 420., "Activity").is_err());
        assert!(native_button(&s, 700., 650., "canvas region")
            .unwrap()
            .is_none());
        s.elements[0].title.clear();
        assert!(native_button(&s, 210., 420., "e1").unwrap().is_none());
    }
    #[test]
    fn copying_a_printed_editor_row_does_not_bypass_identity_checks() {
        let mut s = sample();
        s.elements[0].id = "e891".into();
        s.elements[0].focused = true;
        let row = "e891* TextField \"Campaign\"";
        assert_eq!(editor(&s, 330., 410., row).unwrap(), Some((330., 410.)));
        for conflict in [
            "e892* TextField \"Campaign\"",
            "e891* TextArea \"Campaign\"",
            "e891* TextField \"City\"",
            "e891* TextField \"Campaign\" val=old",
        ] {
            assert!(editor(&s, 330., 410., conflict).is_err());
        }
        s.elements[0].focused = false;
        assert!(editor(&s, 330., 410., row).is_err());
        assert!(editor(&s, 330., 410., "e891 TextField \"Campaign\"").is_ok());
        s.elements[0].title.clear();
        assert!(editor(&s, 330., 410., "e891 made-up name").is_err());
        assert!(editor(&s, 330., 410., "e891").is_ok());
    }
    #[test]
    fn adjacent_native_modes_must_use_the_named_target() {
        let mut s = sample();
        s.elements = vec![
            control("AXRadioButton", "All", 210, 420),
            control("AXRadioButton", "Local", 301, 420),
        ];
        assert_eq!(
            native_button(&s, 301., 420., "All").unwrap(),
            Some((210., 420.))
        );
        s.elements[0].role = "AXTab".into();
        assert_eq!(
            native_button(&s, 301., 420., "All").unwrap(),
            Some((210., 420.))
        );
        s.elements[0].enabled = false;
        assert!(native_button(&s, 301., 420., "All").is_err());
        s.elements[0].enabled = true;
        s.web = frame(vec![]).web;
        assert!(s.web.is_some());
        assert!(native_button(&s, 301., 420., "All").unwrap().is_none());
    }
    #[test]
    fn short_native_buttons_bind_by_name_and_reject_stale_or_hidden_targets() {
        let mut s = sample();
        s.elements = vec![
            control("AXButton", "2", 210, 420),
            control("AXButton", "3", 301, 420),
        ];
        assert_eq!(
            native_button(&s, 210., 420., "3").unwrap(),
            Some((301., 420.))
        );
        assert!(native_button(&s, 210., 420., "e1 3").is_err());
        assert!(native_button(&s, 950., 420., "3").is_err());
        s.elements[1].occluded = true;
        assert!(native_button(&s, 301., 420., "3").is_err());
        s.elements[1].occluded = false;
        s.elements.push(control("AXButton", "3", 400, 420));
        assert!(native_button(&s, 210., 420., "3").is_err());
        assert!(native_button(&s, 400., 420., "3").unwrap().is_none());
        s.elements[2].title = "Top".into();
        s.incomplete = true;
        assert!(native_button(&s, 301., 420., "3").is_err());
    }

    #[test]
    fn only_a_nearby_unique_editor_can_justify_correction() {
        let s = sample();
        assert_eq!(
            editor(&s, 294., 450., "Campaign").unwrap(),
            Some((330., 410.))
        );
        assert!(editor(&s, 319., 411., "Campaign").unwrap().is_none());
        assert!(editor(&s, 314., 378., "Campaign").is_err());
        assert!(editor(&s, 520., 395., "Campaign").is_err());
        assert!(editor(&s, 520., 395., "Campaign A").unwrap().is_none());
        assert!(editor(&s, 330., 449., "e2 Campaign").is_err());
        assert!(editor(&s, 910., 720., "Campaign").is_err());
        let mut other = s.clone();
        other
            .elements
            .push(control("AXTextField", "Campaign", 330, 550));
        assert!(editor(&other, 330., 449., "Campaign").is_err());
        for i in 0..3 {
            let mut locked = s.clone();
            match i {
                0 => locked.elements[0].enabled = false,
                1 => locked.elements[0].occluded = true,
                _ => locked.elements[0].value = "[secure]".into(),
            }
            assert!(editor(&locked, 330., 449., "Campaign").is_err());
        }
        other.incomplete = true;
        assert!(editor(&other, 330., 449., "Campaign").unwrap().is_none());
    }

    #[test]
    fn unnamed_objects_need_both_a_current_id_and_a_consistent_point() {
        let mut s = sample();
        s.elements[2].title.clear();
        let id = s.elements[2].id.clone();
        assert_eq!(anonymous(&s, 330., 354., &id).unwrap(), Some((320., 375.)));
        assert!(anonymous(&s, 330., 410., &id).is_err());
        assert!(anonymous(&s, 731., 350., &id).is_err());
        assert!(anonymous(&s, 330., 354., "e9999").is_err());
        assert!(anonymous(&s, 330., 354., "account").unwrap().is_none());
        s.elements[2].occluded = true;
        assert!(anonymous(&s, 330., 354., &id).is_err());
        s.elements[2].occluded = false;
        s.elements.push(control("AXButton", "", 324, 370));
        assert!(anonymous(&s, 330., 354., &id).is_err());
    }
}
