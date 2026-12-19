//! Optional positional hints for visible, labelled graphics. Do not expose
//! their addresses, image payload, URLs, or unrequested page descriptions.
use super::*;

#[derive(Default)]
pub(super) struct Graphics {
    entries: Vec<Arc<Graphic>>,
    reads: usize,
    partial: bool,
}
pub struct Graphic {
    label: String,
    object: ControlIdentity,
    point: (f64, f64),
}

impl Graphic {
    pub fn point(&self) -> (f64, f64) {
        self.point
    }
    pub fn at(&self, x: f64, y: f64) -> bool {
        self.object.matches_hit(x, y, "AXImage", &self.label)
    }
}
fn safe_label(label: &str) -> bool {
    (2..=60).contains(&label.chars().count())
        && !label
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '\u{2028}' | '\u{2029}'))
        && !label.to_ascii_lowercase().starts_with("data:")
}
impl Graphics {
    pub(super) unsafe fn observe(
        &mut self,
        el: AXUIElementRef,
        (x, y, w, h): (f64, f64, f64, f64),
        clip: Option<(f64, f64, f64, f64)>,
        geom: DisplayGeometry,
    ) {
        if w < 16.
            || h < 16.
            || x < geom.origin_x
            || y < geom.origin_y
            || x + w > geom.origin_x + geom.logical_width
            || y + h > geom.origin_y + geom.logical_height
            || clip.is_some_and(|(l, t, r, b)| x < l || y < t || x + w > r || y + h > b)
        {
            return;
        }
        // Bound the extra IPC even on an image gallery.
        if self.reads >= 12 {
            self.partial = true;
            return;
        }
        self.reads += 1;
        let Some(info) = NodeAttrs::control(el) else {
            return;
        };
        if info.boolean(6) == Some(false) {
            return;
        }
        let name = info.control_name();
        let label = name.trim();
        if !safe_label(label) {
            return;
        }
        let (u, v) = geom.logical_to_norm(x + w * 0.5, y + h * 0.5);
        CFRetain(el as CFTypeRef);
        self.entries.push(Arc::new(Graphic {
            label: label.into(),
            object: ControlIdentity {
                element: RetainedAx(el),
            },
            point: (u.round(), v.round()),
        }));
    }
}

impl AxEngine {
    pub fn append_graphics(&self, prompt: &mut String, goal: &str) {
        let table = self.handles.lock();
        for g in &table.graphics.entries {
            if goal.contains(&g.label) {
                let (x, y) = g.point;
                prompt.push_str(&format!("\n[图形中心，仅定位] {:?} ({x},{y})", g.label));
            }
        }
    }

    /// Exact name, unique object and a nearby visual proposal. Avoid
    /// snapping between two objects, especially landmarks at the drop site.
    pub fn drag_source(
        &self,
        goal: &str,
        target: &str,
        start: (f64, f64),
    ) -> Result<Option<Arc<Graphic>>> {
        let table = self.handles.lock();
        let items = &table.graphics;
        if items.partial {
            return Ok(None);
        }
        let mut matched = items
            .entries
            .iter()
            .filter(|g| g.label == target.trim() && goal.contains(&g.label));
        let Some(g) = matched.next() else {
            return Ok(None);
        };
        ensure!(matched.next().is_none(), "目标控件已变化，拖动源有重名");
        ensure!(
            (g.point.0 - start.0).hypot(g.point.1 - start.1) <= 110.,
            "目标控件已变化，图形与拖动起点不符，请核对"
        );
        Ok(Some(Arc::clone(g)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_only_plain_graphic_names() {
        assert!(safe_label("交通地图"));
        for label in [
            "",
            " ",
            "a\nb",
            "/Users/private/a.png",
            "data:image,...",
            "https://example.invalid/a",
        ] {
            assert!(!safe_label(label));
        }
    }
}
