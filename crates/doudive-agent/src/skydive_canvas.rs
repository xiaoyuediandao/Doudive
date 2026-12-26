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
#[cfg(test)]
use doudive_vision::DisplayGeometry;
use doudive_vision::{find_open_space_with_motion, sample_region_luma, FrameHub};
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
    buf: String,
    front_window_id: Option<u32>,
    front_bundle: Option<String>,
    anchors: HashMap<usize, LockedStreamAnchor>,
    rendered_any: bool,
    last_render_at: Option<Instant>,
    last_signature: String,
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
            buf: String::with_capacity(512),
            front_window_id,
            front_bundle,
            anchors: HashMap::new(),
            rendered_any: false,
            last_render_at: None,
            last_signature: String::new(),
        }
    }

    pub(crate) fn call_id(&self) -> &str {
        &self.call_id
    }

    pub(crate) fn has_rendered(&self) -> bool {
        self.rendered_any
    }

    pub(crate) fn take_anchors(self) -> (bool, HashMap<usize, LockedStreamAnchor>) {
        (self.rendered_any, self.anchors)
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
        let want_clear = raw.get("clear").and_then(Value::as_bool).unwrap_or(true);

        let mut used_norm: Vec<[f64; 4]> = self.anchors.values().map(|a| a.rect_norm).collect();
        let mut resolved_elements: Vec<Value> = Vec::new();
        let mut sig = String::new();

        let has_spatial_pointer = has_spatial_pointer_element(arr);
        let sibling_target = first_pointer_target(arr);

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
                        let anchor = self.anchors.entry(idx).or_insert_with(|| {
                            let (est_w, est_h) = (220.0_f64, 125.0_f64);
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
                            let rect_norm = open.as_array();
                            used_norm.push(rect_norm);
                            LockedStreamAnchor {
                                element_id: stable_id.clone(),
                                rect_norm,
                                dark_bg: true,
                                max_width: 340.0,
                            }
                        });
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
                        // Reserve generous vertical room so multi-line streaming text grows smoothly
                        // downward from a clean open-space spot without clipping the bottom edge.
                        let (est_w, est_h) = (440.0_f64, 220.0_f64);
                        let (rect_norm, dark_bg) = match (
                            el.get("x").and_then(Value::as_f64),
                            el.get("y").and_then(Value::as_f64),
                        ) {
                            (Some(x), Some(y)) => {
                                let r = [x, y, (x + est_w).min(980.0), (y + est_h).min(960.0)];
                                let luma = sample_region_luma(luma_sig, r[0], r[1], r[2], r[3]);
                                (r, luma < 132.0)
                            }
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
                                (open.as_array(), open.is_dark_bg())
                            }
                        };
                        used_norm.push(rect_norm);
                        let max_width =
                            el.get("max_width")
                                .and_then(Value::as_f64)
                                .unwrap_or_else(|| {
                                    ((rect_norm[2] - rect_norm[0]) / 1000.0 * geom.logical_width)
                                        .clamp(320.0, 820.0)
                                });
                        LockedStreamAnchor {
                            element_id: stable_id.clone(),
                            rect_norm,
                            dark_bg,
                            max_width,
                        }
                    });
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
                    let anchor = self.anchors.entry(idx).or_insert_with(|| {
                        let (est_w, est_h) = (220.0_f64, 125.0_f64);
                        let (rect_norm, dark_bg) = match (
                            el.get("x1").and_then(Value::as_f64),
                            el.get("y1").and_then(Value::as_f64),
                            el.get("x2").and_then(Value::as_f64),
                            el.get("y2").and_then(Value::as_f64),
                        ) {
                            (Some(x1), Some(y1), Some(x2), Some(y2)) => {
                                let rect = [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)];
                                (rect, true)
                            }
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
                                (open.as_array(), true)
                            }
                        };
                        used_norm.push(rect_norm);
                        LockedStreamAnchor {
                            element_id: stable_id.clone(),
                            rect_norm,
                            dark_bg,
                            max_width: 340.0,
                        }
                    });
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
                if let (Some(tx), Some(ty)) = (
                    el.get("to_x").and_then(Value::as_f64),
                    el.get("to_y").and_then(Value::as_f64),
                ) {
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
            _ => {}
        }
    }
    None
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
            "arrow" | "arc" | "circle" | "rect" | "spotlight"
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

    let first = &lines[0];
    let rest: Vec<String> = lines[1..].iter().take(7).cloned().collect();
    if first.chars().count() <= 26 {
        if rest.len() == 1 {
            (first.clone(), rest[0].clone(), Vec::new())
        } else {
            (first.clone(), String::new(), rest)
        }
    } else {
        (
            String::new(),
            String::new(),
            lines.into_iter().take(8).collect(),
        )
    }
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

fn estimate_platter_norm_size(
    title: &str,
    subtitle: &str,
    body: &str,
    items: &[String],
) -> (f64, f64) {
    let mut chars = title.chars().count().max(subtitle.chars().count());
    for it in items {
        chars = chars.max(it.chars().count());
    }
    if !body.is_empty() {
        chars = chars.max(body.chars().count().min(30));
    }
    let max_w = if items.len() >= 4 { 265.0 } else { 235.0 };
    let w_norm = (145.0 + (chars.min(28) as f64) * 3.4).clamp(180.0, max_w);
    let mut h_px = 30.0;
    if !title.is_empty() {
        h_px += 28.0;
    }
    if !subtitle.is_empty() {
        h_px += 18.0;
    }
    if !body.is_empty() {
        let blines = ((body.chars().count() as f64) / 18.0)
            .ceil()
            .clamp(1.0, 8.0);
        h_px += blines * 20.0 + 10.0;
    }
    for it in items.iter().take(10) {
        let ilines = ((it.chars().count() as f64) / 18.0).ceil().clamp(1.0, 3.0);
        h_px += ilines * 19.0 + 6.0;
    }
    let h_norm = (h_px / 900.0 * 1000.0).clamp(68.0, 390.0);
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
    apply_screen_draw_with_stream_anchors(
        frames,
        payload_json,
        front_window_id,
        front_bundle,
        false,
        None,
    )
}

/// Finalizes a `screen_draw` payload while optionally reusing locked streaming anchors so
/// live-typed labels and Liquid Glass platters settle in place with zero position jump or flicker.
pub(crate) fn apply_screen_draw_with_stream_anchors(
    frames: &FrameHub,
    payload_json: &str,
    front_window_id: Option<u32>,
    front_bundle: Option<&str>,
    already_cleared_by_stream: bool,
    locked_anchors: Option<&HashMap<usize, LockedStreamAnchor>>,
) -> anyhow::Result<ScreenDrawOutcome> {
    let raw: Value = serde_json::from_str(payload_json)?;
    let frame = frames.latest();
    let geom = frame.as_ref().map(|f| f.geometry).unwrap_or_default();
    let luma_sig: &[u8] = frame.as_ref().map(|f| f.luma_sig.as_slice()).unwrap_or(&[]);
    let motion_map = frames.recent_motion_map(MOTION_HISTORY_WINDOW);

    let clear = if already_cleared_by_stream {
        false
    } else {
        raw.get("clear").and_then(Value::as_bool).unwrap_or(true)
    };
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

        let has_spatial_pointer = has_spatial_pointer_element(arr);
        let sibling_target = first_pointer_target(arr);

        for (idx, el) in arr.iter().enumerate() {
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let locked = locked_anchors.and_then(|m| m.get(&idx));
            let id = el
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| locked.map(|a| a.element_id.clone()));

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
                        let (est_w, est_h) = estimate_platter_norm_size(&title, "", &body, &items);
                        let (r, dark_bg) = if let Some(anchor) = locked {
                            (anchor.rect_norm, true)
                        } else {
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
                            (open.as_array(), true)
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
                            "title_style": "title1",
                            "subtitle": "",
                            "body": body,
                            "items": items,
                            "dark_bg": dark_bg,
                            "streaming": false,
                        });
                        if let Some(eid) = id {
                            obj["id"] = json!(eid);
                        }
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
                    let (est_w, est_h) = estimate_label_norm_size(text, style, size);

                    let (nx, ny, dark_bg, rect_norm) = if let Some(anchor) = locked {
                        (
                            anchor.rect_norm[0],
                            anchor.rect_norm[1],
                            anchor.dark_bg,
                            anchor.rect_norm,
                        )
                    } else {
                        match (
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
                                (open.x1, open.y1, open.is_dark_bg(), open.as_array())
                            }
                        }
                    };
                    used_norm.push(rect_norm);
                    last_card_norm = Some(rect_norm);
                    let (lx, ly) = geom.norm_to_logical(nx, ny);
                    let max_width = locked
                        .map(|a| a.max_width)
                        .or_else(|| el.get("max_width").and_then(Value::as_f64))
                        .unwrap_or_else(|| {
                            ((rect_norm[2] - rect_norm[0]) / 1000.0 * geom.logical_width)
                                .clamp(260.0, 880.0)
                        });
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
                        "streaming": false,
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
                    let body = strip_trailing_skydive_dot(
                        el.get("body")
                            .and_then(Value::as_str)
                            .map(str::trim)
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

                    let (est_w, est_h) = estimate_platter_norm_size(title, subtitle, body, &items);
                    let (r, dark_bg) = if let Some(anchor) = locked {
                        (anchor.rect_norm, true)
                    } else {
                        match (
                            el.get("x1").and_then(Value::as_f64),
                            el.get("y1").and_then(Value::as_f64),
                            el.get("x2").and_then(Value::as_f64),
                            el.get("y2").and_then(Value::as_f64),
                        ) {
                            (Some(x1), Some(y1), Some(x2), Some(y2)) => {
                                let rect = [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)];
                                (rect, true)
                            }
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
                                (open.as_array(), true)
                            }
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
                        "streaming": false,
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
        let (cleared, anchors) = preview.take_anchors();
        assert!(cleared);
        assert!(anchors.contains_key(&0));

        // Final settled render reuses the locked anchor seamlessly without jumping.
        let settled = apply_screen_draw_with_stream_anchors(
            &frames,
            full,
            None,
            None,
            cleared,
            Some(&anchors),
        )
        .unwrap();
        assert_eq!(settled.rendered_count, 1);
        assert!(settled.memory_summary.contains("当前账号尚未开通体验权限"));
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
        let (_, anchors) = preview.take_anchors();
        let a = anchors.get(&0).expect("platter anchor must lock");
        assert!(
            a.dark_bg,
            "platter must always render dark obsidian glass even over white video"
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

        let (ew, eh) =
            estimate_platter_norm_size("现在在干嘛", "Gmail 演示中", "邮件正文自动续写", &[]);
        assert!(
            ew <= 235.0 && eh <= 220.0,
            "compact estimate expected, got ({ew},{eh})"
        );
    }
}
