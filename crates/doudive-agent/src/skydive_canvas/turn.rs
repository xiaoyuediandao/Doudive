//! One transaction for every planner: ground → check scene → draw → verify.
//! Cancellation retracts only this request, never a newer user's marks.
use super::{
    markers, next_draw_group, resolve_prepared, submit_payload, ScreenDrawOutcome,
    ScreenDrawStreamPreview,
};
use crate::presentation::{target, Presentation};
use anyhow::{ensure, Result};
use doudive_macos_sys::AxSnapshot;
use doudive_vision::FrameHub;
use serde_json::Value;

pub(crate) struct CanvasTurn<'a> {
    frames: &'a FrameHub,
    window: Option<u32>,
    bundle: Option<&'a str>,
    ax: Option<&'a AxSnapshot>,
}

struct PendingDraw(Option<String>);

impl Drop for PendingDraw {
    fn drop(&mut self) {
        if let Some(group) = &self.0 {
            doudive_bridge::skydive_canvas_retract(group);
        }
    }
}

impl<'a> CanvasTurn<'a> {
    pub(crate) fn new(
        frames: &'a FrameHub,
        window: Option<u32>,
        bundle: Option<&'a str>,
        ax: Option<&'a AxSnapshot>,
    ) -> Self {
        Self {
            frames,
            window,
            bundle,
            ax,
        }
    }

    pub(super) fn submit(
        &self,
        raw: &Value,
        preview: Option<&ScreenDrawStreamPreview>,
        group: &str,
        plan: Option<&crate::presentation::MarkerPlan>,
    ) -> Result<ScreenDrawOutcome> {
        let layout = resolve_prepared(
            self.frames,
            raw,
            self.window,
            self.bundle,
            self.ax,
            preview.is_some_and(ScreenDrawStreamPreview::has_rendered),
            preview.map(|p| &p.anchors),
        )?;
        submit_payload(layout, group, plan)
    }

    pub(crate) async fn present(
        &self,
        payload: &str,
        intent: Presentation,
        goal: &str,
        mut preview: Option<ScreenDrawStreamPreview>,
        current: impl Fn() -> bool,
    ) -> Result<ScreenDrawOutcome> {
        let group = preview
            .as_mut()
            .map(|p| std::mem::take(&mut p.group_id))
            .unwrap_or_else(next_draw_group);
        let mut pending = PendingDraw(Some(group.clone()));
        let frame = self.frames.latest();
        let valid = || {
            current()
                && self.frames.latest().map(|f| f.geometry) == frame.as_ref().map(|f| f.geometry)
        };
        ensure!(valid(), "目标窗口或指令已变化，请重新定位");
        let raw =
            markers::prepare_for_turn(payload, intent, goal, frame.clone(), self.ax, self.bundle)
                .await?;
        ensure!(valid(), "标注时显示器或目标已变化");
        if let (Some(before), Some(now)) = (frame.as_ref(), self.frames.latest()) {
            for el in raw["elements"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|el| el["_printed"] == true)
            {
                let bounds = super::rectangles::explicit_bounds(el);
                ensure!(
                    bounds.is_some_and(|b| target::same_region(before, &now, b)),
                    "目标文字已移动，请重新定位"
                );
            }
        }
        let out = self.submit(
            &raw,
            preview.as_ref(),
            &group,
            intent.marker_plan(goal).as_ref(),
        )?;
        out.confirm().await?;
        ensure!(valid(), "画面已变化，请重新核实标注");
        pending.0 = None;
        Ok(out)
    }
}
