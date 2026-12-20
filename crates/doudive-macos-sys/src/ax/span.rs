//! Some native documents have a single focused, unnamed editor. The
//! executor can identify it by retained identity, but a whole-value
//! assignment would also replace unrelated text and attributes. Resolve
//! a single local change, select an exact UTF-16 range, read it back,
//! write only that selection, then verify the entire new value.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, PartialEq, Eq)]
struct Span<'a> {
    start: usize,
    range: [isize; 2],
    old: &'a str,
    new: &'a str,
}

fn span<'a>(before: &'a str, after: &'a str) -> Option<Span<'a>> {
    if before == after
        || [before, after].iter().any(|s| {
            s.len() > 32 * 1024
                || s.trim().is_empty()
                || s.chars().any(|c| {
                    (c.is_control() && c != '\n')
                        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fffc}')
                })
        })
    {
        return None;
    }
    // A matching suffix must never consume part of the prefix. Compute
    // both on scalar boundaries and convert to AX offsets only at the end.
    let start: usize = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let tail: usize = before[start..]
        .chars()
        .rev()
        .zip(after[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let old = &before[start..before.len() - tail];
    let new = &after[start..after.len() - tail];
    if start + tail == 0
        || old.contains('\n')
        || new.contains('\n')
        || old.len().max(new.len()) > 4096
    {
        return None;
    }
    Some(Span {
        start,
        range: [
            before[..start].encode_utf16().count() as isize,
            old.encode_utf16().count() as isize,
        ],
        old,
        new,
    })
}

/// UTF-8 byte boundaries of the exact replacement the AX transaction
/// will verify. (Start, old end, new end), always local to this snapshot.
pub fn local_change(before: &str, after: &str) -> Option<(usize, usize, usize)> {
    let change = span(before, after)?;
    let start = change.start;
    Some((start, start + change.old.len(), start + change.new.len()))
}

impl AxEngine {
    pub fn replace_focused_span_checked(
        &self,
        e: &ReadableElement,
        at: (f64, f64, i32),
        value: &str,
        aborted: &AtomicBool,
    ) -> Result<()> {
        const STALE: &str = "编辑目标、焦点或原文已变化，未修订";
        const UNCERTAIN: &str = "局部修订结果未确认，请核对原文，勿重复输入";
        ensure!(
            e.focused
                && e.title.is_empty()
                && e.role == "AXTextArea"
                && e.enabled
                && !e.occluded
                && e.value != "[secure]"
                && at.2 > 0,
            STALE
        );
        let prior = self.original_value(e).context(STALE)?;
        let change = span(&prior, value).context("只可在原文同一行内做一处局部修订")?;
        let id = self.control_identity(e).context(STALE)?;
        let verify = || -> Result<FocusedText> {
            ensure!(!aborted.load(Ordering::Acquire), "操作已中止");
            self.check_field_for_edit(e, at.0, at.1, aborted)
                .map_err(anyhow::Error::msg)?;
            let f = read_focused_text(true).context(STALE)?;
            ensure!(
                f.pid == at.2
                    && f.contains_point(at.0, at.1)
                    && f.value.as_deref() == Some(prior.as_str())
                    && id.matches(self, e)
                    && self.verify_editor(e, &f)?,
                STALE
            );
            Ok(f)
        };
        let first = verify()?;
        let el = id.element.0;
        let key = OwnedValue(unsafe { cfstring_new("AXSelectedText") });
        let mut writable = 0;
        ensure!(
            unsafe { AXUIElementIsAttributeSettable(el, key.0.cast(), &mut writable) }
                == kAXErrorSuccess
                && writable != 0,
            "此编辑框不支持直接修订选区，未发送按键"
        );
        ensure!(
            !aborted.load(Ordering::Acquire)
                && first.selection.is_some()
                && FocusedText::select_range_on(&id.element, change.range),
            "无法定位原文选区，未修订"
        );
        // A successful AX setter does not prove what is selected. A
        // provider may snap a range to a grapheme or another line.
        let selected = verify()?;
        ensure!(
            first.same_editor(&selected)
                && selected.selection == Some((change.range[0], change.range[1]))
                && unsafe { copy_string_attr(el, "AXSelectedText") }.as_deref() == Some(change.old)
                && unsafe { copy_bool_attr(el, "AXFocused") } == Some(true),
            "原文选区未核实，未修订"
        );
        let text = OwnedValue(unsafe { cfstring_new(change.new) });
        ensure!(
            !text.0.is_null() && !aborted.load(Ordering::Acquire),
            "操作已中止"
        );
        let result = unsafe { AXUIElementSetAttributeValue(el, key.0.cast(), text.0) };
        ensure!(result == kAXErrorSuccess, "{UNCERTAIN} (AX {result})");
        let until = Instant::now() + Duration::from_millis(650);
        loop {
            ensure!(
                !aborted.load(Ordering::Acquire) && id.matches(self, e),
                UNCERTAIN
            );
            if let Some(f) = read_focused_text(true) {
                ensure!(first.same_editor(&f), UNCERTAIN);
                if f.value.as_deref() == Some(value) {
                    return Ok(());
                }
                ensure!(f.value.as_deref().is_none_or(|v| v == prior), UNCERTAIN);
            }
            ensure!(Instant::now() < until, UNCERTAIN);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_native_range_excludes_repeated_prefix_and_other_lines() {
        for (before, after, range, old, new) in [
            ("🌴茶\n🌴茶 40\nZ", "🌴茶\n🍐 40\nZ", [4, 3], "🌴茶", "🍐"),
            ("äüx", "äüa", [2, 1], "x", "a"),
            ("A\nd\n", "A\n🔴d\n", [2, 0], "", "🔴"),
            ("甲甲甲", "甲甲", [2, 1], "甲", ""),
            ("p1\n修补\n", "p1\n修复\n", [4, 1], "补", "复"),
        ] {
            let change = span(before, after).unwrap();
            assert_eq!((change.range, change.old, change.new), (range, old, new));
            let (start, left, right) = local_change(before, after).unwrap();
            assert_eq!(&before[start..left], old);
            assert_eq!(&after[start..right], new);
        }
    }
    #[test]
    fn never_rewrite_document_or_cross_lines() {
        for (a, b) in [
            ("a", "b"),
            ("x", "x"),
            ("a\nb", "c\nd"),
            ("q\nv", "qv"),
            ("q", "q\n"),
            ("a\rb", "a\rc"),
            ("x\u{fffc}", "xy"),
            ("a", ""),
            ("x", "x\u{0}y"),
        ] {
            assert!(span(a, b).is_none());
        }
        assert!(span("text", &format!("t{}", "y".repeat(4100))).is_none());
    }
}
