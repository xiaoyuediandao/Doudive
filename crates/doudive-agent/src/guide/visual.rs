//! Fast read-only cues in canvases and other surfaces without AX labels.
//! A visual result is never a control handle or a click target.
use super::*;

fn bounds(frame: &RawFrame, view: &AxSnapshot, focused: Option<[i32; 4]>) -> Option<[i32; 4]> {
    if let Some(web) = &view.web {
        return (!web.in_dialog).then_some(web.bounds);
    }
    // A floating window is not necessarily on CGWindow layer zero. Use
    // the bounds from the very same AX window that is rechecked before
    // rendering. Never substitute a normal window behind it.
    if let Some([l, t, r, b]) = focused {
        let (l, t, r, b) = (l.max(0), t.max(0), r.min(1000), b.min(1000));
        return (l < r && t < b).then_some([l, t, r, b]);
    }
    let (x, y, w, h) = bridge::frontmost_window_rect()?;
    let (l, t) = frame.geometry.logical_to_norm(x, y);
    let (r, b) = frame.geometry.logical_to_norm(x + w, y + h);
    Some([l, t, r, b].map(|x| x.round().clamp(0., 1000.) as i32))
}

fn printed(question: &str, frame: &RawFrame, clip: [i32; 4]) -> Option<Target> {
    let input = instruction(question);
    let word = crate::presentation::target::location_name(&input)?;
    if clip_label(word) != word {
        return None;
    }
    let rect = crate::presentation::target::printed(frame, clip, word, None)?;
    Some(Target {
        id: None,
        rect,
        tip: quoted_tip(question).unwrap_or_else(|| word.to_owned()),
    })
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Square,
    Rect,
    Circle,
}

fn object(query: &str) -> Option<(i32, Shape, &str)> {
    let mut s = query
        .trim()
        .trim_end_matches(['。', '？', '?', '!', '！'])
        .trim();
    for lead in [
        "麻烦",
        "请你",
        "请",
        "你",
        "帮我",
        "给我",
        "在屏幕上",
        "用箭头",
        "用方框",
        "用红圈",
        "把",
        "标注一下",
        "标出来",
        "标出",
        "指出",
        "指一下",
        "标一下",
        "圈出",
        "画出",
        "一下",
        "屏幕上的",
        "这个",
        "那个",
    ] {
        if let Some(next) = s.strip_prefix(lead) {
            s = next.trim_start();
        }
    }
    for end in [
        "标出来",
        "圈出来",
        "在哪里",
        "在哪儿",
        "在哪",
        "的位置",
        "位置",
        "的地方",
    ] {
        if let Some(next) = s.strip_suffix(end) {
            s = next.trim_end();
        }
    }
    let (color, hue) = [
        ("红", 0),
        ("橙", 30),
        ("黄", 60),
        ("绿", 120),
        ("青", 180),
        ("蓝", 220),
        ("紫", 273),
        ("粉", 325),
    ]
    .into_iter()
    .find(|(word, _)| s.starts_with(word))?;
    let name = s
        .strip_prefix(color)?
        .trim_start_matches('色')
        .trim_start_matches('的');
    let shape = match name {
        "方形" | "方块" | "正方形" => Shape::Square,
        "矩形" | "长方形" | "色块" => Shape::Rect,
        "圆" | "圆形" | "圆点" | "圆圈" | "圆块" => Shape::Circle,
        _ => return None,
    };
    Some((hue, shape, s))
}

fn matches_color(pixel: &[u8], hue: i32) -> bool {
    let (b, g, r) = (pixel[0] as i32, pixel[1] as i32, pixel[2] as i32);
    let high = r.max(b).max(g);
    let delta = high - r.min(b).min(g);
    if high < 94 || delta < 70 || delta * 10 < high * 4 {
        return false;
    }
    let angle = if high == r {
        60 * (g - b) / delta
    } else if high == g {
        120 + 60 * (b - r) / delta
    } else {
        240 + 60 * (r - g) / delta
    };
    let distance = (angle - hue).rem_euclid(360);
    distance.min(360 - distance)
        <= if matches!(hue, 30 | 60 | 0 | 325) {
            13
        } else {
            24
        }
}

// Work in a modest pixel grid with a zero border. Reject cropped, tiny,
// non-solid or duplicate components instead of picking the largest blob.
fn locate_color(
    frame: &RawFrame,
    [l, t, r, b]: [i32; 4],
    hue: i32,
    shape: Shape,
) -> Option<[f64; 4]> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let stride = frame.bytes_per_row as usize;
    if w < 24
        || h < 24
        || w > 32768
        || h > 32768
        || stride < 4 * w
        || frame.bgra.len() < h * stride
        || l >= r
        || t >= b
        || l < 0
        || t < 0
        || r > 1000
        || b > 1000
    {
        return None;
    }
    let (x0, y0, x1, y1) = (
        l as usize * w / 1000,
        t as usize * h / 1000,
        r as usize * w / 1000,
        b as usize * h / 1000,
    );
    let step = w.max(h).div_ceil(800);
    let width = (x1 - x0).div_ceil(step) + 2;
    let height = (y1 - y0).div_ceil(step) + 2;
    let mut mask = vec![false; width * height];
    for (j, y) in (y0..y1).step_by(step).enumerate() {
        let row = &frame.bgra[y * stride..][x0 * 4..x1 * 4];
        for (i, p) in row.as_chunks::<4>().0.iter().step_by(step).enumerate() {
            mask[(j + 1) * width + i + 1] = matches_color(p, hue);
        }
    }
    let mut found = None;
    let mut stack = Vec::new();
    for index in width..mask.len() - width {
        if !std::mem::take(&mut mask[index]) {
            continue;
        }
        stack.push(index);
        let (mut left, mut top, mut right, mut bottom, mut count) = (width, height, 0, 0, 0usize);
        while let Some(p) = stack.pop() {
            let (x, y) = (p % width, p / width);
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
            count += 1;
            for n in [p - 1, p + 1, p - width, p + width] {
                if std::mem::take(&mut mask[n]) {
                    stack.push(n);
                }
            }
        }
        let (dx, dy) = (right + 1 - left, bottom + 1 - top);
        let fill = count as f64 / (dx * dy) as f64;
        let even = dx.abs_diff(dy) * 10 <= dx.max(dy);
        if dx.min(dy) < 10
            || dx.min(dy) * step < 16
            || left == 1
            || top == 1
            || right + 2 == width
            || bottom + 2 == height
        {
            continue;
        }
        let good = match shape {
            Shape::Square => even && fill >= 0.94,
            Shape::Rect => fill >= 0.94,
            Shape::Circle => {
                even && (0.73..0.84).contains(&fill) && {
                    // Require a disk, not a plus sign or an outlined square.
                    let mut errors = 0;
                    for y in 0..dy {
                        for x in 0..dx {
                            let radius =
                                |v: usize, d: usize| ((2 * v + 1) as f64 / d as f64 - 1.).powi(2);
                            let d = radius(x, dx) + radius(y, dy);
                            if (0.84..=1.18).contains(&d) {
                                continue;
                            }
                            let at = (y0 + (top - 1 + y) * step) * stride
                                + (x0 + (left - 1 + x) * step) * 4;
                            if matches_color(&frame.bgra[at..at + 4], hue) != (d < 1.) {
                                errors += 1;
                            }
                        }
                    }
                    errors * 100 < 3 * dx * dy
                }
            }
        };
        if good {
            if found.is_some() {
                return None;
            }
            let nx = |x: usize| 1000. * (x0 + x * step) as f64 / w as f64;
            let ny = |y: usize| 1000. * (y0 + y * step) as f64 / h as f64;
            found = Some([nx(left - 1), ny(top - 1), nx(right), ny(bottom)]);
        }
    }
    found
}

pub(super) async fn probe(
    query: String,
    frame: Arc<RawFrame>,
    view: AxSnapshot,
    clip: Option<[i32; 4]>,
) -> Option<Target> {
    let latin =
        crate::presentation::target::location_name(&instruction(&query)).is_none_or(str::is_ascii);
    tokio::time::timeout(
        crate::presentation::target::recognition_budget(latin),
        tokio::task::spawn_blocking(move || mark(&query, &frame, &view, clip)),
    )
    .await
    .ok()?
    .ok()?
}

fn mark(
    question: &str,
    frame: &RawFrame,
    view: &AxSnapshot,
    focused: Option<[i32; 4]>,
) -> Option<Target> {
    if view.web.as_ref().is_some_and(|p| p.in_dialog)
        || view.elements.iter().any(|e| e.value == "[secure]")
        || has(
            question,
            &[
                "不要", "不是", "别", "再点", "并且", "然后", "同时", "旁边", "上面", "下面",
            ],
        )
    {
        return None;
    }
    let clip = bounds(frame, view, focused)?;
    let target = if let Some((hue, shape, name)) = object(&instruction(question)) {
        Target {
            id: None,
            rect: locate_color(frame, clip, hue, shape)?,
            tip: quoted_tip(question).unwrap_or_else(|| name.to_owned()),
        }
    } else {
        printed(question, frame, clip)?
    };
    allowed(view, target.rect).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires DD_MARKER_REPLAY with local BGRA captures and cases.json"]
    async fn replay_marker_capture_local() {
        let root = std::path::PathBuf::from(std::env::var_os("DD_MARKER_REPLAY").unwrap());
        let cases: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
        let ax = AxSnapshot {
            incomplete: false,
            app_name: String::new(),
            app_pid: 1,
            elements: vec![],
            web: None,
            document: None,
            elapsed_ms: 0.,
        };
        for scene in cases.as_array().unwrap() {
            let w = scene["width"].as_u64().unwrap() as u32;
            let h = scene["height"].as_u64().unwrap() as u32;
            let frame = RawFrame::from_bgra(
                1,
                w,
                h,
                w * 4,
                DisplayGeometry::default(),
                std::fs::read(root.join(scene["bgra"].as_str().unwrap())).unwrap(),
            );
            let frame = Arc::new(frame);
            for turn in scene["turns"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| t["local"] == true)
            {
                let q = turn["goal"].as_str().unwrap();
                let style = crate::presentation::Presentation::for_goal(q)
                    .single_style(q)
                    .unwrap();
                assert!(!style.needs_caption(q));
                let start = std::time::Instant::now();
                let hit = probe(
                    q.into(),
                    frame.clone(),
                    ax.clone(),
                    Some([0, 0, 1000, 1000]),
                )
                .await
                .unwrap();
                if let Some(red) = turn["red"].as_bool() {
                    let ink = crate::presentation::intent::red_arrow(q);
                    println!(
                        "DD_PIXEL {}",
                        serde_json::json!({
                            "id":turn["id"],"path":"local","red":ink,"elapsed_us":start.elapsed().as_micros(),
                            "bounds":hit.rect,"kind":format!("{style:?}")
                        })
                    );
                    assert_eq!(ink, red);
                }
                assert!(hit.id.is_none());
                println!(
                    "local {} {style:?} {:?} {:?}",
                    turn["id"],
                    start.elapsed(),
                    hit.rect
                );
                for ((n, extent), expected) in hit
                    .rect
                    .into_iter()
                    .zip([w, h, w, h])
                    .zip(turn["bounds"].as_array().unwrap())
                {
                    assert!(
                        (n * f64::from(extent) / 1000. - expected.as_f64().unwrap()).abs() < 8.
                    );
                }
            }
        }
    }

    #[test]
    fn color_cues_require_exact_description_shape_and_count() {
        assert!(object("请用箭头指出绿色方块的位置").is_some());
        assert!(object("蓝色圆形在哪里？").is_some());
        for q in [
            "别标红色方块",
            "红色方块右边的小图标",
            "在红色按钮上画正方形",
            "请指出方块",
            "圆形标志",
        ] {
            assert!(object(q).is_none(), "{q}");
        }
        let mut data = vec![250; 320 * 240 * 4];
        let draw = |data: &mut [u8], cx: i32, disk: bool| {
            for y in -22i32..22 {
                for x in -22i32..22 {
                    if !disk || x * x + y * y <= 22 * 22 {
                        let k = 4 * ((y + 106) * 320 + x + cx) as usize;
                        data[k..k + 4].copy_from_slice(&[23, 175, 48, 255]);
                    }
                }
            }
        };
        let frame = |pixels: Vec<u8>| {
            RawFrame::from_bgra(1, 320, 240, 1280, DisplayGeometry::default(), pixels)
        };
        let clip = [0, 0, 1000, 1000];
        draw(&mut data, 152, false);
        let raw = frame(data.clone());
        let rect = locate_color(&raw, clip, 120, Shape::Square).unwrap();
        assert!((rect[0] - 406.).abs() < 2.);
        assert!(locate_color(&raw, clip, 120, Shape::Circle).is_none());
        assert!(locate_color(&raw, clip, 0, Shape::Square).is_none());
        draw(&mut data, 88, true);
        assert!(locate_color(&frame(data.clone()), clip, 120, Shape::Circle).is_some());
        draw(&mut data, 242, false);
        assert!(locate_color(&frame(data.clone()), clip, 120, Shape::Square).is_none());
        assert!(locate_color(&frame(data), [0, 0, 640, 1000], 120, Shape::Square).is_some());
    }
}
