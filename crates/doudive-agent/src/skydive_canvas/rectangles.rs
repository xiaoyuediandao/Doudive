//! Resolve once, so layout avoidance and the visible stroke use the same bounds.
use super::card_edges::aligned_card_bounds;
use crate::live_runner::{
    resolve_ax_bounds_by_id_only, resolve_ax_bounds_for_box, resolve_ax_bounds_for_pointer,
};
use doudive_macos_sys::AxSnapshot;
use doudive_vision::RawFrame;
use serde_json::Value;

#[derive(Clone, Copy, Debug)]
pub(super) struct RectTarget {
    pub bounds: [f64; 4],
    pub ax_snapped: bool,
    pub stroke: Option<f64>,
}

fn clipped([x, y, x2, y2]: [f64; 4]) -> Option<[f64; 4]> {
    let left = x.min(x2).max(0.0);
    let top = y.min(y2).max(0.0);
    let right = x.max(x2).min(1000.0);
    let bottom = y.max(y2).min(1000.0);
    (right > left && bottom > top).then_some([left, top, right, bottom])
}

// The tool contract uses opposite corners. Some providers instead send a top-left
// origin with extents. Only a width paired with height is a geometric dimension.
pub(super) fn explicit_bounds(el: &Value) -> Option<[f64; 4]> {
    let n = |key: &str| el.get(key).and_then(Value::as_f64);
    let (x, y) = n("x1").zip(n("y1")).or_else(|| n("x").zip(n("y")))?;
    if let Some((x2, y2)) = n("x2").zip(n("y2")) {
        return clipped([x, y, x2, y2]);
    }
    let (w, h) = n("w").zip(n("h")).or_else(|| n("width").zip(n("height")))?;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    clipped([x, y, x + w, y + h])
}

pub(super) fn resolve_rectangles(
    elements: &[Value],
    snap: Option<&AxSnapshot>,
    frame: Option<&RawFrame>,
) -> Vec<Option<RectTarget>> {
    let mut resolved = vec![None; elements.len()];
    let mut pending = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        let kind = el["kind"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(kind.as_str(), "rect" | "box" | "fill" | "spotlight") {
            continue;
        }

        let stroke = el["width"]
            .as_f64()
            .filter(|w| el.get("height").is_none() && (0.5..=12.0).contains(w));
        let label = el["target"].as_str();
        let point = el["x"].as_f64().zip(el["y"].as_f64());
        let bounds = explicit_bounds(el);
        let ax_hit = if el["_printed"] == true {
            None
        } else if let Some([x1, y1, x2, y2]) = bounds {
            resolve_ax_bounds_for_box(x1, y1, x2, y2, label, snap)
        } else {
            resolve_ax_bounds_by_id_only(label, snap).or_else(|| {
                if label.is_some_and(|s| !s.trim().is_empty()) {
                    return None;
                }
                let (x, y) = point?;
                resolve_ax_bounds_for_pointer(x, y, None, snap)
            })
        };
        let ax_bounds = ax_hit.and_then(|(x, y, r, b)| clipped([x, y, r, b]));
        if let Some(bounds) = ax_bounds.or(bounds) {
            resolved[idx] = Some(RectTarget {
                bounds,
                ax_snapped: ax_bounds.is_some(),
                stroke,
            });
        } else if let Some(point) = point {
            // A point by itself is not a bounding box. Only recover outlines
            // for a row whose edges can be verified against the current frame.
            if matches!(kind.as_str(), "rect" | "box")
                && ["x1", "y1", "x2", "y2", "w", "h", "height"]
                    .iter()
                    .all(|k| el.get(k).is_none())
            {
                pending.push((idx, point, stroke));
            }
        }
    }
    if pending.len() >= 2 {
        let points: Vec<_> = pending.iter().map(|&(_, p, _)| p).collect();
        if let Some(boxes) = frame.and_then(|f| aligned_card_bounds(f, &points)) {
            for ((idx, _, stroke), bounds) in pending.into_iter().zip(boxes) {
                resolved[idx] = Some(RectTarget {
                    bounds,
                    ax_snapped: false,
                    stroke,
                });
            }
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::super::{resolve_screen_draw_payload, LockedStreamAnchor};
    use super::*;
    use doudive_vision::{DisplayGeometry, FrameHub};
    use serde_json::json;
    use std::collections::HashMap;

    fn rect(el: &Value) -> [f64; 4] {
        ["x1", "y1", "x2", "y2"].map(|k| el[k].as_f64().unwrap())
    }

    #[test]
    fn rectangle_formats_keep_extents_separate_from_stroke() {
        let elements = [
            json!({"kind":"rect","x":80,"y":200,"w":190,"h":146,"width":2}),
            json!({"kind":"box","x":80,"y":200,"width":190,"height":146}),
            json!({"kind":"spotlight","x":80,"y":200,"x2":270,"y2":346}),
            json!({"kind":"fill","x1":270,"y1":346,"x2":80,"y2":200}),
        ];
        for (i, target) in resolve_rectangles(&elements, None, None).iter().enumerate() {
            let target = target.unwrap();
            assert_eq!(target.bounds, [80., 200., 270., 346.]);
            assert_eq!(target.stroke, (i == 0).then_some(2.));
        }
    }

    #[test]
    fn unresolved_points_do_not_invent_boxes_or_report_a_clear() {
        let frames = FrameHub::new();
        let marks = json!({"elements":[
            {"kind":"rect","x":80,"y":200},
            {"kind":"rect","x":280,"y":200},
            {"kind":"box","x":480,"y":200,"w":90},
            {"kind":"fill","x1":300,"x2":300,"y1":320,"y2":400},
            {"kind":"spotlight","x":220,"y":500},
        ]});
        let resolve = |v: &Value| {
            resolve_screen_draw_payload(&frames, &v.to_string(), None, None, None, false, None)
        };
        assert!(resolve(&marks).is_err());
        let mut mixed = marks;
        mixed["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"kind":"platter","title":"今日更新"}));
        let (payload, _, _, count) = resolve(&mixed).unwrap();
        assert_eq!(count, 1);
        assert_eq!(payload["elements"][0]["kind"], "platter");
        assert_eq!(resolve(&json!({"clear":true})).unwrap().3, 0);
    }

    #[test]
    fn recovered_row_and_expanded_summary_use_the_same_display_bounds() {
        // An offset Retina display with three high-contrast banners. All three
        // proposed positions are close to the top-left corners, not the centers.
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            logical_width: 1000.,
            logical_height: 600.,
            origin_x: -1000.,
            origin_y: 70.,
            ..Default::default()
        };
        let mut bgra = vec![248; 2000 * 1200 * 4];
        for row in &mut bgra.as_chunks_mut::<8000>().0[300..540] {
            for x in [200, 720, 1240] {
                row[x * 4..(x + 480) * 4].fill(12);
            }
        }
        frames.push_bgra(2000, 1200, 8000, geom, bgra);
        let input = json!({"elements":[
            {"kind":"platter","title":"三张卡片","items":["一","二","三","四","五","六"]},
            {"kind":"rect","x":94,"y":250},
            {"kind":"rect","x":364,"y":250},
            {"kind":"rect","x":624,"y":250},
        ]});
        // While streaming only the title was visible. Six rows would grow into the cards.
        let anchors = HashMap::from([(
            0,
            LockedStreamAnchor {
                element_id: "summary".into(),
                rect_norm: [100., 90., 320., 205.],
                dark_bg: true,
                max_width: 340.,
            },
        )]);
        let (payload, _, _, count) = resolve_screen_draw_payload(
            &frames,
            &input.to_string(),
            None,
            None,
            None,
            true,
            Some(&anchors),
        )
        .unwrap();
        assert_eq!(count, 4);
        let elements = &payload["elements"];
        let summary = rect(&elements[0]);
        for (i, x) in [-900., -640., -380.].into_iter().enumerate() {
            let banner = rect(&elements[i + 1]);
            assert_eq!(banner, [x, 220., x + 240., 340.]);
            assert!(!super::super::rects_overlap_norm(summary, banner));
        }
    }
}
