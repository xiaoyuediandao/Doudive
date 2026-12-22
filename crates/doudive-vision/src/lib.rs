mod header;
use anyhow::Result;
pub use header::{header_boxes, panel_above, HeaderBox};
use image::codecs::jpeg::JpegEncoder;
use image::ColorType;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SIG_W: usize = 160;
pub const SIG_H: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DisplayGeometry {
    pub display_id: u32,
    /// Display top-left origin in macOS global logical point coordinates.
    pub origin_x: f64,
    pub origin_y: f64,
    /// Display dimensions in macOS logical points (used by CGEvent).
    pub logical_width: f64,
    pub logical_height: f64,
    /// Retina backing scale (typically 2.0 on Apple Silicon displays).
    pub scale_factor: f64,
}

impl Default for DisplayGeometry {
    fn default() -> Self {
        Self {
            display_id: 0,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1440.0,
            logical_height: 900.0,
            scale_factor: 2.0,
        }
    }
}

impl DisplayGeometry {
    /// Maps model normalized [0, 1000] coordinates -> macOS global logical points for CGEvent.
    #[inline]
    pub fn norm_to_logical(&self, nx: f64, ny: f64) -> (f64, f64) {
        let cx = nx.clamp(0.0, 1000.0);
        let cy = ny.clamp(0.0, 1000.0);
        (
            self.origin_x + (cx / 1000.0) * self.logical_width,
            self.origin_y + (cy / 1000.0) * self.logical_height,
        )
    }

    /// Maps macOS global logical points -> normalized [0, 1000] coordinates.
    #[inline]
    pub fn logical_to_norm(&self, lx: f64, ly: f64) -> (f64, f64) {
        let nx = ((lx - self.origin_x) / self.logical_width.max(1.0)) * 1000.0;
        let ny = ((ly - self.origin_y) / self.logical_height.max(1.0)) * 1000.0;
        (nx.clamp(0.0, 1000.0), ny.clamp(0.0, 1000.0))
    }
}

#[derive(Debug, Clone)]
pub struct RawFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bytes_per_row: u32,
    pub geometry: DisplayGeometry,
    pub captured_at_ms: u64,
    /// Monotonic receipt time for input invalidation, independent of wall clock changes.
    pub received: Instant,
    /// Raw BGRA8888 pixel buffer from ScreenCaptureKit / CGDisplayCreateImage.
    pub bgra: Arc<Vec<u8>>,
    /// Sequence of the last actual pixel buffer, retained across OS idle notices.
    pub pixel_seq: u64,
    /// Compact 160x100 downsampled luma signature for <20us diff & settle detection.
    pub luma_sig: Vec<u8>,
    // Jobs can share one encoded frame across the live and planning lanes.
    // Memory follows the frame, never a global cache or a file.
    encoded: Arc<parking_lot::Mutex<Vec<Encoded>>>,
}

#[derive(Debug)]
struct Encoded {
    width: u32,
    quality: u8,
    bytes: Arc<parking_lot::Mutex<Option<Arc<Vec<u8>>>>>,
}

impl RawFrame {
    pub fn from_bgra(
        seq: u64,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        geometry: DisplayGeometry,
        bgra: Vec<u8>,
    ) -> Self {
        let received = Instant::now();
        let luma_sig = compute_luma_signature_bgra(
            &bgra,
            width as usize,
            height as usize,
            bytes_per_row as usize,
        );
        let captured_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            seq,
            width,
            height,
            bytes_per_row,
            geometry,
            captured_at_ms,
            received,
            bgra: Arc::new(bgra),
            pixel_seq: seq,
            luma_sig,
            encoded: Default::default(),
        }
    }

    /// Independent live, transition and planner sizes can be encoded in
    /// parallel. Subscribers to the same variant share the work and bytes.
    pub fn jpeg(&self, width: u32, quality: u8) -> Result<Arc<Vec<u8>>> {
        let variant = {
            let mut cache = self.encoded.lock();
            if let Some(item) = cache
                .iter()
                .find(|e| e.width == width && e.quality == quality)
            {
                item.bytes.clone()
            } else {
                if cache.len() == 3 {
                    cache.remove(0);
                }
                let bytes = Arc::new(parking_lot::Mutex::new(None));
                cache.push(Encoded {
                    width,
                    quality,
                    bytes: bytes.clone(),
                });
                bytes
            }
        };
        let mut slot = variant.lock();
        if let Some(bytes) = slot.as_ref() {
            return Ok(bytes.clone());
        }
        let bytes = Arc::new(encode_frame_jpeg(self, width, quality)?);
        *slot = Some(bytes.clone());
        Ok(bytes)
    }
}

/// Computes a 160x100 grayscale thumbnail directly from BGRA8888 stride memory in <0.15ms.
pub fn compute_luma_signature_bgra(
    bgra: &[u8],
    width: usize,
    height: usize,
    bytes_per_row: usize,
) -> Vec<u8> {
    let mut sig = vec![0u8; SIG_W * SIG_H];
    if width == 0 || height == 0 || bytes_per_row < width * 4 || bgra.len() < bytes_per_row * height
    {
        return sig;
    }
    for sy in 0..SIG_H {
        let y = (sy * height) / SIG_H;
        let row_off = y * bytes_per_row;
        let dst_row = sy * SIG_W;
        for sx in 0..SIG_W {
            let x = (sx * width) / SIG_W;
            let px = row_off + x * 4;
            let b = bgra[px] as u32;
            let g = bgra[px + 1] as u32;
            let r = bgra[px + 2] as u32;
            // Fast Rec.601 integer luma: (77*R + 150*G + 29*B) >> 8
            sig[dst_row + sx] = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
        }
    }
    sig
}

/// Frame change ratio in [0.0, 1.0]. Skip identical bands before counting:
/// a static window or a small control update typically leaves most of the
/// signature untouched. The last short band still contributes to the count.
#[inline]
pub fn luma_diff_ratio(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    const PIXEL_THRESHOLD: u8 = 10;
    let mut changed: u32 = 0;
    const BAND: usize = 1024;
    for (left, right) in a.chunks(BAND).zip(b.chunks(BAND)) {
        if left == right {
            continue;
        }
        for (&pa, &pb) in left.iter().zip(right) {
            if pa.abs_diff(pb) > PIXEL_THRESHOLD {
                changed += 1;
            }
        }
    }
    changed as f32 / a.len() as f32
}

/// Fast BGRA -> downscaled RGB -> JPEG encoder for lowest API upload latency.
pub fn encode_frame_jpeg(frame: &RawFrame, max_width: u32, quality: u8) -> Result<Vec<u8>> {
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let stride = frame.bytes_per_row as usize;
    if src_w == 0
        || src_h == 0
        || stride < src_w * 4
        || frame.bgra.len() < stride.saturating_mul(src_h)
    {
        anyhow::bail!("invalid frame dimensions {}x{}", src_w, src_h);
    }

    let (dst_w, dst_h) = if frame.width > max_width && max_width > 0 {
        let scale = max_width as f64 / frame.width as f64;
        (
            max_width as usize,
            ((frame.height as f64 * scale).round() as usize).max(1),
        )
    } else {
        (src_w, src_h)
    };

    let mut rgb = vec![0u8; dst_w * dst_h * 3];
    if dst_w == src_w && dst_h == src_h {
        for y in 0..src_h {
            let src_row = &frame.bgra[y * stride..y * stride + src_w * 4];
            let dst_row = &mut rgb[y * dst_w * 3..(y + 1) * dst_w * 3];
            for x in 0..src_w {
                let s = x * 4;
                let d = x * 3;
                dst_row[d] = src_row[s + 2];
                dst_row[d + 1] = src_row[s + 1];
                dst_row[d + 2] = src_row[s];
            }
        }
    } else {
        // Fast nearest/box-sampled resize in one pass (2x Retina -> 1280/1536 is crisp and <3ms).
        for dy in 0..dst_h {
            let sy = (dy * src_h) / dst_h;
            let src_row = &frame.bgra[sy * stride..sy * stride + src_w * 4];
            let dst_row = &mut rgb[dy * dst_w * 3..(dy + 1) * dst_w * 3];
            for dx in 0..dst_w {
                let sx = (dx * src_w) / dst_w;
                let s = sx * 4;
                let d = dx * 3;
                dst_row[d] = src_row[s + 2];
                dst_row[d + 1] = src_row[s + 1];
                dst_row[d + 2] = src_row[s];
            }
        }
    }

    let mut out = Vec::with_capacity(64 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode(&rgb, dst_w as u32, dst_h as u32, ColorType::Rgb8.into())?;
    Ok(out)
}

/// Crops a normalized `[0..1000]` ROI rectangle directly from the native Retina BGRA frame
/// and encodes it at full crisp detail for on-demand visual zoom (`gui_zoom`).
pub fn encode_frame_crop_jpeg(
    frame: &RawFrame,
    nx1: f64,
    ny1: f64,
    nx2: f64,
    ny2: f64,
    quality: u8,
) -> Result<Vec<u8>> {
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let stride = frame.bytes_per_row as usize;
    if src_w == 0
        || src_h == 0
        || stride < src_w * 4
        || frame.bgra.len() < stride.saturating_mul(src_h)
        || [nx1, ny1, nx2, ny2].iter().any(|v| !v.is_finite())
    {
        anyhow::bail!("invalid frame dimensions {}x{}", src_w, src_h);
    }
    let rx1 = ((nx1.min(nx2).clamp(0.0, 999.0) / 1000.0) * src_w as f64).floor() as usize;
    let ry1 = ((ny1.min(ny2).clamp(0.0, 999.0) / 1000.0) * src_h as f64).floor() as usize;
    // A clipped rectangle can begin fewer than 16 pixels from
    // the right or bottom edge, even for valid normalized coordinates.
    let rx1 = rx1.min(src_w.saturating_sub(16));
    let ry1 = ry1.min(src_h.saturating_sub(16));
    let rx2 = (((nx1.max(nx2).clamp(1.0, 1000.0) / 1000.0) * src_w as f64).ceil() as usize)
        .clamp((rx1 + 16).min(src_w), src_w);
    let ry2 = (((ny1.max(ny2).clamp(1.0, 1000.0) / 1000.0) * src_h as f64).ceil() as usize)
        .clamp((ry1 + 16).min(src_h), src_h);
    let cw = rx2 - rx1;
    let ch = ry2 - ry1;
    let mut rgb = vec![0u8; cw * ch * 3];
    for dy in 0..ch {
        let src_row = &frame.bgra[(ry1 + dy) * stride + rx1 * 4..];
        let dst_row = &mut rgb[dy * cw * 3..(dy + 1) * cw * 3];
        for dx in 0..cw {
            let s = dx * 4;
            let d = dx * 3;
            dst_row[d] = src_row[s + 2];
            dst_row[d + 1] = src_row[s + 1];
            dst_row[d + 2] = src_row[s];
        }
    }
    let mut out = Vec::with_capacity(48 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode(&rgb, cw as u32, ch as u32, ColorType::Rgb8.into())?;
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct SettleResult {
    pub frame: Arc<RawFrame>,
    pub diff_from_before: f32,
    pub stalled: bool,
    pub waited_ms: f64,
}

/// Lock-free-style latest-frame ring holder fed by ScreenCaptureKit `SCStream`.
#[derive(Clone, Default)]
pub struct FrameHub {
    inner: Arc<RwLock<FrameHubState>>,
    changed: Arc<tokio::sync::Notify>,
}

#[derive(Default)]
struct FrameHubState {
    latest: Option<Arc<RawFrame>>,
    next_seq: u64,
}

impl FrameHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_bgra(
        &self,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        geometry: DisplayGeometry,
        bgra: Vec<u8>,
    ) {
        let seq = {
            let mut guard = self.inner.write();
            guard.next_seq += 1;
            guard.next_seq
        };
        // Compute luma signature outside the write lock to avoid blocking readers.
        let frame = Arc::new(RawFrame::from_bgra(
            seq,
            width,
            height,
            bytes_per_row,
            geometry,
            bgra,
        ));
        let mut guard = self.inner.write();
        if guard.next_seq == seq {
            guard.latest = Some(frame);
            drop(guard);
            self.changed.notify_waiters();
        }
    }

    /// ScreenCaptureKit can positively report no changes. Preserve pixel
    /// provenance and share the same allocation and JPEG cache. No local
    /// timer, missing callback or previous stream may renew a sample.
    pub fn confirm_unchanged(&self) {
        let mut guard = self.inner.write();
        let Some(old) = guard.latest.as_ref() else {
            return;
        };
        if old.seq != guard.next_seq || old.received.elapsed() > Duration::from_millis(500) {
            return;
        }
        let mut frame = (**old).clone();
        guard.next_seq += 1;
        frame.seq = guard.next_seq;
        frame.received = Instant::now();
        guard.latest = Some(Arc::new(frame));
        drop(guard);
        self.changed.notify_waiters();
    }

    pub fn clear(&self) {
        let mut guard = self.inner.write();
        guard.next_seq += 1;
        guard.latest = None;
        drop(guard);
        self.changed.notify_waiters();
    }

    pub fn latest(&self) -> Option<Arc<RawFrame>> {
        self.inner.read().latest.clone()
    }

    /// Latest-only subscription. Install the waiter before checking the
    /// sequence, and distinguish capture revocation from a static display.
    /// Sequence 0 requests the first frame even after an earlier session.
    pub async fn newer_than(&self, seq: u64) -> Option<Arc<RawFrame>> {
        loop {
            let wake = self.changed.notified();
            match self.latest() {
                Some(frame) if frame.seq > seq => return Some(frame),
                None if seq != 0 => return None,
                _ => wake.await,
            }
        }
    }

    /// Waits dynamically until the UI responds to an action AND settles, instead of hard sleeping.
    /// Flags `stalled = true` if diff from `before_sig` stays below 0.002 (0.2% pixels).
    pub async fn wait_for_settle(
        &self,
        before_sig: &[u8],
        min_wait_ms: u64,
        settle_quiet_ms: u64,
        max_wait_ms: u64,
    ) -> Option<SettleResult> {
        // Subscribe before reading under the lock. A change between the
        // read and await wakes this observer without accumulating old frames.
        // Let the minimum delay overlap time already spent on a stable image.
        let start = Instant::now();
        let earliest = start + Duration::from_millis(min_wait_ms);
        let limit = start + Duration::from_millis(max_wait_ms);
        let quiet = Duration::from_millis(settle_quiet_ms);
        let mut last_change = start;
        let mut seen_seq = None;
        let mut last_sig: Option<Arc<RawFrame>> = None;
        let mut diff = 0.0;
        loop {
            let wake = self.changed.notified();
            let curr = self.latest()?;
            let now = Instant::now();
            if Some(curr.seq) != seen_seq {
                seen_seq = Some(curr.seq);
                diff = luma_diff_ratio(before_sig, &curr.luma_sig);
                if last_sig
                    .as_ref()
                    .is_none_or(|o| luma_diff_ratio(&o.luma_sig, &curr.luma_sig) >= 0.002)
                {
                    last_change = now;
                    last_sig = Some(curr.clone());
                }
            }
            let stalled = diff < 0.002;
            let until = if stalled {
                limit
            } else {
                earliest.max(last_change + quiet).min(limit)
            };
            if now >= until {
                return Some(SettleResult {
                    frame: curr,
                    diff_from_before: diff,
                    stalled,
                    waited_ms: start.elapsed().as_secs_f64() * 1000.,
                });
            }
            let _ = tokio::time::timeout(until - now, wake).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settle_tracks_updates_and_discards_cleared_frames() {
        let hub = FrameHub::new();
        let set = |v| hub.push_bgra(160, 100, 640, DisplayGeometry::default(), vec![v; 64_000]);
        set(25);
        let original = hub.latest().unwrap();
        let before = &original.luma_sig;
        let (result, ()) = tokio::join!(hub.wait_for_settle(before, 8, 30, 400), async {
            tokio::task::yield_now().await;
            set(65);
            tokio::time::sleep(Duration::from_millis(10)).await;
            set(130);
        });
        let got = result.unwrap();
        assert_eq!(got.frame.seq, 3);
        assert!(got.waited_ms >= 30. && !got.stalled);
        set(25);
        let unchanged = hub.wait_for_settle(before, 4, 4, 12).await.unwrap();
        assert!(unchanged.stalled && unchanged.waited_ms >= 12.);
        let (result, ()) = tokio::join!(hub.wait_for_settle(before, 10, 20, 200), async {
            tokio::task::yield_now().await;
            hub.clear();
        });
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn latest_only_delivery_and_per_frame_jpeg_reuse() {
        let hub = FrameHub::new();
        let send = |v| hub.push_bgra(160, 100, 640, DisplayGeometry::default(), vec![v; 64_000]);
        send(1);
        let first = hub.newer_than(0).await.unwrap();
        let encoded = first.jpeg(120, 75).unwrap();
        let other = first.jpeg(120, 86).unwrap();
        assert!(!Arc::ptr_eq(&encoded, &other));
        assert!(Arc::ptr_eq(&encoded, &first.jpeg(120, 75).unwrap()));
        send(32);
        send(40);
        send(52);
        let last = hub.newer_than(first.seq).await.unwrap();
        assert_eq!(last.seq, 4);
        assert!(!Arc::ptr_eq(&encoded, &last.jpeg(120, 75).unwrap()));
        let (gone, ()) = tokio::join!(hub.newer_than(4), async { hub.clear() });
        assert!(gone.is_none());
    }

    #[test]
    fn crops_at_the_last_pixel_are_fallible_not_panics() {
        let f = RawFrame::from_bgra(3, 100, 60, 400, DisplayGeometry::default(), vec![0; 24000]);
        assert!(encode_frame_crop_jpeg(&f, 998., 999., 1000., 1000., 80).is_ok());
        assert!(encode_frame_crop_jpeg(&f, f64::NAN, 999., 1000., 1000., 80).is_err());
        let tiny = RawFrame::from_bgra(1, 3, 3, 12, DisplayGeometry::default(), vec![0; 36]);
        assert!(encode_frame_crop_jpeg(&tiny, 999., 999., 1000., 1000., 80).is_ok());
    }

    #[test]
    fn coordinate_mapping_handles_multimonitor_origin() {
        let g = DisplayGeometry {
            display_id: 2,
            origin_x: 1728.0,
            origin_y: 0.0,
            logical_width: 2560.0,
            logical_height: 1440.0,
            scale_factor: 2.0,
        };
        let (lx, ly) = g.norm_to_logical(500.0, 250.0);
        assert!((lx - (1728.0 + 1280.0)).abs() < 0.01);
        assert!((ly - 360.0).abs() < 0.01);
        let (nx, ny) = g.logical_to_norm(lx, ly);
        assert!((nx - 500.0).abs() < 0.01);
        assert!((ny - 250.0).abs() < 0.01);
    }

    #[test]
    fn luma_diff_and_jpeg_encode_are_fast_and_accurate() {
        let w = 1280usize;
        let h = 800usize;
        let bgra1 = vec![30u8; w * h * 4];
        let mut bgra2 = bgra1.clone();
        // Paint a bright button rectangle in bgra2
        for y in 200..320 {
            for x in 300..500 {
                let p = (y * w + x) * 4;
                bgra2[p] = 240;
                bgra2[p + 1] = 240;
                bgra2[p + 2] = 240;
                bgra2[p + 3] = 255;
            }
        }
        let f1 = RawFrame::from_bgra(
            1,
            w as u32,
            h as u32,
            (w * 4) as u32,
            DisplayGeometry::default(),
            bgra1,
        );
        let f2 = RawFrame::from_bgra(
            2,
            w as u32,
            h as u32,
            (w * 4) as u32,
            DisplayGeometry::default(),
            bgra2,
        );

        let t0 = Instant::now();
        let diff_same = luma_diff_ratio(&f1.luma_sig, &f1.luma_sig);
        let diff_changed = luma_diff_ratio(&f1.luma_sig, &f2.luma_sig);
        let dt_us = t0.elapsed().as_micros();

        assert_eq!(diff_same, 0.0);
        assert!(
            diff_changed > 0.015 && diff_changed < 0.04,
            "diff={diff_changed}"
        );
        assert!(dt_us < 2000, "diff took {dt_us}us");

        let jpg = encode_frame_jpeg(&f2, 960, 75).unwrap();
        assert!(jpg.starts_with(&[0xFF, 0xD8]), "valid JPEG SOI header");
    }

    #[test]
    fn banded_diff_includes_the_tail_and_preserves_the_pixel_threshold() {
        assert_eq!(luma_diff_ratio(&[], &[]), 1.0);
        assert_eq!(luma_diff_ratio(&[1], &[1, 1]), 1.0);
        for len in [1, 1023, 1024, 1025, 2048, 16_000] {
            let before = vec![30_u8; len];
            let mut after = before.clone();
            assert_eq!(luma_diff_ratio(&before, &after), 0.0);
            for i in [0, 1023, 1024, 2047, 2048, len - 1] {
                if i < len {
                    after[i] = 40;
                }
            }
            assert_eq!(luma_diff_ratio(&before, &after), 0.0);
            after[len - 1] = 19;
            assert_eq!(luma_diff_ratio(&before, &after), 1.0 / len as f32);
            after.fill(41);
            assert_eq!(luma_diff_ratio(&before, &after), 1.0);
        }
    }

    #[test]
    fn idle_callback_preserves_pixels_and_cannot_resurrect_revoked_capture() {
        let hub = FrameHub::new();
        hub.confirm_unchanged();
        assert!(hub.latest().is_none());
        hub.push_bgra(
            320,
            240,
            1280,
            DisplayGeometry::default(),
            vec![3; 320 * 240 * 4],
        );
        let first = hub.latest().unwrap();
        hub.confirm_unchanged();
        let idle = hub.latest().unwrap();
        assert!(idle.seq > first.seq);
        assert_eq!(first.pixel_seq, idle.pixel_seq);
        assert_eq!(first.captured_at_ms, idle.captured_at_ms);
        assert!(Arc::ptr_eq(&first.bgra, &idle.bgra));
        hub.clear();
        hub.confirm_unchanged();
        assert!(hub.latest().is_none());
    }
}
