//! Local, non-actionable reads. The generic prompt snapshot combines the
//! title and value of static labels, so it cannot identify a display by
//! its name and independently prove the number shown on it.
use super::*;

pub fn calculator_display_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "显示"
            | "显示屏"
            | "结果"
            | "计算结果"
            | "计算器显示屏"
            | "计算器显示"
            | "display"
            | "result"
            | "calculator display"
            | "calculatordisplay"
            | "main display"
            | "maindisplay"
    )
}

fn on_display(geom: DisplayGeometry, x: f64, y: f64) -> bool {
    (geom.origin_x..geom.origin_x + geom.logical_width).contains(&x)
        && (geom.origin_y..geom.origin_y + geom.logical_height).contains(&y)
}

impl FocusWindow {
    /// Unlike matches_focus(), an attached sheet or a main window without
    /// AXFocusedWindow is not an acceptable substitute for an editor.
    pub fn exact_focus(&self) -> bool {
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(self.pid));
            if app.0.is_null() {
                return false;
            }
            AXUIElementSetMessagingTimeout(app.0, 0.08);
            copy_ax_attr(app.0, "AXFocusedWindow")
                .map(RetainedAx)
                .is_some_and(|w| CFEqual(w.0, self.window.0))
        }
    }

    /// Hit-test the element or one of its children on the shared display.
    /// A same-PID sibling in another window is still an obstruction.
    fn visible_control(&self, handle: AXUIElementRef, geom: DisplayGeometry) -> Option<()> {
        unsafe {
            if hidden_or_unreadable(handle) || protected_content(handle) {
                return None;
            }
            let (x, y, w, h) = copy_frame_attrs(handle)?;
            let (x, y) = (x + w * 0.5, y + h * 0.5);
            if !(w > 0. && h > 0. && self.contains(x, y) && on_display(geom, x, y)) {
                return None;
            }
            let mut current = element_at(x, y)?;
            for _ in 0..5 {
                if CFEqual(current.0, handle) {
                    return Some(());
                }
                current = RetainedAx(copy_ax_attr(current.0, "AXParent")?);
            }
            None
        }
    }

    /// An explicit title can select a window only when the app exposes
    /// precisely one candidate and that candidate is the focus object.
    /// Never persist a list of other document names.
    pub fn unique_title(&self, expected: &str) -> bool {
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(self.pid));
            if app.0.is_null() || expected.is_empty() {
                return false;
            }
            AXUIElementSetMessagingTimeout(app.0, 0.08);
            let Some(raw) = copy_raw_attr(app.0, "AXWindows") else {
                return false;
            };
            let windows = OwnedValue(raw);
            if CFGetTypeID(windows.0) != CFArrayGetTypeID() {
                return false;
            }
            let n = CFArrayGetCount(windows.0);
            if !(1..=48).contains(&n) {
                return false;
            }
            let deadline = Instant::now() + Duration::from_millis(220);
            let mut found = false;
            for i in 0..n {
                let Some(child) = child_at(windows.0, i) else {
                    return false;
                };
                AXUIElementSetMessagingTimeout(child, 0.04);
                let Some(title) = copy_string_attr(child, "AXTitle") else {
                    return false;
                };
                if Instant::now() > deadline {
                    return false;
                }
                if title == expected {
                    if found || !CFEqual(child, self.window.0) {
                        return false;
                    }
                    found = true;
                }
            }
            found && self.exact_focus()
        }
    }

    pub fn focused_editor_value(&self, geom: DisplayGeometry) -> Option<String> {
        let text = focused_text()?;
        if text.pid != self.pid || !text.editable || text.secure || text.role != "AXTextArea" {
            return None;
        }
        let raw = text.owner.as_ref()?.0;
        unsafe {
            let owner = RetainedAx(copy_ax_attr(raw, "AXWindow")?);
            if !CFEqual(owner.0, self.window.0) || copy_bool_attr(raw, "AXFocused") != Some(true) {
                return None;
            }
        }
        self.visible_control(raw, geom)?;
        text.value
    }

    pub fn calculator_value(&self, geom: DisplayGeometry) -> Option<String> {
        let deadline = Instant::now() + Duration::from_millis(260);
        let mut scan = Vec::new();
        let mut found = None;
        let mut visited = 0usize;
        unsafe {
            let children = list_children(self.window.0).ok()??;
            let count = CFArrayGetCount(children.0);
            if count > 128 {
                return None;
            }
            for i in 0..count {
                scan.push(retained_child(children.0, i)?);
            }
            while let Some(node) = scan.pop() {
                visited += 1;
                if visited > 128 || Instant::now() >= deadline {
                    return None;
                }
                AXUIElementSetMessagingTimeout(node.0, 0.045);
                let role = copy_string_attr(node.0, "AXRole")?;
                match role.as_str() {
                    "AXStaticText" | "AXTextField" | "AXTextArea" | "AXValueIndicator" => {
                        // Never trust unlabeled numbers, digit keys, history
                        // rows, or a numeric name masquerading as a value.
                        let named =
                            ["AXIdentifier", "AXTitle", "AXDescription"]
                                .iter()
                                .any(|key| {
                                    copy_string_attr(node.0, key)
                                        .as_deref()
                                        .is_some_and(calculator_display_name)
                                });
                        if !named {
                            continue;
                        }
                        if found.is_some()
                            || copy_string_attr(node.0, "AXSubrole").as_deref()
                                == Some("AXSecureTextField")
                        {
                            return None;
                        }
                        self.visible_control(node.0, geom)?;
                        found = Some(copy_value_as_string(node.0)?);
                    }
                    "AXGroup" | "AXSplitGroup" | "AXScrollArea" | "AXLayoutArea" | "AXTabGroup" => {
                        if hidden_or_unreadable(node.0) || protected_content(node.0) {
                            continue;
                        }
                        if let Some(children) = list_children(node.0).ok()? {
                            let count = CFArrayGetCount(children.0);
                            if visited + scan.len() + count as usize > 128 {
                                return None;
                            }
                            for i in 0..count {
                                scan.push(retained_child(children.0, i)?);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_names_are_distinct_from_values_buttons_and_history() {
        for label in ["Display", "显示屏", "计算结果", "calculatorDisplay"] {
            assert!(calculator_display_name(label));
        }
        for label in [
            "1,231,456",
            "56,088",
            "历史记录",
            "结果列表",
            "Previous Result",
            "=",
            "",
        ] {
            assert!(!calculator_display_name(label));
        }
    }
    #[test]
    fn display_membership_uses_logical_coordinates_before_normalization() {
        let g = DisplayGeometry {
            display_id: 5,
            origin_x: -1440.,
            origin_y: 240.,
            scale_factor: 1.,
            ..Default::default()
        };
        assert!(on_display(g, -1400., 500.));
        for (x, y) in [
            (0., 500.),
            (-1441., 500.),
            (-110., 120.),
            (-12., 1140.),
            (f64::NAN, 401.),
        ] {
            assert!(!on_display(g, x, y));
        }
    }
}
