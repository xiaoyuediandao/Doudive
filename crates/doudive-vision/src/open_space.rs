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
    if luma_sig.len() != SIG_W * SIG_H
        || !x1.is_finite()
        || !y1.is_finite()
        || !x2.is_finite()
        || !y2.is_finite()
    {
        return 128.0;
    }
    let gx1 = (((x1.min(x2).clamp(0.0, 1000.0) / 1000.0) * (SIG_W as f64)).floor() as usize)
        .min(SIG_W - 1);
    let gy1 = (((y1.min(y2).clamp(0.0, 1000.0) / 1000.0) * (SIG_H as f64)).floor() as usize)
        .min(SIG_H - 1);
    let gx2 = (((x1.max(x2).clamp(0.0, 1000.0) / 1000.0) * (SIG_W as f64)).ceil() as usize)
        .clamp(gx1 + 1, SIG_W);
    let gy2 = (((y1.max(y2).clamp(0.0, 1000.0) / 1000.0) * (SIG_H as f64)).ceil() as usize)
        .clamp(gy1 + 1, SIG_H);

    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    for y in gy1..gy2 {
        let row = y * SIG_W;
        for x in gx1..gx2 {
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
    find_open_space_with_motion(
        luma_sig,
        None,
        req_w_norm,
        req_h_norm,
        prefer_near,
        avoid_rects,
    )
}

/// Peripheral-first, focal-avoiding open-space search over the `160x100` luma thumbnail plus an
/// optional `160x100` temporal motion energy map (`FrameHub::recent_motion_map`).
///
/// Strongly avoids the central visual focal viewport and live playing video regions so floating
/// platters naturally tuck into unobtrusive edges, corners, or letterbox margins rather than
/// blocking the user's video or primary content. When `prefer_near` is supplied (e.g. an arrow
/// pointing to a key video detail), prefers parking the card on the nearest outer edge so the
/// curved arrow reaches in without the card occluding the subject.
pub fn find_open_space_with_motion(
    luma_sig: &[u8],
    motion_map: Option<&[u8]>,
    req_w_norm: f64,
    req_h_norm: f64,
    prefer_near: Option<(f64, f64)>,
    avoid_rects: &[[f64; 4]],
) -> OpenSpaceRect {
    let w_norm = if req_w_norm.is_finite() {
        req_w_norm.clamp(80.0, 620.0)
    } else {
        240.0
    };
    let h_norm = if req_h_norm.is_finite() {
        req_h_norm.clamp(40.0, 560.0)
    } else {
        120.0
    };

    // Safe viewport inset: clear of macOS menu bar, top pill, & Dock while allowing crisp corners.
    const SAFE_X1: usize = 3; // ~19 / 1000
    const SAFE_X2: usize = SIG_W - 3; // ~981 / 1000
    const SAFE_Y1: usize = 9; // 90 / 1000 (below menu bar / top pill)
    const SAFE_Y2: usize = SIG_H - 5; // 950 / 1000 (above Dock)

    let cw = ((w_norm / 1000.0) * SIG_W as f64)
        .round()
        .clamp(8.0, (SAFE_X2 - SAFE_X1) as f64) as usize;
    let ch = ((h_norm / 1000.0) * SIG_H as f64)
        .round()
        .clamp(4.0, (SAFE_Y2 - SAFE_Y1) as f64) as usize;

    if luma_sig.len() != SIG_W * SIG_H {
        // Fallback when no screen frame is captured yet: clean top-right peripheral corner.
        let x2 = 978.0;
        let x1 = (x2 - w_norm).max(24.0);
        let y1 = 100.0;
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

    // Build 2D summed-area tables (prefix sums) on the stack (zero heap allocations) for local
    // gradient energy, luma, and optional temporal video motion energy in O(SIG_W*SIG_H).
    const STRIDE: usize = SIG_W + 1;
    const SAT_LEN: usize = (SIG_H + 1) * STRIDE;
    let mut edge_sat = [0u32; SAT_LEN];
    let mut luma_sat = [0u32; SAT_LEN];
    let has_motion = motion_map.is_some_and(|m| m.len() == SIG_W * SIG_H);
    let mut motion_sat = [0u32; SAT_LEN];

    for y in 0..SIG_H {
        let row = y * SIG_W;
        let sat_row = (y + 1) * STRIDE;
        let sat_prev = y * STRIDE;
        let mut row_edge = 0u32;
        let mut row_luma = 0u32;
        let mut row_motion = 0u32;
        let prev_row = if y > 0 { (y - 1) * SIG_W } else { 0 };
        for x in 0..SIG_W {
            let p = luma_sig[row + x];
            let dx = if x > 0 {
                p.abs_diff(luma_sig[row + x - 1]) as u32
            } else {
                0
            };
            let dy = if y > 0 {
                p.abs_diff(luma_sig[prev_row + x]) as u32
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
            if has_motion {
                if let Some(m_buf) = motion_map {
                    row_motion += m_buf[row + x] as u32;
                    motion_sat[sat_row + x + 1] = motion_sat[sat_prev + x + 1] + row_motion;
                }
            }
        }
    }

    let rect_sum = |sat: &[u32; SAT_LEN], x1: usize, y1: usize, x2: usize, y2: usize| -> u32 {
        sat[y2 * STRIDE + x2] + sat[y1 * STRIDE + x1]
            - sat[y1 * STRIDE + x2]
            - sat[y2 * STRIDE + x1]
    };

    let inv_area = 1.0f32 / (cw * ch).max(1) as f32;
    let max_x = SAFE_X2.saturating_sub(cw);
    let max_y = SAFE_Y2.saturating_sub(ch);

    let mut best_cost = f32::INFINITY;
    let mut best = OpenSpaceRect {
        x1: 978.0 - w_norm,
        y1: 100.0,
        x2: 978.0,
        y2: 100.0 + h_norm,
        mean_luma: 128.0,
        clutter: 1.0,
    };

    // Default floating pill exclusion near top center so labels/platters never collide with it.
    const PILL_RECT: [f32; 4] = [310.0, 0.0, 690.0, 102.0];
    // Primary visual focal viewport (videos, articles, active workspaces) to keep unobstructed.
    const OUTER_FOCAL: [f32; 4] = [170.0, 155.0, 830.0, 825.0];
    const INNER_FOCAL: [f32; 4] = [250.0, 220.0, 750.0, 760.0];

    let avoid_f32: Vec<[f32; 4]> = avoid_rects
        .iter()
        .map(|r| [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32])
        .collect();
    let cand_w = (cw as f32 / SIG_W as f32) * 1000.0;
    let cand_h = (ch as f32 / SIG_H as f32) * 1000.0;
    let inv_cand_area = 1.0f32 / (cand_w * cand_h).max(1.0);
    let focal_weights = if prefer_near.is_some() {
        (42.0f32, 68.0f32)
    } else {
        (85.0f32, 140.0f32)
    };
    let prefer_f32 = prefer_near.map(|(fx, fy)| (fx as f32, fy as f32));

    // Precompute X coordinates for the 2-step grid.
    let mut x_coords = [(0usize, 0.0f32, 0.0f32, 0.0f32); SIG_W / 2 + 1];
    let mut nx = 0usize;
    let mut gx = SAFE_X1;
    while gx <= max_x {
        let x1 = (gx as f32 / SIG_W as f32) * 1000.0;
        let x2 = ((gx + cw) as f32 / SIG_W as f32) * 1000.0;
        x_coords[nx] = (gx, x1, x2, (x1 + x2) * 0.5);
        nx += 1;
        gx += 2;
    }

    #[inline]
    fn overlap_area(x1: f32, y1: f32, x2: f32, y2: f32, r: &[f32; 4]) -> f32 {
        let ox = x2.min(r[2]) - x1.max(r[0]);
        if ox <= 0.0 {
            return 0.0;
        }
        let oy = y2.min(r[3]) - y1.max(r[1]);
        if oy <= 0.0 {
            0.0
        } else {
            ox * oy
        }
    }

    let mut gy = SAFE_Y1;
    while gy <= max_y {
        let y1 = (gy as f32 / SIG_H as f32) * 1000.0;
        let y2 = ((gy + ch) as f32 / SIG_H as f32) * 1000.0;
        let cy = (y1 + y2) * 0.5;
        let dy_tr = cy - 135.0;
        let dy_br = cy - 880.0;
        let dy_tr2 = dy_tr * dy_tr;
        let dy_br2 = dy_br * dy_br;

        for &(gx, x1, x2, cx) in &x_coords[..nx] {
            let mean_edge = rect_sum(&edge_sat, gx, gy, gx + cw, gy + ch) as f32 * inv_area;
            let mut cost = mean_edge * 2.0;
            if cost >= best_cost {
                continue;
            }

            if has_motion {
                let mean_motion = rect_sum(&motion_sat, gx, gy, gx + cw, gy + ch) as f32 * inv_area;
                cost += mean_motion * 5.5;
                if cost >= best_cost {
                    continue;
                }
            }

            let pill_ov = overlap_area(x1, y1, x2, y2, &PILL_RECT);
            if pill_ov > 0.0 {
                cost += 600.0 + (pill_ov * inv_cand_area) * 2000.0;
                if cost >= best_cost {
                    continue;
                }
            }
            for r in &avoid_f32 {
                let ov = overlap_area(x1, y1, x2, y2, r);
                if ov > 0.0 {
                    cost += 500.0 + (ov * inv_cand_area) * 2400.0;
                    if cost >= best_cost {
                        break;
                    }
                }
            }
            if cost >= best_cost {
                continue;
            }

            let outer_ov = overlap_area(x1, y1, x2, y2, &OUTER_FOCAL) * inv_cand_area;
            let inner_ov = overlap_area(x1, y1, x2, y2, &INNER_FOCAL) * inv_cand_area;
            cost += outer_ov * focal_weights.0 + inner_ov * focal_weights.1;
            if cost >= best_cost {
                continue;
            }

            if let Some((fx, fy)) = prefer_f32 {
                let dx = cx - fx;
                let dy = cy - fy;
                let dist = (dx * dx + dy * dy).sqrt() * 0.001;
                cost += dist * 24.0;
            } else {
                let dx_r = cx - 930.0;
                let dx_l = cx - 70.0;
                let dx_r2 = dx_r * dx_r;
                let dx_l2 = dx_l * dx_l;
                let d_tr = (dx_r2 + dy_tr2).sqrt() * 0.001;
                let d_br = (dx_r2 + dy_br2).sqrt() * 0.001 + 0.04;
                let d_tl = (dx_l2 + dy_tr2).sqrt() * 0.001 + 0.09;
                let d_bl = (dx_l2 + dy_br2).sqrt() * 0.001 + 0.11;
                cost += d_tr.min(d_br).min(d_tl).min(d_bl) * 18.0;
            }

            if cost < best_cost {
                best_cost = cost;
                let mean_luma = rect_sum(&luma_sat, gx, gy, gx + cw, gy + ch) as f32 * inv_area;
                let clutter = (mean_edge / 42.0).clamp(0.0, 1.0);
                best = OpenSpaceRect {
                    x1: x1 as f64,
                    y1: y1 as f64,
                    x2: x2 as f64,
                    y2: y2 as f64,
                    mean_luma,
                    clutter,
                };
            }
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
        assert!(
            open.is_dark_bg(),
            "right margin is dark (luma=24): {open:?}"
        );
        assert!(
            open.clutter < 0.05,
            "right margin should have near-zero clutter: {open:?}"
        );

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
        assert!(
            cx < 400.0 && cy < 480.0,
            "should stay close to focal point: {open:?}"
        );
        assert!((sample_region_luma(&sig, open.x1, open.y1, open.x2, open.y2) - 200.0).abs() < 1.0);
    }

    #[test]
    fn find_open_space_avoids_center_video_and_motion_regions() {
        // Simulate watching a YouTube video: flat white content inside the center video
        // (e.g. a Gmail demo inside the video), dark static letterbox on left/corners,
        // and active video motion across x=[14..146], y=[16..86].
        let mut sig = vec![245u8; SIG_W * SIG_H];
        // Dark static left letterbox & bottom bar
        for y in 0..SIG_H {
            for x in 0..24 {
                sig[y * SIG_W + x] = 8;
            }
        }
        let mut motion = vec![0u8; SIG_W * SIG_H];
        for y in 16..86 {
            for x in 24..148 {
                motion[y * SIG_W + x] = 120;
            }
        }
        // Even WITHOUT motion (paused video), center-focal penalty keeps card out of dead center!
        let open_paused = find_open_space_with_motion(&sig, None, 210.0, 120.0, None, &[]);
        let (pcx, pcy) = open_paused.center();
        let in_dead_center = pcx > 280.0 && pcx < 720.0 && pcy > 240.0 && pcy < 740.0;
        assert!(
            !in_dead_center,
            "paused video card must tuck into peripheral edge/corner, got {open_paused:?}"
        );

        // WITH live video motion, card strongly dodges the playing video box!
        let open_playing =
            find_open_space_with_motion(&sig, Some(&motion), 210.0, 120.0, None, &[]);
        let (mcx, mcy) = open_playing.center();
        assert!(
            mcx < 260.0 || mcx > 760.0 || mcy < 180.0 || mcy > 840.0,
            "live video card must dodge moving video rectangle, got {open_playing:?}"
        );
    }

    #[test]
    fn sample_region_luma_never_panics_on_edge_or_non_finite_coords() {
        let sig = vec![210u8; SIG_W * SIG_H];
        // Exact crash repro from 20:02:12 SIGABRT: x1/y1 >= 1000.0 produced gx1=160 -> clamp(161, 160)!
        assert!((sample_region_luma(&sig, 1000.0, 1000.0, 1000.0, 1000.0) - 210.0).abs() < 1.0);
        assert!((sample_region_luma(&sig, 1250.0, 999.9, 1500.0, 1100.0) - 210.0).abs() < 1.0);
        assert!((sample_region_luma(&sig, -100.0, -50.0, -10.0, 0.0) - 210.0).abs() < 1.0);
        assert!((sample_region_luma(&sig, 800.0, 600.0, 200.0, 100.0) - 210.0).abs() < 1.0);
        assert_eq!(
            sample_region_luma(&sig, f64::NAN, 100.0, 200.0, 300.0),
            128.0
        );
        assert_eq!(
            sample_region_luma(&sig, 0.0, f64::INFINITY, 200.0, 300.0),
            128.0
        );
        assert_eq!(
            sample_region_luma(&sig, 0.0, 0.0, f64::NEG_INFINITY, 300.0),
            128.0
        );
        // Non-finite dimensions in find_open_space_with_motion must also stay safe.
        let rect = find_open_space_with_motion(&sig, None, f64::NAN, f64::INFINITY, None, &[]);
        assert!(rect.x1.is_finite() && rect.x2 > rect.x1 && rect.y2 > rect.y1);
    }
}
