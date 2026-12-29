//! ARM64 NEON SIMD kernels for frame signature generation, diff metrics, tile change detection,
//! and temporal motion maps, with bit-exact scalar fallbacks on non-aarch64 targets.

use crate::{SIG_H, SIG_W};

/// Computes a 160x100 Rec.601 luma signature directly from BGRA8888 stride memory using a
/// stack-allocated X offset LUT (zero inner-loop integer divisions) and 4-wide unrolling.
#[inline]
pub(crate) fn compute_luma_signature_bgra_fast(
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
    let mut x_off = [0usize; SIG_W];
    for (sx, slot) in x_off.iter_mut().enumerate() {
        *slot = ((sx * width) / SIG_W) * 4;
    }

    #[cfg(target_arch = "aarch64")]
    unsafe {
        neon::luma_signature_bgra(bgra, height, bytes_per_row, &x_off, &mut sig);
        sig
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        for sy in 0..SIG_H {
            let y = (sy * height) / SIG_H;
            let row = &bgra[y * bytes_per_row..];
            let dst = &mut sig[sy * SIG_W..(sy + 1) * SIG_W];
            for (d, &off) in dst.iter_mut().zip(x_off.iter()) {
                let b = row[off] as u32;
                let g = row[off + 1] as u32;
                let r = row[off + 2] as u32;
                *d = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
            }
        }
        sig
    }
}

/// Counts bytes where `a[i].abs_diff(b[i]) > threshold`.
#[inline]
pub(crate) fn count_diff_gt(a: &[u8], b: &[u8], threshold: u8) -> u32 {
    debug_assert_eq!(a.len(), b.len());

    #[cfg(target_arch = "aarch64")]
    unsafe {
        neon::count_diff_gt(a, b, threshold)
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut changed = 0u32;
        for (&pa, &pb) in a.iter().zip(b) {
            if pa.abs_diff(pb) > threshold {
                changed += 1;
            }
        }
        changed
    }
}

/// Computes a 160-byte `0`/`1` change mask for one signature row (`a.len() == b.len() == SIG_W`)
/// and accumulates per-10px-tile counts into `tile_counts` (`len == 16`), returning row total.
#[inline]
pub(crate) fn accumulate_row_tiles(
    a_row: &[u8],
    b_row: &[u8],
    threshold: u8,
    tile_counts: &mut [u8; 16],
) -> u32 {
    debug_assert_eq!(a_row.len(), SIG_W);
    debug_assert_eq!(b_row.len(), SIG_W);

    #[cfg(target_arch = "aarch64")]
    unsafe {
        neon::accumulate_row_tiles(a_row, b_row, threshold, tile_counts)
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut row_total = 0u32;
        for (tx, slot) in tile_counts.iter_mut().enumerate() {
            let off = tx * 10;
            let mut c = 0u8;
            for dx in 0..10 {
                if a_row[off + dx].abs_diff(b_row[off + dx]) > threshold {
                    c += 1;
                }
            }
            if c > 0 {
                row_total += c as u32;
                *slot = slot.saturating_add(c);
            }
        }
        row_total
    }
}

/// Vectorized temporal motion accumulation:
/// `if d > 12 { motion[i] = motion[i].saturating_add((d - 10) * 2); }`
#[inline]
pub(crate) fn accumulate_motion(a: &[u8], b: &[u8], motion: &mut [u8]) {
    debug_assert_eq!(a.len(), b.len());
    debug_assert_eq!(a.len(), motion.len());

    #[cfg(target_arch = "aarch64")]
    unsafe {
        neon::accumulate_motion(a, b, motion);
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        for i in 0..motion.len() {
            let d = a[i].abs_diff(b[i]);
            if d > 12 {
                motion[i] = motion[i].saturating_add(d.saturating_sub(10).saturating_mul(2));
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use crate::{SIG_H, SIG_W};
    use std::arch::aarch64::*;

    /// Processes 8 gathered BGRA pixels per iteration in NEON (16-bit multiply-accumulate for
    /// exact `(77*R + 150*G + 29*B) >> 8`, bit-exact with scalar).
    pub(super) unsafe fn luma_signature_bgra(
        bgra: &[u8],
        height: usize,
        bytes_per_row: usize,
        x_off: &[usize; SIG_W],
        sig: &mut [u8],
    ) {
        let w_r = vdup_n_u8(77);
        let w_g = vdup_n_u8(150);
        let w_b = vdup_n_u8(29);
        let bgra_ptr = bgra.as_ptr();
        let sig_ptr = sig.as_mut_ptr();

        for sy in 0..SIG_H {
            let y = (sy * height) / SIG_H;
            let row = bgra_ptr.add(y * bytes_per_row);
            let dst = sig_ptr.add(sy * SIG_W);
            let mut sx = 0usize;
            while sx < SIG_W {
                // Gather 8 pixels (each 4 bytes BGRA) into 32 bytes on stack and deinterleave via vld4_u8
                let mut tmp = [0u32; 8];
                for (k, slot) in tmp.iter_mut().enumerate() {
                    let off = *x_off.get_unchecked(sx + k);
                    *slot = std::ptr::read_unaligned(row.add(off) as *const u32);
                }
                let bgra4 = vld4_u8(tmp.as_ptr() as *const u8);
                let acc = vmull_u8(bgra4.2, w_r);
                let acc = vmlal_u8(acc, bgra4.1, w_g);
                let acc = vmlal_u8(acc, bgra4.0, w_b);
                let luma = vshrn_n_u16::<8>(acc);
                vst1_u8(dst.add(sx), luma);
                sx += 8;
            }
        }
    }

    /// 64-byte unrolled NEON byte difference counter. Accumulates into `uint8x16_t` vectors for
    /// up to 250 iterations before a single horizontal `vaddlvq_u8`, avoiding per-vector stalls.
    pub(super) unsafe fn count_diff_gt(a: &[u8], b: &[u8], threshold: u8) -> u32 {
        let len = a.len();
        let mut i = 0usize;
        let mut total = 0u32;
        let thresh = vdupq_n_u8(threshold);
        let pa = a.as_ptr();
        let pb = b.as_ptr();

        // Process in blocks of up to 250 * 64 = 16,000 bytes (each u8 lane <= 250 < 255).
        while i + 64 <= len {
            let block_end = (i + 250 * 64).min(len & !63);
            let mut acc0 = vdupq_n_u8(0);
            let mut acc1 = vdupq_n_u8(0);
            let mut acc2 = vdupq_n_u8(0);
            let mut acc3 = vdupq_n_u8(0);
            while i < block_end {
                let d0 = vabdq_u8(vld1q_u8(pa.add(i)), vld1q_u8(pb.add(i)));
                let d1 = vabdq_u8(vld1q_u8(pa.add(i + 16)), vld1q_u8(pb.add(i + 16)));
                let d2 = vabdq_u8(vld1q_u8(pa.add(i + 32)), vld1q_u8(pb.add(i + 32)));
                let d3 = vabdq_u8(vld1q_u8(pa.add(i + 48)), vld1q_u8(pb.add(i + 48)));
                // vcgtq_u8 yields 0xFF (-1 in two's complement), so vsubq_u8 adds 1!
                acc0 = vsubq_u8(acc0, vcgtq_u8(d0, thresh));
                acc1 = vsubq_u8(acc1, vcgtq_u8(d1, thresh));
                acc2 = vsubq_u8(acc2, vcgtq_u8(d2, thresh));
                acc3 = vsubq_u8(acc3, vcgtq_u8(d3, thresh));
                i += 64;
            }
            total += vaddlvq_u8(acc0) as u32
                + vaddlvq_u8(acc1) as u32
                + vaddlvq_u8(acc2) as u32
                + vaddlvq_u8(acc3) as u32;
        }
        while i + 16 <= len {
            let d = vabdq_u8(vld1q_u8(pa.add(i)), vld1q_u8(pb.add(i)));
            let ones = vshrq_n_u8::<7>(vcgtq_u8(d, thresh));
            total += vaddlvq_u8(ones) as u32;
            i += 16;
        }
        while i < len {
            if (*pa.add(i)).abs_diff(*pb.add(i)) > threshold {
                total += 1;
            }
            i += 1;
        }
        total
    }

    /// Computes a 160-byte `0`/`1` diff mask in 10 NEON iterations, then sums each 10-byte tile
    /// using an unaligned 8-byte NEON load (`vaddv_u8`) + 2 tail bytes.
    pub(super) unsafe fn accumulate_row_tiles(
        a_row: &[u8],
        b_row: &[u8],
        threshold: u8,
        tile_counts: &mut [u8; 16],
    ) -> u32 {
        let mut mask = [0u8; SIG_W];
        let thresh = vdupq_n_u8(threshold);
        let one = vdupq_n_u8(1);
        let pa = a_row.as_ptr();
        let pb = b_row.as_ptr();
        let pm = mask.as_mut_ptr();

        // 10 * 16 = 160 bytes
        let mut any_diff = vdupq_n_u8(0);
        for chunk in 0..10 {
            let off = chunk * 16;
            let d = vabdq_u8(vld1q_u8(pa.add(off)), vld1q_u8(pb.add(off)));
            let gt = vcgtq_u8(d, thresh);
            any_diff = vorrq_u8(any_diff, gt);
            vst1q_u8(pm.add(off), vandq_u8(gt, one));
        }
        if vmaxvq_u8(any_diff) == 0 {
            return 0;
        }

        let mut row_total = 0u32;
        for (tx, slot) in tile_counts.iter_mut().enumerate() {
            let off = tx * 10;
            let c = vaddv_u8(vld1_u8(pm.add(off))) + *pm.add(off + 8) + *pm.add(off + 9);
            if c > 0 {
                row_total += c as u32;
                *slot = slot.saturating_add(c);
            }
        }
        row_total
    }

    pub(super) unsafe fn accumulate_motion(a: &[u8], b: &[u8], motion: &mut [u8]) {
        let len = motion.len();
        let mut i = 0usize;
        let t12 = vdupq_n_u8(12);
        let t10 = vdupq_n_u8(10);
        let pa = a.as_ptr();
        let pb = b.as_ptr();
        let pm = motion.as_mut_ptr();
        while i + 16 <= len {
            let d = vabdq_u8(vld1q_u8(pa.add(i)), vld1q_u8(pb.add(i)));
            let active = vcgtq_u8(d, t12);
            let sub = vqsubq_u8(d, t10);
            let add = vandq_u8(vqaddq_u8(sub, sub), active);
            let cur = vld1q_u8(pm.add(i));
            vst1q_u8(pm.add(i), vqaddq_u8(cur, add));
            i += 16;
        }
        while i < len {
            let d = (*pa.add(i)).abs_diff(*pb.add(i));
            if d > 12 {
                let m = *pm.add(i);
                *pm.add(i) = m.saturating_add(d.saturating_sub(10).saturating_mul(2));
            }
            i += 1;
        }
    }
}
