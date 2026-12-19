//! Scalar controls expose their actual units via AXMinValue and
//! AXMaxValue. Never project a percentage onto an assumed track length.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

unsafe fn number(el: AXUIElementRef, name: &str) -> Option<f64> {
    let raw = copy_raw_attr(el, name)?;
    let mut value = 0.0f64;
    let ok = CFGetTypeID(raw) == CFNumberGetTypeID()
        && CFNumberGetValue(raw, kCFNumberFloat64Type, (&mut value as *mut f64).cast());
    CFRelease(raw);
    (ok && value.is_finite()).then_some(value)
}

pub(super) unsafe fn limits(el: AXUIElementRef) -> Option<(f64, f64)> {
    let min = number(el, "AXMinValue")?;
    let max = number(el, "AXMaxValue")?;
    (min < max).then_some((min, max))
}

fn accepts((min, max): (f64, f64), n: f64) -> bool {
    min.is_finite() && max.is_finite() && min < max && n.is_finite() && (min..=max).contains(&n)
}

impl AxEngine {
    pub fn slider_range(&self, e: &ReadableElement) -> Option<(f64, f64)> {
        if e.role != "AXSlider" || !e.enabled || e.occluded || e.value == "[secure]" {
            return None;
        }
        self.handles.lock().get(&e.id)?.range
    }

    /// One direct write to the retained element. A timeout, snapping to
    /// another step or receiving an unsupported result never triggers a
    /// second write, a click, a paste or navigation keys.
    pub fn set_slider_checked(
        &self,
        e: &ReadableElement,
        point: (f64, f64),
        value: f64,
        web: bool,
        aborted: &AtomicBool,
    ) -> Result<()> {
        let range = self
            .slider_range(e)
            .context("目标控件已变化，缺少滑块范围")?;
        let old = e.value.parse::<f64>().context("无法核对滑块原值")?;
        ensure!(
            accepts(range, old) && accepts(range, value),
            "目标控件已变化，滑块数值超出范围"
        );
        let id = self.control_identity(e).context("无障碍控件已失效")?;
        self.check_field_for_edit(e, point.0, point.1, aborted)
            .map_err(|why| anyhow::anyhow!("目标控件已变化，{why}"))?;
        unsafe {
            let el = id.element.0;
            ensure!(
                id.matches(self, e)
                    && limits(el) == Some(range)
                    && number(el, "AXValue") == Some(old),
                "目标控件已变化，滑块范围或原值不符"
            );
            if value == old {
                return Ok(());
            }
            let key = cfstring_new("AXValue");
            let mut writable = 0;
            let status = AXUIElementIsAttributeSettable(el, key, &mut writable);
            if status != kAXErrorSuccess || writable == 0 {
                CFRelease(key.cast());
                anyhow::bail!("当前滑块不支持直接设置，未修改")
            }
            // WebKit's accessible HTML slider accepts a decimal string
            // even though AXValue reads back as a number. The native
            // AppKit path instead expects a CFNumber. Pick a type before
            // dispatch, never try both on an uncertain result.
            let num = if web {
                cfstring_new(&value.to_string()) as CFTypeRef
            } else {
                CFNumberCreate(
                    std::ptr::null(),
                    kCFNumberFloat64Type,
                    (&value as *const f64).cast(),
                )
            };
            if num.is_null() || aborted.load(Ordering::Acquire) {
                CFRelease(key.cast());
                if !num.is_null() {
                    CFRelease(num);
                }
                anyhow::bail!("滑块调整已取消")
            }
            let result = AXUIElementSetAttributeValue(el, key, num);
            CFRelease(num);
            CFRelease(key.cast());
            ensure!(
                result == kAXErrorSuccess,
                "滑块写入结果不确定，已停止 (AX {result})"
            );
            let until = Instant::now() + Duration::from_millis(180);
            loop {
                ensure!(!aborted.load(Ordering::Acquire), "INTERRUPTED_BY_USER");
                if number(el, "AXValue") == Some(value)
                    && limits(el) == Some(range)
                    && control_name(el).trim() == e.title
                {
                    return Ok(());
                }
                ensure!(Instant::now() < until, "滑块读回值不符，已停止以免重复调整");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_clamp_or_accept_unknown_units() {
        for n in [-3.5, 0., 10.] {
            assert!(accepts((-3.5, 10.), n));
        }
        for n in [f64::NAN, f64::INFINITY, -4., 10.1] {
            assert!(!accepts((-3.5, 10.), n));
        }
        assert!(!accepts((0., 0.), 0.));
        assert!(!accepts((0., f64::INFINITY), 1.));
    }
}
