//! Reconcile a field proposal against a complete observation before
//! travelling. A name on its own is not authority to cross another field,
//! a browser boundary, or replace a control that no longer exists.
use super::*;

fn gap(p: f64, lo: i32, hi: i32) -> f64 {
    (p - p.clamp(f64::from(lo), f64::from(hi))).abs()
}

pub(super) fn id_title(target: &str) -> (Option<&str>, &str) {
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

pub(in crate::orchestrator) fn resolve(
    action: &mut AgentAction,
    s: &AxSnapshot,
    enlarged: bool,
) -> Result<()> {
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
            if let Some((cx, cy)) = anonymous(s, *x, *y, target)? {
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
