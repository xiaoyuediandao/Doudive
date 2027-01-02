//! Read-only evidence for screen marks. Never create handles, input coordinates
//! or follow-up click authority from a recognition result.
use doudive_bridge::{self as bridge, ScreenLine};
use doudive_vision::RawFrame;

/// Extract a literal visible name only from a narrow, single-location question.
/// More complex references (relative positions, several labels) need the planner.
pub(crate) fn location_name(question: &str) -> Option<&str> {
    let mut q = question
        .trim()
        .trim_end_matches(['。', '？', '?', '!', '！', '.', '呀', '呢', '啊'])
        .trim();
    if let Some((_, name, rest)) = super::intent::quoted(q) {
        return super::intent::quoted(rest)
            .is_none()
            .then_some(name.trim())
            .filter(|s| eligible(s));
    }
    // Keep a literal label intact when a spoken follow-up only specifies
    // the presentation ("...在哪，指一下", "...在哪，不用解释").
    if let Some((first, tail)) = q.split_once(['，', ',', '？', '?', '。']) {
        let modifier = |t: &str| {
            [
                "不用解释",
                "不要解释",
                "无需解释",
                "不用说明",
                "别解释",
                "指一下",
                "指给我看",
                "用箭头",
                "给个箭头",
                "只用箭头",
                "一个箭头就行",
                "不要卡片",
                "不要点",
                "别点",
                "别操作",
            ]
            .contains(&t.trim())
        };
        if modifier(tail) {
            q = first.trim();
        } else if modifier(first) {
            q = tail.trim();
        }
    }
    let initial = q;
    for prefix in [
        "麻烦",
        "请问",
        "请你",
        "请",
        "你",
        "帮我",
        "看看",
        "告诉我",
        "给",
        "用箭头",
        "用圆圈",
        "用方框",
        "指给我看",
        "指一下",
        "指出",
        "指向",
        "圈出",
        "框出",
        "标出",
        "把",
        "屏幕上的",
        "页面上的",
        "这个",
    ] {
        if let Some(rest) = q.strip_prefix(prefix) {
            q = rest.trim_start();
        }
    }
    let named = [
        "在哪个位置",
        "在哪里",
        "在哪儿",
        "在哪边",
        "在哪",
        "的位置",
        "圈起来",
        "框起来",
        "画个圈",
        "画个框",
        "圈出来",
        "框出来",
        "圈一下",
        "框一下",
        "指一下",
    ]
    .into_iter()
    .find_map(|suffix| q.strip_suffix(suffix))
    .or_else(|| {
        [
            "where is ",
            "where's ",
            "point to ",
            "circle ",
            "show me where ",
        ]
        .into_iter()
        .find_map(|s| {
            q.get(..s.len())
                .filter(|lead| lead.eq_ignore_ascii_case(s))
                .map(|_| &q[s.len()..])
        })
    })
    .or_else(|| (q != initial).then_some(q))?;
    let name = named.trim().trim_matches(['*', '`']).trim();
    eligible(name).then_some(name)
}

pub(crate) fn eligible(name: &str) -> bool {
    (2..=48).contains(&name.chars().count())
        && !name.contains([
            '，', '。', '、', '？', '?', '！', '\n', '\r', '\t', '「', '」',
        ])
        && !name.chars().any(char::is_control)
}

/// A miss leaves other evidence usable. A duplicate is positive evidence
/// of ambiguity, so the caller must not fall back to an arbitrary point.
#[derive(Debug, PartialEq)]
pub(crate) enum TextMatch {
    Missing,
    Ambiguous,
    Unique([f64; 4]),
}

pub(crate) fn exact_line(lines: &[ScreenLine], name: &str, hint: Option<(f64, f64)>) -> TextMatch {
    if !eligible(name) {
        return TextMatch::Missing;
    }
    let threshold = if name.is_ascii() && name.len() >= 4 {
        0.5
    } else {
        0.8
    };
    let mut hits = lines
        .iter()
        .filter(|l| l.text.trim().eq_ignore_ascii_case(name));
    let Some(first) = hits.next() else {
        return TextMatch::Missing;
    };
    let selected = if let Some(second) = hits.next() {
        let Some((x, y)) = hint else {
            return TextMatch::Ambiguous;
        };
        let mut local = [first, second].into_iter().chain(hits).filter(|l| {
            let [a, b, r, d] = l.bounds.map(f64::from);
            (a..=r).contains(&x) && (b..=d).contains(&y)
        });
        match (local.next(), local.next()) {
            (Some(line), None) if line.confidence >= threshold => line,
            _ => return TextMatch::Ambiguous,
        }
    } else {
        first
    };
    if selected.confidence >= threshold {
        TextMatch::Unique(selected.bounds.map(f64::from))
    } else {
        TextMatch::Missing
    }
}

// Only refine an already unique OCR hit. A border that contains ink, a busy
// background, an implausibly small foreground or invalid data keeps the whole
// Vision rectangle. The result is display-only and never expands the hit.
fn ink_bounds(frame: &RawFrame, bounds: [f64; 4]) -> Option<[f64; 4]> {
    let [l, t, r, b] = bounds;
    let (w, h, stride) = (
        frame.width as usize,
        frame.height as usize,
        frame.bytes_per_row as usize,
    );
    if !bounds.iter().all(|n| (0.0..=1000.).contains(n))
        || stride < w.checked_mul(4)?
        || frame.bgra.len() < stride.checked_mul(h)?
    {
        return None;
    }
    let px = |n: f64, s: usize| (n * s as f64 / 1000.).round() as usize;
    let (x0, x1, y0, y1) = (px(l, w), px(r, w), px(t, h), px(b, h));
    let (width, height) = (x1.checked_sub(x0)?, y1.checked_sub(y0)?);
    if !(10..=1024).contains(&width) || !(10..=160).contains(&height) {
        return None;
    }
    let first = y0 * stride + x0 * 4;
    let bg = &frame.bgra[first..first + 3];
    let (mut left, mut top, mut right, mut bottom) = (x1, y1, x0, y0);
    for y in y0..y1 {
        let row = &frame.bgra[y * stride + x0 * 4..y * stride + x1 * 4];
        for (x, p) in (x0..x1).zip(row.as_chunks::<4>().0) {
            let delta = bg[0]
                .abs_diff(p[0])
                .max(bg[1].abs_diff(p[1]))
                .max(bg[2].abs_diff(p[2]));
            if (y == y0 || y + 1 == y1 || x == x0 || x + 1 == x1) && delta > 12 {
                return None;
            }
            if delta >= 48 {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    if right.checked_sub(left)? * 2 < width || bottom.checked_sub(top)? * 2 < height {
        return None;
    }
    let norm = |p: usize, s: usize| 1000. * p as f64 / s as f64;
    Some([
        l.max(norm(left - 1, w)),
        t.max(norm(top - 1, h)),
        r.min(norm(right + 1, w)),
        b.min(norm(bottom + 1, h)),
    ])
}

pub(crate) fn printed_line(
    frame: &RawFrame,
    lines: &[ScreenLine],
    name: &str,
    hint: Option<(f64, f64)>,
) -> TextMatch {
    match exact_line(lines, name, hint) {
        TextMatch::Unique(rect) => TextMatch::Unique(ink_bounds(frame, rect).unwrap_or(rect)),
        other => other,
    }
}

/// Multi-target variant (e.g. circling all "模型上新" badges on a page): tries exact matching
/// first, then picks the closest matching OCR box within 120 norm units of the model's `(x, y)`
/// hint instead of failing the whole batch with `Ambiguous`.
pub(crate) fn printed_line_multi(
    frame: &RawFrame,
    lines: &[ScreenLine],
    name: &str,
    hint: Option<(f64, f64)>,
) -> TextMatch {
    match exact_line(lines, name, hint) {
        TextMatch::Unique(rect) => {
            return TextMatch::Unique(ink_bounds(frame, rect).unwrap_or(rect))
        }
        TextMatch::Missing => return TextMatch::Missing,
        TextMatch::Ambiguous => {}
    }
    let Some((x, y)) = hint else {
        return TextMatch::Missing;
    };
    let threshold = if name.is_ascii() && name.len() >= 4 {
        0.5
    } else {
        0.8
    };
    let mut best: Option<(f64, [f64; 4])> = None;
    for l in lines {
        if l.confidence < threshold || !l.text.trim().eq_ignore_ascii_case(name) {
            continue;
        }
        let [a, b, r, d] = l.bounds.map(f64::from);
        let dx = if x < a {
            a - x
        } else if x > r {
            x - r
        } else {
            0.0
        };
        let dy = if y < b {
            b - y
        } else if y > d {
            y - d
        } else {
            0.0
        };
        let dist = dx.hypot(dy);
        if dist <= 120.0 && best.is_none_or(|(best_d, _)| dist < best_d) {
            best = Some((dist, [a, b, r, d]));
        }
    }
    match best {
        Some((_, rect)) => TextMatch::Unique(ink_bounds(frame, rect).unwrap_or(rect)),
        None => TextMatch::Missing,
    }
}

// The accurate multilingual Vision path can take more than 270 ms to start.
// Return on the first result. This never extends the enclosing task deadline.
pub(crate) fn recognition_budget(latin_only: bool) -> std::time::Duration {
    std::time::Duration::from_millis(if latin_only { 270 } else { 750 })
}

pub(crate) fn printed(
    frame: &RawFrame,
    clip: [i32; 4],
    name: &str,
    hint: Option<(f64, f64)>,
) -> Option<[f64; 4]> {
    if !eligible(name) {
        return None;
    }
    let lines = bridge::marker_text(frame, clip, name.is_ascii())?;
    match printed_line(frame, &lines, name, hint) {
        TextMatch::Unique(bounds) => Some(bounds),
        _ => None,
    }
}

// A small icon can disappear while the global thumbnail barely changes.
// For a visual-only answer, compare a bounded sample of the indicated
// area. Skip tiny colour changes from antialiasing and animated carets.
pub(crate) fn same_region(first: &RawFrame, now: &RawFrame, rect: [f64; 4]) -> bool {
    if first.seq == now.seq {
        return true;
    }
    if first.width != now.width || first.height != now.height {
        return false;
    }
    let px = |n: f64, extent: u32| (n.clamp(0., 1000.) * extent as f64 / 1000.) as usize;
    let [l, t, r, b] = rect;
    let (l, r) = (px(l, first.width), px(r, first.width));
    let (t, b) = (px(t, first.height), px(b, first.height));
    if r <= l || b <= t {
        return false;
    }
    let mut changed = 0;
    let mut count = 0;
    for y in (t..b).step_by((b - t).div_ceil(32)) {
        for x in (l..r).step_by((r - l).div_ceil(32)) {
            let offset = |f: &RawFrame| y * f.bytes_per_row as usize + 4 * x;
            let (a, z) = (offset(first), offset(now));
            let (Some(before), Some(after)) = (first.bgra.get(a..a + 3), now.bgra.get(z..z + 3))
            else {
                return false;
            };
            changed += usize::from((0..3).any(|c| before[c].abs_diff(after[c]) >= 50));
            count += 1;
        }
    }
    changed * 10 < count
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visual_trim_needs_a_flat_border_and_a_single_confident_line() {
        use doudive_vision::DisplayGeometry;
        let make = |dark: bool, edge: bool| {
            let mut pixels = vec![if dark { 0 } else { 255 }; 424 * 80];
            for y in 16..34 {
                for x in (if edge { 10 } else { 17 })..64 {
                    let p = y * 424 + x * 4;
                    pixels[p..p + 3].fill(if dark { 255 } else { 0 });
                }
            }
            RawFrame::from_bgra(1, 100, 80, 424, DisplayGeometry::default(), pixels)
        };
        let line = ScreenLine {
            text: "文稿".into(),
            bounds: [100, 125, 700, 500],
            confidence: 0.9,
        };
        let rect = line.bounds.map(f64::from);
        for dark in [true, false] {
            let frame = make(dark, false);
            assert_eq!(
                printed_line(&frame, std::slice::from_ref(&line), "文稿", None),
                TextMatch::Unique([160., 187.5, 650., 437.5])
            );
            assert_eq!(
                printed_line(&frame, &[line.clone(), line.clone()], "文稿", None),
                TextMatch::Ambiguous
            );
            assert_eq!(
                printed_line(
                    &frame,
                    &[ScreenLine {
                        confidence: 0.25,
                        ..line.clone()
                    }],
                    "文稿",
                    None
                ),
                TextMatch::Missing
            );
            assert_eq!(ink_bounds(&make(dark, true), rect), None);
            assert_eq!(ink_bounds(&frame, [0., 0., 10., 10.]), None);
            let mut bad = frame;
            bad.bgra = std::sync::Arc::new(Vec::new());
            assert_eq!(ink_bounds(&bad, rect), None);
        }
    }

    #[test]
    fn literal_names_are_not_instructions() {
        for q in [
            "Evolving在哪",
            "**Evolving** 在哪？",
            "请问 Evolving 在哪里呀",
            "Where is Evolving?",
            "指一下「Evolving」",
            "Evolving 在哪，不用解释。",
            "请帮我看看 Evolving 在哪，指一下",
        ] {
            assert_eq!(location_name(q), Some("Evolving"), "{q}");
        }
        assert_eq!(location_name("圈出「保存」和「退出」"), None);
        assert_eq!(location_name("讲讲这几个模型"), None);
        assert_eq!(location_name("请帮我输入「保存」和「退出」"), None);
    }

    #[test]
    fn exact_target_beats_longer_labels_and_duplicate_needs_a_hit() {
        let line = |name: &str, x| ScreenLine {
            text: name.into(),
            bounds: [x, 120, x + 80, 170],
            confidence: 0.5,
        };
        let mut lines = vec![
            line("Doubao-Seed-Evolving", 150),
            line("Evolving", 500),
            line("Evolving 模型位置", 350),
        ];
        assert_eq!(
            exact_line(&lines, "evolving", None),
            TextMatch::Unique([500., 120., 580., 170.])
        );
        lines.push(line("Evolving", 250));
        assert_eq!(exact_line(&lines, "Evolving", None), TextMatch::Ambiguous);
        assert_eq!(exact_line(&lines, "Different", None), TextMatch::Missing);
        assert_eq!(
            exact_line(&lines, "Evolving", Some((152., 135.))),
            TextMatch::Ambiguous
        );
        assert_eq!(
            exact_line(&lines, "Evolving", Some((272., 135.))),
            TextMatch::Unique([250., 120., 330., 170.])
        );
    }

    #[test]
    fn multi_target_disambiguates_duplicate_badges_by_nearest_hint() {
        use doudive_vision::DisplayGeometry;
        let frame = RawFrame::from_bgra(
            1,
            100,
            80,
            400,
            DisplayGeometry::default(),
            vec![255; 400 * 80],
        );
        let badge = |x: i32, y: i32| ScreenLine {
            text: "模型上新".into(),
            bounds: [x, y, x + 60, y + 24],
            confidence: 0.95,
        };
        let lines = vec![badge(310, 620), badge(780, 500), badge(780, 840)];
        // Slightly outside box edge still snaps cleanly to the nearest matching badge.
        assert_eq!(
            printed_line_multi(&frame, &lines, "模型上新", Some((300., 630.))),
            TextMatch::Unique([310., 620., 370., 644.])
        );
        assert_eq!(
            printed_line_multi(&frame, &lines, "模型上新", Some((800., 855.))),
            TextMatch::Unique([780., 840., 840., 864.])
        );
        // Far away hint falls back to Missing (preserve model coordinates) instead of Ambiguous error.
        assert_eq!(
            printed_line_multi(&frame, &lines, "模型上新", Some((50., 50.))),
            TextMatch::Missing
        );
    }
}
