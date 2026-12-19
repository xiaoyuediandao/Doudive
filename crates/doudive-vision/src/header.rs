//! Locate an outlined input-shaped rectangle in the *page* header. This
//! supplies geometry, not semantics. The caller must also validate the AX
//! role and the actual focused field before entering any text.
use super::RawFrame;

#[derive(Debug, Clone, Copy)]
pub struct HeaderBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl HeaderBox {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.x - x as f64).abs() < self.width * 0.5
            && (self.y - y as f64).abs() < self.height * 0.5
    }
}

pub fn header_boxes(frame: &RawFrame, web: [i32; 4]) -> Vec<HeaderBox> {
    outlines(frame, web, false)
}

/// A read-only geometry hint for nested overflow panels. Look immediately
/// above a control that explicitly says it needs a scroll. The outline
/// alone never grants permission to click, check, or acknowledge anything.
pub fn panel_above(frame: &RawFrame, web: [i32; 4], cx: i32, top: i32) -> Option<HeaderBox> {
    let h = frame.geometry.logical_height;
    if !h.is_finite()
        || h < 160.
        || !(web[1]..web[3]).contains(&top)
        || !(web[0]..=web[2]).contains(&cx)
    {
        return None;
    }
    let roi = [web[0], web[1].max(top - (320000. / h) as i32), web[2], top];
    let mut boxes = outlines(frame, roi, true);
    boxes.retain(|r| {
        let gap = (top as f64 - r.y - r.height * 0.5) * h / 1000.;
        (0.0..=64.).contains(&gap) && (r.x - cx as f64).abs() < r.width * 0.5
    });
    // Aligned cards higher up a grid can share the panel's two
    // edges. When several outlines have the same bottom and span,
    // use the innermost rectangle bounded by the nearest top line.
    let nearest = *boxes.iter().min_by(|a, b| a.height.total_cmp(&b.height))?;
    let bottom = |r: &HeaderBox| r.y + r.height * 0.5;
    boxes
        .iter()
        .all(|r| {
            (bottom(r) - bottom(&nearest)).abs() * h < 12000.
                && (r.x - nearest.x).abs() * frame.geometry.logical_width < 14000.
                && (r.width - nearest.width).abs() * frame.geometry.logical_width < 22000.
        })
        .then_some(nearest)
}

fn outlines(frame: &RawFrame, web: [i32; 4], panel: bool) -> Vec<HeaderBox> {
    let [left, top, right, bottom] = web;
    let (w, h, stride) = (
        frame.width as usize,
        frame.height as usize,
        frame.bytes_per_row as usize,
    );
    if w < 160
        || h < 80
        || w > 32768
        || h > 32768
        || stride < w * 4
        || frame.bgra.len() < stride.saturating_mul(h)
        || !(0..=1000).contains(&left)
        || !(0..=1000).contains(&top)
        || !(left..=1000).contains(&right)
        || !(top..=1000).contains(&bottom)
    {
        return vec![];
    }
    let scale = (w as f64 / frame.geometry.logical_width).clamp(0.5, 4.);
    let px = |pt: f64| (pt * scale).round() as usize;
    let edge = px(3.).max(2);
    let x0 = (w * left as usize / 1000).max(edge + 2);
    let x1 = (w * right as usize / 1000).min(w - edge - 2);
    let y0 = (h * top as usize / 1000).max(edge + 2);
    let y1 = (h * bottom as usize / 1000)
        .min(y0 + px(if panel { 328. } else { 126. }))
        .min(h - edge - 2);
    if x0 + px(118.) >= x1 || y0 + px(23.) >= y1 {
        return vec![];
    }
    let lum = |x: usize, y: usize| -> i32 {
        let i = stride * y + x * 4;
        (frame.bgra[i] as i32 + frame.bgra[i + 1] as i32 * 2 + frame.bgra[i + 2] as i32) / 4
    };
    let contrast = |a: i32, b: i32, c: i32| -> bool { (b - a).abs() >= 7 || (b - c).abs() >= 7 };
    let (min_width, max_width, min_height, max_height) = if panel {
        (px(182.), w, px(55.), px(275.))
    } else {
        (px(95.), px(540.), px(24.), px(60.))
    };
    let mut lines: Vec<(usize, usize, usize)> = Vec::new();
    for y in y0..y1 {
        let mut start = x0;
        let mut last = x0;
        let mut count = 0;
        for x in x0..=x1 {
            let strong = x < x1 && contrast(lum(x, y - edge), lum(x, y), lum(x, y + edge));
            if strong {
                if count == 0 {
                    start = x
                }
                last = x;
                count += 1;
            }
            if count > 0 && (x == x1 || x - last > edge) {
                if last - start >= min_width
                    && last - start <= max_width
                    && count * 5 >= (last - start) * 4
                {
                    lines.push((start, last, y));
                    if lines.len() > 380 {
                        return vec![];
                    }
                }
                count = 0;
            }
        }
    }
    let mut boxes = Vec::<HeaderBox>::new();
    let side = |x: usize, y: usize, k: usize| {
        let start = y + edge * 2;
        let end = k - edge * 2;
        ((x.saturating_sub(px(11.))).max(edge)..=(x + px(11.)).min(w - edge - 1)).any(|x| {
            let aligned = (start..end)
                .filter(|&j| contrast(lum(x - edge, j), lum(x, j), lum(x + edge, j)))
                .count();
            aligned * 3 >= (end - start) * 2 && aligned > 0
        })
    };
    for (i, &(a, b, y)) in lines.iter().enumerate() {
        for &(c, d, k) in &lines[i + 1..] {
            if k - y > max_height {
                break;
            }
            if k - y < min_height
                || (k - y) * (if panel { 2 } else { 3 }) > b - a
                || a.abs_diff(c) > px(12.)
                || b.abs_diff(d) > px(12.)
            {
                continue;
            }
            let mid = (y + k) / 2;
            let cx = (a + b) / 2;
            let candidate = HeaderBox {
                x: cx as f64 * 1000. / w as f64,
                y: mid as f64 * 1000. / h as f64,
                width: (b - a) as f64 * 1000. / w as f64,
                height: (k - y) as f64 * 1000. / h as f64,
            };
            if boxes
                .iter()
                .any(|r| (r.x - candidate.x).abs() < 13. && (r.y - candidate.y).abs() < 13.)
            {
                continue;
            }
            if !side(a, y, k) || !side(b, y, k) {
                continue;
            }
            // Eliminate high-contrast filled call-to-action buttons.
            let outside = lum(cx, y - edge);
            let inside = lum(cx, y + edge * 2);
            if (inside - outside).abs() > 65 {
                continue;
            }
            boxes.push(candidate);
        }
    }
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DisplayGeometry;
    #[test]
    fn read_only_panel_requires_alignment_and_a_unique_outline() {
        let (w, h) = (820, 620);
        let mut pixels = vec![255u8; w * h * 4];
        for y in 316..=430 {
            for x in 210..=765 {
                if x == 210 || x == 765 || y == 316 || y == 430 {
                    let i = (y * w + x) * 4;
                    pixels[i..i + 3].fill(223);
                }
            }
        }
        let geom = DisplayGeometry {
            logical_width: w as f64,
            logical_height: h as f64,
            ..DisplayGeometry::default()
        };
        let frame = RawFrame::from_bgra(0, w as u32, h as u32, w as u32 * 4, geom, pixels);
        let page = [0, 50, 1000, 1000];
        assert!(panel_above(&frame, page, 400, 725)
            .unwrap()
            .contains(480, 600));
        assert!(panel_above(&frame, page, 104, 725).is_none());
        assert!(panel_above(&frame, page, 405, 960).is_none());
        assert!(panel_above(&frame, page, 404, 565).is_none());
    }
    #[test]
    fn exclude_browser_chrome_and_solid_buttons() {
        let (w, h) = (840, 680);
        let mut bytes = vec![255u8; w * h * 4];
        for (x0, y0, x1, y1, solid) in [
            (180, 8, 540, 40, false),
            (430, 74, 634, 111, false),
            (650, 74, 825, 111, true),
        ] {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    if solid || x == x0 || y == y0 || x == x1 || y == y1 {
                        let j = (y * w + x) * 4;
                        bytes[j..j + 3].fill(if solid { 15 } else { 230 });
                    }
                }
            }
        }
        let geometry = DisplayGeometry {
            display_id: 1,
            origin_x: 0.,
            origin_y: 0.,
            logical_width: w as f64,
            logical_height: h as f64,
            scale_factor: 1.,
        };
        let frame = RawFrame::from_bgra(0, w as u32, h as u32, w as u32 * 4, geometry, bytes);
        let rects = header_boxes(&frame, [0, 85, 1000, 1000]);
        assert_eq!(rects.len(), 1, "{rects:?}");
        assert!(rects[0].contains(633, 136));
        assert!(header_boxes(&frame, [0, 1000, 0, 999]).is_empty());
    }
}
