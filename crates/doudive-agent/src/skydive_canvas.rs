//! Rust layout & open-space orchestration for the Skydive native desktop visual canvas.
//!
//! Resolves `screen_draw` tool payloads (and concise `done(summary)` answers) against the
//! latest live desktop frame (`RawFrame::luma_sig` + `DisplayGeometry`):
//! - Automatically places `label` and `platter` elements in the cleanest empty screen space
//!   when coordinates are omitted (`doudive_vision::find_open_space`).
//! - Samples local background luminance (`doudive_vision::sample_region_luma`) so bare giant
//!   display typography and Liquid Glass platters automatically adapt to light/dark surfaces.
//! - Auto-originates curved `arc` / `arrow` connectors from the nearest edge of a just-placed
//!   label or platter when `from_x`/`from_y` are omitted.
//! - Attaches frontmost window identity (`window_id`, `bundle_id`) so drawings glide with
//!   moved windows and auto-hide when switching to unrelated apps.

use doudive_bridge as bridge;
use doudive_vision::{find_open_space, sample_region_luma, DisplayGeometry, FrameHub};
use serde_json::{json, Value};

/// Outcome of applying a `screen_draw` batch to the native Skydive canvas.
pub(crate) struct ScreenDrawOutcome {
    pub receipt: u64,
    pub spoken: Option<String>,
    pub memory_summary: String,
    pub rendered_count: usize,
}

fn estimate_label_norm_size(text: &str, style: &str, explicit_size: Option<f64>) -> (f64, f64) {
    let pt = explicit_size
        .filter(|&s| (11.0..=96.0).contains(&s))
        .unwrap_or_else(|| match style.to_ascii_lowercase().as_str() {
            "hero" => 34.0,
            "largetitle" | "large" => 28.0,
            "title1" | "title" => 24.0,
            "title2" => 21.0,
            "title3" | "headline" => 18.0,
            "body" | "callout" => 16.0,
            _ => 21.0,
        });
    let lines: Vec<&str> = text.lines().collect();
    let max_line_chars = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(8)
        .max(4) as f64;
    let est_w_px = (max_line_chars * pt * 0.96 + 44.0).clamp(220.0, 860.0);
    let mut total_lines = 0.0_f64;
    for l in &lines {
        let chars = l.chars().count().max(1) as f64;
        total_lines += ((chars * pt * 0.96) / (est_w_px - 32.0)).ceil().max(1.0);
    }
    let para_gaps = (lines.len().saturating_sub(1) as f64) * 14.0;
    let est_h_px = (total_lines * (pt * 1.48 + 8.0) + para_gaps + 28.0).clamp(52.0, 480.0);
    // Express relative to a typical 1440x900 display in normalized [0..1000] space.
    (
        (est_w_px / 1440.0 * 1000.0).clamp(160.0, 660.0),
        (est_h_px / 900.0 * 1000.0).clamp(60.0, 500.0),
    )
}

fn estimate_platter_norm_size(title: &str, subtitle: &str, body: &str, items: &[String]) -> (f64, f64) {
    let mut chars = title.chars().count().max(subtitle.chars().count());
    for it in items {
        chars = chars.max(it.chars().count());
    }
    if !body.is_empty() {
        chars = chars.max(body.chars().count().min(38));
    }
    let w_norm = (160.0 + (chars.min(34) as f64) * 5.2).clamp(240.0, 380.0);
    let mut h_px = 42.0;
    if !title.is_empty() {
        h_px += 42.0;
    }
    if !subtitle.is_empty() {
        h_px += 26.0;
    }
    if !body.is_empty() {
        let blines = ((body.chars().count() as f64) / 22.0).ceil().clamp(1.0, 8.0);
        h_px += blines * 24.0 + 12.0;
    }
    for it in items.iter().take(10) {
        let ilines = ((it.chars().count() as f64) / 22.0).ceil().clamp(1.0, 3.0);
        h_px += ilines * 23.0 + 8.0;
    }
    let h_norm = (h_px / 900.0 * 1000.0).clamp(95.0, 520.0);
    (w_norm, h_norm)
}

/// Computes the point on a normalized `[x1, y1, x2, y2]` box edge closest to `(tx, ty)`.
fn box_edge_toward(r: [f64; 4], tx: f64, ty: f64) -> (f64, f64) {
    let cx = (r[0] + r[2]) * 0.5;
    let cy = (r[1] + r[3]) * 0.5;
    let w = (r[2] - r[0]).max(1.0);
    let h = (r[3] - r[1]).max(1.0);
    let dx = tx - cx;
    let dy = ty - cy;
    let scale = (dx.abs() / w).max(dy.abs() / h);
    if scale <= 0.5 {
        return (cx, cy);
    }
    (cx + dx / (2.0 * scale), cy + dy / (2.0 * scale))
}

/// Resolves a model `screen_draw` payload against the live desktop frame and pushes it
/// to the native macOS Skydive canvas (`doudive_skydive_canvas.m`).
pub(crate) fn apply_screen_draw(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
) -> anyhow::Result<ScreenDrawOutcome> {
    let raw: Value = serde_json::from_str(payload_json)?;
    let frame = frames.latest();
    let geom = frame
        .as_ref()
        .map(|f| f.geometry)
        .unwrap_or_else(DisplayGeometry::default);
    let luma_sig: &[u8] = frame
        .as_ref()
        .map(|f| f.luma_sig.as_slice())
        .unwrap_or(&[]);

    let clear = raw.get("clear").and_then(Value::as_bool).unwrap_or(true);
    let attach_window = raw
        .get("attach_window")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let remove_ids: Vec<Value> = raw
        .get("remove_ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let spoken = raw
        .get("spoken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut used_norm: Vec<[f64; 4]> = Vec::new();
    let mut last_card_norm: Option<[f64; 4]> = None;
    let mut resolved_elements: Vec<Value> = Vec::new();
    let mut summary_parts: Vec<String> = Vec::new();

    if let Some(arr) = raw.get("elements").and_then(Value::as_array) {
        // First pass: collect explicit target points/shapes as soft avoid areas so auto-placed
        // giant labels & platters NEVER land on top of the buttons they are pointing to!
        let mut target_avoids: Vec<[f64; 4]> = Vec::new();
        for el in arr {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "circle" => {
                    if let (Some(cx), Some(cy)) = (
                        el.get("x").and_then(Value::as_f64),
                        el.get("y").and_then(Value::as_f64),
                    ) {
                        target_avoids.push([
                            (cx - 55.0).max(0.0),
                            (cy - 55.0).max(0.0),
                            (cx + 55.0).min(1000.0),
                            (cy + 55.0).min(1000.0),
                        ]);
                    }
                }
                "rect" | "spotlight" => {
                    if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                        el.get("x1").and_then(Value::as_f64),
                        el.get("y1").and_then(Value::as_f64),
                        el.get("x2").and_then(Value::as_f64),
                        el.get("y2").and_then(Value::as_f64),
                    ) {
                        target_avoids.push([
                            x1.min(x2) - 16.0,
                            y1.min(y2) - 16.0,
                            x1.max(x2) + 16.0,
                            y1.max(y2) + 16.0,
                        ]);
                    }
                }
                "arrow" | "arc" => {
                    if let (Some(tx), Some(ty)) = (
                        el.get("to_x").and_then(Value::as_f64),
                        el.get("to_y").and_then(Value::as_f64),
                    ) {
                        target_avoids.push([
                            (tx - 45.0).max(0.0),
                            (ty - 45.0).max(0.0),
                            (tx + 45.0).min(1000.0),
                            (ty + 45.0).min(1000.0),
                        ]);
                    }
                }
                _ => {}
            }
        }
        used_norm.extend(target_avoids);

        for el in arr {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let id = el
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            match kind.as_str() {
                "label" => {
                    let text = el
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if text.is_empty() {
                        continue;
                    }
                    let style = el
                        .get("style")
                        .and_then(Value::as_str)
                        .unwrap_or("title2");
                    let size = el.get("size").and_then(Value::as_f64);
                    let emphasized = el.get("emphasized").and_then(Value::as_bool).unwrap_or(false);
                    let align = el.get("align").and_then(Value::as_str).unwrap_or("left");
                    let (est_w, est_h) = estimate_label_norm_size(text, style, size);

                    let (nx, ny, dark_bg, rect_norm) = match (
                        el.get("x").and_then(Value::as_f64),
                        el.get("y").and_then(Value::as_f64),
                    ) {
                        (Some(x), Some(y)) => {
                            let r = [x, y, (x + est_w).min(980.0), (y + est_h).min(960.0)];
                            let luma = sample_region_luma(luma_sig, r[0], r[1], r[2], r[3]);
                            (x, y, luma < 132.0, r)
                        }
                        _ => {
                            let near = el
                                .get("near_x")
                                .and_then(Value::as_f64)
                                .zip(el.get("near_y").and_then(Value::as_f64));
                            let open = find_open_space(luma_sig, est_w, est_h, near, &used_norm);
                            (open.x1, open.y1, open.is_dark_bg(), open.as_array())
                        }
                    };
                    used_norm.push(rect_norm);
                    last_card_norm = Some(rect_norm);
                    let (lx, ly) = geom.norm_to_logical(nx, ny);
                    let max_width = el
                        .get("max_width")
                        .and_then(Value::as_f64)
                        .unwrap_or_else(|| ((rect_norm[2] - rect_norm[0]) / 1000.0 * geom.logical_width).clamp(260.0, 880.0));
                    let mut obj = json!({
                        "kind": "label",
                        "x": lx,
                        "y": ly,
                        "max_width": max_width,
                        "text": text,
                        "style": style,
                        "emphasized": emphasized,
                        "align": align,
                        "dark_bg": dark_bg,
                    });
                    if let Some(sz) = size {
                        obj["size"] = json!(sz);
                    }
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    if let Some(eid) = id {
                        obj["id"] = json!(eid);
                    }
                    summary_parts.push(text.chars().take(48).collect());
                    resolved_elements.push(obj);
                }
                "platter" => {
                    let title = el
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let title_style = el
                        .get("title_style")
                        .and_then(Value::as_str)
                        .unwrap_or("title1");
                    let subtitle = el
                        .get("subtitle")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let body = el
                        .get("body")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let items: Vec<String> = el
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::trim))
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();

                    let (est_w, est_h) = estimate_platter_norm_size(title, subtitle, body, &items);
                    let (r, dark_bg) = match (
                        el.get("x1").and_then(Value::as_f64),
                        el.get("y1").and_then(Value::as_f64),
                        el.get("x2").and_then(Value::as_f64),
                        el.get("y2").and_then(Value::as_f64),
                    ) {
                        (Some(x1), Some(y1), Some(x2), Some(y2)) => {
                            let rect = [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)];
                            let luma = sample_region_luma(luma_sig, rect[0], rect[1], rect[2], rect[3]);
                            (rect, luma < 140.0)
                        }
                        _ => {
                            let near = el
                                .get("near_x")
                                .and_then(Value::as_f64)
                                .zip(el.get("near_y").and_then(Value::as_f64));
                            let open = find_open_space(luma_sig, est_w, est_h, near, &used_norm);
                            (open.as_array(), open.mean_luma < 140.0)
                        }
                    };
                    used_norm.push(r);
                    last_card_norm = Some(r);
                    let (lx1, ly1) = geom.norm_to_logical(r[0], r[1]);
                    let (lx2, ly2) = geom.norm_to_logical(r[2], r[3]);
                    let mut obj = json!({
                        "kind": "platter",
                        "x1": lx1,
                        "y1": ly1,
                        "x2": lx2,
                        "y2": ly2,
                        "title": title,
                        "title_style": title_style,
                        "subtitle": subtitle,
                        "body": body,
                        "items": items,
                        "dark_bg": dark_bg,
                    });
                    if let Some(tint) = el.get("tint").and_then(Value::as_str) {
                        obj["tint"] = json!(tint);
                    }
                    if let Some(rad) = el.get("radius").and_then(Value::as_f64) {
                        obj["radius"] = json!(rad);
                    }
                    if let Some(eid) = id {
                        obj["id"] = json!(eid);
                    }
                    if !title.is_empty() {
                        summary_parts.push(title.chars().take(48).collect());
                    } else if !body.is_empty() {
                        summary_parts.push(body.chars().take(48).collect());
                    }
                    resolved_elements.push(obj);
                }
                "arrow" | "arc" | "line" => {
                    let Some((tx, ty)) = el
                        .get("to_x")
                        .and_then(Value::as_f64)
                        .zip(el.get("to_y").and_then(Value::as_f64))
                    else {
                        continue;
                    };
                    let (fx, fy) = match (
                        el.get("from_x").and_then(Value::as_f64),
                        el.get("from_y").and_then(Value::as_f64),
                    ) {
                        (Some(x), Some(y)) => (x, y),
                        // Auto-connect from the nearest edge of the just-placed open-space label/platter!
                        _ => match last_card_norm {
                            Some(card) => box_edge_toward(card, tx, ty),
                            None => continue,
                        },
                    };
                    let (lfx, lfy) = geom.norm_to_logical(fx, fy);
                    let (ltx, lty) = geom.norm_to_logical(tx, ty);
                    let mut obj = json!({
                        "kind": kind,
                        "from_x": lfx,
                        "from_y": lfy,
                        "to_x": ltx,
                        "to_y": lty,
                    });
                    if let Some(b) = el.get("bend").and_then(Value::as_f64) {
                        obj["bend"] = json!(b);
                    }
                    if let Some(a) = el.get("arrow").and_then(Value::as_bool) {
                        obj["arrow"] = json!(a);
                    }
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    if let Some(w) = el.get("width").and_then(Value::as_f64) {
                        obj["width"] = json!(w);
                    }
                    if let Some(eid) = id {
                        obj["id"] = json!(eid);
                    }
                    resolved_elements.push(obj);
                }
                "polyline" => {
                    let Some(pts) = el.get("points").and_then(Value::as_array) else {
                        continue;
                    };
                    let mut logical_pts = Vec::with_capacity(pts.len());
                    for p in pts {
                        if let Some(pair) = p.as_array() {
                            if let (Some(nx), Some(ny)) = (
                                pair.first().and_then(Value::as_f64),
                                pair.get(1).and_then(Value::as_f64),
                            ) {
                                let (lx, ly) = geom.norm_to_logical(nx, ny);
                                logical_pts.push(json!([lx, ly]));
                            }
                        }
                    }
                    if logical_pts.len() < 2 {
                        continue;
                    }
                    let mut obj = json!({
                        "kind": "polyline",
                        "points": logical_pts,
                    });
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    if let Some(w) = el.get("width").and_then(Value::as_f64) {
                        obj["width"] = json!(w);
                    }
                    if let Some(eid) = id {
                        obj["id"] = json!(eid);
                    }
                    resolved_elements.push(obj);
                }
                "circle" => {
                    let Some((nx, ny)) = el
                        .get("x")
                        .and_then(Value::as_f64)
                        .zip(el.get("y").and_then(Value::as_f64))
                    else {
                        continue;
                    };
                    let (lx, ly) = geom.norm_to_logical(nx, ny);
                    let radius = el.get("radius").and_then(Value::as_f64).unwrap_or(36.0);
                    let mut obj = json!({
                        "kind": "circle",
                        "x": lx,
                        "y": ly,
                        "radius": radius,
                    });
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    if let Some(fill) = el.get("fill").and_then(Value::as_str) {
                        obj["fill"] = json!(fill);
                    }
                    if let Some(w) = el.get("width").and_then(Value::as_f64) {
                        obj["width"] = json!(w);
                    }
                    if let Some(eid) = id {
                        obj["id"] = json!(eid);
                    }
                    resolved_elements.push(obj);
                }
                "rect" | "spotlight" => {
                    let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                        el.get("x1").and_then(Value::as_f64),
                        el.get("y1").and_then(Value::as_f64),
                        el.get("x2").and_then(Value::as_f64),
                        el.get("y2").and_then(Value::as_f64),
                    ) else {
                        continue;
                    };
                    let (lx1, ly1) = geom.norm_to_logical(x1, y1);
                    let (lx2, ly2) = geom.norm_to_logical(x2, y2);
                    let mut obj = json!({
                        "kind": kind,
                        "x1": lx1,
                        "y1": ly1,
                        "x2": lx2,
                        "y2": ly2,
                    });
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    if let Some(fill) = el.get("fill").and_then(Value::as_str) {
                        obj["fill"] = json!(fill);
                    }
                    if let Some(rad) = el.get("radius").and_then(Value::as_f64) {
                        obj["radius"] = json!(rad);
                    }
                    if let Some(w) = el.get("width").and_then(Value::as_f64) {
                        obj["width"] = json!(w);
                    }
                    if let Some(eid) = id {
                        obj["id"] = json!(eid);
                    }
                    resolved_elements.push(obj);
                }
                _ => {}
            }
        }
    }

    let rendered_count = resolved_elements.len();
    let payload = json!({
        "clear": clear,
        "remove_ids": remove_ids,
        "attach_window_id": if attach_window { front_window_id.unwrap_or(0) } else { 0 },
        "attach_bundle_id": if attach_window { front_bundle.unwrap_or("") } else { "" },
        "display_origin_x": geom.origin_x,
        "display_origin_y": geom.origin_y,
        "display_width": geom.logical_width,
        "display_height": geom.logical_height,
        "elements": resolved_elements,
    });
    let receipt = bridge::skydive_canvas_apply_json(&payload.to_string());
    let memory_summary = if !summary_parts.is_empty() {
        summary_parts.join("；")
    } else if let Some(s) = &spoken {
        s.chars().take(60).collect()
    } else if clear && rendered_count == 0 {
        "已清空屏幕画布".into()
    } else {
        format!("屏幕绘制 {rendered_count} 项视觉元素")
    };
    Ok(ScreenDrawOutcome {
        receipt,
        spoken,
        memory_summary,
        rendered_count,
    })
}

/// Renders a concise `done(summary)` or plain-text answer directly using Skydive's native
/// open-space giant display typography (for short verdicts) or Liquid Glass floating platter
/// (for structured/multi-line answers) — replacing the clunky Markdown popup panel!
pub(crate) fn present_skydive_reply(
    frames: &FrameHub,
    reply: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
) {
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return;
    }
    let lines: Vec<String> = trimmed
        .lines()
        .map(|l| {
            let s = l.trim().trim_start_matches('#').trim();
            s.strip_prefix("- ")
                .or_else(|| s.strip_prefix("* "))
                .or_else(|| s.strip_prefix("• "))
                .unwrap_or(s)
                .trim()
                .to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect();

    let payload = if lines.len() <= 6 && lines.iter().map(|l| l.chars().count()).sum::<usize>() <= 220 {
        // Pure native Skydive aesthetic (matching user's reference screenshot):
        // Clean, airy SF Pro / PingFang SC bare typography floating directly in desktop open space
        // with generous paragraph breaks and a subtle trailing ● status dot — zero clunky boxes!
        let style = if lines.len() == 1 && lines[0].chars().count() <= 18 {
            "largetitle"
        } else {
            "title2"
        };
        let mut display_lines = lines;
        if let Some(last) = display_lines.last_mut() {
            if !last.ends_with('●') {
                last.push_str(" ●");
            }
        }
        json!({
            "clear": true,
            "attach_window": false,
            "elements": [{
                "id": "reply_text",
                "kind": "label",
                "text": display_lines.join("\n"),
                "style": style,
                "align": "left",
                "emphasized": false
            }]
        })
    } else {
        // Multi-line or detailed answer: sleek Liquid Glass floating platter in open space!
        let title = lines.first().cloned().unwrap_or_default();
        let rest: Vec<String> = if lines.len() > 1 {
            lines[1..].iter().take(7).cloned().collect()
        } else {
            Vec::new()
        };
        let (platter_title, platter_body, platter_items) = if rest.is_empty() {
            // Single longer sentence -> split on first punctuation for big headline + crisp body
            if let Some(idx) = title.find(['：', ':', '。', '，']) {
                let split_at = idx
                    + title[idx..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                let head = title[..split_at].trim_end_matches(['：', ':', '。', '，']).trim();
                let tail = title[split_at..].trim();
                if !head.is_empty() && head.chars().count() <= 18 && !tail.is_empty() {
                    (head.to_owned(), tail.to_owned(), Vec::new())
                } else {
                    (String::new(), title, Vec::new())
                }
            } else {
                (String::new(), title, Vec::new())
            }
        } else {
            (title, String::new(), rest)
        };
        json!({
            "clear": true,
            "attach_window": false,
            "elements": [{
                "id": "reply_platter",
                "kind": "platter",
                "title": platter_title,
                "title_style": "title1",
                "body": platter_body,
                "items": platter_items,
                "tint": "auto"
            }]
        })
    };

    let _ = apply_screen_draw(frames, &payload.to_string(), front_window_id, front_bundle);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_draw_auto_places_label_and_connects_arc_in_open_space() {
        let frames = FrameHub::new();
        // Left half dense clutter, right half clean dark margin.
        let mut bgra = vec![24u8; 32 * 32 * 4];
        for y in 0..32 {
            for x in 0..16 {
                let v = if (x + y) % 2 == 0 { 230 } else { 20 };
                let off = (y * 32 + x) * 4;
                bgra[off] = v;
                bgra[off + 1] = v;
                bgra[off + 2] = v;
                bgra[off + 3] = 255;
            }
        }
        frames.push_bgra(32, 32, 32 * 4, DisplayGeometry::default(), bgra);
        let input = json!({
            "clear": true,
            "spoken": "这个额度30天后到期。",
            "elements": [
                { "id": "hero1", "kind": "label", "style": "hero", "text": "30 天后到期", "near_x": 300, "near_y": 240 },
                { "id": "a1", "kind": "arc", "to_x": 300, "to_y": 240 }
            ]
        });
        let out = apply_screen_draw(&frames, &input.to_string(), None, None).unwrap();
        assert_eq!(out.rendered_count, 2);
        assert_eq!(out.spoken.as_deref(), Some("这个额度30天后到期。"));
        assert!(out.memory_summary.contains("30 天后到期"));
    }
}
