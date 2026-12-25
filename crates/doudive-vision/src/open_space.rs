//! Ultra-fast (<0.1ms) desktop open-space finder and local luminance sampler over the
//! precomputed `160x100` luma thumbnail (`RawFrame::luma_sig`).
//!
//! Powers Skydive-style giant display typography (`label`) and Liquid Glass floating platters
//! (`platter`): automatically locates the cleanest low-clutter whitespace on screen while
//! avoiding protected regions (floating pill, target controls, mouse cursor, existing annotations)
//! and reporting exact local background brightness for automatic light/dark text contrast.

use crate::{SIG_H, SIG_W};

/// Result of an open-space search in normalized `[0, 1000]` display coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenSpaceRect {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    /// Mean local background luminance in `[0.0, 255.0]`.
    pub mean_luma: f32,
    /// Normalized visual clutter density in `[0.0, 1.0]` (lower = flatter/cleaner).
    pub clutter: f32,
}

impl OpenSpaceRect {
    #[inline]
    pub fn is_dark_bg(&self) -> bool {
        self.mean_luma < 132.0
    }

    #[inline]
    pub fn center(&self) -> (f64, f64) {
        ((self.x1 + self.x2) * 0.5, (self.y1 + self.y2) * 0.5)
    }

    #[inline]
    pub fn as_array(&self) -> [f64; 4] {
        [self.x1, self.y1, self.x2, self.y2]
    }
}

/// Samples mean local luminance (`0.0..=255.0`) inside a normalized `[0, 1000]` rectangle.
/// Returns `128.0` if `luma_sig` is empty or malformed.
pub fn sample_region_luma(luma_sig: &[u8], x1: f64, y1: f64, x2: f64, y2: f64) -> f32 {
    if luma_sig.len() != SIG_W * SIG_H {
        return 128.0;
    }
    let gx1 = ((x1.min(x2).clamp(0.0, 1000.0) / 1000.0) * (SIG_W as f64)).floor() as usize;
    let gy1 = ((y1.min(y2).clamp(0.0, 1000.0) / 1000.0) * (SIG_H as f64)).floor() as usize;
    let gx2 = (((x1.max(x2).clamp(0.0, 1000.0) / 1000.0) * (SIG_W as f64)).ceil() as usize)
        .clamp(gx1 + 1, SIG_W);
    let gy2 = (((y1.max(y2).clamp(0.0, 1000.0) / 1000.0) * (SIG_H as f64)).ceil() as usize)
        .clamp(gy1 + 1, SIG_H);

    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    for y in gy1.min(SIG_H - 1)..gy2 {
        let row = y * SIG_W;
        for x in gx1.min(SIG_W - 1)..gx2 {
            sum += luma_sig[row + x] as u64;
            count += 1;
        }
    }
    if count == 0 {
        128.0
    } else {
        (sum as f64 / count as f64) as f32
    }
}

/// Finds the cleanest open region of size `(req_w_norm, req_h_norm)` inside normalized `[0, 1000]`
/// desktop space using 2D summed-area tables over gradient magnitude (clutter) and luma.
///
/// - `prefer_near`: optional focal point `(nx, ny)` to gently pull placement toward the item
///   being explained without overlapping it.
/// - `avoid_rects`: protected normalized `[x1, y1, x2, y2]` boxes (pill bar, active controls,
///   existing platters/labels, cursor).
pub fn find_open_space(
    luma_sig: &[u8],
    req_w_norm: f64,
    req_h_norm: f64,
    prefer_near: Option<(f64, f64)>,
    avoid_rects: &[[f64; 4]],
) -> OpenSpaceRect {
    let w_norm = req_w_norm.clamp(80.0, 720.0);
    let h_norm = req_h_norm.clamp(44.0, 620.0);

    // Safe viewport inset: clear of macOS menu bar & Dock.
    const SAFE_X1: usize = 4; // 25 / 1000
    const SAFE_X2: usize = SIG_W - 4; // 975 / 1000
    const SAFE_Y1: usize = 9; // 90 / 1000 (below menu bar / top pill)
    const SAFE_Y2: usize = SIG_H - 5; // 950 / 1000 (above Dock)

    let cw = ((w_norm / 1000.0) * SIG_W as f64)
        .round()
        .clamp(8.0, (SAFE_X2 - SAFE_X1) as f64) as usize;
    let ch = ((h_norm / 1000.0) * SIG_H as f64)
        .round()
        .clamp(4.0, (SAFE_Y2 - SAFE_Y1) as f64) as usize;

    if luma_sig.len() != SIG_W * SIG_H {
        // Fallback when no screen frame is captured yet: clean upper-right editorial margin.
        let x2 = 965.0;
        let x1 = (x2 - w_norm).max(35.0);
        let y1 = 115.0;
        let y2 = (y1 + h_norm).min(940.0);
        return OpenSpaceRect {
            x1,
            y1,
            x2,
            y2,
            mean_luma: 32.0,
            clutter: 0.0,
        };
    }

    // Build 2D summed-area tables (prefix sums) for local gradient energy and luma in O(SIG_W*SIG_H).
    let stride = SIG_W + 1;
    let mut edge_sat = vec![0u32; (SIG_H + 1) * stride];
    let mut luma_sat = vec![0u32; (SIG_H + 1) * stride];

    for y in 0..SIG_H {
        let row = y * SIG_W;
        let sat_row = (y + 1) * stride;
        let sat_prev = y * stride;
        let mut row_edge = 0u32;
        let mut row_luma = 0u32;
        for x in 0..SIG_W {
            let p = luma_sig[row + x];
            let dx = if x > 0 {
                p.abs_diff(luma_sig[row + x - 1]) as u32
            } else {
                0
            };
            let dy = if y > 0 {
                p.abs_diff(luma_sig[(y - 1) * SIG_W + x]) as u32
            } else {
                0
            };
            // Boost strong edges non-linearly so crisp UI text/icons are strongly avoided
            // while gentle wallpaper gradients remain attractive open space.
            let g = dx + dy;
            let e = if g >= 18 { g * 3 } else { g };
            row_edge += e;
            row_luma += p as u32;
            edge_sat[sat_row + x + 1] = edge_sat[sat_prev + x + 1] + row_edge;
            luma_sat[sat_row + x + 1] = luma_sat[sat_prev + x + 1] + row_luma;
        }
    }

    let rect_sum = |sat: &[u32], x1: usize, y1: usize, x2: usize, y2: usize| -> u32 {
        sat[y2 * stride + x2] + sat[y1 * stride + x1]
            - sat[y1 * stride + x2]
            - sat[y2 * stride + x1]
    };

    let area_cells = (cw * ch).max(1) as f64;
    let max_x = SAFE_X2.saturating_sub(cw);
    let max_y = SAFE_Y2.saturating_sub(ch);

    let mut best_cost = f64::INFINITY;
    let mut best = OpenSpaceRect {
        x1: 965.0 - w_norm,
        y1: 115.0,
        x2: 965.0,
        y2: 115.0 + h_norm,
        mean_luma: 128.0,
        clutter: 1.0,
    };

    // Default floating pill exclusion near top center so giant labels/platters never collide with it.
    let pill_rect = [310.0, 0.0, 690.0, 102.0];

    let mut gy = SAFE_Y1;
    while gy <= max_y {
        let mut gx = SAFE_X1;
        while gx <= max_x {
            let x1 = (gx as f64 / SIG_W as f64) * 1000.0;
            let y1 = (gy as f64 / SIG_H as f64) * 1000.0;
            let x2 = ((gx + cw) as f64 / SIG_W as f64) * 1000.0;
            let y2 = ((gy + ch) as f64 / SIG_H as f64) * 1000.0;

            let mean_edge = rect_sum(&edge_sat, gx, gy, gx + cw, gy + ch) as f64 / area_cells;
            let mean_luma = rect_sum(&luma_sat, gx, gy, gx + cw, gy + ch) as f64 / area_cells;
            let clutter = (mean_edge / 42.0).clamp(0.0, 1.0);

            // Clutter dominates placement: flat empty regions score ~0..6 while dense text scores 40..120+.
            let mut cost = mean_edge * 2.2;

            // Strong penalty for overlapping the top floating pill or any caller avoid rect.
            let overlap_area = |r: &[f64; 4]| -> f64 {
                let ox = (x2.min(r[2]) - x1.max(r[0])).max(0.0);
                let oy = (y2.min(r[3]) - y1.max(r[1])).max(0.0);
                ox * oy
            };
            let cand_area = ((x2 - x1) * (y2 - y1)).max(1.0);
            let pill_ov = overlap_area(&pill_rect);
            if pill_ov > 0.0 {
                cost += 600.0 + (pill_ov / cand_area) * 2000.0;
            }
            for r in avoid_rects {
                let ov = overlap_area(r);
                if ov > 0.0 {
                    cost += 500.0 + (ov / cand_area) * 2400.0;
                }
            }

            let cx = (x1 + x2) * 0.5;
            let cy = (y1 + y2) * 0.5;
            if let Some((fx, fy)) = prefer_near {
                // Gently pull toward the focal target so arrows stay short & natural,
                // while still strongly preferring genuinely clean whitespace over crowded pixels.
                let dist = ((cx - fx).hypot(cy - fy)) / 1000.0;
                cost += dist * 22.0;
            } else {
                // Editorial aesthetics when no focal point is set: gently favor upper-right / upper-mid
                // airy breathing zones over bottom-edge corners.
                let pref_dist = ((cx - 720.0).hypot((cy - 280.0) * 1.15)) / 1000.0;
                cost += pref_dist * 8.0;
            }

            if cost < best_cost {
                best_cost = cost;
                best = OpenSpaceRect {
                    x1,
                    y1,
                    x2,
                    y2,
                    mean_luma: mean_luma as f32,
                    clutter: clutter as f32,
                };
            }
            gx += 2;
        }
        gy += 2;
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_open_space_avoids_dense_text_and_detects_background_brightness() {
        // Construct a synthetic 160x100 screen:
        // - Left 65% filled with high-frequency checkerboard (dense UI/text)
        // - Right 35% clean dark empty margin (luma = 24)
        let mut sig = vec![24u8; SIG_W * SIG_H];
        for y in 0..SIG_H {
            for x in 0..104 {
                sig[y * SIG_W + x] = if (x + y) % 2 == 0 { 235 } else { 30 };
            }
        }
        let open = find_open_space(&sig, 260.0, 180.0, None, &[]);
        assert!(
            open.x1 >= 620.0,
            "should pick clean right-side empty space, got {open:?}"
        );
        assert!(open.is_dark_bg(), "right margin is dark (luma=24): {open:?}");
        assert!(open.clutter < 0.05, "right margin should have near-zero clutter: {open:?}");

        // Now test bright clean left margin with cluttered right side:
        let mut bright = vec![245u8; SIG_W * SIG_H];
        for y in 0..SIG_H {
            for x in 60..SIG_W {
                bright[y * SIG_W + x] = if (x + y) % 2 == 0 { 220 } else { 40 };
            }
        }
        let open_bright = find_open_space(&bright, 260.0, 180.0, None, &[]);
        assert!(
            open_bright.x2 <= 420.0,
            "should pick clean left-side bright margin, got {open_bright:?}"
        );
        assert!(
            !open_bright.is_dark_bg(),
            "left margin is bright (luma=245): {open_bright:?}"
        );
    }

    #[test]
    fn find_open_space_respects_avoid_rects_and_focal_pull() {
        // Uniform clean light gray screen; avoid right half and prefer near top-left.
        let sig = vec![200u8; SIG_W * SIG_H];
        let open = find_open_space(
            &sig,
            240.0,
            140.0,
            Some((180.0, 260.0)),
            &[[480.0, 0.0, 1000.0, 1000.0]],
        );
        assert!(open.x2 <= 500.0, "must stay clear of avoid rect: {open:?}");
        let (cx, cy) = open.center();
        assert!(cx < 400.0 && cy < 480.0, "should stay close to focal point: {open:?}");
        assert!((sample_region_luma(&sig, open.x1, open.y1, open.x2, open.y2) - 200.0).abs() < 1.0);
    }
}
