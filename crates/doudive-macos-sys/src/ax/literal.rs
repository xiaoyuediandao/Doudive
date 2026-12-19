//! Read-only source validation for an explicitly requested copy.
//! The normal screen summary can be abbreviated. Neither a truncated
//! caption nor a stale element is ever a literal to inject.
use super::*;

pub fn visible_literal(
    pid: i32,
    source: &ReadableElement,
    geom: DisplayGeometry,
) -> Option<String> {
    verified_hit(pid, source, geom).map(|(value, _)| value)
}

/// Only a hit on the visible read-only text yields this identity.
/// It is not registered as a target and cannot synthesize a press.
#[derive(Clone)]
pub struct LiteralIdentity(Arc<RetainedAx>);
impl LiteralIdentity {
    pub fn read(
        pid: i32,
        source: &ReadableElement,
        geom: DisplayGeometry,
    ) -> Option<(String, Self)> {
        verified_hit(pid, source, geom).map(|(value, node)| (value, Self(Arc::new(node))))
    }
    pub fn matches(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0.as_ref().0, other.0.as_ref().0) }
    }
}

fn verified_hit(
    pid: i32,
    source: &ReadableElement,
    geom: DisplayGeometry,
) -> Option<(String, RetainedAx)> {
    if source.role != "AXStaticText" || source.title.is_empty() || pid <= 0 {
        return None;
    }
    let (left, top) = geom.norm_to_logical(source.x1 as f64, source.y1 as f64);
    let (right, bottom) = geom.norm_to_logical(source.x2 as f64, source.y2 as f64);
    if right - left < 2. || bottom - top < 2. {
        return None;
    }
    let middle = ((left + right) / 2., (top + bottom) / 2.);
    let inset = ((left + 6.).min(middle.0), (top + 8.).min(middle.1));
    let tolerance = 2. + geom.logical_width.max(geom.logical_height) / 1000.;
    for (x, y) in [inset, middle] {
        let Some(el) = element_at_with_timeout(x, y, 0.09) else {
            continue;
        };
        unsafe {
            let mut owner = 0;
            if AXUIElementGetPid(el.0, &mut owner) != kAXErrorSuccess || pid != owner {
                return None;
            }
            if copy_string_attr(el.0, "AXRole").as_deref() != Some("AXStaticText") {
                continue;
            }
            if copy_bool_attr(el.0, "AXProtectedContent") == Some(true)
                || copy_bool_attr(el.0, "AXHidden") == Some(true)
            {
                return None;
            }
            let (x, y, w, h) = copy_frame_attrs(el.0)?;
            if [
                (x - left).abs(),
                (y - top).abs(),
                (x + w - right).abs(),
                (y + h - bottom).abs(),
            ]
            .iter()
            .any(|d| *d > tolerance)
            {
                continue;
            }
            let value = copy_string_attr(el.0, "AXValue")?;
            let visible = value.trim();
            if !visible.is_empty() && truncate(visible, 120) == source.title {
                return Some((visible.into(), el));
            }
        }
    }
    None
}
