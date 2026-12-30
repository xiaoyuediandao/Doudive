//! Read-only AX line geometry. The UTF-16 slice stays on the AX worker.
//! No text selection, scroll or editing APIs are used.
use super::*;

unsafe fn query(el: AXUIElementRef, name: &str, arg: CFTypeRef) -> Option<OwnedValue> {
    if arg.is_null() {
        return None;
    }
    let key = OwnedValue(cfstring_new(name));
    if key.0.is_null() {
        return None;
    }
    let mut out = std::ptr::null();
    let status = AXUIElementCopyParameterizedAttributeValue(el, key.0, arg, &mut out);
    (status == kAXErrorSuccess && !out.is_null()).then_some(OwnedValue(out))
}

unsafe fn range(value: &OwnedValue) -> Option<[isize; 2]> {
    let mut pair = [0isize; 2];
    (CFGetTypeID(value.0) == AXValueGetTypeID()
        && AXValueGetValue(value.0, kAXValueCFRangeType, pair.as_mut_ptr().cast()))
    .then_some(pair)
}

fn visible_length(visible: [isize; 2], line: [isize; 2]) -> Option<isize> {
    (visible[0] == 0 && line[0] == 0 && (1..=4096).contains(&line[1]) && line[1] <= visible[1])
        .then_some(line[1])
}

// A final newline makes AppKit extend the range to the right edge.
// Only use the actual glyph run. AX ranges count UTF-16 code units.
fn glyphs(s: &str, units: isize) -> Option<[isize; 2]> {
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        || s.encode_utf16().count() as isize != units
    {
        return None;
    }
    let leading = s[..s.len() - s.trim_start().len()].encode_utf16().count();
    Some([leading as isize, trimmed.encode_utf16().count() as isize])
}

fn bounds(g: DisplayGeometry, rect: CGRect) -> Option<[f64; 4]> {
    let (x, y, w, h) = (
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    );
    if ![x, y, w, h].iter().all(|v| v.is_finite())
        || w < 1.
        || h < 2.
        || x < g.origin_x
        || y < g.origin_y
        || x + w > g.origin_x + g.logical_width
        || y + h > g.origin_y + g.logical_height
    {
        return None;
    }
    let (l, t) = g.logical_to_norm(x, y);
    let (r, b) = g.logical_to_norm(x + w, y + h);
    Some([l, t, r, b])
}

impl FocusWindow {
    pub fn first_editor_line(&self, g: DisplayGeometry) -> Option<[f64; 4]> {
        if self.is_dialog() || !self.exact_focus() {
            return None;
        }
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(self.pid));
            if app.0.is_null() {
                return None;
            }
            AXUIElementSetMessagingTimeout(app.0, 0.04);
            let el = RetainedAx(copy_ax_attr(app.0, "AXFocusedUIElement")?);
            AXUIElementSetMessagingTimeout(el.0, 0.04);
            let window = RetainedAx(copy_ax_attr(el.0, "AXWindow")?);
            if !CFEqual(window.0, self.window.0)
                || copy_string_attr(el.0, "AXRole")? != "AXTextArea"
                || copy_bool_attr(el.0, "AXFocused") != Some(true)
                || hidden_or_unreadable(el.0)
                || protected_content(el.0)
                || copy_string_attr(el.0, "AXSubrole").as_deref() == Some("AXSecureTextField")
            {
                return None;
            }
            let visible = OwnedValue(copy_raw_attr(el.0, "AXVisibleCharacterRange")?);
            let zero = OwnedValue(CFNumberCreate(
                std::ptr::null(),
                kCFNumberSInt64Type,
                (&0i64 as *const i64).cast(),
            ));
            let line = query(el.0, "AXRangeForLine", zero.0)?;
            let units = visible_length(range(&visible)?, range(&line)?)?;
            let string = query(el.0, "AXStringForRange", line.0)?;
            if CFGetTypeID(string.0) != CFStringGetTypeID() || CFStringGetLength(string.0) != units
            {
                return None;
            }
            let trimmed = glyphs(&cfstring_to_rust(string.0)?, units)?;
            let arg = OwnedValue(AXValueCreate(kAXValueCFRangeType, trimmed.as_ptr().cast()));
            let raw = query(el.0, "AXBoundsForRange", arg.0)?;
            let mut rect = CGRect::default();
            if CFGetTypeID(raw.0) != AXValueGetTypeID()
                || !AXValueGetValue(raw.0, kAXValueCGRectType, (&mut rect as *mut CGRect).cast())
            {
                return None;
            }
            let result = bounds(g, rect)?;
            let y = rect.origin.y + rect.size.height / 2.;
            for fraction in [0.05, 0.5, 0.95] {
                let x = rect.origin.x + rect.size.width * fraction;
                if !self.contains(x, y) || !CFEqual(element_at(x, y)?.0, el.0) {
                    return None;
                }
            }
            (self.exact_focus()
                && copy_bool_attr(el.0, "AXFocused") == Some(true)
                && range(&OwnedValue(copy_raw_attr(el.0, "AXVisibleCharacterRange")?))?
                    == range(&visible)?)
            .then_some(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_visible_first_line_and_the_exact_utf16_run() {
        assert_eq!(visible_length([0, 21], [0, 13]), Some(13));
        for (v, l) in [
            ([1, 21], [0, 13]),
            ([0, 12], [0, 13]),
            ([0, 20], [1, 18]),
            ([0, 15], [0, 0]),
            ([0, 8000], [0, 4200]),
        ] {
            assert_eq!(visible_length(v, l), None);
        }
        assert_eq!(glyphs("你好，星球！  0123\n", 13), Some([0, 12]));
        assert_eq!(glyphs("  🪐火星\r\n", 8), Some([2, 4]));
        assert_eq!(glyphs("  🪐火星\r\n", 7), None);
        for invalid in ["", "\n", "  \r", "甲\n乙", "甲\u{2028}乙"] {
            assert_eq!(
                glyphs(invalid, invalid.encode_utf16().count() as isize),
                None
            );
        }
    }
    #[test]
    fn range_and_bounds_are_not_interchangeable() {
        let pair = [0isize, 13];
        let mut line = CGRect {
            origin: CGPoint { x: -1300., y: 270. },
            size: CGSize {
                width: 150.,
                height: 25.,
            },
        };
        unsafe {
            let raw = OwnedValue(AXValueCreate(kAXValueCFRangeType, pair.as_ptr().cast()));
            assert_eq!(range(&raw), Some(pair));
            let raw = OwnedValue(AXValueCreate(
                kAXValueCGRectType,
                (&line as *const CGRect).cast(),
            ));
            assert_eq!(range(&raw), None);
        }
        let g = DisplayGeometry {
            display_id: 42,
            origin_x: -1440.,
            origin_y: 240.,
            scale_factor: 2.,
            ..Default::default()
        };
        let [l, t, _, _] = bounds(g, line).unwrap();
        let (x, y) = g.norm_to_logical(l, t);
        assert!((x + 1300.).abs() < 0.1 && (y - 270.).abs() < 0.1);
        line.origin.x = -1450.;
        assert!(bounds(g, line).is_none());
        line.origin.x = f64::NAN;
        assert!(bounds(g, line).is_none());
    }
}
