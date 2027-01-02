//! Resolve once on the proposal frame. The caller keeps this exact position
//! for policy, confirmation, repeat detection and the physical mouse-down.
use super::*;
use doudive_macos_sys::{AxSnapshot, ReadableElement};

#[derive(Debug)]
pub(crate) struct Press<'a> {
    pub(crate) point: (f64, f64),
    pub(crate) control: Option<&'a ReadableElement>,
}

fn bounds(e: &ReadableElement) -> (f64, f64, f64, f64) {
    (e.x1.into(), e.y1.into(), e.x2.into(), e.y2.into())
}

fn distance(e: &ReadableElement, x: f64, y: f64) -> f64 {
    let (l, t, r, b) = bounds(e);
    dist_to_rect(x, y, l, t, r, b)
}

fn usable(e: &ReadableElement) -> bool {
    e.enabled
        && !e.occluded
        && (e.x1..e.x2).contains(&e.cx)
        && (e.y1..e.y2).contains(&e.cy)
        && (0..=1000).contains(&e.cx)
        && (0..=1000).contains(&e.cy)
}

pub(crate) fn resolve_press<'a>(
    x: f64,
    y: f64,
    target: &str,
    snapshot: Option<&'a AxSnapshot>,
) -> Result<Press<'a>, &'static str> {
    if !(0.0..=1000.).contains(&x) || !(0.0..=1000.).contains(&y) {
        return Err("invalid_point");
    }
    let visual = Press {
        point: (x, y),
        control: None,
    };
    let (id, label) = extract_ax_id_and_label(target);
    let Some(ax) = snapshot else {
        return id.map_or(Ok(visual), |_| Err("missing_tree"));
    };
    let clean = strip_target_noise(&label);
    let quotes = extract_quoted_segments(&label);
    let named = |e: &ReadableElement| {
        let name = e.title.trim();
        !name.is_empty()
            && (name.eq_ignore_ascii_case(&label)
                || name.eq_ignore_ascii_case(&clean)
                || quotes.iter().any(|q| q.eq_ignore_ascii_case(name)))
    };
    let inside = |e: &ReadableElement| distance(e, x, y) == 0.;
    let matched = if let Some(id) = id {
        // An ID is a claim about *this* observation. A missing ID, a
        // conflicting title or an off-screen point must not degrade to XY.
        let e = ax
            .elements
            .iter()
            .find(|e| e.id == id)
            .ok_or("unknown_id")?;
        if !usable(e) {
            return Err("unavailable");
        }
        let distance = distance(e, x, y);
        if distance > 80. || (distance > 22. && !named(e)) {
            return Err("id_distance");
        }
        if is_clickable_control_role(&e.role)
            && !label.is_empty()
            && !e.title.trim().is_empty()
            && !named(e)
            && !(e.title.trim().chars().count() >= 2
                && label.contains(e.title.trim())
                && quotes.is_empty()
                && !ax.elements.iter().any(&named))
        {
            return Err("id_title");
        }
        if is_blank_area_target(&label) && is_clickable_control_role(&e.role) {
            return Err("blank_control");
        }
        e
    } else {
        if label.is_empty() || is_blank_area_target(&label) {
            return Ok(visual);
        }
        let mut candidates = ax
            .elements
            .iter()
            .filter(|e| is_clickable_control_role(&e.role) && named(e) && distance(e, x, y) <= 60.);
        let Some(first) = candidates.next() else {
            // Keep canvas coordinates and caret/track intent. In particular
            // never pull a non-matching label onto a lone nearby button.
            let mut under = ax
                .elements
                .iter()
                .filter(|e| is_clickable_control_role(&e.role) && inside(e));
            let Some(e) = under.next() else {
                return Ok(visual);
            };
            if !usable(e) || under.next().is_some() {
                return Err("covered");
            }
            if !e.title.trim().is_empty() && (!quotes.is_empty() || !labels_agree(&clean, &e.title))
            {
                return Err("point_title");
            }
            return Ok(Press {
                point: (x, y),
                control: Some(e),
            });
        };
        if candidates.next().is_some() {
            return Err("ambiguous");
        }
        if !usable(first) || (ax.incomplete && !inside(first)) {
            return Err("unavailable");
        }
        first
    };
    let point = point_in_bounds(x, y, bounds(matched), Some(matched));
    if !(0.0..=1000.).contains(&point.0) || !(0.0..=1000.).contains(&point.1) {
        return Err("offscreen");
    }
    let control = is_clickable_control_role(&matched.role).then_some(matched);
    if ax.elements.iter().any(|other| {
        other.id != matched.id
            && is_clickable_control_role(&other.role)
            && !other.occluded
            && distance(other, point.0, point.1) == 0.
            && !(other.x1 <= matched.x1
                && other.x2 >= matched.x2
                && other.y1 <= matched.y1
                && other.y2 >= matched.y2
                && (other.x1 < matched.x1
                    || other.y1 < matched.y1
                    || other.x2 > matched.x2
                    || other.y2 > matched.y2))
    }) {
        return Err("overlap");
    }
    Ok(Press { point, control })
}
