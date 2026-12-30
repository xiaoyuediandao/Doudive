//! Local, read-only visual text for surfaces with no accessible content.
//! Text is a hint about pixels, never an accessibility handle or an input.
use doudive_vision::RawFrame;
use std::ffi::{c_char, c_void, CStr};

type Observer = extern "C" fn(*mut c_void, *const c_char, f32, f64, f64, f64, f64);

extern "C" {
    fn doudive_review_qualifier(left: *const c_char, right: *const c_char) -> bool;
    fn doudive_same_reading(left: *const c_char, right: *const c_char) -> bool;
    fn doudive_read_text(
        bgra: *const u8,
        width: u32,
        height: u32,
        stride: u32,
        mode: u8,
        observer: Observer,
        context: *mut c_void,
    ) -> bool;
}

/// A disagreement about a two-character scope word may be sent for a
/// second blind review. Not applicable to control or field names.
pub fn may_review_qualifier(left: &str, right: &str) -> bool {
    use std::ffi::CString;
    if ![left, right]
        .iter()
        .all(|v| v.chars().count() == 2 && v.chars().all(|c| ('一'..='鿿').contains(&c)))
    {
        return false;
    }
    let (Ok(l), Ok(r)) = (CString::new(left), CString::new(right)) else {
        return false;
    };
    // SAFETY: the call is synchronous and neither argument is retained.
    unsafe { doudive_review_qualifier(l.as_ptr(), r.as_ptr()) }
}

/// Check Mandarin tone and pronunciation of two short *text* labels.
/// For reconciling existing receipts only, never for identifying a target.
pub fn same_mandarin_reading(left: &str, right: &str) -> bool {
    use std::ffi::CString;
    let (Ok(l), Ok(r)) = (CString::new(left), CString::new(right)) else {
        return false;
    };
    // SAFETY: NUL-terminated immutable strings for a synchronous operation.
    unsafe { doudive_same_reading(l.as_ptr(), r.as_ptr()) }
}

#[derive(Debug, Clone)]
pub struct ScreenLine {
    pub text: String,
    pub confidence: f32,
    pub bounds: [i32; 4],
}

struct Lines {
    limit: usize,
    min_confidence: f32,
    normalized: [f64; 4],
    entries: Vec<ScreenLine>,
}

extern "C" fn observed(
    context: *mut c_void,
    label: *const c_char,
    confidence: f32,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
) {
    if label.is_null()
        || context.is_null()
        || !(0.3..=1.).contains(&confidence)
        || ![left, top, right, bottom].iter().all(|p| p.is_finite())
        || right <= left
        || bottom <= top
    {
        return;
    }
    // SAFETY: the observer is called inline, one result at a time. The
    // NSString and the caller's Lines remain live for the whole callback.
    let out = unsafe { &mut *context.cast::<Lines>() };
    if confidence < out.min_confidence || out.entries.len() >= out.limit {
        return;
    }
    let Ok(text) = unsafe { CStr::from_ptr(label) }.to_str() else {
        return;
    };
    let text = text.trim();
    if text.is_empty()
        || text.len() > 480
        || text
            .chars()
            .any(|c| c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c))
    {
        return;
    }
    let [x, y, w, h] = out.normalized;
    let project = |p: f64| p.clamp(0., 1000.).round() as i32;
    let bounds = [
        project(x + w * left),
        project(y + h * top),
        project(x + w * right),
        project(y + h * bottom),
    ];
    if bounds[2] <= bounds[0] || bounds[3] <= bounds[1] {
        return;
    }
    out.entries.push(ScreenLine {
        text: text.into(),
        confidence,
        bounds,
    });
}

fn crop(frame: &RawFrame, bounds: [i32; 4]) -> Option<([u32; 4], Vec<u8>)> {
    crop_region(frame, bounds, Reading::Controls)
}

fn crop_region(
    frame: &RawFrame,
    bounds: [i32; 4],
    reading: Reading,
) -> Option<([u32; 4], Vec<u8>)> {
    let (w, h, stride) = (frame.width, frame.height, frame.bytes_per_row as usize);
    if w == 0
        || h == 0
        || w > 16384
        || h > 16384
        || stride < 4 * w as usize
        || frame.bgra.len() < stride.checked_mul(h as usize)?
    {
        return None;
    }
    let [l, t, r, b] = bounds;
    let px = |n: i32, full: u32| (n.clamp(0, 1000) as u32 * full + 500) / 1000;
    let (x, y, x2, y2) = (px(l, w), px(t, h), px(r, w), px(b, h));
    let width = x2.checked_sub(x)?;
    let height = y2.checked_sub(y)?;
    // The entire browser may span a 5K or 6K display. Keep the 4K
    // limit for control targeting and bound the dense crop to 96 MB.
    let limit = match reading {
        Reading::Controls => 4096,
        Reading::Report | Reading::LatinMarker | Reading::Marker => 6144,
    };
    if !(32..=limit).contains(&width)
        || !(14..=limit).contains(&height)
        || width * height > 24_000_000
    {
        return None;
    }
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in y..y2 {
        let offset = row as usize * stride + 4 * x as usize;
        pixels.extend_from_slice(&frame.bgra[offset..offset + (width * 4) as usize]);
    }
    Some(([x, y, width, height], pixels))
}

/// Bounds and output both use the model's full-display 0..1000 coordinate
/// space. Restrict pixels *before* recognition. Call off the UI thread.
/// This is the candidate stream. Confidence is preserved for the reader.
/// Weak lines may only rank already authorized, exact user labels.
pub fn screen_text(frame: &RawFrame, bounds: [i32; 4]) -> Option<Vec<ScreenLine>> {
    let ([x, y, w, h], pixels) = crop(frame, bounds)?;
    recognize(frame, [x, y, w, h], &pixels, Reading::Controls)
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Reading {
    Controls,
    Report,
    LatinMarker,
    Marker,
}

/// Read-only overlay placement. The short Latin pass avoids initializing
/// the full text model for a single visible icon or product name.
pub fn marker_text(
    frame: &RawFrame,
    bounds: [i32; 4],
    latin_only: bool,
) -> Option<Vec<ScreenLine>> {
    let reading = if latin_only {
        Reading::LatinMarker
    } else {
        Reading::Marker
    };
    let (rect, pixels) = crop_region(frame, bounds, reading)?;
    recognize(frame, rect, &pixels, reading)
}

/// Dense commodity grids can contain several hundred lines. Low-confidence
/// readings are unverified data only and must never supply an input target.
pub fn product_text(frame: &RawFrame, bounds: [i32; 4]) -> Option<Vec<ScreenLine>> {
    let (rect, pixels) = crop_region(frame, bounds, Reading::Report)?;
    recognize(frame, rect, &pixels, Reading::Report)
}

// An inline triangle can merge with the last character and make Vision
// discard the entire line. Read only the original on-screen value when a
// *separate, filled and symmetric* downward triangle is the last glyph.
// Do not strip arbitrary punctuation or infer text from partial labels.
fn triangle_cut(p: &[u8], w: usize, h: usize) -> Option<usize> {
    if !(24..=250).contains(&h) || w < 2 * h || w > 4096 || w * h * 4 != p.len() {
        return None;
    }
    let margin = (h / 7).max(3);
    let luma = |x: usize, y: usize| {
        let pos = (y * w + x) * 4;
        (u16::from(p[pos]) + 2 * u16::from(p[pos + 1]) + u16::from(p[pos + 2])) / 4
    };
    let mut shades: Vec<_> = (margin..w - margin)
        .step_by((w / 31).max(1))
        .map(|x| luma(x, h / 2))
        .collect();
    shades.sort_unstable();
    let base = shades[shades.len() / 2];
    let y_range = margin..h - margin;
    let ink = |x, y| luma(x, y).abs_diff(base) > 96;
    let nonempty = |x| y_range.clone().any(|y| ink(x, y));
    let right = (margin..w - margin).rev().find(|&x| nonempty(x))?;
    let split = (margin..right).rev().find(|&x| !nonempty(x))?;
    let before = (margin..split).rev().find(|&x| nonempty(x))?;
    let width = right - split;
    if width < 6 || width * 2 > h || split - before < (h / 16).max(2) || before < margin + 10 {
        return None;
    }
    let mut spans = Vec::new();
    for y in y_range {
        let mut ink_row = (split + 1..=right).filter(|&x| ink(x, y));
        if let Some(first) = ink_row.next() {
            let size = 1 + ink_row.count();
            let last = first + size - 1;
            if !(first..=last).all(|x| ink(x, y)) || (first + last).abs_diff(split + 1 + right) > 2
            {
                return None;
            }
            spans.push((y, size));
        }
    }
    let (top, a) = *spans.first()?;
    let (bottom, b) = *spans.last()?;
    if top + spans.len() != bottom + 1
        || a + 1 < width
        || b * 3 > width + 1
        || spans.len() < 5
        || spans.len() * 5 < width * 3
        || spans.len() > width * 3 / 2
        || spans
            .windows(2)
            .any(|r| r[1].1 > r[0].1 || r[0].1 - r[1].1 > 3)
        || spans[spans.len() / 2].1.abs_diff(width / 2) > (width / 4).max(2)
    {
        return None;
    }
    Some((before + split).div_ceil(2) + 1)
}

/// Restricted to confirming a just-selected menu item. Never used to
/// locate a target or as a substitute for reading arbitrary screen text.
pub fn menu_text(frame: &RawFrame, bounds: [i32; 4]) -> Option<Vec<ScreenLine>> {
    let ([x, y, w, h], mut pixels) = crop(frame, bounds)?;
    let triangle = triangle_cut(&pixels, w as usize, h as usize).filter(|&v| v >= 32);
    #[cfg(feature = "desktop-check")]
    eprintln!("MENU_OCR region={w}x{h} decoration={}", triangle.is_some());
    if let Some(end) = triangle {
        let stride = 4 * w as usize;
        let kept = 4 * end;
        for y in 1..h as usize {
            pixels.copy_within(y * stride..y * stride + kept, y * kept);
        }
        pixels.truncate(kept * h as usize);
        // Vision can report 0.50 for an exact mixed CJK-number label.
        // Only the already chosen option can be compared to this line.
        return recognize(frame, [x, y, end as u32, h], &pixels, Reading::Controls);
    }
    recognize(frame, [x, y, w, h], &pixels, Reading::Controls)
}

fn recognize(
    frame: &RawFrame,
    [x, y, w, h]: [u32; 4],
    pixels: &[u8],
    reading: Reading,
) -> Option<Vec<ScreenLine>> {
    let (min_confidence, limit) = match reading {
        Reading::Controls => (0.50, 96),
        Reading::Report => (0.30, 512),
        Reading::LatinMarker | Reading::Marker => (0.5, 384),
    };
    let sx = 1000. / f64::from(frame.width);
    let sy = 1000. / f64::from(frame.height);
    let mut out = Lines {
        limit,
        min_confidence,
        normalized: [x as f64 * sx, y as f64 * sy, w as f64 * sx, h as f64 * sy],
        entries: Vec::new(),
    };
    // SAFETY: the stride and length are derived from the checked crop.
    // The native function returns after reading all pixels and callbacks.
    let valid = unsafe {
        doudive_read_text(
            pixels.as_ptr(),
            w,
            h,
            w * 4,
            reading as u8,
            observed,
            (&mut out as *mut Lines).cast(),
        )
    };
    valid.then_some(out.entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doudive_vision::DisplayGeometry;
    #[test]
    fn isolates_only_content_and_respects_stride() {
        let mut pixels = vec![0; 420 * 100];
        pixels[420 * 10 + 4 * 25] = 123;
        pixels[420 * 10 + 4 * 75] = 35;
        let frame = RawFrame::from_bgra(1, 100, 100, 420, DisplayGeometry::default(), pixels);
        let (rect, bytes) = crop(&frame, [250, 100, 750, 900]).unwrap();
        assert_eq!(rect, [25, 10, 50, 80]);
        assert_eq!(bytes.len(), 50 * 80 * 4);
        assert_eq!(bytes[0], 123);
        assert!(!bytes.contains(&35));
        assert!(crop(&frame, [500, 500, 0, 0]).is_none());
    }
    #[test]
    fn dense_reports_allow_a_wide_display_without_relaxing_control_bounds() {
        let width = 5120;
        let height = 32;
        let stride = width * 4 + 8;
        let mut pixels = vec![0; (stride * height) as usize];
        pixels[4 * 5119] = 21;
        let frame =
            RawFrame::from_bgra(1, width, height, stride, DisplayGeometry::default(), pixels);
        let bounds = [0, 0, 1000, 1000];
        assert!(crop(&frame, bounds).is_none());
        let (rect, bytes) = crop_region(&frame, bounds, Reading::Report).unwrap();
        assert_eq!(rect, [0, 0, width, height]);
        assert_eq!(bytes[4 * 5119], 21);
        assert_eq!(bytes.len(), (width * height * 4) as usize);
    }

    #[test]
    fn menu_triangle_must_be_separate_and_filled() {
        let mut pixels = vec![255u8; 210 * 50 * 4];
        let dark =
            |p: &mut [u8], x: usize, y: usize| p[(y * 210 + x) * 4..(y * 210 + x) * 4 + 3].fill(0);
        for y in 14..36 {
            for x in 17..105 {
                dark(&mut pixels, x, y);
            }
        }
        assert_eq!(triangle_cut(&pixels, 210, 50), None);
        for y in 0..11 {
            for x in (115 + y / 2)..=(125 - y / 2) {
                dark(&mut pixels, x, 19 + y);
            }
        }
        let cut = triangle_cut(&pixels, 210, 50).unwrap();
        assert!((105..115).contains(&cut));
        let mut hollow = pixels.clone();
        hollow[(23 * 210 + 120) * 4..(23 * 210 + 120) * 4 + 3].fill(255);
        assert_eq!(triangle_cut(&hollow, 210, 50), None);
        dark(&mut pixels, 150, 30);
        assert_eq!(triangle_cut(&pixels, 210, 50), None);
        assert_eq!(triangle_cut(&pixels[..140], 210, 50), None);
    }
    #[test]
    fn line_boxes_return_to_display_space() {
        let mut out = Lines {
            limit: 96,
            min_confidence: 0.55,
            normalized: [200., 120., 400., 800.],
            entries: Vec::new(),
        };
        let ptr = (&mut out as *mut Lines).cast();
        observed(ptr, c"Layer 41".as_ptr(), 0.98, 0.1, 0.05, 0.8, 0.25);
        observed(ptr, c"Guess".as_ptr(), 0.08, 0.1, 0.05, 0.8, 0.25);
        observed(ptr, c"Partial".as_ptr(), 0.50, 0., 0., 1., 1.);
        assert_eq!(out.entries.len(), 1);
        assert_eq!(out.entries[0].bounds, [240, 160, 520, 320]);
        out.min_confidence = 0.50;
        let ptr = (&mut out as *mut Lines).cast();
        observed(ptr, c"Exact".as_ptr(), 0.50, 0., 0., 1., 1.);
        observed(ptr, c"Guess".as_ptr(), 0.30, 0., 0., 1., 1.);
        assert_eq!(out.entries.len(), 2);
    }
}
