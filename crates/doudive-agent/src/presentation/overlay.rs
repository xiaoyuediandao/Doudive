//! The classic annotation tools share one adapter and one receipt check
//! across live and planned execution. Bare cues use CanvasTurn upstream.
use crate::live_runner::{
    callout_logical_rect, callout_style_code, resolve_legacy_arrow, resolve_legacy_box,
    resolve_legacy_circle,
};
use crate::skydive_canvas;
use anyhow::{ensure, Result};
use doudive_ark::AgentAction;
use doudive_bridge as bridge;
use doudive_macos_sys::AxSnapshot;
use doudive_vision::{DisplayGeometry, FrameHub};
use std::time::{Duration, Instant};

pub(crate) async fn present_overlay(
    action: &AgentAction,
    frames: &FrameHub,
    geom: DisplayGeometry,
    ax_snap: Option<&AxSnapshot>,
    current: impl Fn() -> bool,
) -> Result<Option<String>> {
    if !action.is_annotation_action() {
        return Ok(None);
    }
    ensure!(current(), "指令已变化，已停止标注");
    let mut ticket = None;
    let out = match action {
        AgentAction::AnnotateCallout {
            x,
            y,
            bounds,
            target,
            tip,
            style,
            spotlight,
            step_number,
            ..
        } => {
            let (rect, (nx, ny)) = callout_logical_rect(geom, *x, *y, *bounds, target, ax_snap);
            ticket = Some(bridge::overlay_add_callout(
                rect,
                callout_style_code(style),
                step_number.unwrap_or(0),
                *spotlight,
                tip,
            ));
            format!("Callout displayed at ({nx:.0},{ny:.0}): {tip}")
        }
        AgentAction::AnnotateCircle {
            x,
            y,
            radius,
            label,
        } => {
            let (lx, ly, r) = resolve_legacy_circle(geom, *x, *y, *radius, ax_snap);
            ticket = Some(bridge::overlay_add_circle(lx, ly, r, label));
            "Circle annotation displayed".to_owned()
        }
        AgentAction::AnnotateBox {
            x1,
            y1,
            x2,
            y2,
            label,
        } => {
            let (a, b, c, d) = resolve_legacy_box(geom, *x1, *y1, *x2, *y2, ax_snap);
            ticket = Some(bridge::overlay_add_box(a, b, c, d, label, false));
            "Box annotation displayed".to_owned()
        }
        AgentAction::AnnotateArrow {
            from_x,
            from_y,
            to_x,
            to_y,
            label,
        } => {
            let (a, b, c, d) =
                resolve_legacy_arrow(geom, *from_x, *from_y, *to_x, *to_y, label, ax_snap);
            ticket = Some(bridge::overlay_add_arrow(a, b, c, d, label));
            "Arrow annotation displayed".to_owned()
        }
        AgentAction::AnnotateSpotlight {
            x1,
            y1,
            x2,
            y2,
            label,
        } => {
            let (a, b, c, d) = resolve_legacy_box(geom, *x1, *y1, *x2, *y2, ax_snap);
            ticket = Some(bridge::overlay_add_spotlight(a, b, c, d, label));
            "Spotlight annotation displayed".to_owned()
        }
        AgentAction::AnnotateNote { x, y, text } => {
            let (lx, ly) = geom.norm_to_logical(*x, *y);
            ticket = Some(bridge::overlay_add_note(lx, ly, text));
            "Floating note displayed".to_owned()
        }
        AgentAction::SetOverlayTheme {
            bg_hex,
            text_hex,
            accent_hex,
        } => {
            bridge::overlay_set_theme(bg_hex, text_hex, accent_hex.as_deref().unwrap_or("auto"));
            "Overlay theme updated".into()
        }
        AgentAction::ScreenInk { payload_json } => {
            let wid = (!cfg!(test)).then(bridge::frontmost_window_id).flatten();
            let bundle = (!cfg!(test)).then(bridge::frontmost_bundle_id).flatten();
            let out = skydive_canvas::apply_screen_ink(
                frames,
                payload_json,
                wid,
                bundle.as_deref(),
                false,
            )?;
            format!(
                "Ink strokes applied ({} ops, receipt {})",
                out.applied_ops, out.receipt
            )
        }
        AgentAction::ScreenCanvas { payload_json } => {
            skydive_canvas::apply_screen_canvas(payload_json)?
        }
        AgentAction::CameraStage { payload_json } => {
            skydive_canvas::apply_camera_stage(payload_json)?
        }
        AgentAction::PointCursor {
            x,
            y,
            angle,
            visible,
        } => skydive_canvas::apply_point_cursor(frames, *x, *y, *angle, *visible),
        AgentAction::ClearAnnotations => {
            bridge::overlay_clear();
            bridge::ink_clear();
            bridge::agent_cursor_hide();
            "Annotations cleared".into()
        }
        _ => return Ok(None),
    };
    if let Some(ticket) = ticket {
        let end = Instant::now() + Duration::from_millis(450);
        while !bridge::annotation_mounted(ticket) {
            ensure!(
                current() && ticket != 0 && Instant::now() < end,
                "标注未能显示，请核实目标位置"
            );
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        ensure!(current(), "目标已变化，请重新定位");
    }
    Ok(Some(out))
}
