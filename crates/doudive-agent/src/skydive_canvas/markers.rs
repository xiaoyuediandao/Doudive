//! Decide the visual intent before layout. Resolve every spatial target once,
//! so collision avoidance and the final stroke always describe the same pixels.
use super::{pointer_target_coords, rectangles, Value};
use crate::live_runner::{
    extract_ax_id_and_label, resolve_ax_bounds_by_id_only, resolve_ax_bounds_for_pointer,
};
use crate::presentation::{target, MarkerPlan, MarkerScope, MarkerStyle, Presentation};
use anyhow::{ensure, Result};
use doudive_macos_sys::AxSnapshot;
use doudive_vision::RawFrame;
use serde_json::json;

// Both model tool families use the same geometry, lifecycle and receipt
// for bare marks. Captions, spotlights and walkthroughs keep their own UI.
pub(crate) fn bare_callout(action: &doudive_ark::AgentAction) -> Option<doudive_ark::AgentAction> {
    use doudive_ark::AgentAction;
    let AgentAction::AnnotateCallout {
        x,
        y,
        bounds,
        target,
        tip,
        style,
        spotlight: false,
        step_number: None,
        wait_for_user: false,
    } = action
    else {
        return None;
    };
    if !tip.is_empty() {
        return None;
    }
    let style = MarkerStyle::from_tool(style);
    let purpose = style.purpose()?;
    let kind = if style == MarkerStyle::Frame {
        "rect"
    } else {
        style.name()
    };
    let mut el = json!({"kind":kind,"x":x,"y":y,"target":target});
    if let Some(rect) = bounds {
        assign_rect(&mut el, *rect);
    }
    let payload_json = json!({"purpose":purpose,"elements":[el]}).to_string();
    Some(AgentAction::ScreenDraw { payload_json })
}

pub(super) fn kind(el: &Value) -> &str {
    el["kind"].as_str().unwrap_or("").trim()
}

fn spatial(el: &Value) -> bool {
    matches!(
        kind(el),
        "rect" | "box" | "circle" | "arrow" | "arc" | "spotlight" | "fill"
    )
}

pub(super) fn purpose(raw: &Value) -> Option<MarkerStyle> {
    match raw["purpose"].as_str()? {
        "locate" => Some(MarkerStyle::Arrow),
        "circle" => Some(MarkerStyle::Circle),
        "frame" => Some(MarkerStyle::Frame),
        _ => None,
    }
}

// Compatibility with older audio turns that supplied a position caption
// plus a guessed box. An explicit explanation always wins over a title.
fn legacy_location(raw: &Value) -> Option<&str> {
    if raw.get("purpose").is_some() {
        return None;
    }
    let arr = raw["elements"].as_array()?;
    if arr.len() != 2 || arr.iter().filter(|v| spatial(v)).count() != 1 {
        return None;
    }
    let title = arr.iter().find(|v| kind(v) == "platter")?["title"]
        .as_str()?
        .trim();
    let subject = ["的位置", "所在位置", "位置在哪", "位置"]
        .iter()
        .find_map(|suffix| title.strip_suffix(suffix))?
        .trim();
    let subject = subject.strip_suffix(" 模型").unwrap_or(subject).trim();
    target::eligible(subject).then_some(subject)
}

pub(super) fn suppress_preview(raw: &Value) -> bool {
    purpose(raw).is_some() || legacy_location(raw).is_some()
}

fn assign_rect(el: &mut Value, [l, t, r, b]: [f64; 4]) {
    for (key, n) in [
        ("x1", l),
        ("y1", t),
        ("x2", r),
        ("y2", b),
        ("x", (l + r) * 0.5),
        ("y", (t + b) * 0.5),
    ] {
        el[key] = json!(n);
    }
}

// A malformed rectangle's origin describes a corner. It is never a point
// target. Keep only its label for AX or printed-text recovery.
fn convert(el: &Value, shape: &str, name: Option<&str>) -> Value {
    let old = kind(el);
    let mut mark = el.clone();
    if let Some(map) = mark.as_object_mut() {
        for field in [
            "from_x",
            "from_y",
            "to_x",
            "to_y",
            "arrow",
            "bend",
            "fill",
            "start_angle",
            "end_angle",
            "w",
            "h",
            "height",
        ] {
            map.remove(field);
        }
        if old != shape {
            map.remove("radius");
        }
        if el.get("height").is_some()
            || !el["width"]
                .as_f64()
                .is_some_and(|w| (0.5..=12.).contains(&w))
        {
            map.remove("width");
        }
        if matches!(old, "rect" | "box" | "fill" | "spotlight") && old != shape {
            map.remove("x");
            map.remove("y");
        } else if let Some((x, y)) = pointer_target_coords(el) {
            map.insert("x".into(), json!(x));
            map.insert("y".into(), json!(y));
        }
    }
    if let Some(rect) = rectangles::explicit_bounds(el) {
        assign_rect(&mut mark, rect);
    }
    mark["kind"] = json!(shape);
    if let Some(name) = name {
        if mark["target"].as_str().is_none_or(|s| s.trim().is_empty()) {
            mark["target"] = json!(name);
        }
    }
    mark
}

pub(super) fn normalize(
    raw: &mut Value,
    choice: Option<(MarkerStyle, MarkerScope)>,
    goal: &str,
) -> Result<()> {
    let legacy = legacy_location(raw).map(str::to_owned);
    let declared = purpose(raw).map(|style| {
        (
            style,
            if style == MarkerStyle::Arrow {
                MarkerScope::Single
            } else {
                MarkerScope::Multiple
            },
        )
    });
    let Some((style, scope)) = choice.or(declared).or_else(|| {
        legacy
            .as_ref()
            .map(|_| (MarkerStyle::Arrow, MarkerScope::Single))
    }) else {
        return Ok(());
    };
    let single = scope == MarkerScope::Single;
    let (mode, shape) = match style {
        MarkerStyle::Arrow if !single => ("annotate", "arrow"),
        MarkerStyle::Arrow => ("locate", "arrow"),
        MarkerStyle::Circle => ("circle", "circle"),
        MarkerStyle::Frame => ("frame", "rect"),
        _ => return Ok(()),
    };
    let name = single
        .then(|| target::location_name(goal).or(legacy.as_deref()))
        .flatten()
        .or_else(|| raw["target"].as_str());
    let mut selected = Vec::new();
    for el in raw["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| spatial(v))
    {
        let mut mark = convert(el, shape, name);
        if let Some(subject) = legacy.as_deref().filter(|_| single && choice.is_none()) {
            mark["target"] = json!(subject);
        }
        if selected.iter().any(|v: &Value| {
            v["target"] == mark["target"]
                && pointer_target_coords(v) == pointer_target_coords(&mark)
                && rectangles::explicit_bounds(v) == rectangles::explicit_bounds(&mark)
        }) {
            continue;
        }
        selected.push(mark);
    }
    if selected.is_empty() {
        if let Some(name) = name {
            selected.push(json!({"kind":shape,"target":name}));
        }
    }
    ensure!(!selected.is_empty(), "标注缺少可核实的目标位置");
    if single && selected.len() > 1 {
        if let Some(name) = name {
            let named: Vec<_> = selected
                .iter()
                .filter(|el| {
                    el["target"]
                        .as_str()
                        .is_some_and(|s| extract_ax_id_and_label(s).1.eq_ignore_ascii_case(name))
                })
                .cloned()
                .collect();
            if named.len() == 1 {
                selected = named;
            }
        }
        ensure!(selected.len() == 1, "单点指路出现多个目标，请核实唯一目标");
    }
    if let Some(obj) = raw.as_object_mut() {
        obj.remove("spoken");
    }
    if shape == "arrow" && single && crate::presentation::intent::red_arrow(goal) {
        selected[0]["color"] = json!("red");
    }
    raw["purpose"] = json!(mode);
    raw["elements"] = Value::Array(selected);
    Ok(())
}

// Resolve exact display text off the capture and UI threads, once per batch.
// The result is used only as a visual area, never as an AX element or click.
pub(super) async fn prepare_for_turn(
    payload: &str,
    intent: Presentation,
    goal: &str,
    frame: Option<std::sync::Arc<RawFrame>>,
    snap: Option<&AxSnapshot>,
    bundle: Option<&str>,
) -> Result<Value> {
    let mut raw: Value = serde_json::from_str(payload)?;
    ensure!(raw.is_object(), "标注参数应为一个对象");
    for el in raw["elements"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        el.remove("_printed");
    }
    let plan = intent.marker_plan(goal);
    let choice = plan.as_ref().and_then(MarkerPlan::uniform);
    if let Some(mixed) = plan.as_ref().filter(|p| !p.caption && choice.is_none()) {
        // A mixed batch still consists solely of marks. Keep each shape,
        // omit unsolicited labels and validate all parts before mounting.
        if let Some(items) = raw["elements"].as_array_mut() {
            items.retain(spatial);
            for el in items {
                let Some(target) = el["target"].as_str() else {
                    continue;
                };
                let (_, name) = extract_ax_id_and_label(target);
                let shape = match mixed.style_for(&name) {
                    Some(MarkerStyle::Circle) => "circle",
                    Some(MarkerStyle::Arrow) => "arrow",
                    Some(MarkerStyle::Frame) => "rect",
                    _ => continue,
                };
                *el = convert(el, shape, None);
            }
        }
        if let Some(obj) = raw.as_object_mut() {
            obj.remove("spoken");
        }
    }
    if (intent.point || intent.brief || intent.walkthrough) && choice.is_none() {
        raw["purpose"] = json!("annotate");
    }
    normalize(&mut raw, choice, goal)?;
    let Some(frame) = frame else {
        return Ok(raw);
    };
    if crate::task_ledger::is_privacy_blocked_bundle(bundle)
        || snap.is_some_and(|s| {
            s.elements.iter().any(|e| e.value == "[secure]")
                || s.web.as_ref().is_some_and(|w| w.in_dialog)
        })
    {
        return Ok(raw);
    }
    let mut pending = Vec::new();
    let is_single = choice.is_some_and(|(_, scope)| scope == MarkerScope::Single)
        || (choice.is_none() && raw["purpose"].as_str() == Some("locate"));
    let literal = choice
        .filter(|(_, scope)| *scope == MarkerScope::Single)
        .and_then(|_| target::location_name(goal));
    let Some(arr) = raw["elements"].as_array_mut() else {
        return Ok(raw);
    };
    for (idx, el) in arr.iter().enumerate().filter(|(_, e)| spatial(e)).take(24) {
        let Some(label) = el["target"].as_str() else {
            continue;
        };
        let (_, name) = extract_ax_id_and_label(label);
        // The visible name from a direct question can be more precise than
        // the model's proposed parent link or caption.
        let different_literal = literal.is_some_and(|s| !s.eq_ignore_ascii_case(&name));
        if !different_literal && resolve_ax_bounds_by_id_only(Some(label), snap).is_some() {
            continue;
        }
        let name = literal.map(str::to_owned).unwrap_or(name);
        if !target::eligible(&name) {
            continue;
        }
        if rectangles::explicit_bounds(el).is_some() && !matches!(kind(el), "circle" | "arrow") {
            continue;
        }
        pending.push((idx, name, pointer_target_coords(el)));
    }
    if !pending.is_empty() {
        let clip = snap
            .and_then(|s| s.web.as_ref().map(|w| w.bounds))
            .unwrap_or([0, 0, 1000, 1000]);
        let latin = pending.iter().all(|(_, name, _)| name.is_ascii());
        let matches = tokio::task::spawn_blocking(move || {
            let lines = doudive_bridge::marker_text(&frame, clip, latin)?;
            Some(
                pending
                    .into_iter()
                    .map(|(idx, name, hint)| {
                        let hit = if is_single {
                            target::printed_line(&frame, &lines, &name, hint)
                        } else {
                            target::printed_line_multi(&frame, &lines, &name, hint)
                        };
                        (idx, hit)
                    })
                    .collect::<Vec<_>>(),
            )
        });
        if let Ok(Ok(Some(bounds))) =
            tokio::time::timeout(target::recognition_budget(latin), matches).await
        {
            for (idx, hit) in bounds {
                let rect = match hit {
                    target::TextMatch::Unique(rect) => rect,
                    target::TextMatch::Missing => continue,
                    target::TextMatch::Ambiguous if !is_single => continue,
                    target::TextMatch::Ambiguous => {
                        anyhow::bail!("有多个同名目标，请确认要标出的那一处")
                    }
                };
                let el = &mut arr[idx];
                el["_printed"] = json!(true);
                if let Some(text) = literal {
                    el["target"] = json!(text);
                }
                assign_rect(el, rect);
            }
        }
    }
    Ok(raw)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Aim {
    pub point: (f64, f64),
    pub bounds: Option<[f64; 4]>,
    pub ax_snapped: bool,
}

impl Aim {
    pub fn resolve(el: &Value, snap: Option<&AxSnapshot>) -> Option<Self> {
        let label = el["target"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw = pointer_target_coords(el)
            .filter(|&(x, y)| (0.0..=1000.0).contains(&x) && (0.0..=1000.0).contains(&y));
        if kind(el) == "line" {
            return Some(Self {
                point: raw?,
                bounds: None,
                ax_snapped: false,
            });
        }
        let exact = resolve_ax_bounds_by_id_only(label, snap);
        let corners = rectangles::explicit_bounds(el)
            .filter(|_| el.get("x1").is_some() && el.get("y1").is_some());
        let hit = exact.or_else(|| {
            if label.is_some() || corners.is_some() {
                return None;
            }
            let (x, y) = raw?;
            resolve_ax_bounds_for_pointer(x, y, None, snap)
        });
        let bounds = corners
            .or_else(|| hit.map(|(l, t, r, b)| [l, t, r, b]))
            .filter(|&[l, t, r, b]| r > l && b > t);
        let point = bounds
            .map(|[l, t, r, b]| ((l + r) * 0.5, (t + b) * 0.5))
            .or(raw)?;
        Some(Self {
            point,
            bounds,
            ax_snapped: corners.is_none() && hit.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skydive_canvas::{resolve_screen_draw_payload, ScreenDrawStreamPreview};
    use doudive_vision::{DisplayGeometry, FrameHub};

    fn resolve(input: &Value) -> Value {
        let hub = FrameHub::new();
        let geometry = DisplayGeometry {
            origin_x: -1512.,
            origin_y: 147.,
            logical_width: 1512.,
            logical_height: 982.,
            ..Default::default()
        };
        hub.push_bgra(32, 32, 128, geometry, vec![230; 32 * 32 * 4]);
        resolve_screen_draw_payload(&hub, &input.to_string(), Some(12), None, None, false, None)
            .unwrap()
            .0
    }

    #[test]
    fn requested_ink_is_separate_from_the_target_and_the_caption() {
        for (q, red) in [
            (
                "请用红箭头标出 Finder 侧边栏“文稿”，禁止点击或修改文件",
                true,
            ),
            ("用红色的箭头指向第一行，禁止编辑或保存", true),
            ("用箭头指向红色按钮", false),
            ("请标出“用红箭头标出”", false),
            ("请画个箭头，旁边写上“用红箭头”", false),
            ("不要用红箭头，标出文稿", false),
        ] {
            assert_eq!(crate::presentation::intent::red_arrow(q), red, "{q}");
            let mut v = json!({"elements":[{"kind":"arrow","color":"blue","to_x":500,"to_y":500}]});
            normalize(&mut v, Some((MarkerStyle::Arrow, MarkerScope::Single)), q).unwrap();
            assert_eq!(
                v["elements"][0]["color"],
                if red { "red" } else { "blue" },
                "{q}"
            );
        }
    }

    #[test]
    fn a_target_is_sufficient_for_a_short_arrow_even_without_a_card() {
        let v = resolve(&json!({"elements":[{"kind":"arrow","to_x":500,"to_y":500}]}));
        let a = &v["elements"][0];
        assert_eq!(a["standalone"], true);
        assert_eq!(a["target_rect"], json!([-756., 638., -756., 638.]));
        assert_eq!(a["kind"], "arrow");
        assert_eq!(v["transient"], true);
        assert!(a.get("from_element_id").is_none());
        let patch = resolve(&json!({"remove_ids":["arrow"]}));
        assert_eq!(patch["clear"], false);
    }

    #[test]
    fn single_location_beats_a_model_platter_and_mistaken_style_even_while_streaming() {
        let raw = json!({"purpose":"locate","elements":[
            {"kind":"platter","title":"模型位置","body":"页面首推第二项"},
            {"kind":"rect","x1":600,"x2":760,"y1":180,"y2":234,"target":"Example"}
        ]});
        let hub = FrameHub::new();
        let mut preview = ScreenDrawStreamPreview::new("test".into(), None, None);
        assert!(!preview.push_delta(&hub, &raw.to_string()));
        assert!(!preview.has_rendered());
        let v = resolve(&raw);
        assert_eq!(v["elements"].as_array().unwrap().len(), 1);
        let a = &v["elements"][0];
        assert_eq!(a["kind"], "arrow");
        assert_eq!(a["standalone"], true);
        assert!(a["target_rect"][2].as_f64().unwrap() > a["target_rect"][0].as_f64().unwrap());
    }

    #[test]
    fn legacy_position_card_is_not_an_explanation_and_explanations_are_preserved() {
        let mut raw = json!({"elements":[{"kind":"rect","x":550,"y":190},{"kind":"platter","title":"Example 位置","items":["在上方"]}]});
        let mut legacy = raw.clone();
        normalize(&mut legacy, None, "").unwrap();
        assert_eq!(legacy["elements"][0]["target"], "Example");
        assert_eq!(legacy["elements"][0]["kind"], "arrow");
        raw["purpose"] = json!("answer");
        raw["elements"][0] = json!({"kind":"arrow","x":550,"y":190});
        let v = resolve(&raw);
        assert_eq!(v["elements"].as_array().unwrap().len(), 2);
        assert_eq!(v["elements"][0]["kind"], "platter");
        assert_eq!(v["transient"], false);
        assert!(v["elements"][1]["from_element_id"].is_null());
    }

    #[test]
    fn multi_circles_keep_their_own_bounds_and_no_labels() {
        let raw = json!({"purpose":"circle","elements":[{"kind":"platter","title":"在这里"},
            {"kind":"rect","x1":120,"x2":195,"y1":240,"y2":270},{"kind":"circle","x":420,"y":255},
            {"kind":"arrow","to_x":805,"to_y":260}]});
        let v = resolve(&raw);
        let a = v["elements"].as_array().unwrap();
        assert_eq!(a.len(), 3);
        assert!(a.iter().all(|e| e["kind"] == "circle"));
        let rect = &a[0]["target_rect"];
        assert!(
            rect[2].as_f64().unwrap() - rect[0].as_f64().unwrap()
                > rect[3].as_f64().unwrap() - rect[1].as_f64().unwrap()
        );
        let mut empty = json!({"purpose":"locate","elements":[{"kind":"platter","title":"here"}]});
        assert!(normalize(&mut empty, None, "").is_err());
    }

    #[test]
    fn a_rectangle_origin_is_never_a_valid_fallback_for_a_named_arrow() {
        let mut v = json!({"purpose":"locate","elements":[{"kind":"rect","x":552,"y":191,"target":"Label"}]});
        normalize(&mut v, None, "").unwrap();
        assert_eq!(pointer_target_coords(&v["elements"][0]), None);
        assert!(Aim::resolve(&v["elements"][0], None).is_none());
        let mut with_size = json!({"purpose":"locate","elements":[{"kind":"rect","x":240,"y":180,"width":400,"height":330}]});
        normalize(&mut with_size, None, "").unwrap();
        assert_eq!(
            Aim::resolve(&with_size["elements"][0], None)
                .unwrap()
                .bounds,
            Some([240., 180., 640., 510.])
        );
        assert!(with_size["elements"][0].get("width").is_none());
    }

    #[test]
    fn listen_for_purpose_before_streaming_a_voice_position_caption() {
        let hub = FrameHub::new();
        let mut p = ScreenDrawStreamPreview::new("audio".into(), None, None).for_audio(true);
        assert!(!p.push_delta(
            &hub,
            r#"{"elements":[{"kind":"platter","title":"目标位置","body":"第二张卡片"}"#
        ));
        assert!(!p.push_delta(
            &hub,
            r#",{"kind":"rect","x":200,"y":300}],"purpose":"locate"}"#
        ));
        assert!(!p.has_rendered());
    }

    #[tokio::test]
    async fn multiple_requested_circles_override_legacy_boxes_but_keep_explicit_explanations() {
        let goal = "圈出这两个选项";
        let raw = json!({"purpose":"answer","elements":[{"kind":"platter","title":"已定位"},
            {"kind":"rect","x1":12,"y1":30,"x2":129,"y2":61},
            {"kind":"rect","x1":135,"y1":30,"x2":260,"y2":61}]});
        let prepared = prepare_for_turn(
            &raw.to_string(),
            Presentation::for_goal(goal),
            goal,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(prepared["elements"].as_array().unwrap().len(), 2);
        assert!(prepared["elements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|el| el["kind"] == "circle"));
        let goal = "框出这两个选项并解释区别";
        let prepared = prepare_for_turn(
            &raw.to_string(),
            Presentation::for_goal(goal),
            goal,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(prepared["elements"], raw["elements"]);
    }

    #[tokio::test]
    async fn reject_partial_and_duplicate_batches_before_appkit() {
        let hub = FrameHub::new();
        let canvas = crate::skydive_canvas::CanvasTurn::new(&hub, None, None, None);
        let goal = "圈出这三个按钮";
        for q in [
            json!([{"kind":"circle","x":10,"y":88}]),
            json!([{"kind":"circle","id":"one","x":80,"y":40},{"kind":"circle","id":"one","x":190,"y":260},{"kind":"circle","x":380,"y":270}]),
        ] {
            let raw = json!({"elements":q});
            let error = canvas
                .present(
                    &raw.to_string(),
                    Presentation::for_goal(goal),
                    goal,
                    None,
                    || true,
                )
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("数量") || error.contains("ID"), "{error}");
        }
    }

    #[tokio::test]
    async fn a_mixed_batch_keeps_the_requested_shapes_without_an_answer_card() {
        let goal = "圈出「导入」，框出「导出」";
        let v = json!({"purpose":"locate","spoken":"我找到了。","elements":[
            {"kind":"circle","target":"e16 导出","x1":440,"x2":540,"y1":80,"y2":120},
            {"kind":"rect","target":"导入","x1":100,"x2":110,"y1":72,"y2":92},
            {"kind":"platter","title":"说明"}]});
        let raw = prepare_for_turn(
            &v.to_string(),
            Presentation::for_goal(goal),
            goal,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(raw["spoken"].is_null());
        assert_eq!(raw["elements"].as_array().unwrap().len(), 2);
        assert_eq!(raw["elements"][0]["kind"], "rect");
        assert_eq!(raw["elements"][0]["target"], "e16 导出");
        assert_eq!(raw["elements"][1]["kind"], "circle");
        assert_eq!(raw["elements"][1]["target"], "导入");
    }

    #[test]
    fn a_bare_callout_and_a_batch_use_identical_geometry() {
        let mut action = doudive_ark::parse_tool_call(
            "annotate_callout",
            r#"{"x":420,"y":218,"bounds":[330,200,510,236],"tip":"按钮在这里","style":"circle"}"#,
        )
        .unwrap();
        assert!(bare_callout(&action).is_none());
        let goal = "用箭头指出设置在哪";
        Presentation::for_goal(goal).apply_display_choice(&mut action, goal);
        let doudive_ark::AgentAction::ScreenDraw { payload_json } = bare_callout(&action).unwrap()
        else {
            unreachable!()
        };
        let v = resolve(&serde_json::from_str(&payload_json).unwrap());
        assert_eq!(v["elements"][0]["standalone"], true);
        assert_eq!(v["elements"][0]["kind"], "arrow");
        assert_eq!(v["elements"].as_array().unwrap().len(), 1);
        assert!(doudive_ark::parse_tool_call(
            "annotate_callout",
            r#"{"x":100,"y":218,"bounds":[330,200,510,236],"tip":"按钮"}"#
        )
        .is_err());
    }

    // Private captures are optional, stay local and never enter test data or a model request.
    #[tokio::test]
    #[ignore = "requires DD_MARKER_REPLAY with local BGRA captures and cases.json"]
    async fn replay_marker_capture() {
        let root = std::path::PathBuf::from(std::env::var_os("DD_MARKER_REPLAY").unwrap());
        let cases: Value =
            serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
        for case in cases.as_array().unwrap() {
            let w = case["width"].as_u64().unwrap() as u32;
            let h = case["height"].as_u64().unwrap() as u32;
            let data = std::fs::read(root.join(case["bgra"].as_str().unwrap())).unwrap();
            assert_eq!(data.len(), (w * h * 4) as usize);
            let hub = FrameHub::new();
            hub.push_bgra(
                w,
                h,
                w * 4,
                DisplayGeometry {
                    logical_width: f64::from(w) / 2.,
                    logical_height: f64::from(h) / 2.,
                    ..Default::default()
                },
                data,
            );
            for request in case["turns"].as_array().unwrap() {
                let goal = request["goal"].as_str().unwrap_or("");
                let start = std::time::Instant::now();
                let prepared = prepare_for_turn(
                    &request["raw"].to_string(),
                    Presentation::for_goal(goal),
                    goal,
                    hub.latest(),
                    None,
                    Some("com.apple.Safari"),
                )
                .await
                .unwrap();
                let v = crate::skydive_canvas::resolve_prepared(
                    &hub, &prepared, None, None, None, false, None,
                )
                .unwrap()
                .0;
                let id = request["id"].as_str().unwrap();
                if let Some(red) = request["red"].as_bool() {
                    let el = &v["elements"][0];
                    let ink = el["color"] == "red";
                    println!(
                        "DD_PIXEL {}",
                        json!({
                            "id":id,"path":"canvas","red":ink,"elapsed_us":start.elapsed().as_micros(),
                            "bounds":el["target_rect"],"kind":el["kind"]
                        })
                    );
                    assert_eq!(ink, red);
                }
                println!("{id} {:?} {}", start.elapsed(), v["elements"]);
                std::fs::write(root.join(format!("{id}.json")), v.to_string()).unwrap();
                assert_eq!(
                    v["elements"].as_array().unwrap().len(),
                    request["count"].as_u64().unwrap_or(1) as usize
                );
                assert_eq!(v["elements"][0]["kind"], request["kind"]);
                if let Some(expected) = request["bounds"].as_array() {
                    let el = &v["elements"][0];
                    let corners = json!([el["x1"], el["y1"], el["x2"], el["y2"]]);
                    let target = el["target_rect"]
                        .as_array()
                        .or_else(|| corners.as_array())
                        .unwrap();
                    assert_eq!(target.len(), 4);
                    for (t, e) in target.iter().zip(expected.iter()) {
                        assert!(
                            (t.as_f64().unwrap() * 2. - e.as_f64().unwrap()).abs() < 8.,
                            "{id}: {target:?} {expected:?}"
                        );
                    }
                }
            }
        }
    }
}
