mod accel;
mod header;
mod open_space;
mod simd;
use anyhow::Result;
pub use header::{header_boxes, panel_above, HeaderBox};
pub use open_space::{
    find_open_space, find_open_space_with_motion, sample_region_luma, OpenSpaceRect,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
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
        let cx = if nx.is_finite() {
            nx.clamp(0.0, 1000.0)
        } else {
            0.0
        };
        let cy = if ny.is_finite() {
            ny.clamp(0.0, 1000.0)
        } else {
            0.0
        };
        (
            self.origin_x + (cx / 1000.0) * self.logical_width,
            self.origin_y + (cy / 1000.0) * self.logical_height,
        )
    }

    /// Maps macOS global logical points -> normalized [0, 1000] coordinates.
    #[inline]
    pub fn logical_to_norm(&self, lx: f64, ly: f64) -> (f64, f64) {
        let nx = if lx.is_finite() {
            ((lx - self.origin_x) / self.logical_width.max(1.0)) * 1000.0
        } else {
            0.0
        };
        let ny = if ly.is_finite() {
            ((ly - self.origin_y) / self.logical_height.max(1.0)) * 1000.0
        } else {
            0.0
        };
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

    /// Encodes this frame as lossless PNG (cached under `quality = 0` sentinel so PNG & JPEG
    /// share the same per-frame cache without extra lock overhead).
    pub fn png(&self, width: u32) -> Result<Arc<Vec<u8>>> {
        let variant = {
            let mut cache = self.encoded.lock();
            if let Some(item) = cache.iter().find(|e| e.width == width && e.quality == 0) {
                item.bytes.clone()
            } else {
                if cache.len() == 4 {
                    cache.remove(0);
                }
                let bytes = Arc::new(parking_lot::Mutex::new(None));
                cache.push(Encoded {
                    width,
                    quality: 0,
                    bytes: bytes.clone(),
                });
                bytes
            }
        };
        let mut slot = variant.lock();
        if let Some(bytes) = slot.as_ref() {
            return Ok(bytes.clone());
        }
        let bytes = Arc::new(encode_frame_png(self, width)?);
        *slot = Some(bytes.clone());
        Ok(bytes)
    }
}

/// Computes a 160x100 grayscale thumbnail directly from BGRA8888 stride memory using NEON SIMD.
pub fn compute_luma_signature_bgra(
    bgra: &[u8],
    width: usize,
    height: usize,
    bytes_per_row: usize,
) -> Vec<u8> {
    simd::compute_luma_signature_bgra_fast(bgra, width, height, bytes_per_row)
}

const PIXEL_DIFF_THRESHOLD: u8 = 10;
const TILE_W: usize = 10;
const TILE_H: usize = 10;
const TILES_X: usize = SIG_W / TILE_W;
const TILES_Y: usize = SIG_H / TILE_H;
const GLOBAL_CHANGE_THRESHOLD: f32 = 0.00025;
const LOCAL_TILE_CHANGE_THRESHOLD: f32 = 0.03;

/// Frame change ratio in [0.0, 1.0]. Skip identical bands before counting:
/// a static window or a small control update typically leaves most of the
/// signature untouched. The last short band still contributes to the count.
#[inline]
pub fn luma_diff_ratio(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    simd::count_diff_gt(a, b, PIXEL_DIFF_THRESHOLD) as f32 / a.len() as f32
}

/// Computes `(global_diff_ratio, peak_tile_diff_ratio)` over the `160x100` luma signature
/// in a single zero-allocation NEON pass so localized UI updates register immediately.
#[inline]
pub fn luma_change_metrics(a: &[u8], b: &[u8]) -> (f32, f32) {
    if a.len() != b.len() || a.is_empty() {
        return (1.0, 1.0);
    }
    if a.len() != SIG_W * SIG_H {
        let ratio = luma_diff_ratio(a, b);
        return (ratio, ratio);
    }
    let band_len = SIG_W * TILE_H;
    let mut changed: u32 = 0;
    let mut peak_tile: u8 = 0;
    for by in 0..TILES_Y {
        let off = by * band_len;
        let a_band = &a[off..off + band_len];
        let b_band = &b[off..off + band_len];
        if a_band == b_band {
            continue;
        }
        let mut tile_changed = [0u8; TILES_X];
        for row in 0..TILE_H {
            let row_off = row * SIG_W;
            let a_row = &a_band[row_off..row_off + SIG_W];
            let b_row = &b_band[row_off..row_off + SIG_W];
            if a_row == b_row {
                continue;
            }
            changed +=
                simd::accumulate_row_tiles(a_row, b_row, PIXEL_DIFF_THRESHOLD, &mut tile_changed);
        }
        for &tc in &tile_changed {
            if tc > peak_tile {
                peak_tile = tc;
            }
        }
    }
    (
        changed as f32 / (SIG_W * SIG_H) as f32,
        peak_tile as f32 / (TILE_W * TILE_H) as f32,
    )
}

#[inline]
pub fn is_significant_change(global_ratio: f32, peak_tile_ratio: f32) -> bool {
    global_ratio >= GLOBAL_CHANGE_THRESHOLD || peak_tile_ratio >= LOCAL_TILE_CHANGE_THRESHOLD
}

/// Event-driven zero-token screen-change detector for `gui_watch_screen` and zero-AX `ScreenReceipt`.
///
/// Compared with `is_significant_change` (which is tuned for post-action settle and intentionally
/// wakes on tiny 4x2 checkbox/cursor ticks), `watch_content_change`:
/// - Ignores the top 4% strip (`y < 4` in `160x100` luma sig) where the macOS menu bar clock,
///   notch status indicators, and the Doudive Pill live.
/// - Requires a stricter per-pixel delta (`> 14`) and either `>= 2` distinct `10x10` tiles with
///   `>= 6` changed pixels OR any single tile with `>= 18` changed pixels so blinking 2px text
///   carets and subtle hover/spinner noise never false-trigger while an incoming chat bubble,
///   dialog, toast, or build log update wakes immediately.
/// - Returns a concise coarse screen region label describing where the content changed.
pub fn watch_content_change(baseline: &[u8], curr: &[u8]) -> Option<&'static str> {
    if baseline.len() != SIG_W * SIG_H || curr.len() != SIG_W * SIG_H {
        return None;
    }
    const WATCH_PIXEL_DELTA: u8 = 14;
    const TOP_SKIP_ROWS: usize = 4; // Top 4% menu bar / clock / notch / Pill strip.
    let mut active_tiles: u32 = 0;
    let mut peak_tile: u8 = 0;
    let mut weighted_x: u64 = 0;
    let mut weighted_y: u64 = 0;
    let mut total_px: u64 = 0;

    for ty in 0..TILES_Y {
        let y_start = (ty * TILE_H).max(TOP_SKIP_ROWS);
        let y_end = (ty + 1) * TILE_H;
        if y_start >= y_end {
            continue;
        }
        let mut tile_counts = [0u8; TILES_X];
        for y in y_start..y_end {
            let row_off = y * SIG_W;
            let a_row = &baseline[row_off..row_off + SIG_W];
            let b_row = &curr[row_off..row_off + SIG_W];
            if a_row == b_row {
                continue;
            }
            simd::accumulate_row_tiles(a_row, b_row, WATCH_PIXEL_DELTA, &mut tile_counts);
        }
        for (tx, &cnt) in tile_counts.iter().enumerate() {
            if cnt >= 6 {
                active_tiles += 1;
                let w = cnt as u64;
                weighted_x += (tx as u64 * TILE_W as u64 + 5) * w;
                weighted_y += (ty as u64 * TILE_H as u64 + 5) * w;
                total_px += w;
            }
            if cnt > peak_tile {
                peak_tile = cnt;
            }
        }
    }

    if active_tiles < 2 && peak_tile < 18 {
        return None;
    }
    if total_px == 0 {
        return Some("画面内容变化");
    }
    let cx = (weighted_x / total_px) as usize; // 0..160
    let cy = (weighted_y / total_px) as usize; // 0..100
    let region = match (cy, cx) {
        (0..=35, 0..=53) => "画面左上方内容变化",
        (0..=35, 54..=106) => "画面上方内容变化",
        (0..=35, _) => "画面右上方内容变化",
        (36..=68, 0..=53) => "画面左侧内容变化",
        (36..=68, 54..=106) => "画面中部内容变化",
        (36..=68, _) => "画面右侧内容变化",
        (_, 0..=53) => "画面左下方内容变化",
        (_, 54..=106) => "画面下方内容变化",
        _ => "画面右下方内容变化",
    };
    Some(region)
}

fn validated_frame_dims(
    frame: &RawFrame,
    max_width: u32,
) -> Result<(usize, usize, usize, usize, usize)> {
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
    Ok((src_w, src_h, stride, dst_w, dst_h))
}

/// Hardware-accelerated BGRA -> anti-aliased Lanczos5/Area -> JPEG encoder (`Accelerate` + `ImageIO`
/// on Apple Silicon, portable fallback elsewhere).
pub fn encode_frame_jpeg(frame: &RawFrame, max_width: u32, quality: u8) -> Result<Vec<u8>> {
    let (src_w, src_h, stride, dst_w, dst_h) = validated_frame_dims(frame, max_width)?;
    accel::encode_scaled_bgra(
        &frame.bgra,
        src_w,
        src_h,
        stride,
        dst_w,
        dst_h,
        Some(quality),
    )
}

/// Hardware-accelerated BGRA -> anti-aliased Lanczos5/Area -> lossless PNG encoder for
/// sub-pixel UI grounding without JPEG 4:2:0 chroma artifacts.
pub fn encode_frame_png(frame: &RawFrame, max_width: u32) -> Result<Vec<u8>> {
    let (src_w, src_h, stride, dst_w, dst_h) = validated_frame_dims(frame, max_width)?;
    accel::encode_scaled_bgra(&frame.bgra, src_w, src_h, stride, dst_w, dst_h, None)
}

/// Crops a normalized `[0..1000]` ROI rectangle directly from the native Retina BGRA frame
/// with zero intermediate pixel copy on macOS (`CGImage` sub-slice + AppleJPEG).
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
    let start_off = ry1 * stride + rx1 * 4;
    let sub_slice = &frame.bgra[start_off..];
    accel::encode_bgra_jpeg(sub_slice, cw, ch, stride, quality)
}

/// Crisp 5x7 pixel font for digits `0..=9` used to draw external global `[0..1000]` ruler ticks
/// strictly outside cropped small-window images (zero overlap with application content).
const DIGIT_5X7: [[u8; 7]; 10] = [
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E], // 0
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E], // 1
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F], // 2
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E], // 3
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02], // 4
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E], // 5
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E], // 6
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08], // 7
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E], // 8
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C], // 9
];

fn set_rgb(buf: &mut [u8], w: usize, h: usize, x: usize, y: usize, color: [u8; 3]) {
    if x < w && y < h {
        let idx = (y * w + x) * 3;
        buf[idx] = color[0];
        buf[idx + 1] = color[1];
        buf[idx + 2] = color[2];
    }
}

fn draw_uint_scaled(
    buf: &mut [u8],
    dims: (usize, usize),
    origin: (usize, usize),
    value: u32,
    scale: usize,
    color: [u8; 3],
) {
    let (w, h) = dims;
    let (mut x, y) = origin;
    let text = value.to_string();
    let advance = 6 * scale;
    for b in text.bytes() {
        let d = (b - b'0') as usize;
        for (row, &bits) in DIGIT_5X7[d].iter().enumerate() {
            for col in 0..5 {
                if (bits >> (4 - col)) & 1 != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            set_rgb(buf, w, h, x + col * scale + sx, y + row * scale + sy, color);
                        }
                    }
                }
            }
        }
        x += advance;
    }
}

fn choose_ruler_step(span_norm: f64, span_px: usize, min_px: f64) -> u32 {
    const STEPS: [u32; 6] = [10, 20, 25, 50, 100, 200];
    for step in STEPS {
        let px_per_tick = (step as f64 / span_norm.max(1.0)) * span_px as f64;
        if px_per_tick >= min_px {
            return step;
        }
    }
    200
}

/// Crops a normalized `[0..1000]` ROI from the native Retina BGRA frame, bilinearly fits it within
/// `(max_w, max_h)`, and adds a clean **external** margin ruler showing exact global `[0..1000]`
/// X/Y tick marks strictly outside the cropped window pixels. Enables sub-5pt visual coordinate
/// accuracy on small zero-AX windows (e.g. iPhone Mirroring, emulators, floating games) without
/// covering any UI pixels or changing tool coordinate conventions.
#[allow(clippy::too_many_arguments)]
pub fn encode_ruled_roi_crop_jpeg(
    frame: &RawFrame,
    nx1: f64,
    ny1: f64,
    nx2: f64,
    ny2: f64,
    max_w: u32,
    max_h: u32,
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
    let rx1 = ((nx1.min(nx2).clamp(0.0, 999.0) * src_w as f64) / 1000.0).floor() as usize;
    let ry1 = ((ny1.min(ny2).clamp(0.0, 999.0) * src_h as f64) / 1000.0).floor() as usize;
    let rx1 = rx1.min(src_w.saturating_sub(16));
    let ry1 = ry1.min(src_h.saturating_sub(16));
    let rx2 = (((nx1.max(nx2).clamp(1.0, 1000.0) * src_w as f64) / 1000.0).ceil() as usize)
        .clamp((rx1 + 16).min(src_w), src_w);
    let ry2 = (((ny1.max(ny2).clamp(1.0, 1000.0) * src_h as f64) / 1000.0).ceil() as usize)
        .clamp((ry1 + 16).min(src_h), src_h);
    let cw = rx2 - rx1;
    let ch = ry2 - ry1;

    let ax1 = (rx1 as f64 / src_w as f64) * 1000.0;
    let ax2 = (rx2 as f64 / src_w as f64) * 1000.0;
    let ay1 = (ry1 as f64 / src_h as f64) * 1000.0;
    let ay2 = (ry2 as f64 / src_h as f64) * 1000.0;

    let scale_down = (max_w.max(64) as f64 / cw as f64)
        .min(max_h.max(64) as f64 / ch as f64)
        .min(1.0);
    let dst_w = ((cw as f64 * scale_down).round() as usize).max(16);
    let dst_h = ((ch as f64 * scale_down).round() as usize).max(16);

    const PAD_L: usize = 48;
    const PAD_T: usize = 28;
    const PAD_R: usize = 20;
    const PAD_B: usize = 14;
    const BG: [u8; 3] = [243, 244, 246];
    const BORDER: [u8; 3] = [71, 85, 105];
    const INK: [u8; 3] = [15, 23, 42];

    let out_w = PAD_L + dst_w + PAD_R;
    let out_h = PAD_T + dst_h + PAD_B;
    let mut rgb = vec![0u8; out_w * out_h * 3];
    for px in rgb.as_chunks_mut::<3>().0 {
        *px = BG;
    }

    // Hardware-accelerated Lanczos5/Area ROI crop -> [PAD_L..PAD_L+dst_w, PAD_T..PAD_T+dst_h]
    let sub_bgra = &frame.bgra[ry1 * stride + rx1 * 4..];
    if dst_w == cw && dst_h == ch {
        for dy in 0..dst_h {
            let src_row = &sub_bgra[dy * stride..dy * stride + cw * 4];
            let dst_row = &mut rgb[((PAD_T + dy) * out_w + PAD_L) * 3..][..dst_w * 3];
            for (dst_px, src_px) in dst_row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
            }
        }
    } else {
        let mut scaled = Vec::new();
        accel::scale_bgra_into(sub_bgra, cw, ch, stride, dst_w, dst_h, &mut scaled);
        for dy in 0..dst_h {
            let src_row = &scaled[dy * dst_w * 4..(dy + 1) * dst_w * 4];
            let dst_row = &mut rgb[((PAD_T + dy) * out_w + PAD_L) * 3..][..dst_w * 3];
            for (dst_px, src_px) in dst_row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
            }
        }
    }

    // 1px outer frame strictly outside content rect
    for x in (PAD_L - 1)..=(PAD_L + dst_w) {
        set_rgb(&mut rgb, out_w, out_h, x, PAD_T - 1, BORDER);
        set_rgb(&mut rgb, out_w, out_h, x, PAD_T + dst_h, BORDER);
    }
    for y in (PAD_T - 1)..=(PAD_T + dst_h) {
        set_rgb(&mut rgb, out_w, out_h, PAD_L - 1, y, BORDER);
        set_rgb(&mut rgb, out_w, out_h, PAD_L + dst_w, y, BORDER);
    }

    // Global 0..1000 X ruler ticks along top external margin (2x scaled crisp digits)
    let span_x = (ax2 - ax1).max(1.0);
    let step_x = choose_ruler_step(span_x, dst_w, 54.0);
    let first_x = ((ax1 / step_x as f64).ceil() as u32) * step_x;
    let mut vx = first_x;
    while (vx as f64) <= ax2 + 0.01 {
        let px = PAD_L + (((vx as f64 - ax1) / span_x) * dst_w as f64).round() as usize;
        for ty in (PAD_T - 6)..PAD_T {
            set_rgb(&mut rgb, out_w, out_h, px, ty, INK);
        }
        let digits = vx.to_string().len();
        let text_w = digits * 12 - 2;
        let lx = px
            .saturating_sub(text_w / 2)
            .clamp(2, out_w.saturating_sub(text_w + 2).max(2));
        draw_uint_scaled(&mut rgb, (out_w, out_h), (lx, 5), vx, 2, INK);
        vx += step_x;
    }

    // Global 0..1000 Y ruler ticks along left external margin (2x scaled crisp digits)
    let span_y = (ay2 - ay1).max(1.0);
    let step_y = choose_ruler_step(span_y, dst_h, 38.0);
    let first_y = ((ay1 / step_y as f64).ceil() as u32) * step_y;
    let mut vy = first_y;
    while (vy as f64) <= ay2 + 0.01 {
        let py = PAD_T + (((vy as f64 - ay1) / span_y) * dst_h as f64).round() as usize;
        for tx in (PAD_L - 6)..PAD_L {
            set_rgb(&mut rgb, out_w, out_h, tx, py, INK);
        }
        let digits = vy.to_string().len();
        let text_w = digits * 12 - 2;
        let lx = (PAD_L - 9).saturating_sub(text_w);
        let ly = py
            .saturating_sub(7)
            .clamp(PAD_T, out_h.saturating_sub(16).max(PAD_T));
        draw_uint_scaled(&mut rgb, (out_w, out_h), (lx, ly), vy, 2, INK);
        vy += step_y;
    }

    accel::encode_rgb_jpeg(&rgb, out_w, out_h, quality)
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

const MAX_KEYFRAME_HISTORY: usize = 8;
const MIN_KEYFRAME_INTERVAL: Duration = Duration::from_millis(60);

#[derive(Default)]
struct FrameHubState {
    latest: Option<Arc<RawFrame>>,
    history: VecDeque<Arc<RawFrame>>,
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
            let record_keyframe = match guard.history.back() {
                None => true,
                Some(prev) => {
                    let spaced = frame.received.saturating_duration_since(prev.received)
                        >= MIN_KEYFRAME_INTERVAL;
                    let (global, peak_tile) = luma_change_metrics(&prev.luma_sig, &frame.luma_sig);
                    spaced && is_significant_change(global, peak_tile)
                }
            };
            if record_keyframe {
                guard.history.push_back(frame.clone());
                while guard.history.len() > MAX_KEYFRAME_HISTORY {
                    guard.history.pop_front();
                }
            }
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
        guard.history.clear();
        drop(guard);
        self.changed.notify_waiters();
    }

    pub fn latest(&self) -> Option<Arc<RawFrame>> {
        self.inner.read().latest.clone()
    }

    /// Computes a `160x100` per-cell temporal motion energy map (`0..=255`) from recent distinct
    /// keyframes within `max_age`. Actively playing video regions (YouTube, Bilibili, media
    /// players) light up strongly while static margins, letterboxes, and corners stay `0`.
    /// Returns `None` when fewer than 2 recent frames exist or screen motion is negligible.
    pub fn recent_motion_map(&self, max_age: Duration) -> Option<Vec<u8>> {
        let guard = self.inner.read();
        let now = Instant::now();
        let recent: Vec<&RawFrame> = guard
            .history
            .iter()
            .filter(|f| {
                now.saturating_duration_since(f.received) <= max_age
                    && f.luma_sig.len() == SIG_W * SIG_H
            })
            .map(|f| f.as_ref())
            .collect();
        if recent.len() < 2 {
            return None;
        }
        let mut motion = vec![0u8; SIG_W * SIG_H];
        for pair in recent.windows(2) {
            simd::accumulate_motion(&pair[0].luma_sig, &pair[1].luma_sig, &mut motion);
        }
        let active_cells = motion.iter().filter(|&&m| m > 0).count();
        if active_cells < 64 {
            return None;
        }
        Some(motion)
    }

    /// Returns up to `max_frames` distinct changed keyframes captured after `after_seq`
    /// (oldest-to-newest) from the zero-copy ScreenCaptureKit ring buffer.
    pub fn keyframes_since(&self, after_seq: u64, max_frames: usize) -> Vec<Arc<RawFrame>> {
        if max_frames == 0 {
            return Vec::new();
        }
        let guard = self.inner.read();
        let candidates: Vec<Arc<RawFrame>> = guard
            .history
            .iter()
            .filter(|f| f.seq > after_seq)
            .cloned()
            .collect();
        if candidates.len() <= max_frames {
            return candidates;
        }
        if max_frames == 1 {
            return candidates.into_iter().last().into_iter().collect();
        }
        let last_idx = candidates.len() - 1;
        let mut out = Vec::with_capacity(max_frames);
        for i in 0..max_frames {
            let idx = (i * last_idx) / (max_frames - 1);
            out.push(candidates[idx].clone());
        }
        out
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
    /// Uses both global luma delta (`>= 0.025%`) and localized 10x10 tile delta (`>= 3%` of a tile)
    /// so small UI updates (typing a word, checkbox toggle, focus ring, button hover) settle fast
    /// without falsely tripping `stalled = true`.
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
        let mut changed_from_before = false;
        loop {
            let wake = self.changed.notified();
            let curr = self.latest()?;
            let now = Instant::now();
            if Some(curr.seq) != seen_seq {
                seen_seq = Some(curr.seq);
                let same_pixels = last_sig
                    .as_ref()
                    .is_some_and(|o| o.pixel_seq == curr.pixel_seq);
                if !same_pixels {
                    let (global, peak_tile) = luma_change_metrics(before_sig, &curr.luma_sig);
                    diff = global;
                    changed_from_before = is_significant_change(global, peak_tile);
                    let moved_since_last = last_sig.as_ref().is_none_or(|o| {
                        let (g, t) = luma_change_metrics(&o.luma_sig, &curr.luma_sig);
                        is_significant_change(g, t)
                    });
                    if moved_since_last {
                        last_change = now;
                        last_sig = Some(curr.clone());
                    }
                }
            }
            let stalled = !changed_from_before;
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
        // Unoptimized debug builds on shared CI VMs routinely jitter slightly above 2ms; keep
        // the strict 2ms performance guard in release builds while catching regressions in debug.
        let max_dt_us = if cfg!(debug_assertions) {
            15_000
        } else {
            2_000
        };
        assert!(
            dt_us < max_dt_us,
            "diff took {dt_us}us (limit {max_dt_us}us)"
        );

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

    #[tokio::test]
    async fn localized_small_ui_change_settles_fast_without_stalling() {
        let hub = FrameHub::new();
        let base = vec![30u8; SIG_W * SIG_H * 4];
        hub.push_bgra(
            SIG_W as u32,
            SIG_H as u32,
            (SIG_W * 4) as u32,
            DisplayGeometry::default(),
            base.clone(),
        );
        let before = hub.latest().unwrap().luma_sig.clone();

        // Simulate toggling a small checkbox / typing a short word: only 4x2 = 8 sig pixels
        // changed (0.05% of screen — far below the old 0.2% stall trap!).
        let mut small_ui = base.clone();
        for y in 42..44 {
            for x in 82..86 {
                let p = (y * SIG_W + x) * 4;
                small_ui[p] = 230;
                small_ui[p + 1] = 230;
                small_ui[p + 2] = 230;
                small_ui[p + 3] = 255;
            }
        }
        let (res, ()) = tokio::join!(hub.wait_for_settle(&before, 20, 35, 380), async {
            tokio::time::sleep(Duration::from_millis(12)).await;
            hub.push_bgra(
                SIG_W as u32,
                SIG_H as u32,
                (SIG_W * 4) as u32,
                DisplayGeometry::default(),
                small_ui,
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
            hub.confirm_unchanged();
        });
        let got = res.unwrap();
        assert!(
            !got.stalled,
            "localized 0.05% UI change must not be marked stalled"
        );
        assert!(
            got.diff_from_before > 0.0 && got.diff_from_before < 0.002,
            "diff={}",
            got.diff_from_before
        );
        assert!(
            got.waited_ms < 180.0,
            "localized UI change should settle fast, waited={}ms",
            got.waited_ms
        );

        // Single stray pixel flicker stays stalled (does not falsely trigger change).
        let mut one_px = base;
        one_px[0] = 250;
        one_px[1] = 250;
        one_px[2] = 250;
        hub.push_bgra(
            SIG_W as u32,
            SIG_H as u32,
            (SIG_W * 4) as u32,
            DisplayGeometry::default(),
            one_px,
        );
        let noise = hub.wait_for_settle(&before, 5, 5, 18).await.unwrap();
        assert!(noise.stalled);
    }

    #[test]
    fn bilinear_downscale_preserves_thin_vertical_edge_and_exact_solids() {
        // 40x20 image with a 1px bright line at x=19 (where nearest-neighbor 2:1 drops odd columns)
        let (w, h) = (40usize, 20usize);
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                let v = if x == 19 { 255 } else { 20 };
                bgra[idx] = v;
                bgra[idx + 1] = v;
                bgra[idx + 2] = v;
                bgra[idx + 3] = 255;
            }
        }
        let frame = RawFrame::from_bgra(
            1,
            w as u32,
            h as u32,
            (w * 4) as u32,
            DisplayGeometry::default(),
            bgra,
        );
        let jpeg = encode_frame_jpeg(&frame, 20, 95).unwrap();
        let img = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (20, 10));
        // Centered bilinear blends x=18 and x=19 into dx=9 (must be noticeably brighter than 20)
        let center_luma = img.get_pixel(9, 5)[0];
        let bg_luma = img.get_pixel(2, 5)[0];
        assert!(
            center_luma > bg_luma + 50,
            "1px feature should survive bilinear 2x downscale: center={center_luma}, bg={bg_luma}"
        );
    }

    #[test]
    fn keyframe_history_tracks_distinct_motion_frames() {
        let hub = FrameHub::new();
        let push = |v: u8| {
            hub.push_bgra(
                SIG_W as u32,
                SIG_H as u32,
                (SIG_W * 4) as u32,
                DisplayGeometry::default(),
                vec![v; SIG_W * SIG_H * 4],
            );
        };
        push(10);
        let first_seq = hub.latest().unwrap().seq;
        // Identical or immediate push within MIN_KEYFRAME_INTERVAL does not flood ring.
        push(10);
        assert!(hub.keyframes_since(first_seq, 4).is_empty());

        std::thread::sleep(Duration::from_millis(65));
        push(80);
        std::thread::sleep(Duration::from_millis(65));
        push(160);
        std::thread::sleep(Duration::from_millis(65));
        push(230);

        let all = hub.keyframes_since(first_seq, 4);
        assert_eq!(all.len(), 3);
        assert!(all[0].seq < all[1].seq && all[1].seq < all[2].seq);

        let sampled = hub.keyframes_since(first_seq, 2);
        assert_eq!(sampled.len(), 2);
        assert_eq!(sampled[0].seq, all[0].seq);
        assert_eq!(sampled[1].seq, all[2].seq);

        hub.clear();
        assert!(hub.keyframes_since(0, 4).is_empty());
    }

    #[test]
    fn ruled_roi_crop_preserves_inner_pixels_and_adds_external_ruler() {
        let (w, h) = (400usize, 300usize);
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                // Distinct solid blue inside ROI [100..220, 30..240]
                let in_roi = (100..220).contains(&x) && (30..240).contains(&y);
                bgra[idx] = if in_roi { 220 } else { 30 }; // B
                bgra[idx + 1] = if in_roi { 80 } else { 30 }; // G
                bgra[idx + 2] = if in_roi { 40 } else { 30 }; // R
                bgra[idx + 3] = 255;
            }
        }
        let frame = RawFrame::from_bgra(
            1,
            w as u32,
            h as u32,
            (w * 4) as u32,
            DisplayGeometry::default(),
            bgra,
        );
        let jpeg =
            encode_ruled_roi_crop_jpeg(&frame, 250.0, 100.0, 550.0, 800.0, 760, 1280, 90).unwrap();
        let img = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        // Content is 120x210 plus margins (48+20=68 width, 28+14=42 height)
        assert_eq!(img.dimensions(), (120 + 68, 210 + 42));
        // Center of inner content preserves the blue ROI pixels cleanly
        let center = img.get_pixel(48 + 60, 28 + 105);
        assert!(center[2] > 180 && center[0] < 80, "inner pixel={center:?}");
        // Top-left external margin stays light ruler background
        let margin = img.get_pixel(2, 2);
        assert!(margin[0] > 220 && margin[1] > 220 && margin[2] > 220);
    }

    #[test]
    fn watch_content_change_ignores_menu_bar_and_blinking_caret_but_wakes_on_new_message() {
        let base = vec![40u8; SIG_W * SIG_H];
        assert_eq!(watch_content_change(&base, &base), None);

        // 1. Menu bar clock / status icon ticks in top 4 rows (y < 4) -> ignored completely
        let mut clock_tick = base.clone();
        for y in 0..4 {
            for x in 120..160 {
                clock_tick[y * SIG_W + x] = 240;
            }
        }
        assert_eq!(watch_content_change(&base, &clock_tick), None);

        // 2. Blinking text caret (1x4 sig px in one tile) -> ignored completely
        let mut caret = base.clone();
        for y in 82..86 {
            caret[y * SIG_W + 25] = 220;
        }
        assert_eq!(watch_content_change(&base, &caret), None);

        // 3. Incoming chat bubble in lower-left (e.g. WeChat reply: 28x6 sig px across 3 tiles) -> wakes!
        let mut reply = base.clone();
        for y in 74..80 {
            for x in 10..38 {
                reply[y * SIG_W + x] = 230;
            }
        }
        assert_eq!(
            watch_content_change(&base, &reply),
            Some("画面左下方内容变化")
        );

        // 4. Concentrated popup / badge inside a single tile (5x4 = 20 sig px >= 18) -> wakes!
        let mut popup = base.clone();
        for y in 42..46 {
            for x in 72..77 {
                popup[y * SIG_W + x] = 230;
            }
        }
        assert_eq!(
            watch_content_change(&base, &popup),
            Some("画面中部内容变化")
        );
    }

    #[test]
    fn hardware_jpeg_and_png_preserve_exact_rgb_channel_order_and_thin_lines() {
        let (w, h) = (96usize, 64usize);
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                // Distinct asymmetric RGB: R=230, G=110, B=25 (BGRA bytes: [25, 110, 230, 255])
                bgra[p] = 25;
                bgra[p + 1] = 110;
                bgra[p + 2] = 230;
                bgra[p + 3] = 255;
            }
        }
        let frame = RawFrame::from_bgra(
            7,
            w as u32,
            h as u32,
            (w * 4) as u32,
            DisplayGeometry::default(),
            bgra,
        );
        // 1. Lossless PNG must round-trip exact RGB bytes
        let png = frame.png(w as u32).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let img_png = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(img_png.dimensions(), (w as u32, h as u32));
        let px_png = img_png.get_pixel(32, 32);
        assert_eq!([px_png[0], px_png[1], px_png[2]], [230, 110, 25]);

        // 2. Hardware JPEG must preserve RGB channel order (no R/B swap)
        let jpeg = frame.jpeg(w as u32, 95).unwrap();
        let img_jpg = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        let px_jpg = img_jpg.get_pixel(32, 32);
        assert!(
            px_jpg[0] > 215 && (px_jpg[1] as i32 - 110).abs() <= 10 && px_jpg[2] < 40,
            "JPEG channel order mismatch: {px_jpg:?}"
        );

        // 3. Downscaled JPEG & crop JPEG also preserve exact RGB channel order
        let scaled = encode_frame_jpeg(&frame, 48, 92).unwrap();
        let img_sc = image::load_from_memory(&scaled).unwrap().to_rgb8();
        assert_eq!(img_sc.dimensions(), (48, 32));
        let px_sc = img_sc.get_pixel(24, 16);
        assert!(
            px_sc[0] > 210 && (px_sc[1] as i32 - 110).abs() <= 12 && px_sc[2] < 45,
            "Scaled JPEG channel mismatch: {px_sc:?}"
        );

        let crop = encode_frame_crop_jpeg(&frame, 200.0, 200.0, 800.0, 800.0, 92).unwrap();
        let img_cp = image::load_from_memory(&crop).unwrap().to_rgb8();
        let px_cp = img_cp.get_pixel(10, 10);
        assert!(
            px_cp[0] > 210 && (px_cp[1] as i32 - 110).abs() <= 12 && px_cp[2] < 45,
            "Crop JPEG channel mismatch: {px_cp:?}"
        );
    }

    #[test]
    fn neon_simd_matches_scalar_reference_bit_for_bit() {
        let mut a = vec![0u8; SIG_W * SIG_H];
        let mut b = vec![0u8; SIG_W * SIG_H];
        for i in 0..a.len() {
            a[i] = ((i * 37 + 13) & 0xFF) as u8;
            b[i] = if i % 7 == 0 {
                a[i].wrapping_add(25)
            } else if i % 11 == 0 {
                a[i].wrapping_sub(9)
            } else {
                a[i]
            };
        }
        let expected_changed = a
            .iter()
            .zip(&b)
            .filter(|(&x, &y)| x.abs_diff(y) > PIXEL_DIFF_THRESHOLD)
            .count() as u32;
        assert_eq!(
            simd::count_diff_gt(&a, &b, PIXEL_DIFF_THRESHOLD),
            expected_changed
        );
        let (global, peak) = luma_change_metrics(&a, &b);
        assert!((global - expected_changed as f32 / (SIG_W * SIG_H) as f32).abs() < 1e-6);
        assert!(peak > 0.0 && peak <= 1.0);
    }
}
