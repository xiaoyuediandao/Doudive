//! Zoom is another observation, never a coordinate system for input.
//! Re-render a requested patch from the same frame as the full view.
//! Do not let a model turn the same unchanged view into an endless job.
use super::*;
use doudive_vision::encode_frame_crop_jpeg;

#[derive(Default)]
pub(in crate::orchestrator) struct Detail {
    calls: u8,
    count: u64,
    pending: Option<Region>,
}

struct Region {
    bounds: [f64; 4],
    geometry: DisplayGeometry,
    signature: Vec<u8>,
}

impl Detail {
    pub(in crate::orchestrator) fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub(in crate::orchestrator) fn available(&self, delivered: u64) -> bool {
        !self.pending() && (self.count != delivered || self.calls < 2)
    }
    fn reserve(&mut self, delivered: u64) -> bool {
        if !self.available(delivered) {
            return false;
        }
        if self.count != delivered {
            self.count = delivered;
            self.calls = 0
        }
        self.calls += 1;
        true
    }
    pub(in crate::orchestrator) fn request(
        &mut self,
        delivered: u64,
        frame: &RawFrame,
        rect: [f64; 4],
    ) -> bool {
        if !self.reserve(delivered) {
            return false;
        }
        let [x, y, u, v] = rect;
        if rect.iter().any(|n| !(0.0..=1000.0).contains(n)) || x == u || y == v {
            return false;
        }
        self.pending = Some(Region {
            bounds: [x.min(u), y.min(v), x.max(u), y.max(v)],
            geometry: frame.geometry,
            signature: frame.luma_sig.clone(),
        });
        true
    }

    pub(in crate::orchestrator) async fn take(
        &mut self,
        frame: &Arc<RawFrame>,
        note: &mut String,
    ) -> Option<Vec<u8>> {
        let Region {
            bounds: [x, y, u, v],
            geometry,
            signature,
        } = self.pending.take()?;
        if geometry != frame.geometry
            || doudive_vision::luma_diff_ratio(&signature, &frame.luma_sig) > 0.04
        {
            note.push_str("\n画面已变化，已丢弃旧放大请求。");
            return None;
        }
        let image = frame.clone();
        let Ok(Ok(jpeg)) =
            tokio::task::spawn_blocking(move || encode_frame_crop_jpeg(&image, x, y, u, v, 85))
                .await
        else {
            note.push_str("\n无法读取该局部，使用完整画面。");
            return None;
        };
        note.push_str(&format!("\n第一张图仅为屏幕 ({x:.0},{y:.0}) 到 ({u:.0},{v:.0}) 的阅读放大图。最后一张是同一帧完整屏幕。点击坐标只相对最后一张完整屏幕，控件优先依据当前 AX_TREE 定位。"));
        Some(jpeg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn never_mix_screen_epochs_and_bound_inspection_between_inputs() {
        let image = |c| {
            Arc::new(RawFrame::from_bgra(
                1,
                128,
                128,
                512,
                DisplayGeometry::default(),
                vec![c; 65536],
            ))
        };
        let mut d = Detail::default();
        let first = image(80);
        let bounds = [0., 10., 500., 490.];
        assert!(d.request(0, &first, bounds));
        assert!(!d.available(0));
        assert!(d.take(&image(131), &mut String::new()).await.is_none());
        assert!(d.request(0, &first, bounds));
        let mut note = String::new();
        assert!(d.take(&first, &mut note).await.is_some());
        assert!(note.contains("完整屏幕"));
        assert!(!d.request(0, &first, bounds));
        assert!(d.request(1, &first, bounds));
    }
}
