//! Optional second read of a short, low-confidence packaging suffix. Use
//! only other readings of the same pixels. Never infer a unit from the
//! search term, dictionary alone, another listing or the price.
use doudive_bridge::ScreenLine;
use doudive_vision::{DisplayGeometry, RawFrame};

const UNITS: &str = "箱盒袋瓶罐桶件包支套条片板听组个卷双捆提枚只斤克杯升磅";
const CELL: usize = 132;
const WIDTH: usize = 1024;
const VIEWS: [(f64, f64, f64); 3] = [
    (1.15, 2.2, 130.), // wider, higher contrast
    (0.70, 2.0, 100.), // condensed, lighter strokes
    (0.70, 1.0, 130.), // condensed, original luminance
];

fn uncertain(line: &ScreenLine) -> Option<usize> {
    let text = &line.text;
    if line.confidence > 0.5
        || !(2..=10).contains(&text.chars().count())
        || text.starts_with("已售")
        || !text
            .chars()
            .all(|c| c.is_ascii_digit() || ('一'..='鿿').contains(&c))
    {
        return None;
    }
    let bare = text.strip_suffix('装').unwrap_or(text);
    let (pos, ch) = bare.char_indices().next_back()?;
    let before = &bare[..pos];
    if !('一'..='鿿').contains(&ch)
        || UNITS.contains(ch)
        || "零一二三四五六七八九十百千万亿两半".contains(ch)
    {
        return None;
    }
    (before.ends_with('整')
        || (text.ends_with('装')
            && before.contains(|c: char| c.is_ascii_digit())
            && before.ends_with(|c: char| c.is_ascii_digit() || UNITS.contains(c))))
    .then_some(pos)
}

fn agree<'a>(original: &str, pos: usize, reads: &'a [Option<ScreenLine>]) -> Option<&'a str> {
    let candidate = reads.iter().flatten().find(|r| r.confidence >= 0.9)?;
    let text = candidate.text.as_str();
    let end = pos + original.get(pos..)?.chars().next()?.len_utf8();
    let ch = text.get(pos..end)?.chars().next()?;
    if !(UNITS.contains(ch)
        && text.get(..pos) == original.get(..pos)
        && text.get(end..) == original.get(end..))
    {
        return None;
    }
    let votes = reads
        .iter()
        .flatten()
        .filter(|r| r.text == text && r.confidence >= 0.5)
        .count();
    (votes >= 2).then_some(text)
}

pub(super) fn review(frame: &RawFrame, bounds: [i32; 4], lines: &mut [ScreenLine]) {
    let px = |n: i32, full: u32| ((n.clamp(0, 1000) as usize * full as usize) + 500) / 1000;
    let rect = |[l, t, r, b]: [i32; 4]| {
        [
            px(l, frame.width),
            px(t, frame.height),
            px(r, frame.width),
            px(b, frame.height),
        ]
    };
    let [left, top, right, bottom] = rect(bounds);
    let stride = frame.bytes_per_row as usize;
    if stride < frame.width as usize * 4 || frame.bgra.len() < stride * frame.height as usize {
        return;
    }
    let chips: Vec<_> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let pos = uncertain(line)?;
            let [l, t, r, b] = rect(line.bounds);
            let l = l.saturating_sub(8).max(left);
            let t = t.saturating_sub(1).max(top);
            let w = (r + 8).min(right).checked_sub(l)?;
            let h = (b + 1).min(bottom).checked_sub(t)?;
            ((16..=360).contains(&w) && (12..=90).contains(&h)).then_some((i, pos, l, t, w, h))
        })
        .take(8)
        .collect();
    if chips.is_empty() {
        return;
    }
    // One small in-memory recognition pass for all selected lines. White
    // spacing gives each reading a unique row independent of OCR order.
    // Keep the background extent stable as the number of chips changes.
    // On a tight crop Vision changes scale and loses dense strokes.
    let count = (chips.len() * VIEWS.len()).max(16);
    let height = CELL * count;
    let mut pixels = vec![255u8; 4 * WIDTH * height];
    for (i, &(_, _, l, t, w, h)) in chips.iter().enumerate() {
        for (v, (sx, gain, center)) in VIEWS.into_iter().enumerate() {
            let start = (i * VIEWS.len() + v) * CELL + (CELL - h) / 2;
            for y in 0..h {
                let row = (t + y) * stride + 4 * l;
                let source = &frame.bgra[row..row + w * 4];
                for x in 0..(w as f64 * sx) as usize {
                    let rx = (x as f64 / sx).min((w - 1) as f64);
                    let a = rx as usize;
                    let b = (a + 1).min(w - 1);
                    let sample = |i: usize| f64::from(source[4 * i + 1]);
                    let value = sample(a) * (1. - rx.fract()) + sample(b) * rx.fract();
                    let at = 4 * ((start + y) * WIDTH + 20 + x);
                    pixels[at..at + 3].fill(((value - center) * gain + 130.).clamp(0., 255.) as u8);
                }
            }
        }
    }
    let atlas = RawFrame::from_bgra(
        1,
        WIDTH as u32,
        height as u32,
        (WIDTH * 4) as u32,
        DisplayGeometry::default(),
        pixels,
    );
    let Some(reread) = doudive_bridge::product_text(&atlas, [0, 0, 1000, 1000]) else {
        return;
    };
    let mut reads: Vec<Option<ScreenLine>> = vec![None; count];
    for r in reread {
        let index = (r.bounds[1] + r.bounds[3]) as usize * count / 2000;
        if let Some(slot) = reads.get_mut(index) {
            if slot.is_none() {
                *slot = Some(r);
            } else {
                // A split or ambiguous result gets no vote.
                *slot = Some(ScreenLine {
                    text: String::new(),
                    confidence: 0.,
                    bounds: [0; 4],
                });
            }
        }
    }
    for (chip, r) in chips.iter().zip(reads.as_chunks::<{ VIEWS.len() }>().0) {
        let line = &mut lines[chip.0];
        if let Some(text) = agree(&line.text, chip.1, r) {
            line.text = text.to_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn label(text: &str, confidence: f32) -> ScreenLine {
        ScreenLine {
            text: text.into(),
            confidence,
            bounds: [0, 0, 100, 30],
        }
    }

    #[test]
    fn protected_numbers_and_clear_units_are_never_candidates() {
        for s in [
            "整箱",
            "礼盒装",
            "2袋装",
            "瓶装",
            "12听装",
            "整十",
            "整2",
            "2013年",
            "¥34.50",
            "已售2万+",
            "双瓶装",
            "换新装",
            "杯装",
        ] {
            assert!(uncertain(&label(s, 0.3)).is_none(), "{s}");
        }
        assert!(uncertain(&label("2稽装", 1.)).is_none());
    }

    #[test]
    fn rereading_requires_consensus_and_can_change_exactly_one_unit() {
        let raw = "2025年整籍";
        let pos = uncertain(&label(raw, 0.3)).unwrap();
        let read = |s: &str, c: f32| Some(label(s, c));
        let strong = read("2025年整箱", 1.);
        let weak = read("2025年整箱", 0.5);
        assert_eq!(
            agree(raw, pos, &[strong.clone(), weak.clone(), None]),
            Some("2025年整箱")
        );
        assert!(agree(raw, pos, &[strong.clone(), None, None]).is_none());
        assert!(agree(raw, pos, &[weak.clone(), weak, None]).is_none());
        assert!(agree(raw, pos, &[strong, read("2025年整盒", 1.), None]).is_none());
        for changed in [
            "2023年整箱",
            "2025年整箱装",
            "2025年整齐",
            "2025年整",
            "2025年整3",
        ] {
            assert!(
                agree(raw, pos, &[read(changed, 1.), read(changed, 1.), None]).is_none(),
                "{changed}"
            );
        }
        let raw = "12瓶捎装";
        let pos = uncertain(&label(raw, 0.3)).unwrap();
        assert_eq!(
            agree(
                raw,
                pos,
                &[read("12瓶盒装", 1.), read("12瓶盒装", 1.), None]
            ),
            Some("12瓶盒装")
        );
        assert!(agree(
            raw,
            pos,
            &[read("18瓶盒装", 1.), read("18瓶盒装", 1.), None]
        )
        .is_none());
    }
}
