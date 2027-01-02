//! Rust layout & open-space orchestration for the Skydive native desktop visual canvas.
//!
//! Resolves `screen_draw` tool payloads (and concise `done(summary)` answers) against the
//! latest live desktop frame (`RawFrame::luma_sig` + `DisplayGeometry`):
//! - Automatically places `label` and `platter` elements in the cleanest empty screen space
//!   when coordinates are omitted (`doudive_vision::find_open_space`).
//! - Samples local background luminance (`doudive_vision::sample_region_luma`) so bare giant
//!   display typography and Liquid Glass platters automatically adapt to light/dark surfaces.
//! - Standalone arrows use a short local leader. Only curved connectors
//!   implicitly originate from a placed label or platter.
//! - Attaches frontmost window identity (`window_id`, `bundle_id`) so drawings glide with
//!   moved windows and auto-hide when switching to unrelated apps.

mod card_edges;
mod markers;
mod rectangles;
mod turn;
pub(crate) use markers::bare_callout;
pub(crate) use turn::CanvasTurn;

use anyhow::{Context, Result};
use doudive_bridge as bridge;
use doudive_vision::{find_open_space_with_motion, DisplayGeometry, FrameHub};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const MOTION_HISTORY_WINDOW: Duration = Duration::from_secs(4);

/// Outcome of applying a `screen_draw` batch to the native Skydive canvas.
pub(crate) struct ScreenDrawOutcome {
    pub receipt: u64,
    pub spoken: Option<String>,
    pub memory_summary: String,
    pub rendered_count: usize,
    pub marks: Vec<crate::presentation::MarkerStyle>,
    pub transient: bool,
}

impl ScreenDrawOutcome {
    /// A queued JSON command is not proof that the layer reached AppKit.
    pub(crate) async fn confirm(&self) -> Result<()> {
        if cfg!(test) {
            return Ok(());
        }
        let end = Instant::now() + Duration::from_millis(450);
        while !bridge::skydive_canvas_mounted(self.receipt) {
            anyhow::ensure!(
                self.receipt != 0 && Instant::now() < end,
                "标注没有显示，请重新核实当前窗口和目标"
            );
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        Ok(())
    }
}

/// Locked screen anchor recorded during live streaming so in-place token updates and the final
/// settled `ToolCallReady` frame never jump or flicker across the desktop.
#[derive(Debug, Clone)]
pub(crate) struct LockedStreamAnchor {
    pub element_id: String,
    pub rect_norm: [f64; 4],
    pub dark_bg: bool,
    pub max_width: f64,
}

/// Best-effort partial JSON auto-closer for incremental `screen_draw` tool-call argument streams.
/// Walks strings, escapes, and nested `{`/`[` delimiters so arbitrary UTF-8 prefixes of valid
/// `screen_draw` JSON parse into partial `Value` snapshots for live on-screen typing.
pub(crate) fn repair_partial_json(raw: &str) -> Option<Value> {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }

    let mut out = String::with_capacity(trimmed.len() + 24);
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = trimmed.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_string {
            if escaped {
                if ch == 'u' {
                    // Only keep a complete `\uXXXX` escape; drop incomplete trailing `\u..`.
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        if let Some(&hc) = chars.peek() {
                            if hc.is_ascii_hexdigit() {
                                hex.push(hc);
                                chars.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if hex.len() == 4 {
                        out.push('\\');
                        out.push('u');
                        out.push_str(&hex);
                    }
                } else {
                    out.push('\\');
                    out.push(ch);
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
                out.push('"');
            } else {
                out.push(ch);
            }
        } else {
            match ch {
                '"' => {
                    in_string = true;
                    out.push('"');
                }
                '{' => {
                    stack.push('}');
                    out.push('{');
                }
                '[' => {
                    stack.push(']');
                    out.push('[');
                }
                '}' => {
                    if stack.last() == Some(&'}') {
                        stack.pop();
                    }
                    out.push('}');
                }
                ']' => {
                    if stack.last() == Some(&']') {
                        stack.pop();
                    }
                    out.push(']');
                }
                _ => out.push(ch),
            }
        }
    }

    if in_string {
        out.push('"');
    }

    // Trim trailing dangling punctuation / partial object key or incomplete literal.
    for _ in 0..4 {
        let candidate = {
            let mut s = out.trim_end().to_owned();
            while s.ends_with(',') {
                s.pop();
                s = s.trim_end().to_owned();
            }
            if s.ends_with(':') {
                // Dangling `"key":` — strip back to the start of that key.
                s.pop();
                s = s.trim_end().to_owned();
                if s.ends_with('"') {
                    s.pop();
                    while let Some(c) = s.pop() {
                        if c == '"' && !s.ends_with('\\') {
                            break;
                        }
                    }
                    s = s.trim_end().trim_end_matches(',').to_owned();
                }
            }
            for &closer in stack.iter().rev() {
                s.push(closer);
            }
            s
        };
        if let Ok(v) = serde_json::from_str::<Value>(&candidate) {
            return Some(v);
        }
        // Fallback: if the last unfinished token is a bare key or truncated keyword (`tru`, `12.`),
        // trim back to the previous safe comma / opening delimiter and retry.
        let cut = out.rfind([',', '{', '[']);
        let pos = cut?;
        let delim = out.as_bytes()[pos] as char;
        out.truncate(if delim == ',' { pos } else { pos + 1 });
        // Recompute stack for the truncated prefix.
        stack.clear();
        let mut ins = false;
        let mut esc = false;
        for c in out.chars() {
            if ins {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    ins = false;
                }
            } else {
                match c {
                    '"' => ins = true,
                    '{' => stack.push('}'),
                    '[' => stack.push(']'),
                    '}' if stack.last() == Some(&'}') => {
                        stack.pop();
                    }
                    ']' if stack.last() == Some(&']') => {
                        stack.pop();
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

/// Live streaming preview driver for a single in-flight `screen_draw` tool call.
/// Streams label & platter text directly onto the macOS Skydive canvas as tokens arrive,
/// locking open-space coordinates on the first render so subsequent deltas update strictly in place.
pub(crate) struct ScreenDrawStreamPreview {
    call_id: String,
    group_id: String,
    buf: String,
    front_window_id: Option<u32>,
    front_bundle: Option<String>,
    anchors: HashMap<usize, LockedStreamAnchor>,
    rendered_any: bool,
    last_render_at: Option<Instant>,
    last_signature: String,
    require_answer_purpose: bool,
}

// Local identifiers survive streaming deltas and settlement. A later request may
// reuse an element ID or provider call ID and must still be independently dismissible.
fn next_draw_group() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    format!("draw_{}", SEQ.fetch_add(1, Ordering::Relaxed))
}

// Premature stream exit, replacement, and task cancellation have the same
// cleanup rule. A final CanvasTurn takes ownership of the group before await.
impl Drop for ScreenDrawStreamPreview {
    fn drop(&mut self) {
        if self.rendered_any && !self.group_id.is_empty() {
            bridge::skydive_canvas_retract(&self.group_id);
        }
    }
}

impl ScreenDrawStreamPreview {
    const THROTTLE: Duration = Duration::from_millis(42);

    pub(crate) fn new(
        call_id: String,
        front_window_id: Option<u32>,
        front_bundle: Option<String>,
    ) -> Self {
        Self {
            call_id,
            group_id: next_draw_group(),
            buf: String::with_capacity(512),
            front_window_id,
            front_bundle,
            anchors: HashMap::new(),
            rendered_any: false,
            last_render_at: None,
            last_signature: String::new(),
            require_answer_purpose: false,
        }
    }

    // In raw speech there may be no transcript yet. Do not display an
    // incomplete position platter while the target is still arriving.
    pub(crate) fn for_audio(mut self, audio: bool) -> Self {
        self.require_answer_purpose = audio;
        self
    }

    pub(crate) fn call_id(&self) -> &str {
        &self.call_id
    }

    pub(crate) fn has_rendered(&self) -> bool {
        self.rendered_any
    }

    /// Feeds a raw JSON argument chunk and, when throttled & changed, pushes an in-place
    /// streaming frame (`streaming: true`) to the native macOS canvas.
    pub(crate) fn push_delta(&mut self, frames: &FrameHub, delta: &str) -> bool {
        if delta.is_empty() {
            return false;
        }
        self.buf.push_str(delta);
        if let Some(last) = self.last_render_at {
            if last.elapsed() < Self::THROTTLE {
                return false;
            }
        }
        self.flush(frames)
    }

    pub(crate) fn flush(&mut self, frames: &FrameHub) -> bool {
        let Some(raw) = repair_partial_json(&self.buf) else {
            return false;
        };
        // Do not flash a provisional explanation before an exclusive mark.
        if markers::suppress_preview(&raw)
            || (self.require_answer_purpose && raw["purpose"] != "answer")
        {
            return false;
        }
        let Some(arr) = raw.get("elements").and_then(Value::as_array) else {
            return false;
        };
        if arr.is_empty() {
            return false;
        }

        let frame = frames.latest();
        let geom = frame.as_ref().map(|f| f.geometry).unwrap_or_default();
        let luma_sig: &[u8] = frame.as_ref().map(|f| f.luma_sig.as_slice()).unwrap_or(&[]);
        let motion_map = frames.recent_motion_map(MOTION_HISTORY_WINDOW);
        let attach_window = raw
            .get("attach_window")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let want_clear = raw
            .get("clear")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| raw["remove_ids"].as_array().is_none_or(Vec::is_empty));

        let mut used_norm = Vec::new();
        let mut resolved_elements: Vec<Value> = Vec::new();
        let mut sig = String::new();

        let has_spatial_pointer = has_spatial_pointer_element(arr);
        let consolidated = consolidate_platters(arr, has_spatial_pointer);
        let arr = consolidated.as_slice();
        let sibling_target = first_pointer_target(arr);
        let layout = PlatterPlacement {
            luma_sig,
            motion: motion_map.as_deref(),
            sibling_target,
        };
        // Skip known target regions while the summary is still streaming.
        used_norm.extend(arr.iter().filter_map(|el| {
            let kind = el.get("kind")?.as_str()?.trim().to_ascii_lowercase();
            if matches!(kind.as_str(), "rect" | "box" | "fill" | "spotlight") {
                rectangles::explicit_bounds(el)
            } else {
                None
            }
        }));

        for (idx, el) in arr.iter().enumerate() {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let stable_id = el
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("stream_{}_{}", self.call_id, idx));

            match kind.as_str() {
                "label" => {
                    let raw_text = el
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim_start)
                        .unwrap_or("");
                    let text = strip_trailing_skydive_dot(raw_text);
                    if text.chars().count() < 2 {
                        continue;
                    }
                    if should_promote_label_to_platter(text, has_spatial_pointer) {
                        let (title, body, items) = text_to_platter_fields(text);
                        let size = estimate_platter_norm_size(&title, "", &body, &items, geom);
                        let anchor = layout.preview(
                            &mut self.anchors,
                            idx,
                            &stable_id,
                            el,
                            size,
                            &mut used_norm,
                        );
                        let (lx1, ly1) =
                            geom.norm_to_logical(anchor.rect_norm[0], anchor.rect_norm[1]);
                        let (lx2, ly2) =
                            geom.norm_to_logical(anchor.rect_norm[2], anchor.rect_norm[3]);
                        let obj = json!({
                            "id": anchor.element_id,
                            "kind": "platter",
                            "x1": lx1,
                            "y1": ly1,
                            "x2": lx2,
                            "y2": ly2,
                            "title": title,
                            "title_style": "title1",
                            "subtitle": "",
                            "body": body,
                            "items": items,
                            "dark_bg": anchor.dark_bg,
                            "streaming": true,
                        });
                        sig.push_str(&anchor.element_id);
                        sig.push(':');
                        sig.push_str(text);
                        sig.push('|');
                        resolved_elements.push(obj);
                        continue;
                    }
                    let style = el.get("style").and_then(Value::as_str).unwrap_or("title2");
                    let size = el.get("size").and_then(Value::as_f64);
                    let emphasized = el
                        .get("emphasized")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let align = el.get("align").and_then(Value::as_str).unwrap_or("left");

                    let anchor = self.anchors.entry(idx).or_insert_with(|| {
                        let (est_w, est_h) = estimate_badge_norm_size(text, geom, badge_width(el));
                        let rect_norm = match (
                            el.get("x").and_then(Value::as_f64),
                            el.get("y").and_then(Value::as_f64),
                        ) {
                            (Some(x), Some(y)) => place_label_badge_avoiding_targets(
                                x,
                                y,
                                est_w,
                                est_h,
                                &[],
                                &used_norm,
                            ),
                            _ => {
                                let near = el
                                    .get("near_x")
                                    .and_then(Value::as_f64)
                                    .zip(el.get("near_y").and_then(Value::as_f64))
                                    .or(sibling_target);
                                let open = find_open_space_with_motion(
                                    luma_sig,
                                    motion_map.as_deref(),
                                    est_w,
                                    est_h,
                                    near,
                                    &used_norm,
                                );
                                open.as_array()
                            }
                        };
                        LockedStreamAnchor {
                            element_id: stable_id.clone(),
                            rect_norm,
                            dark_bg: true,
                            max_width: badge_width(el),
                        }
                    });
                    used_norm.push(anchor.rect_norm);
                    let (lx, ly) = geom.norm_to_logical(anchor.rect_norm[0], anchor.rect_norm[1]);
                    let mut obj = json!({
                        "id": anchor.element_id,
                        "kind": "label",
                        "x": lx,
                        "y": ly,
                        "max_width": anchor.max_width,
                        "text": text,
                        "style": style,
                        "emphasized": emphasized,
                        "align": align,
                        "dark_bg": anchor.dark_bg,
                        "streaming": true,
                    });
                    if let Some(sz) = size {
                        obj["size"] = json!(sz);
                    }
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    sig.push_str(&anchor.element_id);
                    sig.push(':');
                    sig.push_str(text);
                    sig.push('|');
                    resolved_elements.push(obj);
                }
                "platter" => {
                    let title = strip_trailing_skydive_dot(
                        el.get("title")
                            .and_then(Value::as_str)
                            .map(str::trim_start)
                            .unwrap_or(""),
                    );
                    let subtitle = strip_trailing_skydive_dot(
                        el.get("subtitle")
                            .and_then(Value::as_str)
                            .map(str::trim_start)
                            .unwrap_or(""),
                    );
                    let body = strip_trailing_skydive_dot(
                        el.get("body")
                            .and_then(Value::as_str)
                            .map(str::trim_start)
                            .unwrap_or(""),
                    );
                    let items: Vec<String> = el
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(strip_trailing_skydive_dot))
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let total_chars = title.chars().count()
                        + subtitle.chars().count()
                        + body.chars().count()
                        + items.iter().map(|s| s.chars().count()).sum::<usize>();
                    if total_chars < 2 {
                        continue;
                    }
                    let title_style = el
                        .get("title_style")
                        .and_then(Value::as_str)
                        .unwrap_or("title1");
                    let size = estimate_platter_norm_size(title, subtitle, body, &items, geom);
                    let anchor = layout.preview(
                        &mut self.anchors,
                        idx,
                        &stable_id,
                        el,
                        size,
                        &mut used_norm,
                    );
                    let (lx1, ly1) = geom.norm_to_logical(anchor.rect_norm[0], anchor.rect_norm[1]);
                    let (lx2, ly2) = geom.norm_to_logical(anchor.rect_norm[2], anchor.rect_norm[3]);
                    let mut obj = json!({
                        "id": anchor.element_id,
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
                        "dark_bg": anchor.dark_bg,
                        "streaming": true,
                    });
                    if let Some(tint) = el.get("tint").and_then(Value::as_str) {
                        obj["tint"] = json!(tint);
                    }
                    if let Some(rad) = el.get("radius").and_then(Value::as_f64) {
                        obj["radius"] = json!(rad);
                    }
                    sig.push_str(&anchor.element_id);
                    sig.push(':');
                    sig.push_str(title);
                    sig.push('|');
                    sig.push_str(subtitle);
                    sig.push('|');
                    sig.push_str(body);
                    for it in &items {
                        sig.push('|');
                        sig.push_str(it);
                    }
                    resolved_elements.push(obj);
                }
                _ => {}
            }
        }

        if resolved_elements.is_empty() || sig == self.last_signature {
            return false;
        }
        let clear_now = !self.rendered_any && want_clear;
        let payload = json!({
            "group_id": self.group_id,
            "clear": clear_now,
            "remove_ids": [],
            "attach_window_id": if attach_window { self.front_window_id.unwrap_or(0) } else { 0 },
            "attach_bundle_id": if attach_window { self.front_bundle.as_deref().unwrap_or("") } else { "" },
            "display_origin_x": geom.origin_x,
            "display_origin_y": geom.origin_y,
            "display_width": geom.logical_width,
            "display_height": geom.logical_height,
            "elements": resolved_elements,
        });
        let _ = bridge::skydive_canvas_apply_json(&payload.to_string());
        self.rendered_any = true;
        self.last_render_at = Some(Instant::now());
        self.last_signature = sig;
        true
    }
}

/// Strips any stray trailing Skydive status dot (`●`) and surrounding whitespace.
fn strip_trailing_skydive_dot(raw: &str) -> &str {
    let mut s = raw.trim();
    while let Some(stripped) = s.strip_suffix('●') {
        s = stripped.trim_end();
    }
    s
}

fn first_pointer_target(elements: &[Value]) -> Option<(f64, f64)> {
    for el in elements {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match kind.as_str() {
            "arrow" | "arc" => {
                if let Some((tx, ty)) = pointer_target_coords(el) {
                    return Some((tx, ty));
                }
            }
            "circle" => {
                if let (Some(cx), Some(cy)) = (
                    el.get("x").and_then(Value::as_f64),
                    el.get("y").and_then(Value::as_f64),
                ) {
                    return Some((cx, cy));
                }
            }
            "rect" | "box" | "fill" | "spotlight" => {
                if let Some([x1, y1, x2, y2]) = rectangles::explicit_bounds(el) {
                    return Some(((x1 + x2) * 0.5, (y1 + y2) * 0.5));
                }
                if let (Some(x), Some(y)) = (
                    el.get("x").and_then(Value::as_f64),
                    el.get("y").and_then(Value::as_f64),
                ) {
                    return Some((x, y));
                }
            }
            _ => {}
        }
    }
    None
}

fn rects_overlap_norm(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

fn rect_overlap_area_norm(a: [f64; 4], b: [f64; 4]) -> f64 {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    w * h
}

// Estimate in logical points, just like AppKit. A Retina backing scale
// must not change the space reserved for a card or its target.
fn line_points(text: &str, pt: f64) -> f64 {
    text.chars()
        .map(|c| match c {
            ' ' => 0.32,
            'A'..='Z' => 0.72,
            _ if c.is_ascii() => 0.57,
            _ => 1.0,
        })
        .sum::<f64>()
        * pt
}

fn badge_width(el: &Value) -> f64 {
    el.get("max_width")
        .and_then(Value::as_f64)
        .map(|w| w.clamp(120.0, 360.0))
        .unwrap_or(320.0)
}

fn estimate_badge_norm_size(text: &str, geom: DisplayGeometry, width: f64) -> (f64, f64) {
    let content = line_points(text, 16.5);
    let rows = (content / (width - 40.)).ceil().max(1.);
    (
        (content + 40.).clamp(64., width) * 1000. / geom.logical_width.max(1.),
        (24. + rows * 25.) * 1000. / geom.logical_height.max(1.),
    )
}

/// Keeps spatial callout badges cleanly OUTSIDE sibling `rect`/`circle` target boxes (and other
/// already-placed badges/cards) so callout tags NEVER print over the webpage text they point to!
fn place_label_badge_avoiding_targets(
    raw_x: f64,
    raw_y: f64,
    bw: f64,
    bh: f64,
    target_boxes: &[[f64; 4]],
    occupied: &[[f64; 4]],
) -> [f64; 4] {
    let clamp_rect = |x: f64, y: f64| -> [f64; 4] {
        let cx = x.clamp(12.0, (988.0 - bw).max(12.0));
        let cy = y.clamp(38.0, (960.0 - bh).max(38.0));
        [cx, cy, cx + bw, cy + bh]
    };
    let padded = |b: [f64; 4], pad: f64| -> [f64; 4] {
        [
            (b[0] - pad).max(0.0),
            (b[1] - pad).max(0.0),
            (b[2] + pad).min(1000.0),
            (b[3] + pad).min(1000.0),
        ]
    };
    let initial = clamp_rect(raw_x, raw_y);
    let collides_target = target_boxes
        .iter()
        .find(|&&tb| rects_overlap_norm(initial, padded(tb, 4.0)))
        .copied();
    let collides_occupied = occupied
        .iter()
        .any(|&ob| rects_overlap_norm(initial, padded(ob, 3.0)));
    if collides_target.is_none() && !collides_occupied {
        return initial;
    }

    let anchor = collides_target.unwrap_or([raw_x, raw_y, raw_x + 40.0, raw_y + 24.0]);
    let gap = 5.0;
    let candidates = [
        // 1. Just above left-aligned (classic Figma/Skydive callout pill)
        clamp_rect(anchor[0], anchor[1] - bh - gap),
        // 2. Just to the right, vertically aligned with top/mid
        clamp_rect(anchor[2] + gap + 2.0, anchor[1]),
        // 3. Just below left-aligned
        clamp_rect(anchor[0], anchor[3] + gap),
        // 4. Just to the left
        clamp_rect(anchor[0] - bw - gap - 2.0, anchor[1]),
        // 5. Just above right-aligned
        clamp_rect(anchor[2] - bw, anchor[1] - bh - gap),
        // 6. Right side vertically centered
        clamp_rect(anchor[2] + gap + 2.0, (anchor[1] + anchor[3] - bh) * 0.5),
        // 7. Below right-aligned
        clamp_rect(anchor[2] - bw, anchor[3] + gap),
        // 8. Above shifted further up to escape stacked sibling badge
        clamp_rect(anchor[0], anchor[1] - bh * 2.0 - gap * 2.0),
    ];

    let mut best = candidates[0];
    let mut best_score = f64::INFINITY;
    for cand in candidates {
        let mut penalty = 0.0;
        for &tb in target_boxes {
            penalty += rect_overlap_area_norm(cand, padded(tb, 3.0)) * 20.0;
        }
        for &ob in occupied {
            penalty += rect_overlap_area_norm(cand, padded(ob, 2.0)) * 12.0;
        }
        let dist = ((cand[0] - raw_x).hypot(cand[1] - raw_y)) * 0.05;
        let score = penalty + dist;
        if score < best_score {
            best_score = score;
            best = cand;
        }
    }
    best
}

/// Consolidates multiple platters (or standalone labels promoted to platters) emitted within a
/// single `screen_draw` call into ONE unified Dark Obsidian summary platter, preventing fragmented
/// multi-pill clutter along screen edges.
fn consolidate_platters(elements: &[Value], has_spatial_pointer: bool) -> Vec<Value> {
    let is_platter_like = |el: &Value| -> bool {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if kind == "platter" {
            return true;
        }
        if kind == "label" {
            let txt =
                strip_trailing_skydive_dot(el.get("text").and_then(Value::as_str).unwrap_or(""));
            return !txt.is_empty() && should_promote_label_to_platter(txt, has_spatial_pointer);
        }
        false
    };
    let platter_count = elements.iter().filter(|el| is_platter_like(el)).count();
    if platter_count < 2 {
        return elements.to_vec();
    }

    let mut merged_items: Vec<String> = Vec::new();
    let mut first_id: Option<String> = None;
    let mut first_title: Option<String> = None;
    let mut insert_pos: Option<usize> = None;
    let mut out: Vec<Value> = Vec::with_capacity(elements.len());

    for el in elements {
        if !is_platter_like(el) {
            out.push(el.clone());
            continue;
        }
        if insert_pos.is_none() {
            insert_pos = Some(out.len());
        }
        if first_id.is_none() {
            first_id = el
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if kind == "label" {
            let txt =
                strip_trailing_skydive_dot(el.get("text").and_then(Value::as_str).unwrap_or(""));
            for line in txt
                .lines()
                .map(strip_trailing_skydive_dot)
                .filter(|s| !s.is_empty())
            {
                merged_items.push(line.to_owned());
            }
            continue;
        }
        let title =
            strip_trailing_skydive_dot(el.get("title").and_then(Value::as_str).unwrap_or(""));
        let body = strip_trailing_skydive_dot(el.get("body").and_then(Value::as_str).unwrap_or(""));
        let items: Vec<String> = el
            .get("items")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(strip_trailing_skydive_dot))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let subtitle =
            strip_trailing_skydive_dot(el.get("subtitle").and_then(Value::as_str).unwrap_or(""));
        if !items.is_empty() || !subtitle.is_empty() {
            if first_title.is_none() && !title.is_empty() {
                first_title = Some(title.to_owned());
            } else if !title.is_empty() {
                merged_items.push(format!("**{title}**"));
            }
            merged_items.extend(
                [subtitle, body]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
            merged_items.extend(items);
        } else if !title.is_empty() && !body.is_empty() {
            merged_items.push(format!("**{title}**：{body}"));
        } else if !title.is_empty() {
            merged_items.push(title.to_owned());
        } else if !body.is_empty() {
            merged_items.push(body.to_owned());
        }
    }

    if !merged_items.is_empty() {
        let mut combined = json!({
            "kind": "platter",
            "title": first_title.unwrap_or_else(|| "核心要点".to_owned()),
            "title_style": "title1",
            "subtitle": "",
            "body": "",
            "items": merged_items,
        });
        if let Some(id) = first_id {
            combined["id"] = json!(id);
        }
        let pos = insert_pos.unwrap_or(0).min(out.len());
        out.insert(pos, combined);
    }
    out
}

/// Returns true when the draw batch contains a directional vector pointer (`arrow`/`arc`/`circle`/`rect`/`spotlight`).
fn has_spatial_pointer_element(elements: &[Value]) -> bool {
    elements.iter().any(|el| {
        matches!(
            el.get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "arrow" | "arc" | "circle" | "rect" | "box" | "fill" | "spotlight"
        )
    })
}

/// Bare floating `label` typography is reserved strictly for tiny single-line directional tags
/// paired with a spatial pointer (<= 16 chars). All standalone replies, multi-line answers,
/// and longer explanations automatically render inside a clean Apple Liquid Glass `platter`.
fn should_promote_label_to_platter(text: &str, has_spatial_pointer: bool) -> bool {
    let cleaned = strip_trailing_skydive_dot(text);
    if !has_spatial_pointer {
        return true;
    }
    cleaned.contains('\n') || cleaned.chars().count() > 16
}

/// When a model dumps multiple labeled sentences into a single dense `body` paragraph
/// (e.g. `"模型上新：A、B。12.16 升级：C。API 上线：D。"`), splits them into scannable
/// bold-prefixed bullet `items` so platters never degrade into an unreadable wall of tiny text.
fn split_dense_body_into_items(body: &str) -> (String, Vec<String>) {
    let trimmed = body.trim();
    if trimmed.chars().count() < 28 {
        return (trimmed.to_owned(), Vec::new());
    }
    let parts: Vec<&str> = trimmed
        .split(['。', '；', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return (trimmed.to_owned(), Vec::new());
    }
    let labeled_count = parts
        .iter()
        .filter(|p| {
            p.find(['：', ':']).is_some_and(|idx| {
                let head = p[..idx].trim();
                !head.is_empty() && head.chars().count() <= 14
            })
        })
        .count();
    if labeled_count < 2 {
        return (trimmed.to_owned(), Vec::new());
    }
    let items: Vec<String> = parts
        .into_iter()
        .map(|p| {
            if let Some(idx) = p.find(['：', ':']) {
                let sep_len = p[idx..].chars().next().map(char::len_utf8).unwrap_or(1);
                let head = p[..idx].trim().trim_matches('*').trim();
                let tail = p[idx + sep_len..].trim();
                if !head.is_empty() && head.chars().count() <= 14 && !tail.is_empty() {
                    return format!("**{head}**：{tail}");
                }
            }
            p.to_owned()
        })
        .collect();
    (String::new(), items)
}

/// Converts plain or multi-line answer text into clean `(title, body, items)` for a Liquid Glass platter.
fn text_to_platter_fields(raw: &str) -> (String, String, Vec<String>) {
    let lines: Vec<String> = raw
        .lines()
        .map(|l| {
            let s = strip_trailing_skydive_dot(l.trim().trim_start_matches('#').trim());
            let s = s
                .strip_prefix("- ")
                .or_else(|| s.strip_prefix("* "))
                .or_else(|| s.strip_prefix("• "))
                .or_else(|| s.strip_prefix("· "))
                .unwrap_or(s);
            strip_trailing_skydive_dot(s).to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect();

    if lines.is_empty() {
        return (String::new(), String::new(), Vec::new());
    }
    if lines.len() == 1 {
        let only = &lines[0];
        if only.chars().count() <= 36 {
            return (String::new(), only.clone(), Vec::new());
        }
        if let Some(idx) = only.find(['：', ':', '。']) {
            let split_at = idx + only[idx..].chars().next().map(char::len_utf8).unwrap_or(1);
            let head = only[..split_at].trim_end_matches(['：', ':', '。']).trim();
            let tail = only[split_at..].trim();
            if !head.is_empty() && head.chars().count() <= 20 && !tail.is_empty() {
                return (head.to_owned(), tail.to_owned(), Vec::new());
            }
        }
        return (String::new(), only.clone(), Vec::new());
    }

    // The native body now scrolls. Keep the entire response for display
    // and copying, including the last row of a streaming update.
    if lines[0].chars().count() <= 26 {
        let mut lines = lines.into_iter();
        let first = lines.next().unwrap_or_default();
        if lines.len() == 1 {
            (first, lines.next().unwrap_or_default(), Vec::new())
        } else {
            (first, String::new(), lines.collect())
        }
    } else {
        (String::new(), String::new(), lines)
    }
}

// The same footprint is used during streaming and on settlement. Keep
// the anchor while it fits, but never lock in a two-character placeholder.
struct PlatterPlacement<'a> {
    luma_sig: &'a [u8],
    motion: Option<&'a [u8]>,
    sibling_target: Option<(f64, f64)>,
}

impl PlatterPlacement<'_> {
    fn place(
        &self,
        el: &Value,
        locked: Option<&LockedStreamAnchor>,
        (width, height): (f64, f64),
        occupied: &[[f64; 4]],
    ) -> [f64; 4] {
        let proposed = locked.map(|a| a.rect_norm).or_else(|| {
            markers::kind(el)
                .eq_ignore_ascii_case("platter")
                .then(|| rectangles::explicit_bounds(el))?
        });
        if let Some([x, y, right, bottom]) = proposed {
            let w = (right - x).max(width);
            let h = (bottom - y).max(height);
            let left = x.min(988.0 - w).max(0.0);
            let top = y.min(950.0 - h).max(0.0);
            let rect = [left, top, left + w, top + h];
            if !occupied.iter().any(|&r| rects_overlap_norm(rect, r)) {
                return rect;
            }
        }
        let near = el["near_x"]
            .as_f64()
            .zip(el["near_y"].as_f64())
            .or(self.sibling_target);
        find_open_space_with_motion(self.luma_sig, self.motion, width, height, near, occupied)
            .as_array()
    }

    fn preview<'a>(
        &self,
        anchors: &'a mut HashMap<usize, LockedStreamAnchor>,
        idx: usize,
        id: &str,
        el: &Value,
        size: (f64, f64),
        occupied: &mut Vec<[f64; 4]>,
    ) -> &'a LockedStreamAnchor {
        let rect_norm = self.place(el, anchors.get(&idx), size, occupied);
        occupied.push(rect_norm);
        let anchor = anchors.entry(idx).or_insert_with(|| LockedStreamAnchor {
            element_id: id.to_owned(),
            rect_norm,
            dark_bg: true,
            max_width: 340.,
        });
        anchor.rect_norm = rect_norm;
        anchor
    }
}

/// Layout upper bounds for DDPlatterWidth and DDSkydiveLayoutPlatter.
/// Leave a separate line for controls only if a title is absent. The
/// subtitle and answer can use the full width below the header.
fn estimate_platter_norm_size(
    title: &str,
    subtitle: &str,
    body: &str,
    items: &[String],
    geom: DisplayGeometry,
) -> (f64, f64) {
    let max_line = |s: &str, pt| s.lines().map(|l| line_points(l, pt)).fold(0., f64::max);
    let width = (max_line(title, 22.) + 142.)
        .max(max_line(subtitle, 17.) + 50.)
        .max(max_line(body, 18.) + 50.)
        .max(
            items
                .iter()
                .map(|s| max_line(s, 18.) + 78.)
                .fold(0., f64::max),
        )
        .clamp(220., 600.)
        .min(geom.logical_width * 0.62);
    let lines = |s: &str, pt, inset: f64| {
        let available = (width - inset).max(30.);
        s.lines()
            .map(|line| (line_points(line, pt) / available).ceil().max(1.))
            .sum::<f64>()
    };
    let header = if title.is_empty() {
        46.
    } else {
        26. + lines(title, 22., 142.) * 32.
    };
    let mut height = header + 20. + lines(subtitle, 17., 50.) * 33. + lines(body, 18., 50.) * 34.;
    for item in items {
        if height >= 440. {
            break;
        }
        height += lines(item, 18., 78.) * 35.;
    }
    (
        width * 1000. / geom.logical_width.max(1.),
        (height.min(440.) * 1000. / geom.logical_height.max(1.)).min(560.),
    )
}

/// Computes the point on a `[x1, y1, x2, y2]` box edge closest to `(tx, ty)`.
pub(crate) fn box_edge_toward(r: [f64; 4], tx: f64, ty: f64) -> (f64, f64) {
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

fn pointer_target_coords(el: &Value) -> Option<(f64, f64)> {
    el.get("to_x")
        .and_then(Value::as_f64)
        .zip(el.get("to_y").and_then(Value::as_f64))
        .or_else(|| {
            el.get("x")
                .and_then(Value::as_f64)
                .zip(el.get("y").and_then(Value::as_f64))
        })
}

/// Resolves a model `screen_draw` payload against the live desktop frame and pushes it
/// to the native macOS Skydive canvas (`doudive_skydive_canvas.m`).
pub(crate) fn apply_screen_draw(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
) -> anyhow::Result<ScreenDrawOutcome> {
    apply_screen_draw_with_stream_anchors(
        frames,
        payload_json,
        front_window_id,
        front_bundle,
        None,
        None,
    )
}

/// Finalizes a `screen_draw` payload while optionally reusing locked streaming anchors and snapping
/// pointer tips (`arc`/`arrow`/`circle`/`rect`/`spotlight`) onto verified `[AX_TREE]` controls.
pub(crate) fn apply_screen_draw_with_stream_anchors(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
    preview: Option<&ScreenDrawStreamPreview>,
) -> anyhow::Result<ScreenDrawOutcome> {
    let mut raw = serde_json::from_str(payload_json)?;
    markers::normalize(&mut raw, None, "")?;
    let group = preview
        .map(|p| p.group_id.clone())
        .unwrap_or_else(next_draw_group);
    CanvasTurn::new(frames, front_window_id, front_bundle, ax_snap)
        .submit(&raw, preview, &group, None)
}

fn submit_payload(
    resolved: (Value, Option<String>, String, usize),
    group: &str,
    plan: Option<&crate::presentation::MarkerPlan>,
) -> Result<ScreenDrawOutcome> {
    let (mut payload, spoken, memory_summary, rendered_count) = resolved;
    payload["group_id"] = json!(group);
    let marks: Vec<_> = payload["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            use crate::presentation::MarkerStyle;
            match markers::kind(item) {
                "arrow" => Some(MarkerStyle::Arrow),
                "arc" if item["from_x"].is_number() && item["arrow"] != false => {
                    Some(MarkerStyle::Arrow)
                }
                "circle" => Some(MarkerStyle::Circle),
                "rect" | "box" | "spotlight" => Some(MarkerStyle::Frame),
                _ => None,
            }
        })
        .collect();
    if let Some(plan) = plan {
        anyhow::ensure!(
            plan.satisfied_by(&marks),
            "可核实的标注数量或样式与请求不符，请一次提供全部目标与各自的样式"
        );
    }
    let transient = payload["transient"] == true;
    let receipt = bridge::skydive_canvas_apply_json(&payload.to_string());
    Ok(ScreenDrawOutcome {
        receipt,
        spoken,
        memory_summary,
        rendered_count,
        marks,
        transient,
    })
}

#[cfg(test)]
fn resolve_screen_draw_payload(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
    already_cleared_by_stream: bool,
    locked_anchors: Option<&HashMap<usize, LockedStreamAnchor>>,
) -> anyhow::Result<(Value, Option<String>, String, usize)> {
    let mut raw: Value = serde_json::from_str(payload_json)?;
    markers::normalize(&mut raw, None, "")?;
    resolve_prepared(
        frames,
        &raw,
        front_window_id,
        front_bundle,
        ax_snap,
        already_cleared_by_stream,
        locked_anchors,
    )
}

fn resolve_prepared(
    frames: &FrameHub,
    raw: &Value,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
    already_cleared_by_stream: bool,
    locked_anchors: Option<&HashMap<usize, LockedStreamAnchor>>,
) -> anyhow::Result<(Value, Option<String>, String, usize)> {
    let frame = frames.latest();
    let geom = frame.as_ref().map(|f| f.geometry).unwrap_or_default();
    let luma_sig: &[u8] = frame.as_ref().map(|f| f.luma_sig.as_slice()).unwrap_or(&[]);
    let motion_map = frames.recent_motion_map(MOTION_HISTORY_WINDOW);

    // Removing specific entries is a patch unless clear=true was explicit.
    let clear = !already_cleared_by_stream
        && raw
            .get("clear")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| raw["remove_ids"].as_array().is_none_or(Vec::is_empty));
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
    let mut placed_cards: Vec<(String, [f64; 4])> = Vec::new();
    let mut resolved_elements: Vec<Value> = Vec::new();
    let mut summary_parts: Vec<String> = Vec::new();

    if let Some(raw_arr) = raw.get("elements").and_then(Value::as_array) {
        let has_spatial_pointer = has_spatial_pointer_element(raw_arr);
        let consolidated = consolidate_platters(raw_arr, has_spatial_pointer);
        let arr = consolidated.as_slice();
        // Pass 0: collect explicit (AX-snapped when possible) target shapes as soft avoid areas so
        // auto-placed platters/labels NEVER land on top of the buttons they are pointing to.
        let mut target_avoids: Vec<[f64; 4]> = Vec::new();
        let mut exact_target_boxes: Vec<[f64; 4]> = Vec::new();
        let mut sibling_target: Option<(f64, f64)> = None;
        let rect_targets = rectangles::resolve_rectangles(arr, ax_snap, frame.as_deref());
        let aims: Vec<_> = arr
            .iter()
            .map(|el| {
                if !matches!(
                    markers::kind(el).to_ascii_lowercase().as_str(),
                    "circle" | "arrow" | "arc" | "line"
                ) {
                    return None;
                }
                markers::Aim::resolve(el, ax_snap)
            })
            .collect();
        for (idx, el) in arr.iter().enumerate() {
            let kind = markers::kind(el).to_ascii_lowercase();
            let (area, margin) = if let Some(rect) = rect_targets[idx] {
                (rect.bounds, 16.)
            } else if let Some(aim) = aims[idx].filter(|_| kind != "line") {
                let (cx, cy) = aim.point;
                if let Some(bounds) = aim.bounds {
                    (bounds, 24.)
                } else {
                    let r = if kind == "circle" || el.get("radius").is_some() {
                        28.
                    } else {
                        12.
                    };
                    ([cx - r, cy - r, cx + r, cy + r], 28.)
                }
            } else {
                continue;
            };
            let [l, t, r, b] = area;
            sibling_target.get_or_insert(((l + r) * 0.5, (t + b) * 0.5));
            exact_target_boxes.push(area);
            target_avoids.push([
                (l - margin).max(0.),
                (t - margin).max(0.),
                (r + margin).min(1000.),
                (b + margin).min(1000.),
            ]);
        }
        used_norm.extend(target_avoids.iter().copied());
        let mut badge_occupied: Vec<[f64; 4]> = Vec::new();

        let layout = PlatterPlacement {
            luma_sig,
            motion: motion_map.as_deref(),
            sibling_target,
        };

        // Pass 1: resolve all `label` and `platter` cards FIRST so arrows/arcs always have a
        // rendered `from_element_id` regardless of JSON element ordering.
        for (idx, el) in arr.iter().enumerate() {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !matches!(kind.as_str(), "label" | "platter") {
                continue;
            }
            let locked = locked_anchors.and_then(|m| m.get(&idx));
            let card_id = el
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| locked.map(|a| a.element_id.clone()))
                .unwrap_or_else(|| format!("sky_card_{idx}"));

            match kind.as_str() {
                "label" => {
                    let raw_text = el
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let text = strip_trailing_skydive_dot(raw_text);
                    if text.is_empty() {
                        continue;
                    }
                    if should_promote_label_to_platter(text, has_spatial_pointer) {
                        let (title, body, items) = text_to_platter_fields(text);
                        let (est_w, est_h) =
                            estimate_platter_norm_size(&title, "", &body, &items, geom);
                        let r = layout.place(el, locked, (est_w, est_h), &used_norm);
                        used_norm.push(r);
                        badge_occupied.push(r);
                        placed_cards.push((card_id.clone(), r));
                        let (lx1, ly1) = geom.norm_to_logical(r[0], r[1]);
                        let (lx2, ly2) = geom.norm_to_logical(r[2], r[3]);
                        let obj = json!({
                            "id": card_id,
                            "kind": "platter",
                            "x1": lx1,
                            "y1": ly1,
                            "x2": lx2,
                            "y2": ly2,
                            "title": title,
                            "title_style": "title1",
                            "subtitle": "",
                            "body": body,
                            "items": items,
                            "dark_bg": true,
                            "streaming": false,
                        });
                        summary_parts.push(text.chars().take(48).collect());
                        resolved_elements.push(obj);
                        continue;
                    }
                    let style = el.get("style").and_then(Value::as_str).unwrap_or("title2");
                    let size = el.get("size").and_then(Value::as_f64);
                    let emphasized = el
                        .get("emphasized")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let align = el.get("align").and_then(Value::as_str).unwrap_or("left");
                    let (est_w, est_h) = estimate_badge_norm_size(text, geom, badge_width(el));

                    let expanded = locked.map(|a| {
                        let [x, y, _, _] = a.rect_norm;
                        [x, y, x + est_w, y + est_h]
                    });
                    let rect_norm = if let Some(rect) = expanded.filter(|r| {
                        r[2] <= 988.
                            && r[3] <= 960.
                            && !used_norm.iter().any(|&ob| rects_overlap_norm(*r, ob))
                    }) {
                        rect
                    } else {
                        match (
                            el.get("x").and_then(Value::as_f64),
                            el.get("y").and_then(Value::as_f64),
                        ) {
                            (Some(x), Some(y)) => place_label_badge_avoiding_targets(
                                x,
                                y,
                                est_w,
                                est_h,
                                &exact_target_boxes,
                                &badge_occupied,
                            ),
                            _ => {
                                let near = el
                                    .get("near_x")
                                    .and_then(Value::as_f64)
                                    .zip(el.get("near_y").and_then(Value::as_f64))
                                    .or(sibling_target);
                                let open = find_open_space_with_motion(
                                    luma_sig,
                                    motion_map.as_deref(),
                                    est_w,
                                    est_h,
                                    near,
                                    &used_norm,
                                );
                                place_label_badge_avoiding_targets(
                                    open.x1,
                                    open.y1,
                                    est_w,
                                    est_h,
                                    &exact_target_boxes,
                                    &badge_occupied,
                                )
                            }
                        }
                    };
                    let (nx, ny) = (rect_norm[0], rect_norm[1]);
                    used_norm.push(rect_norm);
                    badge_occupied.push(rect_norm);
                    placed_cards.push((card_id.clone(), rect_norm));
                    let (lx, ly) = geom.norm_to_logical(nx, ny);
                    let max_width = badge_width(el);
                    let mut obj = json!({
                        "id": card_id,
                        "kind": "label",
                        "x": lx,
                        "y": ly,
                        "max_width": max_width,
                        "text": text,
                        "style": style,
                        "emphasized": emphasized,
                        "align": align,
                        "dark_bg": true,
                        "streaming": false,
                    });
                    if let Some(sz) = size {
                        obj["size"] = json!(sz);
                    }
                    if let Some(col) = el.get("color").and_then(Value::as_str) {
                        obj["color"] = json!(col);
                    }
                    summary_parts.push(text.chars().take(48).collect());
                    resolved_elements.push(obj);
                }
                "platter" => {
                    let title = strip_trailing_skydive_dot(
                        el.get("title")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or(""),
                    );
                    let title_style = el
                        .get("title_style")
                        .and_then(Value::as_str)
                        .unwrap_or("title1");
                    let subtitle = strip_trailing_skydive_dot(
                        el.get("subtitle")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or(""),
                    );
                    let raw_body = strip_trailing_skydive_dot(
                        el.get("body")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or(""),
                    );
                    let raw_items: Vec<String> = el
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(strip_trailing_skydive_dot))
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let (body, items) = if raw_items.is_empty() && !raw_body.is_empty() {
                        split_dense_body_into_items(raw_body)
                    } else {
                        (raw_body.to_owned(), raw_items)
                    };

                    let (est_w, est_h) =
                        estimate_platter_norm_size(title, subtitle, &body, &items, geom);
                    let r = layout.place(el, locked, (est_w, est_h), &used_norm);
                    used_norm.push(r);
                    badge_occupied.push(r);
                    placed_cards.push((card_id.clone(), r));
                    let (lx1, ly1) = geom.norm_to_logical(r[0], r[1]);
                    let (lx2, ly2) = geom.norm_to_logical(r[2], r[3]);
                    let mut obj = json!({
                        "id": card_id,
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
                        "dark_bg": true,
                        "streaming": false,
                    });
                    if let Some(tint) = el.get("tint").and_then(Value::as_str) {
                        obj["tint"] = json!(tint);
                    }
                    if let Some(rad) = el.get("radius").and_then(Value::as_f64) {
                        obj["radius"] = json!(rad);
                    }
                    if !title.is_empty() {
                        summary_parts.push(title.chars().take(48).collect());
                    } else if !body.is_empty() {
                        summary_parts.push(body.chars().take(48).collect());
                    }
                    resolved_elements.push(obj);
                }
                _ => {}
            }
        }

        // Limit point-only radii by actual neighbour distance, in logical
        // points. The number of targets never changes a requested shape.
        let circle_logical_centers: Vec<_> = arr
            .iter()
            .enumerate()
            .filter(|(_, el)| markers::kind(el).eq_ignore_ascii_case("circle"))
            .filter_map(|(idx, _)| {
                let (x, y) = aims[idx]?.point;
                Some((idx, geom.norm_to_logical(x, y)))
            })
            .collect();

        // Pass 2: resolve all spatial vectors & highlighters (`arc`, `arrow`, `line`, `polyline`,
        // `circle`, `rect`, `spotlight`) with 4-tier AX snapping and exact real-card edge binding.
        for (idx, el) in arr.iter().enumerate() {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if matches!(kind.as_str(), "label" | "platter") {
                continue;
            }
            let locked = locked_anchors.and_then(|m| m.get(&idx));
            let id = el
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| locked.map(|a| a.element_id.clone()));
            match kind.as_str() {
                "arc"
                    if el.get("radius").is_some()
                        && (el.get("start_angle").is_some() || el.get("end_angle").is_some()) =>
                {
                    let (Some(nx), Some(ny), Some(rad)) = (
                        el.get("x").and_then(Value::as_f64),
                        el.get("y").and_then(Value::as_f64),
                        el.get("radius").and_then(Value::as_f64),
                    ) else {
                        continue;
                    };
                    if !nx.is_finite() || !ny.is_finite() || !rad.is_finite() || rad <= 0.0 {
                        continue;
                    }
                    let (lx, ly) = geom.norm_to_logical(nx, ny);
                    let start_angle = el
                        .get("start_angle")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0);
                    let end_angle = el
                        .get("end_angle")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .unwrap_or(180.0);
                    let mut obj = json!({
                        "kind": "arc",
                        "x": lx,
                        "y": ly,
                        "radius": rad.clamp(8.0, 400.0),
                        "start_angle": start_angle,
                        "end_angle": end_angle,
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
                "arrow" | "arc" | "line" => {
                    let Some(aim) = aims[idx] else {
                        continue;
                    };
                    let (tx, ty) = aim.point;
                    let target_rect_logical = aim.bounds.map(|[l, t, r, b]| {
                        let (x1, y1) = geom.norm_to_logical(l, t);
                        let (x2, y2) = geom.norm_to_logical(r, b);
                        [x1, y1, x2, y2]
                    });
                    let source =
                        el["from_x"]
                            .as_f64()
                            .zip(el["from_y"].as_f64())
                            .filter(|&(x, y)| {
                                (0.0..=1000.0).contains(&x) && (0.0..=1000.0).contains(&y)
                            });
                    // Only a connector can infer its source from the explanation.
                    // Standalone pointers are placed beside the actual target.
                    let nearest = (kind == "arc" && source.is_none())
                        .then(|| {
                            placed_cards.iter().min_by(|(_, a), (_, b)| {
                                let dist = |v: &[f64; 4]| {
                                    ((v[0] + v[2]) * 0.5 - tx).hypot((v[1] + v[3]) * 0.5 - ty)
                                };
                                dist(a).total_cmp(&dist(b))
                            })
                        })
                        .flatten();
                    let (fx, fy, from_element_id) = if let Some((x, y)) = source {
                        (x, y, None)
                    } else if let Some((cid, card)) = nearest {
                        let (ex, ey) = box_edge_toward(*card, tx, ty);
                        (ex, ey, Some(cid.clone()))
                    } else if kind != "line" && el["arrow"].as_bool() != Some(false) {
                        let (x, y) = geom.norm_to_logical(tx, ty);
                        let bounds = target_rect_logical.unwrap_or([x, y, x, y]);
                        let mut avoid =
                            crate::live_runner::collect_callout_obstacles(geom, bounds, ax_snap);
                        for [l, t, r, b] in &exact_target_boxes {
                            let (x1, y1) = geom.norm_to_logical(*l, *t);
                            let (x2, y2) = geom.norm_to_logical(*r, *b);
                            avoid.push([x1, y1, x2, y2]);
                        }
                        let mut obj = json!({"kind":"arrow","standalone":true,"to_x":x,"to_y":y,
                            "target_rect":bounds,"avoid":avoid});
                        for field in ["width", "color"] {
                            if let Some(v) = el.get(field) {
                                obj[field] = v.clone();
                            }
                        }
                        if let Some(eid) = id {
                            obj["id"] = json!(eid);
                        }
                        resolved_elements.push(obj);
                        continue;
                    } else {
                        continue;
                    };
                    let (lfx, lfy) = geom.norm_to_logical(fx, fy);
                    let (ltx, lty) = if let Some(tbox) = target_rect_logical {
                        let padded = [tbox[0] - 5.0, tbox[1] - 5.0, tbox[2] + 5.0, tbox[3] + 5.0];
                        box_edge_toward(padded, lfx, lfy)
                    } else {
                        geom.norm_to_logical(tx, ty)
                    };
                    if (ltx - lfx).hypot(lty - lfy) < 6.0 {
                        continue;
                    }
                    let mut obj = json!({
                        "kind": kind,
                        "from_x": lfx,
                        "from_y": lfy,
                        "to_x": ltx,
                        "to_y": lty,
                    });
                    if let Some(cid) = from_element_id {
                        obj["from_element_id"] = json!(cid);
                    }
                    if let Some(tbox) = target_rect_logical {
                        obj["target_rect"] = json!(tbox);
                    }
                    if let Some(b) = el.get("bend").and_then(Value::as_f64) {
                        if b.is_finite() {
                            obj["bend"] = json!(b.clamp(-0.36, 0.36));
                        }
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
                    let Some(aim) = aims[idx] else {
                        continue;
                    };
                    let (lx, ly) = geom.norm_to_logical(aim.point.0, aim.point.1);
                    let mut obj = if let Some([l, t, r, b]) = aim.bounds {
                        let (x1, y1) = geom.norm_to_logical(l, t);
                        let (x2, y2) = geom.norm_to_logical(r, b);
                        json!({"kind":"circle","x":lx,"y":ly,"target_rect":[x1,y1,x2,y2],"ax_snapped":aim.ax_snapped})
                    } else {
                        let distance = circle_logical_centers
                            .iter()
                            .filter(|(other, _)| *other != idx)
                            .map(|(_, (x, y))| (lx - x).hypot(ly - y))
                            .fold(f64::INFINITY, f64::min);
                        let max_radius = (distance * 0.40).clamp(6., 48.);
                        let radius = el["radius"]
                            .as_f64()
                            .filter(|r| *r > 0.)
                            .unwrap_or(23.)
                            .clamp(6., max_radius);
                        json!({"kind":"circle","x":lx,"y":ly,"radius":radius,"ax_snapped":false})
                    };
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
                "rect" | "box" | "fill" | "spotlight" => {
                    let Some(target) = rect_targets[idx] else {
                        continue;
                    };
                    let [rx1, ry1, rx2, ry2] = target.bounds;
                    let (lx1, ly1) = geom.norm_to_logical(rx1, ry1);
                    let (lx2, ly2) = geom.norm_to_logical(rx2, ry2);
                    let mut obj = json!({
                        "kind": kind,
                        "x1": lx1,
                        "y1": ly1,
                        "x2": lx2,
                        "y2": ly2,
                        "ax_snapped": target.ax_snapped,
                        "enclose": el["_printed"]==true,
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
                    if let Some(w) = target.stroke {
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

    let avg_luma = if luma_sig.is_empty() {
        160.0
    } else {
        luma_sig.iter().map(|&b| f64::from(b)).sum::<f64>() / (luma_sig.len() as f64)
    };
    let rendered_count = resolved_elements.len();
    let mut ids = std::collections::HashSet::new();
    for id in resolved_elements.iter().filter_map(|el| el["id"].as_str()) {
        anyhow::ensure!(id.is_empty() || ids.insert(id), "同一批标注不能共用元素 ID");
    }
    anyhow::ensure!(
        rendered_count > 0
            || !remove_ids.is_empty()
            || raw["elements"].as_array().is_none_or(Vec::is_empty),
        "无法定位标注。矩形需提供可见目标的 AX ID 或完整的 x1,y1,x2,y2 两角坐标"
    );
    let transient = matches!(resolved_elements.as_slice(),[el] if el["standalone"]==true)
        || (markers::purpose(raw).is_some() && rendered_count == 1);
    if markers::purpose(raw).is_some() {
        anyhow::ensure!(
            raw["elements"]
                .as_array()
                .is_some_and(|a| a.len() == rendered_count),
            "部分目标缺少可靠的位置，请重新确认后再标注"
        );
    }
    let payload = json!({
        "clear": clear,
        "transient":transient,
        "remove_ids": remove_ids,
        "attach_window_id": if attach_window { front_window_id.unwrap_or(0) } else { 0 },
        "attach_bundle_id": if attach_window { front_bundle.unwrap_or("") } else { "" },
        "display_origin_x": geom.origin_x,
        "display_origin_y": geom.origin_y,
        "display_width": geom.logical_width,
        "display_height": geom.logical_height,
        "dark_bg": avg_luma < 132.0,
        "elements": resolved_elements,
    });
    let memory_summary = if !summary_parts.is_empty() {
        summary_parts.join("；")
    } else if let Some(s) = &spoken {
        s.chars().take(60).collect()
    } else if clear && rendered_count == 0 {
        "已清空屏幕画布".into()
    } else {
        format!("屏幕绘制 {rendered_count} 项视觉元素")
    };
    Ok((payload, spoken, memory_summary, rendered_count))
}

/// Renders a concise `done(summary)` or plain-text answer inside the unified Apple Liquid Glass
/// floating platter (compact glass pill for short 1-liners, 24pt squircle card for multi-line answers).
pub(crate) fn present_skydive_reply(
    frames: &FrameHub,
    reply: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
) {
    let trimmed = strip_trailing_skydive_dot(reply);
    if trimmed.is_empty() {
        return;
    }
    let (platter_title, platter_body, platter_items) = text_to_platter_fields(trimmed);
    if platter_title.is_empty() && platter_body.is_empty() && platter_items.is_empty() {
        return;
    }
    let payload = json!({
        "clear": true,
        "attach_window": false,
        "elements": [{
            "id": "reply_platter",
            "kind": "platter",
            "title": platter_title,
            "title_style": "title1",
            "body": platter_body,
            "items": platter_items
        }]
    });

    let _ = apply_screen_draw(frames, &payload.to_string(), front_window_id, front_bundle);
}

// ============================================================================
// Skydive-Grade 120Hz Physical Ink, Floating Whiteboards, Camera Stage & Cursor
// ============================================================================

static NEXT_INK_CALL_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_ink_op_prefix() -> String {
    let seq = NEXT_INK_CALL_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("ink_{seq}")
}

/// Returns `true` when `screen_ink` requests a destructive mutation (`clear: true`, `eraser`,
/// or `selection` cut) that must NOT execute against existing ink during Dry-Run mode.
pub(crate) fn screen_ink_is_destructive(payload_json: &str) -> bool {
    let Ok(raw) = serde_json::from_str::<Value>(payload_json) else {
        return false;
    };
    if raw.get("clear").and_then(Value::as_bool).unwrap_or(false) {
        return true;
    }
    raw.get("ops")
        .and_then(Value::as_array)
        .or_else(|| raw.get("strokes").and_then(Value::as_array))
        .is_some_and(|ops| {
            ops.iter().any(|op| {
                let tool = op.get("tool").and_then(Value::as_str).unwrap_or("");
                let gesture = op.get("gesture").and_then(Value::as_str).unwrap_or("");
                tool.eq_ignore_ascii_case("eraser")
                    || (tool.eq_ignore_ascii_case("selection")
                        && gesture.eq_ignore_ascii_case("cut"))
            })
        })
}

#[derive(Debug, Clone)]
pub(crate) struct ScreenInkOutcome {
    pub(crate) applied_ops: usize,
    pub(crate) receipt: u64,
    pub(crate) canvas_id: Option<String>,
    pub(crate) memory_summary: String,
}

fn prepare_screen_ink_payload(
    frames: &FrameHub,
    raw: &Value,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    already_cleared: bool,
    streaming: bool,
    op_prefix: &str,
) -> (Value, usize, Option<String>, String) {
    let latest = frames.latest();
    let geom = latest.as_ref().map(|f| f.geometry).unwrap_or_default();
    let avg_luma = latest
        .as_ref()
        .filter(|f| !f.luma_sig.is_empty())
        .map(|f| f.luma_sig.iter().map(|&b| f64::from(b)).sum::<f64>() / (f.luma_sig.len() as f64))
        .unwrap_or(160.0);

    let canvas_id = raw
        .get("canvas_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    // During incomplete streaming preview, NEVER commit an unaddressed `clear: true` before
    // `canvas_id` arrives (e.g. `{"clear":true,"ops":[...],"canvas_id":"canvas_1"}`), so an
    // off-screen whiteboard clear can never prematurely wipe desktop ink!
    let raw_clear = raw.get("clear").and_then(Value::as_bool).unwrap_or(false);
    let clear = !already_cleared && raw_clear && (!streaming || canvas_id.is_some());
    let attach_window = raw
        .get("attach_window")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let mut sanitized_ops = Vec::new();
    let mut text_snippets = Vec::new();
    let raw_ops = raw
        .get("ops")
        .and_then(Value::as_array)
        .or_else(|| raw.get("strokes").and_then(Value::as_array));

    if let Some(ops) = raw_ops {
        for (idx, op) in ops.iter().enumerate() {
            let Some(map) = op.as_object() else {
                continue;
            };
            let raw_tool = map
                .get("tool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("pen");
            // 1:1 Skydive InkTool normalization: silently alias legacy `"marker"` -> `"bg"`.
            let tool = if raw_tool.eq_ignore_ascii_case("marker") {
                "bg"
            } else {
                raw_tool
            };
            let mut clean = map.clone();
            clean.insert("tool".into(), json!(tool));
            if !clean
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                clean.insert("id".into(), json!(format!("{op_prefix}_{idx}")));
            }
            if tool.eq_ignore_ascii_case("text1") {
                let txt = clean
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if txt.is_empty() {
                    continue;
                }
                text_snippets.push(txt.chars().take(36).collect::<String>());
            } else if !matches!(
                tool.to_ascii_lowercase().as_str(),
                "bg" | "eraser" | "selection"
            ) {
                let has_valid_pts =
                    clean
                        .get("points")
                        .and_then(Value::as_array)
                        .is_some_and(|pts| {
                            pts.iter().any(|p| {
                                p.as_array().is_some_and(|pair| {
                                    pair.len() >= 2
                                        && pair[0].as_f64().is_some_and(f64::is_finite)
                                        && pair[1].as_f64().is_some_and(f64::is_finite)
                                })
                            })
                        });
                if !has_valid_pts {
                    continue;
                }
            }
            sanitized_ops.push(Value::Object(clean));
        }
    }

    let applied_ops = sanitized_ops.len();
    let mut payload = json!({
        "clear": clear,
        "streaming": streaming,
        "attach_window_id": if attach_window && canvas_id.is_none() { front_window_id.unwrap_or(0) } else { 0 },
        "attach_bundle_id": if attach_window && canvas_id.is_none() { front_bundle.unwrap_or("") } else { "" },
        "display_origin_x": geom.origin_x,
        "display_origin_y": geom.origin_y,
        "display_width": geom.logical_width,
        "display_height": geom.logical_height,
        "dark_bg": avg_luma < 132.0,
        "ops": sanitized_ops,
    });
    if let Some(cid) = &canvas_id {
        payload["canvas_id"] = json!(cid);
    }
    if let Some(bg_on) = raw.get("bg_on").and_then(Value::as_bool) {
        payload["bg_on"] = json!(bg_on);
    }
    if let Some(bg_col) = raw.get("bg_color").and_then(Value::as_str) {
        payload["bg_color"] = json!(bg_col);
    }
    if let Some(speed) = raw
        .get("speed")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)
    {
        payload["speed"] = json!(speed.clamp(1.0, 10000.0));
    }

    let surface_name = canvas_id.as_deref().unwrap_or("桌面");
    let memory_summary = if !text_snippets.is_empty() {
        format!("{surface_name}墨水批注：{}", text_snippets.join("；"))
    } else if clear && applied_ops == 0 {
        format!("已清空{surface_name}墨水笔迹")
    } else {
        format!("在{surface_name}书写 {applied_ops} 笔墨水")
    };
    (payload, applied_ops, canvas_id, memory_summary)
}

/// Live streaming preview driver for an in-flight `screen_ink` tool call.
/// Streams partial strokes & ink text directly to the 120Hz `DDInkView` as JSON deltas arrive.
pub(crate) struct ScreenInkStreamPreview {
    call_id: String,
    op_prefix: String,
    buf: String,
    front_window_id: Option<u32>,
    front_bundle: Option<String>,
    sent_clear: bool,
    last_render_at: Option<Instant>,
    last_signature: String,
}

impl ScreenInkStreamPreview {
    const THROTTLE: Duration = Duration::from_millis(36);

    pub(crate) fn new(
        call_id: String,
        front_window_id: Option<u32>,
        front_bundle: Option<String>,
    ) -> Self {
        Self {
            call_id,
            op_prefix: next_ink_op_prefix(),
            buf: String::with_capacity(512),
            front_window_id,
            front_bundle,
            sent_clear: false,
            last_render_at: None,
            last_signature: String::new(),
        }
    }

    pub(crate) fn call_id(&self) -> &str {
        &self.call_id
    }

    pub(crate) fn take_state(self) -> (bool, String) {
        (self.sent_clear, self.op_prefix)
    }

    pub(crate) fn push_delta(&mut self, frames: &FrameHub, delta: &str) -> bool {
        if delta.is_empty() {
            return false;
        }
        self.buf.push_str(delta);
        if let Some(last) = self.last_render_at {
            if last.elapsed() < Self::THROTTLE {
                return false;
            }
        }
        self.flush(frames)
    }

    pub(crate) fn flush(&mut self, frames: &FrameHub) -> bool {
        let Some(raw) = repair_partial_json(&self.buf) else {
            return false;
        };
        let (payload, applied_ops, _, _) = prepare_screen_ink_payload(
            frames,
            &raw,
            self.front_window_id,
            self.front_bundle.as_deref(),
            self.sent_clear,
            true,
            &self.op_prefix,
        );
        if applied_ops == 0 && !payload["clear"].as_bool().unwrap_or(false) {
            return false;
        }
        let serialized = payload.to_string();
        if serialized == self.last_signature {
            return false;
        }
        if payload["clear"].as_bool().unwrap_or(false) {
            self.sent_clear = true;
        }
        self.last_signature = serialized.clone();
        self.last_render_at = Some(Instant::now());
        if !cfg!(test) {
            let _ = bridge::ink_apply_json(&serialized);
        }
        true
    }
}

pub(crate) fn apply_screen_ink(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    already_cleared: bool,
) -> Result<ScreenInkOutcome> {
    let prefix = next_ink_op_prefix();
    apply_screen_ink_with_prefix(
        frames,
        payload_json,
        front_window_id,
        front_bundle,
        already_cleared,
        &prefix,
    )
}

pub(crate) fn apply_screen_ink_with_prefix(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    already_cleared: bool,
    op_prefix: &str,
) -> Result<ScreenInkOutcome> {
    let raw: Value = serde_json::from_str(payload_json).context("invalid screen_ink JSON")?;
    let (payload, applied_ops, canvas_id, memory_summary) = prepare_screen_ink_payload(
        frames,
        &raw,
        front_window_id,
        front_bundle,
        already_cleared,
        false,
        op_prefix,
    );
    let receipt = if cfg!(test) {
        1
    } else {
        let r = bridge::ink_apply_json(&payload.to_string());
        if applied_ops > 0 {
            bridge::audio_play_cue(2);
        }
        r
    };
    Ok(ScreenInkOutcome {
        applied_ops,
        receipt,
        canvas_id,
        memory_summary,
    })
}

pub(crate) fn apply_screen_canvas(payload_json: &str) -> Result<String> {
    let raw: Value = serde_json::from_str(payload_json).context("invalid screen_canvas JSON")?;
    let action = raw
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("open")
        .trim();
    if cfg!(test) {
        let id = raw.get("id").and_then(Value::as_str).unwrap_or("canvas_1");
        return Ok(format!(r#"{{"ok":true,"action":"{action}","id":"{id}"}}"#));
    }
    bridge::canvas_window_apply_json(payload_json).map_err(anyhow::Error::msg)
}

pub(crate) fn apply_camera_stage(payload_json: &str) -> Result<String> {
    let raw: Value = serde_json::from_str(payload_json).context("invalid camera_stage JSON")?;
    let action = raw
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("open")
        .trim();
    if cfg!(test) {
        return Ok(format!(
            r#"{{"ok":true,"action":"{action}","canvas_id":"camera_stage"}}"#
        ));
    }
    bridge::camera_stage_apply_json(payload_json).map_err(anyhow::Error::msg)
}

pub(crate) fn apply_point_cursor(
    frames: &FrameHub,
    x: f64,
    y: f64,
    angle: f64,
    visible: bool,
) -> String {
    let geom = frames.latest().map(|f| f.geometry).unwrap_or_default();
    let (lx, ly) = geom.norm_to_logical(x, y);
    let clamped_angle = if angle.is_finite() {
        angle.clamp(-360.0, 360.0)
    } else {
        0.0
    };
    if !cfg!(test) {
        bridge::agent_cursor_point(lx, ly, clamped_angle, visible);
    }
    if visible {
        format!("AI pointer positioned at ({x:.0},{y:.0}) angle {clamped_angle:.0}°")
    } else {
        "AI pointer hidden".into()
    }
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

    #[test]
    fn screen_draw_resolves_box_fill_and_geometric_circular_arc() {
        let frames = FrameHub::new();
        let input = json!({
            "clear": true,
            "elements": [
                { "id": "b1", "kind": "box", "x1": 100, "y1": 100, "x2": 300, "y2": 220, "color": "#FF3B30" },
                { "id": "f1", "kind": "fill", "x1": 400, "y1": 100, "x2": 520, "y2": 200, "fill": "#FFCC00" },
                { "id": "g1", "kind": "arc", "x": 500, "y": 500, "radius": 80, "start_angle": 0, "end_angle": 120, "color": "#0A84FF" }
            ]
        });
        let (payload, _, _, count) =
            resolve_screen_draw_payload(&frames, &input.to_string(), None, None, None, false, None)
                .unwrap();
        assert_eq!(count, 3);
        let elems = payload["elements"].as_array().unwrap();
        assert_eq!(elems[0]["kind"], "box");
        assert_eq!(elems[1]["kind"], "fill");
        assert_eq!(elems[2]["kind"], "arc");
        assert_eq!(elems[2]["radius"], 80.0);
        assert_eq!(elems[2]["start_angle"], 0.0);
        assert_eq!(elems[2]["end_angle"], 120.0);
    }

    #[test]
    fn screen_ink_streaming_preview_dedupes_clear_and_routes_camera_stage() {
        let frames = FrameHub::new();
        let full = r#"{"canvas_id":"camera_stage","clear":true,"speed":4,"ops":[{"tool":"pen4","points":[[120,240],[180,260],[220,240]]},{"tool":"text1","x":240,"y":240,"text":"注意负号"}]}"#;
        let mut preview = ScreenInkStreamPreview::new("ink_call_1".into(), None, None);
        let mut updates = 0usize;
        let mut chars = full.char_indices().map(|(i, _)| i).collect::<Vec<_>>();
        chars.push(full.len());
        let mut prev = 0;
        for &end in chars.iter().skip(8).step_by(7) {
            preview.buf.push_str(&full[prev..end]);
            prev = end;
            if preview.flush(&frames) {
                updates += 1;
            }
        }
        assert!(updates >= 2, "must stream incremental ink strokes");
        let (already_cleared, prefix) = preview.take_state();
        assert!(already_cleared);

        let settled =
            apply_screen_ink_with_prefix(&frames, full, None, None, already_cleared, &prefix)
                .unwrap();
        assert_eq!(settled.applied_ops, 2);
        assert_eq!(settled.canvas_id.as_deref(), Some("camera_stage"));
        assert!(settled.memory_summary.contains("注意负号"));

        let canvas_res =
            apply_screen_canvas(r#"{"action":"open","id":"canvas_1","theme":"cream_grid"}"#)
                .unwrap();
        assert!(canvas_res.contains("canvas_1"));
        let cam_res = apply_camera_stage(r#"{"action":"freeze"}"#).unwrap();
        assert!(cam_res.contains("camera_stage"));
        let pt_res = apply_point_cursor(&frames, 450.0, 320.0, -45.0, true);
        assert!(pt_res.contains("-45°"));
    }

    #[test]
    fn partial_screen_draw_json_repairs_and_streams_chinese_progressively() {
        let full = r#"{"clear":true,"elements":[{"kind":"label","style":"title2","text":"当前账号尚未开通体验权限\n请先申请白名单"}]}"#;
        let frames = FrameHub::new();
        let mut preview = ScreenDrawStreamPreview::new("call_live_1".into(), None, None);

        // Stream byte-aligned UTF-8 slices progressively and verify live preview triggers before EOF.
        let mut streamed_frames = 0usize;
        let mut chars = full.char_indices().map(|(i, _)| i).collect::<Vec<_>>();
        chars.push(full.len());
        let mut prev = 0;
        for &end in chars.iter().skip(6).step_by(5) {
            let chunk = &full[prev..end];
            prev = end;
            preview.buf.push_str(chunk);
            if preview.flush(&frames) {
                streamed_frames += 1;
            }
        }
        assert!(
            streamed_frames >= 2,
            "must live-stream multiple progressive updates"
        );
        assert!(preview.has_rendered());
        assert!(preview.anchors.contains_key(&0));

        // Final settled render reuses the locked anchor seamlessly without jumping.
        let settled =
            apply_screen_draw_with_stream_anchors(&frames, full, None, None, None, Some(&preview))
                .unwrap();
        assert_eq!(settled.rendered_count, 1);
        assert!(settled.memory_summary.contains("当前账号尚未开通体验权限"));
    }

    #[test]
    fn scrolling_cards_keep_rows_from_text_and_consolidated_attachments() {
        let rows: Vec<_> = (1..=35).map(|i| format!("合成项目 {i} · 简介")).collect();
        let plain = format!("模型广场最新模型\n- {}", rows.join("\n- "));
        let (title, body, items) = text_to_platter_fields(&plain);
        assert_eq!(title, "模型广场最新模型");
        assert!(body.is_empty());
        assert_eq!(items, rows);
        let merged = consolidate_platters(
            &[
                json!({"kind":"platter","title":title,"items":&items[..19]}),
                json!({"kind":"platter","items":&items[19..]}),
            ],
            false,
        );
        assert_eq!(merged[0]["items"], json!(rows));
        let dense = (1..=14)
            .map(|i| format!("条目{i}：说明文字"))
            .collect::<Vec<_>>()
            .join("；");
        assert_eq!(split_dense_body_into_items(&dense).1.len(), 14);
    }

    #[test]
    fn standalone_label_promotes_to_platter_and_strips_trailing_dot() {
        assert_eq!(
            strip_trailing_skydive_dot("2048 保持暂停状态。 ●"),
            "2048 保持暂停状态。"
        );
        assert!(should_promote_label_to_platter("2048 保持暂停", false));
        assert!(!should_promote_label_to_platter("30 天后到期", true));
        assert!(should_promote_label_to_platter("第一行\n第二行", true));
        let (title, body, items) =
            text_to_platter_fields("什么是 AI 机密计算平台？\n- 数据不落明文\n- 远程证明 ●");
        assert_eq!(title, "什么是 AI 机密计算平台？");
        assert!(body.is_empty());
        assert_eq!(items, vec!["数据不落明文", "远程证明"]);
    }

    #[test]
    fn platter_uses_compact_size_always_dark_and_parks_peripherally_on_bright_video() {
        let frames = FrameHub::new();
        // Simulate a bright white YouTube/Gmail video frame filling the entire screen.
        let bgra = vec![245u8; 32 * 32 * 4];
        frames.push_bgra(32, 32, 32 * 4, DisplayGeometry::default(), bgra);
        let mut preview = ScreenDrawStreamPreview::new("call_vid_1".into(), None, None);
        preview.buf.push_str(
            r#"{"clear":true,"elements":[{"kind":"platter","title":"现在在干嘛","body":"Gmail 演示自动续写邮件正文"}]}"#,
        );
        assert!(preview.flush(&frames));
        let a = preview.anchors.get(&0).expect("platter anchor must lock");
        assert!(
            a.dark_bg,
            "platter must stay unified translucent Dark Obsidian Liquid Glass over bright white webpages"
        );
        let w = a.rect_norm[2] - a.rect_norm[0];
        assert!(
            w <= 240.0,
            "platter should be sleek & compact, got width {w}"
        );
        let cx = (a.rect_norm[0] + a.rect_norm[2]) * 0.5;
        let cy = (a.rect_norm[1] + a.rect_norm[3]) * 0.5;
        let dead_center = cx > 280.0 && cx < 720.0 && cy > 240.0 && cy < 740.0;
        assert!(
            !dead_center,
            "platter must tuck into a peripheral corner instead of dead-center ({cx:.0},{cy:.0})"
        );

        let (ew, eh) = estimate_platter_norm_size(
            "现在在干嘛",
            "Gmail 演示中",
            "邮件正文自动续写",
            &[],
            DisplayGeometry::default(),
        );
        assert!(
            ew <= 235.0 && eh <= 220.0,
            "compact estimate expected, got ({ew},{eh})"
        );
    }

    #[test]
    fn arc_snaps_to_ax_control_edge_survives_reversed_order_and_clamps_bend() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 2000.0,
            logical_height: 1000.0,
            scale_factor: 2.0,
        };
        frames.push_bgra(32, 32, 32 * 4, geom, vec![220u8; 32 * 32 * 4]);

        let ax_snap = doudive_macos_sys::AxSnapshot {
            app_name: "Safari".into(),
            app_pid: 42,
            incomplete: false,
            elapsed_ms: 1.0,
            web: None,
            document: None,
            elements: vec![doudive_macos_sys::ReadableElement {
                id: "e14".into(),
                role: "AXButton".into(),
                title: "低延迟(Fast)推理".into(),
                value: String::new(),
                x1: 150,
                y1: 840,
                x2: 270,
                y2: 900,
                cx: 210,
                cy: 870,
                focused: false,
                enabled: true,
                occluded: false,
                checked: None,
            }],
        };

        // Reversed order: `arc` listed BEFORE `platter`, drifted `to_y` (795 vs real 870),
        // explicit `target`, omitted `from_x/from_y`, and runaway `bend: 42.0`!
        let input = json!({
            "clear": true,
            "elements": [
                { "id": "a1", "kind": "arc", "to_x": 205, "to_y": 795, "target": "e14 低延迟(Fast)推理", "bend": 42.0 },
                { "id": "p1", "kind": "platter", "title": "就在这", "body": "红框里的开关" }
            ]
        });
        let (payload, _, _, count) = resolve_screen_draw_payload(
            &frames,
            &input.to_string(),
            None,
            None,
            Some(&ax_snap),
            false,
            None,
        )
        .unwrap();
        assert_eq!(count, 2, "arc before platter must never be dropped");
        let els = payload["elements"].as_array().unwrap();
        assert_eq!(
            els[0]["kind"], "platter",
            "platter must be emitted before arc"
        );
        assert_eq!(els[1]["kind"], "arc");
        assert_eq!(els[1]["from_element_id"], "p1");
        assert_eq!(els[1]["bend"], 0.36, "runaway bend must clamp to 0.36");

        // Target rect must match e14's exact logical bounds [300, 840, 540, 900]
        let trect = els[1]["target_rect"].as_array().unwrap();
        assert!((trect[0].as_f64().unwrap() - 300.0).abs() < 0.1);
        assert!((trect[1].as_f64().unwrap() - 840.0).abs() < 0.1);
        assert!((trect[2].as_f64().unwrap() - 540.0).abs() < 0.1);
        assert!((trect[3].as_f64().unwrap() - 900.0).abs() < 0.1);

        // Arrow tip must land on the outer padded edge of e14 (not inside button text and not at drifted y=795!)
        let tx = els[1]["to_x"].as_f64().unwrap();
        let ty = els[1]["to_y"].as_f64().unwrap();
        let on_outer_pad = (294.5..=545.5).contains(&tx) && (834.5..=905.5).contains(&ty);
        let inside_inner = tx > 301.0 && tx < 539.0 && ty > 841.0 && ty < 899.0;
        assert!(
            on_outer_pad && !inside_inner,
            "arrow tip ({tx:.1},{ty:.1}) must rest cleanly on e14 outer edge"
        );
    }

    #[test]
    fn pointer_without_target_rescues_isolated_button_but_preserves_video_coordinates() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1000.0,
            logical_height: 1000.0,
            scale_factor: 2.0,
        };
        frames.push_bgra(32, 32, 32 * 4, geom, vec![40u8; 32 * 32 * 4]);

        let ax_snap = doudive_macos_sys::AxSnapshot {
            app_name: "Browser".into(),
            app_pid: 99,
            incomplete: false,
            elapsed_ms: 1.0,
            web: None,
            document: None,
            elements: vec![
                doudive_macos_sys::ReadableElement {
                    id: "e1".into(),
                    role: "AXButton".into(),
                    title: "导出".into(),
                    value: String::new(),
                    x1: 700,
                    y1: 800,
                    x2: 780,
                    y2: 840,
                    cx: 740,
                    cy: 820,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
                // Large container (e.g. video player surface) must NEVER hijack visual points.
                doudive_macos_sys::ReadableElement {
                    id: "e2".into(),
                    role: "AXButton".into(),
                    title: "视频画布".into(),
                    value: String::new(),
                    x1: 100,
                    y1: 150,
                    x2: 600,
                    y2: 550,
                    cx: 350,
                    cy: 350,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
            ],
        };

        // 1) Near-miss (20 units above isolated button e1) with NO `target` -> rescues cleanly!
        let near_btn = json!({
            "elements": [
                { "kind": "platter", "title": "提示", "body": "点这里" },
                { "kind": "arrow", "x": 740, "y": 780 }
            ]
        });
        let (p1, _, _, c1) = resolve_screen_draw_payload(
            &frames,
            &near_btn.to_string(),
            None,
            None,
            Some(&ax_snap),
            false,
            None,
        )
        .unwrap();
        assert_eq!(c1, 2);
        let arrow1 = &p1["elements"][1];
        assert!(
            arrow1["target_rect"].is_array(),
            "isolated compact button near-miss must snap even when target is omitted"
        );

        // 2) Point inside a large video player surface with NO `target` -> keeps exact (240, 290)!
        let on_video = json!({
            "elements": [
                { "kind": "platter", "title": "看这里", "body": "画面细节" },
                { "kind": "arc", "to_x": 240, "to_y": 290 }
            ]
        });
        let (p2, _, _, _) = resolve_screen_draw_payload(
            &frames,
            &on_video.to_string(),
            None,
            None,
            Some(&ax_snap),
            false,
            None,
        )
        .unwrap();
        let arc2 = &p2["elements"][1];
        assert!(arc2["target_rect"].is_null());
        assert!((arc2["to_x"].as_f64().unwrap() - 240.0).abs() < 0.1);
        assert!((arc2["to_y"].as_f64().unwrap() - 290.0).abs() < 0.1);
    }

    #[test]
    fn circle_snaps_wide_button_to_snug_oval_and_supports_id_only_target() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1000.0,
            logical_height: 1000.0,
            scale_factor: 2.0,
        };
        frames.push_bgra(32, 32, 32 * 4, geom, vec![220u8; 32 * 32 * 4]);

        let ax_snap = doudive_macos_sys::AxSnapshot {
            app_name: "Safari".into(),
            app_pid: 42,
            incomplete: false,
            elapsed_ms: 1.0,
            web: None,
            document: None,
            elements: vec![
                doudive_macos_sys::ReadableElement {
                    id: "e14".into(),
                    role: "AXButton".into(),
                    title: "低延迟(Fast)推理".into(),
                    value: String::new(),
                    x1: 200,
                    y1: 500,
                    x2: 340,
                    y2: 528,
                    cx: 270,
                    cy: 514,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
                doudive_macos_sys::ReadableElement {
                    id: "e15".into(),
                    role: "AXButton".into(),
                    title: "关闭".into(),
                    value: String::new(),
                    x1: 800,
                    y1: 100,
                    x2: 824,
                    y2: 124,
                    cx: 812,
                    cy: 112,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
            ],
        };

        // Pass the original shape through to the shared native outline builder.
        let input = json!({
            "elements": [
                { "kind": "circle", "x": 260, "y": 495, "radius": 15, "target": "e14 低延迟(Fast)推理" },
                { "kind": "circle", "target": "e15" }
            ]
        });
        let (payload, _, _, count) = resolve_screen_draw_payload(
            &frames,
            &input.to_string(),
            None,
            None,
            Some(&ax_snap),
            false,
            None,
        )
        .unwrap();
        assert_eq!(count, 2);

        let c1 = &payload["elements"][0];
        assert_eq!(c1["ax_snapped"], true);
        assert!((c1["x"].as_f64().unwrap() - 270.0).abs() < 0.1);
        assert!((c1["y"].as_f64().unwrap() - 514.0).abs() < 0.1);
        assert_eq!(c1["target_rect"], json!([200., 500., 340., 528.]));
        assert!(c1.get("radius").is_none());

        // 2) ID-only compact square icon without x/y -> exact center and crisp circle!
        let c2 = &payload["elements"][1];
        assert_eq!(c2["ax_snapped"], true);
        assert!((c2["x"].as_f64().unwrap() - 812.0).abs() < 0.1);
        assert!((c2["y"].as_f64().unwrap() - 112.0).abs() < 0.1);
        assert_eq!(c2["target_rect"], json!([800., 100., 824., 124.]));
    }

    #[test]
    fn rect_and_spotlight_snap_single_control_but_preserve_large_and_multi_button_boxes() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1000.0,
            logical_height: 1000.0,
            scale_factor: 2.0,
        };
        frames.push_bgra(32, 32, 32 * 4, geom, vec![220u8; 32 * 32 * 4]);

        let ax_snap = doudive_macos_sys::AxSnapshot {
            app_name: "App".into(),
            app_pid: 7,
            incomplete: false,
            elapsed_ms: 1.0,
            web: None,
            document: None,
            elements: vec![
                doudive_macos_sys::ReadableElement {
                    id: "e1".into(),
                    role: "AXButton".into(),
                    title: "导出".into(),
                    value: String::new(),
                    x1: 150,
                    y1: 840,
                    x2: 270,
                    y2: 880,
                    cx: 210,
                    cy: 860,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
                doudive_macos_sys::ReadableElement {
                    id: "e2".into(),
                    role: "AXButton".into(),
                    title: "左按钮".into(),
                    value: String::new(),
                    x1: 110,
                    y1: 44,
                    x2: 170,
                    y2: 72,
                    cx: 140,
                    cy: 58,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
                doudive_macos_sys::ReadableElement {
                    id: "e3".into(),
                    role: "AXButton".into(),
                    title: "右按钮".into(),
                    value: String::new(),
                    x1: 180,
                    y1: 44,
                    x2: 240,
                    y2: 72,
                    cx: 210,
                    cy: 58,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
                // Button sitting near the middle of a large video/chart region
                doudive_macos_sys::ReadableElement {
                    id: "e4".into(),
                    role: "AXButton".into(),
                    title: "播放".into(),
                    value: String::new(),
                    x1: 330,
                    y1: 330,
                    x2: 370,
                    y2: 370,
                    cx: 350,
                    cy: 350,
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                },
            ],
        };

        let input = json!({
            "elements": [
                // 1) Drifted single-button box without target -> snaps to e1
                { "kind": "rect", "x1": 140, "y1": 824, "x2": 265, "y2": 864 },
                // 2) (x, y) + target fallback without x1..y2 -> snaps to e1
                { "kind": "rect", "x": 205, "y": 850, "target": "e1 导出" },
                // 3) Multi-button toolbar box spanning e2 + e3 -> MUST stay [100, 40, 250, 76]
                { "kind": "rect", "x1": 100, "y1": 40, "x2": 250, "y2": 76 },
                // 4) Large region spotlight containing e4 -> MUST stay [100, 150, 600, 550]
                { "kind": "spotlight", "x1": 100, "y1": 150, "x2": 600, "y2": 550 }
            ]
        });
        let (payload, _, _, count) = resolve_screen_draw_payload(
            &frames,
            &input.to_string(),
            None,
            None,
            Some(&ax_snap),
            false,
            None,
        )
        .unwrap();
        assert_eq!(count, 4);
        let els = payload["elements"].as_array().unwrap();

        // 1) Drifted box snapped cleanly to e1 [150, 840, 270, 880]
        assert_eq!(els[0]["ax_snapped"], true);
        assert!((els[0]["x1"].as_f64().unwrap() - 150.0).abs() < 0.1);
        assert!((els[0]["y1"].as_f64().unwrap() - 840.0).abs() < 0.1);
        assert!((els[0]["x2"].as_f64().unwrap() - 270.0).abs() < 0.1);
        assert!((els[0]["y2"].as_f64().unwrap() - 880.0).abs() < 0.1);

        // 2) (x, y) + target fallback resolved to e1
        assert_eq!(els[1]["ax_snapped"], true);
        assert!((els[1]["x1"].as_f64().unwrap() - 150.0).abs() < 0.1);
        assert!((els[1]["y2"].as_f64().unwrap() - 880.0).abs() < 0.1);

        // 3) Multi-button box preserved intact
        assert_eq!(els[2]["ax_snapped"], false);
        assert!((els[2]["x1"].as_f64().unwrap() - 100.0).abs() < 0.1);
        assert!((els[2]["x2"].as_f64().unwrap() - 250.0).abs() < 0.1);

        // 4) Large spotlight preserved intact (not collapsed onto inner play button e4!)
        assert_eq!(els[3]["ax_snapped"], false);
        assert!((els[3]["x1"].as_f64().unwrap() - 100.0).abs() < 0.1);
        assert!((els[3]["y1"].as_f64().unwrap() - 150.0).abs() < 0.1);
        assert!((els[3]["x2"].as_f64().unwrap() - 600.0).abs() < 0.1);
        assert!((els[3]["y2"].as_f64().unwrap() - 550.0).abs() < 0.1);

        // 5) Legacy box/circle/arrow shared resolvers match same safety guarantees
        let (lx1, ly1, lx2, ly2) = crate::live_runner::resolve_legacy_box(
            geom,
            140.0,
            824.0,
            265.0,
            864.0,
            Some(&ax_snap),
        );
        assert!((lx1 - 146.0).abs() < 0.1 && (ly1 - 836.0).abs() < 0.1);
        assert!((lx2 - 274.0).abs() < 0.1 && (ly2 - 884.0).abs() < 0.1);
        let (px1, _, px2, _) = crate::live_runner::resolve_legacy_box(
            geom,
            100.0,
            150.0,
            600.0,
            550.0,
            Some(&ax_snap),
        );
        assert!((px1 - 100.0).abs() < 0.1 && (px2 - 600.0).abs() < 0.1);
    }

    #[test]
    fn streaming_card_grows_with_content_before_settlement() {
        let frames = FrameHub::new();
        let mut preview = ScreenDrawStreamPreview::new("growing".into(), None, None);
        preview
            .buf
            .push_str(r#"{"elements":[{"kind":"platter","title":"提示","body":"第一行"#);
        assert!(preview.flush(&frames));
        let first = preview.anchors[&0].clone();
        preview
            .buf
            .push_str(r#"，接下来这段较长的合成文本需要扩展排版空间并避免提前截断。"}]}"#);
        assert!(preview.flush(&frames));
        let grown = &preview.anchors[&0];
        assert_eq!(first.element_id, grown.element_id);
        assert!(
            grown.rect_norm[2] - grown.rect_norm[0]
                > first.rect_norm[2] - first.rect_norm[0] + 100.
        );
        assert!(grown.rect_norm[0] >= 0. && grown.rect_norm[2] <= 1000.);
    }

    #[test]
    fn card_and_tag_footprints_follow_logical_points_and_protect_late_targets() {
        for (width, height, scale) in [(1440., 900., 1.), (1440., 900., 2.), (1024., 768., 2.)] {
            let geom = DisplayGeometry {
                logical_width: width,
                logical_height: height,
                scale_factor: scale,
                ..Default::default()
            };
            let frames = FrameHub::new();
            frames.push_bgra(32, 32, 128, geom, vec![245; 4096]);
            let input = json!({"elements":[
                {"id":"api", "kind":"platter", "title":"合成示例的接入方式", "subtitle":"端点 https://api.example.invalid/path/endpoint/with/long-name",
                    "body":"第一行\n第二行\n第三行"},
                {"kind":"rect","x1":355,"y1":250,"x2":460,"y2":360}
            ]});
            // The early, small preview was clear. The final answer's new
            // right edge would intersect the highlighted rectangle.
            let anchors = HashMap::from([(
                0,
                LockedStreamAnchor {
                    element_id: "api".into(),
                    rect_norm: [70., 130., 290., 255.],
                    dark_bg: true,
                    max_width: 340.,
                },
            )]);
            let (payload, _, _, _) = resolve_screen_draw_payload(
                &frames,
                &input.to_string(),
                None,
                None,
                None,
                true,
                Some(&anchors),
            )
            .unwrap();
            let card = &payload["elements"][0];
            let bounds = ["x1", "y1", "x2", "y2"].map(|k| card[k].as_f64().unwrap());
            assert!(
                bounds[2] - bounds[0] >= 530. && bounds[3] - bounds[1] >= 190.,
                "{bounds:?}"
            );
            assert!(
                !rects_overlap_norm(
                    bounds,
                    [width * 0.355, height * 0.25, width * 0.46, height * 0.36]
                ),
                "{bounds:?}"
            );
            let (bw, bh) = estimate_badge_norm_size("点击合成按钮", geom, 320.);
            assert!(bw * width / 1000. >= 138. && bh * height / 1000. >= 48.);
            let (_, wrapped) = estimate_badge_norm_size("点击合成按钮", geom, 120.);
            assert!(wrapped > bh);
        }
    }

    #[test]
    fn streaming_locked_platter_relocates_only_when_colliding_with_late_target() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1000.0,
            logical_height: 1000.0,
            scale_factor: 2.0,
        };
        frames.push_bgra(32, 32, 32 * 4, geom, vec![235u8; 32 * 32 * 4]);

        let input = json!({
            "elements": [
                { "id": "p1", "kind": "platter", "title": "提示", "body": "重点在这里" },
                { "kind": "circle", "x": 180, "y": 140 }
            ]
        });

        // Case A: locked streaming anchor sits directly on top of (180, 140) -> MUST step aside!
        let mut colliding = HashMap::new();
        colliding.insert(
            0usize,
            LockedStreamAnchor {
                element_id: "p1".into(),
                rect_norm: [80.0, 70.0, 300.0, 200.0],
                dark_bg: true,
                max_width: 340.0,
            },
        );
        let (p_moved, _, _, _) = resolve_screen_draw_payload(
            &frames,
            &input.to_string(),
            None,
            None,
            None,
            true,
            Some(&colliding),
        )
        .unwrap();
        let moved_platter = &p_moved["elements"][0];
        let mx1 = moved_platter["x1"].as_f64().unwrap();
        let my1 = moved_platter["y1"].as_f64().unwrap();
        let mx2 = moved_platter["x2"].as_f64().unwrap();
        let my2 = moved_platter["y2"].as_f64().unwrap();
        assert!(
            !rects_overlap_norm([mx1, my1, mx2, my2], [125.0, 85.0, 235.0, 195.0]),
            "colliding streaming platter must relocate clear of late circle target: [{mx1},{my1},{mx2},{my2}]"
        );

        // Case B: locked streaming anchor is already clear in top-right -> MUST keep zero-jump position!
        let mut clear = HashMap::new();
        clear.insert(
            0usize,
            LockedStreamAnchor {
                element_id: "p1".into(),
                rect_norm: [750.0, 40.0, 970.0, 165.0],
                dark_bg: true,
                max_width: 340.0,
            },
        );
        let (p_kept, _, _, _) = resolve_screen_draw_payload(
            &frames,
            &input.to_string(),
            None,
            None,
            None,
            true,
            Some(&clear),
        )
        .unwrap();
        let kept_platter = &p_kept["elements"][0];
        assert!((kept_platter["x1"].as_f64().unwrap() - 750.0).abs() < 0.1);
        assert!((kept_platter["y1"].as_f64().unwrap() - 40.0).abs() < 0.1);
    }

    #[test]
    fn ink_default_ids_are_unique_across_calls_and_streaming_preview_holds_unaddressed_clear() {
        let frames = FrameHub::new();
        let raw_stroke = json!({
            "ops": [{"tool": "pen4", "points": [[100, 100], [200, 200]]}]
        });
        let p1_prefix = next_ink_op_prefix();
        let p2_prefix = next_ink_op_prefix();
        let (pay1, _, _, _) =
            prepare_screen_ink_payload(&frames, &raw_stroke, None, None, false, false, &p1_prefix);
        let (pay2, _, _, _) =
            prepare_screen_ink_payload(&frames, &raw_stroke, None, None, false, false, &p2_prefix);
        assert_ne!(
            pay1["ops"][0]["id"], pay2["ops"][0]["id"],
            "distinct calls omitting id must not collide on ink_op_0"
        );

        // Incomplete streaming preview with `clear: true` before `canvas_id` arrives must NOT
        // clear desktop ink prematurely!
        let mut preview = ScreenInkStreamPreview::new("call_1".into(), None, None);
        let flushed = preview.push_delta(&frames, r#"{"clear":true,"ops":["#);
        assert!(!flushed, "unaddressed clear during streaming must wait");
        let (sent_clear, prefix) = preview.take_state();
        assert!(!sent_clear);
        assert!(prefix.starts_with("ink_"));

        assert!(screen_ink_is_destructive(r#"{"clear":true,"ops":[]}"#));
        assert!(screen_ink_is_destructive(
            r#"{"ops":[{"tool":"eraser","points":[[100,100]]}]}"#
        ));
        assert!(!screen_ink_is_destructive(
            r#"{"ops":[{"tool":"pen4","points":[[100,100],[200,200]]}]}"#
        ));

        // 1:1 Skydive InkTool alignment: schema advertises strictly 11 tools (no `"marker"`),
        // while runtime silently normalizes any legacy `"marker"` call to `"bg"`.
        let ink_schema = doudive_ark::tools::screen_ink_tool_schema();
        let enum_vals: Vec<&str> = ink_schema
            .pointer("/parameters/properties/ops/items/properties/tool/enum")
            .and_then(Value::as_array)
            .expect("screen_ink tool enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            enum_vals,
            vec![
                "pen",
                "pen2",
                "pen3",
                "pen4",
                "pen5",
                "pen6",
                "pen7",
                "bg",
                "eraser",
                "selection",
                "text1"
            ]
        );
        let legacy_marker = json!({"ops": [{"tool": "marker", "points": [[10, 10], [50, 10]]}]});
        let (norm_pay, _, _, _) =
            prepare_screen_ink_payload(&frames, &legacy_marker, None, None, false, false, "mk");
        assert_eq!(norm_pay["ops"][0]["tool"], "bg");
    }

    #[test]
    fn dense_multi_item_circles_keep_shape_and_dense_body_splits_into_items() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1440.0,
            logical_height: 900.0,
            scale_factor: 2.0,
        };
        // Bright white Model Plaza webpage (luma ~248).
        frames.push_bgra(32, 32, 32 * 4, geom, vec![248u8; 32 * 32 * 4]);

        // Reproduce the exact Volcengine Model Plaza scenario: 6 stacked `circle` items with
        // huge radius=110 + one dense labeled `body` paragraph.
        let input = json!({
            "clear": true,
            "elements": [
                { "kind": "circle", "x": 255, "y": 730, "radius": 110 },
                { "kind": "circle", "x": 255, "y": 820, "radius": 110 },
                { "kind": "circle", "x": 255, "y": 910, "radius": 110 },
                { "kind": "circle", "x": 605, "y": 730, "radius": 110 },
                { "kind": "circle", "x": 605, "y": 820, "radius": 110 },
                { "kind": "circle", "x": 605, "y": 910, "radius": 110 },
                {
                    "kind": "platter",
                    "title": "按页面标签逐个说",
                    "body": "模型上新：Doubao-Seedream-5.5、Coze-2.2-turbo、Doubao-Seed-2.2-turbo。12.16 升级：Doubao-Seed-Evolving。12.14 升级：DeepSeek-V4.1-Flash。API 上线：Doubao-Seed-2.1-lite。"
                }
            ]
        });

        let (payload, _, _, count) =
            resolve_screen_draw_payload(&frames, &input.to_string(), None, None, None, false, None)
                .unwrap();
        assert_eq!(count, 7);
        assert_eq!(
            payload["dark_bg"], false,
            "bright webpage sets dark_bg=false"
        );

        let els = payload["elements"].as_array().unwrap();
        let platter = els.iter().find(|e| e["kind"] == "platter").unwrap();
        assert_eq!(
            platter["dark_bg"], true,
            "platter must stay unified translucent Dark Obsidian Liquid Glass over bright webpages"
        );
        let items = platter["items"].as_array().unwrap();
        assert_eq!(
            items.len(),
            4,
            "dense labeled sentences must split into 4 bullet items"
        );
        assert!(items[0].as_str().unwrap().starts_with("**模型上新**："));
        assert!(items[1].as_str().unwrap().starts_with("**12.16 升级**："));

        let circles: Vec<_> = els.iter().filter(|e| e["kind"] == "circle").collect();
        assert_eq!(
            circles.len(),
            6,
            "do not invent rectangular row bounds from points"
        );
        for (i, a) in circles.iter().enumerate() {
            for b in &circles[i + 1..] {
                let delta = |k: &str| a[k].as_f64().unwrap() - b[k].as_f64().unwrap();
                assert!(
                    delta("x").hypot(delta("y"))
                        > a["radius"].as_f64().unwrap() + b["radius"].as_f64().unwrap()
                );
            }
        }

        // Dark IDE backdrop must automatically switch back to dark obsidian Liquid Glass!
        let dark_frames = FrameHub::new();
        dark_frames.push_bgra(32, 32, 32 * 4, geom, vec![22u8; 32 * 32 * 4]);
        let (dark_pay, _, _, _) = resolve_screen_draw_payload(
            &dark_frames,
            &json!({"elements": [{"kind": "platter", "title": "暗底检查", "body": "内容"}]})
                .to_string(),
            None,
            None,
            None,
            false,
            None,
        )
        .unwrap();
        assert_eq!(dark_pay["dark_bg"], true);
        assert_eq!(dark_pay["elements"][0]["dark_bg"], true);
    }

    #[test]
    fn multiple_platters_consolidate_into_one_and_label_badges_avoid_sibling_rects() {
        let frames = FrameHub::new();
        let geom = DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1440.0,
            logical_height: 900.0,
            scale_factor: 2.0,
        };
        frames.push_bgra(32, 32, 32 * 4, geom, vec![250u8; 32 * 32 * 4]);

        // Reproduce Screenshot 2: 3 separate short platters + a label sitting directly on top
        // of its sibling `rect` (`audio 必选对象` on `[295, 635, 385, 670]`).
        let input = json!({
            "clear": true,
            "elements": [
                { "kind": "rect", "x1": 295, "y1": 635, "x2": 385, "y2": 670 },
                { "kind": "label", "x": 300, "y": 640, "text": "audio 必选对象" },
                { "kind": "platter", "body": "model 固定值 1.3.0.0" },
                { "kind": "platter", "body": "调用入口：WebSocket 路径" },
                { "kind": "platter", "body": "输出示例 session.created" }
            ]
        });

        let (payload, _, _, _) =
            resolve_screen_draw_payload(&frames, &input.to_string(), None, None, None, false, None)
                .unwrap();
        let els = payload["elements"].as_array().unwrap();

        // All 3 short platters must merge into ONE single Dark Obsidian summary platter with 3 items!
        let platters: Vec<&Value> = els.iter().filter(|e| e["kind"] == "platter").collect();
        assert_eq!(
            platters.len(),
            1,
            "multiple platters in one draw batch must consolidate into one summary card"
        );
        assert_eq!(platters[0]["dark_bg"], true);
        let items = platters[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], "model 固定值 1.3.0.0");

        // Label badge must NOT overlap its sibling `rect` (snapped cleanly outside!) and stays dark.
        let rect = els.iter().find(|e| e["kind"] == "rect").unwrap();
        let lbl = els.iter().find(|e| e["kind"] == "label").unwrap();
        assert_eq!(lbl["dark_bg"], true);
        let lx = lbl["x"].as_f64().unwrap();
        let ly = lbl["y"].as_f64().unwrap();
        let rx1 = rect["x1"].as_f64().unwrap();
        let ry1 = rect["y1"].as_f64().unwrap();
        let rx2 = rect["x2"].as_f64().unwrap();
        let ry2 = rect["y2"].as_f64().unwrap();
        let badge_box = [lx, ly, lx + 120.0, ly + 28.0];
        let target_box = [rx1, ry1, rx2, ry2];
        assert!(
            !rects_overlap_norm(badge_box, target_box),
            "label badge {badge_box:?} must never overlap sibling rect {target_box:?}"
        );
    }
}
