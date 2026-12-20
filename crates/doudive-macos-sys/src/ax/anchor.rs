//! A hit is an object, not a pair of coordinates. Keep it across pointer
//! travel and delayed tool calls. Never expose handles outside the process.
use super::*;

impl ReadableElement {
    pub fn is_text_editor(&self) -> bool {
        matches!(
            self.role.as_str(),
            "AXTextField" | "AXTextArea" | "AXSearchField" | "AXEditableText"
        )
    }

    pub fn covers(&self, x: f64, y: f64) -> bool {
        self.x2 > self.x1
            && self.y2 > self.y1
            && (f64::from(self.x1)..=f64::from(self.x2)).contains(&x)
            && (f64::from(self.y1)..=f64::from(self.y2)).contains(&y)
    }
}

impl ControlHandle {
    pub(super) fn unchanged(&self, e: &ReadableElement, now: &str) -> bool {
        if e.is_text_editor() {
            self.padding.as_deref().unwrap_or(&e.value) == now
        } else {
            now.trim() == e.value
        }
    }
}

impl AxEngine {
    /// Private actor-side readback only. Never feed the untrimmed value
    /// into a status line or a prompt.
    pub fn original_value(&self, e: &ReadableElement) -> Option<String> {
        let handles = self.handles.lock();
        let h = handles.get(&e.id)?;
        Some(h.padding.clone().unwrap_or_else(|| e.value.clone()))
    }

    /// A known covered, disabled or ambiguous editor is a contradiction,
    /// not a reason to fall through to unguarded coordinate input.
    pub fn editor_in(
        &self,
        snapshot: &AxSnapshot,
        point: (f64, f64, i32),
    ) -> Result<Option<ReadableElement>> {
        let (x, y, pid) = point;
        let mut fields = snapshot
            .elements
            .iter()
            .filter(|e| e.is_text_editor() && e.covers(x, y));
        let Some(field) = fields.next() else {
            return Ok(None);
        };
        ensure!(
            snapshot.app_pid == pid
                && fields.next().is_none()
                && field.enabled
                && !field.occluded
                && field.value != "[secure]"
                && self.handles.lock().contains_key(&field.id),
            "目标控件已变化，无法核对原输入框"
        );
        Ok(Some(field.clone()))
    }
}

pub struct PointAnchor {
    pub hit: HitTarget,
    object: ControlIdentity,
}

pub fn hit_anchor(x: f64, y: f64) -> Option<PointAnchor> {
    let start = Instant::now();
    for attempt in 0..4 {
        let (system, local) = if attempt == 0 {
            (0.05, 0.04)
        } else {
            (0.145, 0.1)
        };
        if let Some(element) = element_at_with_timeout(x, y, system) {
            if let Some(hit) = unsafe { inspect_target_with_timeout(element.0, local) } {
                return Some(PointAnchor {
                    hit,
                    object: ControlIdentity { element },
                });
            }
        }
        if start.elapsed() >= Duration::from_millis(275) {
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    None
}

impl PointAnchor {
    pub fn at(&self, x: f64, y: f64) -> bool {
        let Some(now) = element_at(x, y) else {
            return false;
        };
        unsafe {
            CFEqual(self.object.element.0, now.0)
                && inspect_target(now.0).as_ref() == Some(&self.hit)
                && copy_bool_attr(now.0, "AXEnabled") != Some(false)
        }
    }

    pub fn text_control(&self) -> bool {
        matches!(
            self.hit.role.as_str(),
            "AXTextField" | "AXTextArea" | "AXSearchField" | "AXEditableText"
        )
    }

    pub fn owns(&self, field: &FocusedText) -> bool {
        field.pid == self.hit.pid
            && field
                .owner
                .as_ref()
                .is_some_and(|el| unsafe { CFEqual(self.object.element.0, el.0) })
    }

    /// On a direct voice turn there may be no AX traversal. Bind just
    /// the one retained hit in an isolated handle table. Never graft a
    /// new control into the snapshot supplied to a planner.
    pub fn into_editor(self) -> Result<(AxEngine, ReadableElement)> {
        ensure!(self.text_control(), "目标控件已变化，当前目标不是文本框");
        let element = self.object.element;
        let (name, value) = unsafe {
            let node = element.0;
            ensure!(
                copy_string_attr(node, "AXSubrole").as_deref() != Some("AXSecureTextField")
                    && !protected_content(node)
                    && copy_bool_attr(node, "AXEnabled") != Some(false),
                "目标控件不可写"
            );
            (
                control_name(node),
                copy_value_as_string(node).context("目标输入框内容不可读，未写入")?,
            )
        };
        let editor = ReadableElement {
            id: "point".into(),
            role: self.hit.role,
            title: name.trim().to_string(),
            value: value.trim().to_string(),
            focused: false,
            enabled: true,
            occluded: false,
            checked: None,
            cx: 0,
            cy: 0,
            x1: 0,
            y1: 0,
            x2: 0,
            y2: 0,
        };
        let ax = AxEngine::new();
        let handle = ControlHandle {
            native_search: false,
            range: None,
            element,
            padding: (editor.value != value).then_some(value),
            viewport: None,
            row: Vec::new(),
        };
        *ax.handles.lock() = Arc::new(References {
            controls: HashMap::from([(editor.id.clone(), handle)]),
            ..Default::default()
        });
        Ok((ax, editor))
    }
}

impl ControlIdentity {
    pub fn matches_hit(&self, x: f64, y: f64, role: &str, label: &str) -> bool {
        let Some(now) = element_at(x, y) else {
            return false;
        };
        let obj = self.element.0;
        unsafe {
            let same = CFEqual(obj, now.0)
                || copy_ax_attr(now.0, "AXParent")
                    .map(RetainedAx)
                    .is_some_and(|p| CFEqual(obj, p.0));
            same && copy_string_attr(obj, "AXRole").as_deref() == Some(role)
                && copy_bool_attr(obj, "AXEnabled") != Some(false)
                && control_name(obj).trim() == label
        }
    }
}
