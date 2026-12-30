use doudive_vision::RawFrame;

/// Recover missing *drawing* bounds only when all the proposed top-left corners
/// agree with separate, similarly sized cards in the same row.
pub(super) fn aligned_card_bounds(
    frame: &RawFrame,
    points: &[(f64, f64)],
) -> Option<Vec<[f64; 4]>> {
    let (w, h, stride) = (
        frame.width as usize,
        frame.height as usize,
        frame.bytes_per_row as usize,
    );
    if !(2..=24).contains(&points.len())
        || w < 160
        || h < 100
        || stride < w * 4
        || frame.bgra.len() < stride.checked_mul(h)?
        || points
            .iter()
            .any(|&(x, y)| !(0.0..=1000.0).contains(&x) || !(0.0..=1000.0).contains(&y))
    {
        return None;
    }
    let mut corners: Vec<_> = points
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            (
                (x * w as f64 / 1000.).round() as usize,
                (y * h as f64 / 1000.).round() as usize,
                i,
            )
        })
        .collect();
    corners.sort_unstable();
    let pitch = corners.windows(2).map(|c| c[1].0 - c[0].0).min()?;
    if pitch < 48.max(w / 16)
        || corners
            .iter()
            .any(|&(_, y, _)| y.abs_diff(corners[0].1) > h / 40)
    {
        return None;
    }

    // A continuous edge must have the same contrast polarity at 8 of 9
    // samples. Check deeper on both sides too, rejecting thin rules and text.
    let depth = (w.min(h) / 300).clamp(3, 10);
    let luma = |x, y| {
        let i: usize = y * stride + x * 4;
        let p = &frame.bgra[i..i + 3];
        (p[0] as i32 + 2 * p[1] as i32 + p[2] as i32) / 4
    };
    let edge = |horizontal, pos, start, end| {
        let mut votes: i32 = 0;
        for i in 1..=9 {
            let along = start + (end - start) * i / 10;
            let at = |p| {
                if horizontal {
                    luma(along, p)
                } else {
                    luma(p, along)
                }
            };
            let jump = at(pos) - at(pos - 1);
            if jump.abs() >= 48 && jump.signum() * (at(pos + depth - 1) - at(pos - depth)) >= 64 {
                votes += jump.signum();
            }
            if votes.abs() < i as i32 - 1 {
                return 0;
            }
        }
        votes.signum()
    };

    let mut bounds = vec![[0.; 4]; points.len()];
    let mut reference = None;
    let mut previous_right = 0;
    for (x, y, index) in corners {
        // Probe only the interior portion of the likely span. Recheck both
        // horizontal edges across the measured width once the sides are known.
        let (a, b) = (x + pitch / 8, x + pitch * 2 / 3);
        if b >= w {
            return None;
        }
        let dx = (w / 50).min(pitch / 8);
        let dy = h / 50;
        let (top, sign) =
            (y.saturating_sub(dy).max(depth)..=(y + dy).min(h - depth)).find_map(|p| {
                let sign = edge(true, p, a, b);
                (sign != 0).then_some((p, sign))
            })?;
        let bottom = (top + (pitch / 6).max(h / 18)..=(top + h / 2).min(h - depth))
            .find(|&p| edge(true, p, a, b) == -sign)?;
        let left = (x.saturating_sub(dx).max(depth)..=(x + dx).min(w - depth))
            .find(|&p| edge(false, p, top, bottom) == sign)?;
        let right = (left + pitch * 2 / 3..=(left + pitch + dx).min(w - depth))
            .find(|&p| edge(false, p, top, bottom) == -sign)?;
        let (rw, rh) = (right - left, bottom - top);
        let (t, width, height) = *reference.get_or_insert((top, rw, rh));
        if left < previous_right + depth
            || t.abs_diff(top) > h / 100
            || width.abs_diff(rw) > width / 10
            || height.abs_diff(rh) > height / 10
            || edge(true, top, left, right) != sign
            || edge(true, bottom, left, right) != -sign
        {
            return None;
        }
        previous_right = right;
        bounds[index] = [
            left as f64 * 1000. / w as f64,
            top as f64 * 1000. / h as f64,
            right as f64 * 1000. / w as f64,
            bottom as f64 * 1000. / h as f64,
        ];
    }
    Some(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(blocks: &[[usize; 4]]) -> RawFrame {
        let mut pixels = vec![240; 4032 * 500];
        for &[x1, y1, x2, y2] in blocks {
            for row in &mut pixels.as_chunks_mut::<4032>().0[y1..y2] {
                row[x1 * 4..x2 * 4].fill(20);
            }
        }
        RawFrame::from_bgra(1, 1000, 500, 4032, Default::default(), pixels)
    }

    const POINTS: &[(f64, f64)] = &[(328., 208.), (90., 194.)];

    #[test]
    fn resolves_in_original_order_with_padding_and_imprecise_corners() {
        let frame = scene(&[[100, 100, 300, 205], [320, 100, 520, 205]]);
        let boxes = aligned_card_bounds(&frame, POINTS).unwrap();
        assert_eq!(boxes, [[320., 200., 520., 410.], [100., 200., 300., 410.]]);
        assert!(aligned_card_bounds(&frame, &POINTS[..1]).is_none());
        assert!(aligned_card_bounds(&frame, &[(100., 200.), (320., 300.)]).is_none());
    }

    #[test]
    fn rejects_blank_text_continuous_banner_and_unequal_cards() {
        for scene in [
            scene(&[]),
            scene(&[[100, 100, 300, 109], [320, 100, 520, 109]]),
            scene(&[[100, 100, 520, 205]]),
            scene(&[[100, 100, 300, 205], [320, 100, 520, 160]]),
        ] {
            assert!(aligned_card_bounds(&scene, POINTS).is_none());
        }
    }
}
