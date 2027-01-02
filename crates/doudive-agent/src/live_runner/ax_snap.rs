//! AX element ID extraction, 4-tier bounding-box matching, track-preserving slider snapping,
//! and overlay callout/geometry helpers.

pub(super) fn element_by_id<'a>(
    snap: Option<&'a doudive_macos_sys::AxSnapshot>,
    id: &str,
) -> Option<&'a doudive_macos_sys::ReadableElement> {
    snap?
        .elements
        .iter()
        .find(|e| e.id == id && e.enabled && !e.occluded)
}

fn labels_agree(label: &str, title: &str) -> bool {
    let (l, t) = (label.trim().to_lowercase(), title.trim().to_lowercase());
    l.is_empty() || t.is_empty() || l.contains(&t) || t.contains(&l)
}

pub(crate) fn strip_target_noise(raw: &str) -> String {
    let mut s = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '「' | '」' | '『' | '』' | '“' | '”' | '"' | '\'' | '【' | '】' | '《' | '》'
                )
        })
        .to_owned();
    for suffix in [
        "按钮",
        "链接",
        "选项",
        "复选框",
        "单选框",
        "开关",
        "图标",
        "标签",
        "菜单项",
        "输入框",
        " button",
        " link",
        " icon",
        " checkbox",
        " switch",
        " option",
        " tab",
    ] {
        if s.to_lowercase().ends_with(suffix) && s.len() > suffix.len() {
            let cut = s.len() - suffix.len();
            if s.is_char_boundary(cut) {
                let candidate = s[..cut].trim().trim_matches(|c: char| {
                    matches!(c, '「' | '」' | '『' | '』' | '“' | '”' | '"' | '\'')
                });
                if !candidate.is_empty() {
                    s = candidate.to_owned();
                }
            }
        }
    }
    s
}

fn extract_quoted_segments(raw: &str) -> Vec<&str> {
    const PAIRS: &[(char, char)] = &[
        ('「', '」'),
        ('『', '』'),
        ('“', '”'),
        ('【', '】'),
        ('"', '"'),
        ('\'', '\''),
    ];
    let mut out = Vec::new();
    for &(open, close) in PAIRS {
        let mut rest = raw;
        while let Some(start) = rest.find(open) {
            let after = &rest[start + open.len_utf8()..];
            let Some(end) = after.find(close) else {
                break;
            };
            let inner = after[..end].trim();
            if !inner.is_empty() {
                out.push(inner);
            }
            rest = &after[end + close.len_utf8()..];
        }
    }
    out
}

fn is_blank_area_target(label: &str) -> bool {
    let low = label.to_lowercase();
    low.contains("空白")
        || low.contains("背景")
        || low.contains("外部")
        || low.contains("blank")
        || low.contains("empty")
        || low.contains("background")
        || low.contains("outside")
}

pub(crate) fn is_clickable_control_role(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXLink"
            | "AXCheckBox"
            | "AXSwitch"
            | "AXRadioButton"
            | "AXMenuItem"
            | "AXTab"
            | "AXPopUpButton"
            | "AXMenuButton"
            | "AXDisclosureTriangle"
            | "AXIncrementor"
    )
}

fn is_large_container_or_editor(el: &doudive_macos_sys::ReadableElement) -> bool {
    el.is_text_editor()
        || matches!(
            el.role.as_str(),
            "AXTextArea"
                | "AXWebArea"
                | "AXScrollArea"
                | "AXDocument"
                | "AXLayoutArea"
                | "AXGroup"
                | "AXList"
                | "AXTable"
                | "AXOutline"
        )
}

fn dist_to_rect(x: f64, y: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let dx = if x < x1 {
        x1 - x
    } else if x > x2 {
        x - x2
    } else {
        0.0
    };
    let dy = if y < y1 {
        y1 - y
    } else if y > y2 {
        y - y2
    } else {
        0.0
    };
    dx.hypot(dy)
}

// Drawing a hint and pressing a button have different error costs. A
// plausible nearby control is useful for a pointer, never enough for a press.
mod press;
pub(crate) use press::{resolve_press, Press};

/// Resolves a model-proposed normalized `[0..1000]` point + target label to the exact verified
/// AX element `[x1, y1, x2, y2]` bounds across 4 precision tiers:
/// 1. Explicit monotonic `eNNN` ID (`StableIdBook`) when title agrees or point is nearby (`<= 80`).
/// 2. Noise-stripped exact title match (`"登录按钮"` -> `"登录"`) within `<= 60` norm units.
/// 3. Quoted / contained interactive title match (`"行右侧「开通服务」链接"` -> `"开通服务"`)
///    within `<= 55` norm units.
/// 4. Isolated compact clickable button near-miss rescue (`<= 22` norm units, unique within `40`,
///    never firing for blank-area targets or points already inside an interactive control).
fn parse_ax_id_token(tok: &str) -> Option<&str> {
    let trimmed = tok.trim_matches(|c: char| {
        matches!(
            c,
            '[' | ']'
                | '('
                | ')'
                | '{'
                | '}'
                | '#'
                | ':'
                | '：'
                | ','
                | '，'
                | '（'
                | '）'
                | '`'
                | '"'
                | '\''
        )
    });
    let core = trimmed
        .strip_prefix("id=")
        .or_else(|| trimmed.strip_prefix("ID="))
        .unwrap_or(trimmed);
    if core.len() >= 2 && core.starts_with('e') && core[1..].bytes().all(|b| b.is_ascii_digit()) {
        Some(core)
    } else {
        None
    }
}

fn is_ax_prefix_tag(tok: &str) -> bool {
    let trimmed = tok.trim_matches(|c: char| matches!(c, '[' | ']' | ':' | '：' | '(' | ')'));
    trimmed.eq_ignore_ascii_case("AX_TREE") || trimmed.eq_ignore_ascii_case("AX")
}

/// Extracts an explicit `[AX_TREE]` element ID (`eNNN`) and cleaned label even when models wrap
/// the ID with prefixes/punctuation (e.g. `[AX_TREE] e1259 播放滑块`, `#e1259:`, `播放滑块 (e1259)`).
pub(crate) fn extract_ax_id_and_label(raw: &str) -> (Option<&str>, String) {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.is_empty() {
        return (None, String::new());
    }
    let mut id_idx = None;
    let mut id_val = None;
    // Check leading tokens (after optional `[AX_TREE]` / `[AX]` prefix tag).
    for (idx, tok) in tokens.iter().enumerate() {
        if is_ax_prefix_tag(tok) {
            continue;
        }
        if let Some(id) = parse_ax_id_token(tok) {
            id_idx = Some(idx);
            id_val = Some(id);
        }
        break;
    }
    // Also support trailing wrapped IDs such as `播放滑块 (e1259)` or `导出 [e14]`.
    if id_val.is_none() && tokens.len() >= 2 {
        let last_idx = tokens.len() - 1;
        let last = tokens[last_idx];
        let wrapped = (last.starts_with('(') && last.ends_with(')'))
            || (last.starts_with('[') && last.ends_with(']'))
            || (last.starts_with('（') && last.ends_with('）'))
            || last.starts_with('#');
        if wrapped {
            if let Some(id) = parse_ax_id_token(last) {
                id_idx = Some(last_idx);
                id_val = Some(id);
            }
        }
    }
    let mut label_parts: Vec<&str> = Vec::with_capacity(tokens.len());
    for (idx, tok) in tokens.iter().enumerate() {
        if Some(idx) == id_idx || is_ax_prefix_tag(tok) {
            continue;
        }
        label_parts.push(tok);
    }
    (id_val, label_parts.join(" "))
}

pub(crate) fn resolve_ax_bounds(
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<(f64, f64, f64, f64)> {
    let snap = ax_snap?;
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (extracted_id, extracted_label) = extract_ax_id_and_label(trimmed);
    let label = if let Some(id) = extracted_id {
        let clean = strip_target_noise(&extracted_label);
        if let Some(el) = element_by_id(Some(snap), id) {
            let near_box =
                dist_to_rect(x, y, el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64) <= 80.0;
            if labels_agree(&extracted_label, &el.title)
                || labels_agree(&clean, &el.title)
                || near_box
            {
                return Some((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64));
            }
        }
        if extracted_label.is_empty() {
            return None;
        }
        extracted_label.as_str()
    } else if !extracted_label.is_empty() {
        extracted_label.as_str()
    } else {
        trimmed
    };

    if is_blank_area_target(label) {
        return None;
    }

    let clean_label = strip_target_noise(label);
    let quoted = extract_quoted_segments(label);
    let label_low = label.to_lowercase();

    type FuzzyMatchCandidate = ((f64, f64, f64, f64), u8, f64);
    // Tier 2: Exact title match (raw or suffix-stripped) within 60 norm units.
    let mut best_exact: Option<((f64, f64, f64, f64), f64)> = None;
    // Tier 3: Quoted or contained title match on interactive controls within 55 norm units.
    let mut best_fuzzy: Option<FuzzyMatchCandidate> = None;

    for el in snap
        .elements
        .iter()
        .filter(|e| e.enabled && !e.occluded && e.role != "AXStaticText")
    {
        let title = el.title.trim();
        if title.is_empty() {
            continue;
        }
        let d = (el.cx as f64 - x).hypot(el.cy as f64 - y);
        let bounds = (el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64);

        if (title.eq_ignore_ascii_case(label) || title.eq_ignore_ascii_case(&clean_label))
            && d <= 60.0
            && best_exact.is_none_or(|b| d < b.1)
        {
            best_exact = Some((bounds, d));
            continue;
        }

        if d > 55.0 || is_large_container_or_editor(el) {
            continue;
        }
        let title_low = title.to_lowercase();
        let rank = if quoted.iter().any(|q| q.eq_ignore_ascii_case(title)) {
            Some(0u8)
        } else if title.chars().count() >= 2 && label_low.contains(&title_low) {
            Some(1u8)
        } else {
            None
        };
        if let Some(r) = rank {
            if best_fuzzy.is_none_or(|(_, br, bd)| r < br || (r == br && d < bd)) {
                best_fuzzy = Some((bounds, r, d));
            }
        }
    }

    if let Some((bounds, _)) = best_exact {
        return Some(bounds);
    }
    if let Some((bounds, _, _)) = best_fuzzy {
        return Some(bounds);
    }

    // Tier 4: Unique isolated compact clickable control near-miss rescue (e.g. icon-only modal
    // close `X` missed by 8-20 norm units). Never triggers if point is already inside a clickable
    // control or if a second compact clickable control sits within 40 norm units.
    let inside_any_clickable = snap.elements.iter().any(|el| {
        el.enabled
            && !el.occluded
            && is_clickable_control_role(&el.role)
            && x >= el.x1 as f64
            && x <= el.x2 as f64
            && y >= el.y1 as f64
            && y <= el.y2 as f64
    });
    if !inside_any_clickable {
        let mut nearby_compact: Vec<((f64, f64, f64, f64), f64)> = Vec::new();
        for el in snap.elements.iter().filter(|e| {
            e.enabled
                && !e.occluded
                && is_clickable_control_role(&e.role)
                && (e.x2 - e.x1).abs() <= 80
                && (e.y2 - e.y1).abs() <= 60
        }) {
            let d = (el.cx as f64 - x).hypot(el.cy as f64 - y);
            if d <= 40.0 {
                nearby_compact.push(((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64), d));
            }
        }
        if nearby_compact.len() == 1 && nearby_compact[0].1 <= 22.0 {
            return Some(nearby_compact[0].0);
        }
    }

    None
}

/// Resolves a pointer/annotation target (`arc`, `arrow`, `circle`, `rect`, `spotlight`) to its
/// verified normalized `[x1, y1, x2, y2]` AX bounding box:
/// - When `target` is provided, delegates to the full 4-tier [`resolve_ax_bounds`] matcher.
/// - When `target` is omitted or unmatched, rescues points inside a compact clickable AX control
///   (`<= 180x80`) or cleanly beside a single isolated compact control (`<= 120x65`, distance
///   `<= 28` norm units, unique within `46`), while never hijacking points aimed at videos or blank
///   canvas regions.
pub(crate) fn resolve_ax_bounds_for_pointer(
    x: f64,
    y: f64,
    target: Option<&str>,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<(f64, f64, f64, f64)> {
    let snap = ax_snap?;
    if let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(bounds) = resolve_ax_bounds(x, y, t, Some(snap)) {
            return Some(bounds);
        }
    }
    let mut best_inside: Option<((f64, f64, f64, f64), f64)> = None;
    for el in snap.elements.iter().filter(|e| {
        e.enabled
            && !e.occluded
            && is_clickable_control_role(&e.role)
            && (e.x2 - e.x1).abs() <= 180
            && (e.y2 - e.y1).abs() <= 80
            && x >= e.x1 as f64
            && x <= e.x2 as f64
            && y >= e.y1 as f64
            && y <= e.y2 as f64
    }) {
        let area = ((el.x2 - el.x1).abs() as f64) * ((el.y2 - el.y1).abs() as f64);
        if best_inside.is_none_or(|(_, a)| area < a) {
            best_inside = Some((
                (el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64),
                area,
            ));
        }
    }
    if let Some((bounds, _)) = best_inside {
        return Some(bounds);
    }
    let mut nearby: Vec<((f64, f64, f64, f64), f64)> = Vec::new();
    for el in snap.elements.iter().filter(|e| {
        e.enabled
            && !e.occluded
            && is_clickable_control_role(&e.role)
            && (e.x2 - e.x1).abs() <= 120
            && (e.y2 - e.y1).abs() <= 65
    }) {
        let d = dist_to_rect(x, y, el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64);
        if d <= 46.0 {
            nearby.push(((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64), d));
        }
    }
    if nearby.len() == 1 && nearby[0].1 <= 28.0 {
        return Some(nearby[0].0);
    }
    None
}

/// Resolves a target string by explicit `eNNN` ID (or unique exact visible title) without requiring
/// raw coordinates, used as a safe fallback when a model omits `x/y` or `x1..y2` on `screen_draw`.
pub(crate) fn resolve_ax_bounds_by_id_only(
    target: Option<&str>,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<(f64, f64, f64, f64)> {
    let snap = ax_snap?;
    let trimmed = target?.trim();
    if trimmed.is_empty() || is_blank_area_target(trimmed) {
        return None;
    }
    let (extracted_id, extracted_label) = extract_ax_id_and_label(trimmed);
    if let Some(id) = extracted_id {
        let clean = strip_target_noise(&extracted_label);
        if let Some(el) = element_by_id(Some(snap), id) {
            if extracted_label.is_empty()
                || labels_agree(&extracted_label, &el.title)
                || labels_agree(&clean, &el.title)
            {
                return Some((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64));
            }
        }
        if extracted_label.is_empty() {
            return None;
        }
    }
    let match_text = if extracted_label.is_empty() {
        trimmed
    } else {
        extracted_label.as_str()
    };
    let clean = strip_target_noise(match_text);
    let mut matches: Vec<(f64, f64, f64, f64)> = Vec::new();
    for el in snap
        .elements
        .iter()
        .filter(|e| e.enabled && !e.occluded && e.role != "AXStaticText")
    {
        let title = el.title.trim();
        if !title.is_empty()
            && (title.eq_ignore_ascii_case(match_text) || title.eq_ignore_ascii_case(&clean))
        {
            matches.push((el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64));
            if matches.len() > 1 {
                return None;
            }
        }
    }
    matches.into_iter().next()
}

/// Resolves a rectangular annotation (`rect`, `spotlight`, `annotate_box`, `annotate_spotlight`)
/// to its verified AX bounding box when targeting a single control, while strictly preserving
/// intentionally drawn panels, charts, video regions, or multi-button toolbar boxes:
/// - Explicit `target`: resolves via [`resolve_ax_bounds`] / [`resolve_ax_bounds_by_id_only`].
/// - Omitted `target`: snaps ONLY when the drawn box is single-control sized (`<= 200x100`),
///   does not enclose multiple sibling clickable controls, and matches a single scale-compatible
///   compact clickable control (or one clearly dominant control with IoU >= 0.45).
pub(crate) fn resolve_ax_bounds_for_box(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    target: Option<&str>,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<(f64, f64, f64, f64)> {
    let snap = ax_snap?;
    let (bx1, by1, bx2, by2) = (x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2));
    let bw = (bx2 - bx1).max(1.0);
    let bh = (by2 - by1).max(1.0);
    let cx = (bx1 + bx2) * 0.5;
    let cy = (by1 + by2) * 0.5;

    if let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(bounds) = resolve_ax_bounds(cx, cy, t, Some(snap))
            .or_else(|| resolve_ax_bounds_by_id_only(Some(t), Some(snap)))
        {
            return Some(bounds);
        }
    }

    // Never collapse an intentionally large section/panel/video box onto a single inner button.
    if bw > 200.0 || bh > 100.0 {
        return None;
    }

    type BoxCandidate = ((f64, f64, f64, f64), f64, f64);
    let mut centers_inside = 0usize;
    let mut candidates: Vec<BoxCandidate> = Vec::new();
    for el in snap.elements.iter().filter(|e| {
        e.enabled
            && !e.occluded
            && is_clickable_control_role(&e.role)
            && (e.x2 - e.x1).abs() <= 220
            && (e.y2 - e.y1).abs() <= 90
    }) {
        let (ex1, ey1, ex2, ey2) = (
            (el.x1.min(el.x2)) as f64,
            (el.y1.min(el.y2)) as f64,
            (el.x1.max(el.x2)) as f64,
            (el.y1.max(el.y2)) as f64,
        );
        let cw = (ex2 - ex1).max(1.0);
        let ch = (ey2 - ey1).max(1.0);
        let ecx = (ex1 + ex2) * 0.5;
        let ecy = (ey1 + ey2) * 0.5;

        // Guard against DOM cards partially scrolled behind a sticky top navbar whose unclipped
        // AX bounding box protrudes upward into the browser/header chrome!
        if (ey1 < 55.0 && by1 >= 70.0) || (ecy - cy).abs() > 42.0 {
            continue;
        }

        if ecx >= bx1 - 4.0 && ecx <= bx2 + 4.0 && ecy >= by1 - 4.0 && ecy <= by2 + 4.0 {
            centers_inside += 1;
            if centers_inside >= 2 {
                return None;
            }
        }

        let iw = (bx2.min(ex2) - bx1.max(ex1)).max(0.0);
        let ih = (by2.min(ey2) - by1.max(ey1)).max(0.0);
        let inter = iw * ih;
        let union = (bw * bh + cw * ch - inter).max(1.0);
        let iou = inter / union;
        let d_center = dist_to_rect(cx, cy, ex1, ey1, ex2, ey2);

        let w_compat = (bw <= 90.0 && cw <= 110.0) || (cw >= bw * 0.35 && cw <= bw * 2.5);
        let h_compat = (bh <= 55.0 && ch <= 65.0) || (ch >= bh * 0.35 && ch <= bh * 2.5);
        if w_compat && h_compat && (iou >= 0.15 || d_center <= 22.0) {
            candidates.push(((ex1, ey1, ex2, ey2), iou, d_center));
        }
    }

    if candidates.len() == 1 {
        return Some(candidates[0].0);
    }
    if candidates.len() > 1 {
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.2.total_cmp(&b.2)));
        if candidates[0].1 >= 0.45 && candidates[0].1 >= candidates[1].1 * 1.8 {
            return Some(candidates[0].0);
        }
    }
    None
}

/// Shared AX-snapped logical `(cx, cy, radius)` resolver for `AnnotateCircle` across both
/// `live_runner` and `orchestrator`. Uses coordinate-only safe snapping (ignoring long caption
/// text) and ensures snapped circles enclose the matched control cleanly.
pub(crate) fn resolve_legacy_circle(
    geom: doudive_vision::DisplayGeometry,
    x: f64,
    y: f64,
    radius: f64,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64, f64) {
    if let Some((nx1, ny1, nx2, ny2)) = resolve_ax_bounds_for_pointer(x, y, None, ax_snap) {
        let (lx1, ly1) = geom.norm_to_logical(nx1, ny1);
        let (lx2, ly2) = geom.norm_to_logical(nx2, ny2);
        let min_enclosing = ((lx2 - lx1).hypot(ly2 - ly1) * 0.5 + 6.0).clamp(18.0, 120.0);
        return (
            (lx1 + lx2) * 0.5,
            (ly1 + ly2) * 0.5,
            radius.max(min_enclosing).clamp(18.0, 140.0),
        );
    }
    let (lx, ly) = geom.norm_to_logical(x, y);
    (lx, ly, radius)
}

/// Shared AX-snapped logical `(x1, y1, x2, y2)` resolver for `AnnotateBox` and
/// `AnnotateSpotlight` across both `live_runner` and `orchestrator`.
pub(crate) fn resolve_legacy_box(
    geom: doudive_vision::DisplayGeometry,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64, f64, f64) {
    if let Some((nx1, ny1, nx2, ny2)) = resolve_ax_bounds_for_box(x1, y1, x2, y2, None, ax_snap) {
        let (lx1, ly1) = geom.norm_to_logical(nx1, ny1);
        let (lx2, ly2) = geom.norm_to_logical(nx2, ny2);
        let (l, r, t, b) = (lx1.min(lx2), lx1.max(lx2), ly1.min(ly2), ly1.max(ly2));
        return (l - 4.0, t - 4.0, r + 4.0, b + 4.0);
    }
    let (a, b) = geom.norm_to_logical(x1, y1);
    let (c, d) = geom.norm_to_logical(x2, y2);
    (a, b, c, d)
}

/// Shared AX-snapped logical `(from_x, from_y, to_x, to_y)` resolver for `AnnotateArrow` across
/// both `live_runner` and `orchestrator`, stopping 5pt outside any matched control boundary.
pub(crate) fn resolve_legacy_arrow(
    geom: doudive_vision::DisplayGeometry,
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
    label: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64, f64, f64) {
    let (a, b) = geom.norm_to_logical(from_x, from_y);
    let short_target = {
        let t = label.trim();
        (!t.is_empty() && t.chars().count() <= 24).then_some(t)
    };
    let (c, d) = if let Some((nx1, ny1, nx2, ny2)) =
        resolve_ax_bounds_for_pointer(to_x, to_y, short_target, ax_snap)
    {
        let (lx1, ly1) = geom.norm_to_logical(nx1, ny1);
        let (lx2, ly2) = geom.norm_to_logical(nx2, ny2);
        let box_pad = [
            lx1.min(lx2) - 5.0,
            ly1.min(ly2) - 5.0,
            lx1.max(lx2) + 5.0,
            ly1.max(ly2) + 5.0,
        ];
        crate::skydive_canvas::box_edge_toward(box_pad, a, b)
    } else {
        geom.norm_to_logical(to_x, to_y)
    };
    (a, b, c, d)
}

/// Snaps a drag start point ONLY onto compact draggable controls (`<= 140x90` norm units and not
/// a document/text/web container) so dragging across a Word paragraph or large text area keeps its
/// exact start coordinates instead of jumping to the center of the whole page.
pub(crate) fn snap_drag_start(
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64) {
    let Some(snap) = ax_snap else {
        return (x, y);
    };
    let Some((x1, y1, x2, y2)) = resolve_ax_bounds(x, y, target, Some(snap)) else {
        return (x, y);
    };
    let w = (x2 - x1).abs();
    let h = (y2 - y1).abs();
    if w > 140.0 || h > 90.0 {
        return (x, y);
    }
    let is_large_text_container = snap.elements.iter().any(|el| {
        (el.x1 as f64 - x1).abs() < 1.0
            && (el.y1 as f64 - y1).abs() < 1.0
            && (el.is_text_editor()
                || matches!(
                    el.role.as_str(),
                    "AXTextArea" | "AXWebArea" | "AXScrollArea" | "AXDocument" | "AXLayoutArea"
                ))
    });
    if is_large_text_container {
        return (x, y);
    }
    ((x1 + x2) * 0.5, (y1 + y2) * 0.5)
}

/// Snaps a model-proposed normalized `[0..1000]` point onto the exact verified AX element center
/// when resolved via `resolve_ax_bounds`. Preserves exact interior coordinates ONLY for text
/// editors and true large containers (so wide buttons, switches, checkboxes, and menu rows ALWAYS
/// snap accurately to their verified center, while precise caret placement inside text editors is
/// never yanked to the center).
pub(crate) fn snap_to_ax_center(
    x: f64,
    y: f64,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> (f64, f64) {
    let Some((x1, y1, x2, y2)) = resolve_ax_bounds(x, y, target, ax_snap) else {
        return (x, y);
    };
    let matched_el = ax_snap.and_then(|snap| {
        snap.elements.iter().find(|el| {
            (el.x1 as f64 - x1).abs() < 1.0
                && (el.y1 as f64 - y1).abs() < 1.0
                && (el.x2 as f64 - x2).abs() < 1.0
                && (el.y2 as f64 - y2).abs() < 1.0
        })
    });
    point_in_bounds(x, y, (x1, y1, x2, y2), matched_el)
}

fn point_in_bounds(
    x: f64,
    y: f64,
    (x1, y1, x2, y2): (f64, f64, f64, f64),
    matched_el: Option<&doudive_macos_sys::ReadableElement>,
) -> (f64, f64) {
    let w = (x2 - x1).abs();
    let h = (y2 - y1).abs();
    if let Some(el) = matched_el {
        if matches!(
            el.role.as_str(),
            "AXSlider" | "AXScrollBar" | "AXProgressIndicator" | "AXSplitter"
        ) {
            let pad_x = (w * 0.02).min(2.0);
            let pad_y = (h * 0.02).min(2.0);
            return if w >= h {
                // Horizontal slider/scrubber: keep model's track X, snap Y to exact track center.
                let tx = x.clamp(x1 + pad_x, (x2 - pad_x).max(x1 + pad_x));
                (tx, (y1 + y2) * 0.5)
            } else {
                // Vertical slider/scrollbar: snap X to track center, keep model's track Y.
                let ty = y.clamp(y1 + pad_y, (y2 - pad_y).max(y1 + pad_y));
                ((x1 + x2) * 0.5, ty)
            };
        }
    }
    let preserve_interior = match matched_el {
        Some(el) if is_clickable_control_role(&el.role) => w > 320.0 || h > 140.0,
        Some(el) => is_large_container_or_editor(el) || w > 180.0 || h > 100.0,
        None => w > 180.0 || h > 100.0,
    };
    let mx = (w * 0.15).min(4.0);
    let my = (h * 0.15).min(4.0);
    if preserve_interior && x >= x1 + mx && x <= x2 - mx && y >= y1 + my && y <= y2 - my {
        return (x, y);
    }
    ((x1 + x2) * 0.5, (y1 + y2) * 0.5)
}

/// Maps `annotate_callout` style names onto the bridge `DDGuideStyle` enum values.
pub(crate) fn callout_style_code(style: &str) -> i32 {
    crate::presentation::MarkerStyle::from_tool(style) as i32
}

/// Computes the logical `[left, top, right, bottom]` rect and snapped normalized center `(nx, ny)`
/// for every callout, including captioned cues and guided steps on a canvas.
pub(crate) fn callout_logical_rect(
    geom: doudive_vision::DisplayGeometry,
    x: f64,
    y: f64,
    bounds: Option<[f64; 4]>,
    target: &str,
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> ([f64; 4], (f64, f64)) {
    let target_opt = (!target.trim().is_empty()).then_some(target);
    let hit = resolve_ax_bounds_by_id_only(target_opt, ax_snap)
        .or_else(|| bounds.map(|[l, t, r, b]| (l, t, r, b)))
        .or_else(|| resolve_ax_bounds_for_pointer(x, y, target_opt, ax_snap));
    if let Some((nx1, ny1, nx2, ny2)) = hit {
        let (lx1, ly1) = geom.norm_to_logical(nx1, ny1);
        let (lx2, ly2) = geom.norm_to_logical(nx2, ny2);
        let l = lx1.min(lx2);
        let r = lx1.max(lx2);
        let t = ly1.min(ly2);
        let b = ly1.max(ly2);
        if r - l >= 6.0 && b - t >= 6.0 {
            return ([l, t, r, b], ((nx1 + nx2) * 0.5, (ny1 + ny2) * 0.5));
        }
    }
    let (lx, ly) = geom.norm_to_logical(x, y);
    ([lx - 19.0, ly - 15.0, lx + 19.0, ly + 15.0], (x, y))
}

/// Collects nearby visible AX element rects in logical coordinates (excluding the target itself)
/// so `doudive_overlay_point` places the walkthrough Tips bubble in clear open space.
pub(crate) fn collect_callout_obstacles(
    geom: doudive_vision::DisplayGeometry,
    target_rect: [f64; 4],
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Vec<[f64; 4]> {
    let Some(snap) = ax_snap else {
        return Vec::new();
    };
    let [tl, tt, tr, tb] = target_rect;
    let mut out = Vec::with_capacity(48);
    for el in snap.elements.iter().filter(|e| !e.occluded) {
        let (lx1, ly1) = geom.norm_to_logical(el.x1 as f64, el.y1 as f64);
        let (lx2, ly2) = geom.norm_to_logical(el.x2 as f64, el.y2 as f64);
        let (l, r, t, b) = (lx1.min(lx2), lx1.max(lx2), ly1.min(ly2), ly1.max(ly2));
        if r - l < 4.0 || b - t < 4.0 {
            continue;
        }
        // Skip the target element itself or huge container panels (>45% of display area).
        let area = (r - l) * (b - t);
        if area > geom.logical_width * geom.logical_height * 0.45 {
            continue;
        }
        let same_as_target = (l - tl).abs() < 8.0
            && (t - tt).abs() < 8.0
            && (r - tr).abs() < 8.0
            && (b - tb).abs() < 8.0;
        if same_as_target {
            continue;
        }
        out.push([l, t, r, b]);
        if out.len() >= 48 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod callout_tests {
    use super::*;
    #[test]
    fn a_caption_uses_the_provided_region_on_an_offset_display() {
        let geom = doudive_vision::DisplayGeometry {
            origin_x: -1600.,
            origin_y: 35.,
            logical_width: 1600.,
            logical_height: 900.,
            ..Default::default()
        };
        let (rect, center) = callout_logical_rect(
            geom,
            300.,
            400.,
            Some([200., 380., 500., 440.]),
            "导入",
            None,
        );
        assert_eq!(rect, [-1280., 377., -800., 431.]);
        assert_eq!(center, (350., 410.));
    }
}
