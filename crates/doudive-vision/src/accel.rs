//! Hardware-accelerated macOS image scaling (`Accelerate` vImage Lanczos5) and zero-copy
//! JPEG/PNG encoding (`ImageIO` / AppleJPEG) with portable anti-aliased Area-filter fallbacks.

use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder};
#[cfg(target_os = "macos")]
use std::cell::RefCell;

/// Scales a BGRA8888 rectangle `(src_w x src_h, stride)` to `(dst_w x dst_h)` packed BGRA8888
/// into `dst` (which is resized to `dst_w * dst_h * 4`).
/// Uses Apple Silicon `vImageScale_ARGB8888` with `kvImageHighQualityResampling` (Lanczos5)
/// on macOS, falling back to an anti-aliased Area/Box filter when downscaling >= 2x or centered
/// 2x2 bilinear otherwise.
pub(crate) fn scale_bgra_into(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    src_stride: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut Vec<u8>,
) {
    let needed = dst_w * dst_h * 4;
    dst.resize(needed, 0);

    #[cfg(target_os = "macos")]
    {
        if macos::vimage_scale_bgra(src, src_w, src_h, src_stride, dst_w, dst_h, dst) {
            return;
        }
    }

    scale_bgra_portable(src, src_w, src_h, src_stride, dst_w, dst_h, dst);
}

/// Encodes a BGRA8888 pixel buffer (arbitrary `stride >= w * 4`) to JPEG.
/// On macOS uses zero-copy `CGImage` + `ImageIO` (AppleJPEG hardware/NEON encoder).
pub(crate) fn encode_bgra_jpeg(
    bgra: &[u8],
    w: usize,
    h: usize,
    stride: usize,
    quality: u8,
) -> Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        if let Some(bytes) = macos::vt_encode_bgra_jpeg(bgra, w, h, stride, quality)
            .or_else(|| macos::imageio_encode_bgra(bgra, w, h, stride, Some(quality)))
        {
            return Ok(bytes);
        }
    }

    let rgb = bgra_to_rgb(bgra, w, h, stride);
    encode_rgb_jpeg(&rgb, w, h, quality)
}

/// Encodes a BGRA8888 pixel buffer (arbitrary `stride >= w * 4`) to lossless PNG.
/// On macOS uses zero-copy `CGImage` + `ImageIO` PNG encoder.
pub(crate) fn encode_bgra_png(bgra: &[u8], w: usize, h: usize, stride: usize) -> Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        if let Some(bytes) = macos::imageio_encode_bgra(bgra, w, h, stride, None) {
            return Ok(bytes);
        }
    }

    let rgb = bgra_to_rgb(bgra, w, h, stride);
    let mut out = Vec::with_capacity((w * h).max(32 * 1024));
    let enc = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    enc.write_image(&rgb, w as u32, h as u32, ColorType::Rgb8.into())?;
    Ok(out)
}

/// Encodes a tightly packed RGB8 buffer to JPEG.
/// On macOS uses `ImageIO` (AppleJPEG); falls back to pure Rust `JpegEncoder`.
pub(crate) fn encode_rgb_jpeg(rgb: &[u8], w: usize, h: usize, quality: u8) -> Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        if let Some(bytes) = macos::imageio_encode_rgb(rgb, w, h, quality) {
            return Ok(bytes);
        }
    }

    let mut out = Vec::with_capacity(64 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode(rgb, w as u32, h as u32, ColorType::Rgb8.into())?;
    Ok(out)
}

/// Encodes a scaled BGRA8888 frame reusing a thread-local scratch buffer to avoid multi-megabyte
/// heap allocation/zeroing on every encode.
pub(crate) fn encode_scaled_bgra(
    bgra: &[u8],
    src_w: usize,
    src_h: usize,
    stride: usize,
    dst_w: usize,
    dst_h: usize,
    jpeg_quality: Option<u8>,
) -> Result<Vec<u8>> {
    if dst_w == src_w && dst_h == src_h {
        return match jpeg_quality {
            Some(q) => encode_bgra_jpeg(bgra, src_w, src_h, stride, q),
            None => encode_bgra_png(bgra, src_w, src_h, stride),
        };
    }

    #[cfg(target_os = "macos")]
    {
        thread_local! {
            static SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        }
        SCRATCH.with(|cell| {
            let mut buf = cell.borrow_mut();
            scale_bgra_into(bgra, src_w, src_h, stride, dst_w, dst_h, &mut buf);
            let res = match jpeg_quality {
                Some(q) => encode_bgra_jpeg(&buf, dst_w, dst_h, dst_w * 4, q),
                None => encode_bgra_png(&buf, dst_w, dst_h, dst_w * 4),
            };
            // Cap persistent scratch memory (~24 MB max for 2880x2048) if a huge display was seen.
            if buf.capacity() > 28 * 1024 * 1024 {
                buf.clear();
                buf.shrink_to(16 * 1024 * 1024);
            }
            res
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut buf = Vec::new();
        scale_bgra_into(bgra, src_w, src_h, stride, dst_w, dst_h, &mut buf);
        match jpeg_quality {
            Some(q) => encode_bgra_jpeg(&buf, dst_w, dst_h, dst_w * 4, q),
            None => encode_bgra_png(&buf, dst_w, dst_h, dst_w * 4),
        }
    }
}

fn bgra_to_rgb(bgra: &[u8], w: usize, h: usize, stride: usize) -> Vec<u8> {
    let mut rgb = vec![0u8; w * h * 3];
    for y in 0..h {
        let src_row = &bgra[y * stride..y * stride + w * 4];
        let dst_row = &mut rgb[y * w * 3..(y + 1) * w * 3];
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
    rgb
}

/// Portable anti-aliased BGRA8888 resampler: uses exact box/area averaging when downscaling so
/// thin 1px UI lines and CJK strokes are never dropped even at >2x ratios, and centered bilinear
/// when ratio < 1.5x.
pub(crate) fn scale_bgra_portable(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    src_stride: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut [u8],
) {
    let scale_x = src_w as f64 / dst_w as f64;
    let scale_y = src_h as f64 / dst_h as f64;
    if scale_x >= 1.5 || scale_y >= 1.5 {
        // Exact integer-range box/area filter: every source pixel contributes cleanly.
        let x_spans: Vec<(usize, usize)> = (0..dst_w)
            .map(|dx| {
                let x0 = ((dx as f64 * scale_x).floor() as usize).min(src_w - 1);
                let x1 = (((dx + 1) as f64 * scale_x).ceil() as usize).clamp(x0 + 1, src_w);
                (x0, x1)
            })
            .collect();
        for dy in 0..dst_h {
            let y0 = ((dy as f64 * scale_y).floor() as usize).min(src_h - 1);
            let y1 = (((dy + 1) as f64 * scale_y).ceil() as usize).clamp(y0 + 1, src_h);
            let dst_row = &mut dst[dy * dst_w * 4..(dy + 1) * dst_w * 4];
            for (dx, &(x0, x1)) in x_spans.iter().enumerate() {
                let mut sb = 0u32;
                let mut sg = 0u32;
                let mut sr = 0u32;
                let count = ((y1 - y0) * (x1 - x0)) as u32;
                for sy in y0..y1 {
                    let row = &src[sy * src_stride..];
                    for sx in x0..x1 {
                        let p = sx * 4;
                        sb += row[p] as u32;
                        sg += row[p + 1] as u32;
                        sr += row[p + 2] as u32;
                    }
                }
                let half = count / 2;
                let o = dx * 4;
                dst_row[o] = ((sb + half) / count) as u8;
                dst_row[o + 1] = ((sg + half) / count) as u8;
                dst_row[o + 2] = ((sr + half) / count) as u8;
                dst_row[o + 3] = 255;
            }
        }
        return;
    }

    let max_sx = src_w - 1;
    let max_sy = src_h - 1;
    let x_lut: Vec<(usize, usize, u32)> = (0..dst_w)
        .map(|dx| {
            let fx = ((dx as f64 + 0.5) * scale_x - 0.5).clamp(0.0, max_sx as f64);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_sx);
            let wx = ((fx - x0 as f64) * 256.0).round() as u32;
            (x0 * 4, x1 * 4, wx)
        })
        .collect();
    for dy in 0..dst_h {
        let fy = ((dy as f64 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy as f64);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(max_sy);
        let wy = ((fy - y0 as f64) * 256.0).round() as u32;
        let inv_wy = 256 - wy;
        let row0 = &src[y0 * src_stride..y0 * src_stride + src_w * 4];
        let row1 = &src[y1 * src_stride..y1 * src_stride + src_w * 4];
        let dst_row = &mut dst[dy * dst_w * 4..(dy + 1) * dst_w * 4];
        for (dst_px, &(x0, x1, wx)) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(&x_lut) {
            let inv_wx = 256 - wx;
            let b0 = row0[x0] as u32 * inv_wx + row0[x1] as u32 * wx;
            let b1 = row1[x0] as u32 * inv_wx + row1[x1] as u32 * wx;
            let g0 = row0[x0 + 1] as u32 * inv_wx + row0[x1 + 1] as u32 * wx;
            let g1 = row1[x0 + 1] as u32 * inv_wx + row1[x1 + 1] as u32 * wx;
            let r0 = row0[x0 + 2] as u32 * inv_wx + row0[x1 + 2] as u32 * wx;
            let r1 = row1[x0 + 2] as u32 * inv_wx + row1[x1 + 2] as u32 * wx;
            dst_px[0] = ((b0 * inv_wy + b1 * wy + 32768) >> 16) as u8;
            dst_px[1] = ((g0 * inv_wy + g1 * wy + 32768) >> 16) as u8;
            dst_px[2] = ((r0 * inv_wy + r1 * wy + 32768) >> 16) as u8;
            dst_px[3] = 255;
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFMutableDataRef = *mut c_void;
    type CFDictionaryRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CGColorSpaceRef = *const c_void;
    type CGDataProviderRef = *const c_void;
    type CGImageRef = *const c_void;
    type CGImageDestinationRef = *mut c_void;
    type CVPixelBufferRef = *mut c_void;
    type VTCompressionSessionRef = *mut c_void;
    type CMSampleBufferRef = *const c_void;
    type CMBlockBufferRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    const K_CM_TIME_VALID: u32 = 1;
    const K_CM_TIME_INVALID: CMTime = CMTime {
        value: 0,
        timescale: 0,
        flags: 0,
        epoch: 0,
    };
    const K_CV_PIXEL_FORMAT_32BGRA: u32 = u32::from_be_bytes(*b"BGRA");
    const K_CM_VIDEO_CODEC_JPEG: u32 = u32::from_be_bytes(*b"jpeg");
    const K_CF_NUMBER_FLOAT32_TYPE: isize = 5;

    #[repr(C)]
    struct VImageBuffer {
        data: *mut c_void,
        height: usize,
        width: usize,
        row_bytes: usize,
    }

    const KV_IMAGE_HIGH_QUALITY_RESAMPLING: u32 = 32;
    const KV_IMAGE_NO_ERROR: isize = 0;

    // kCGBitmapByteOrder32Little (2 << 12 = 0x2000) | kCGImageAlphaNoneSkipFirst (6)
    const BITMAP_INFO_BGRA_NONE_SKIP_FIRST: u32 = (2 << 12) | 6;
    // kCGBitmapByteOrderDefault (0) | kCGImageAlphaNone (0)
    const BITMAP_INFO_RGB_NONE: u32 = 0;
    const K_CG_RENDERING_INTENT_DEFAULT: u32 = 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

    #[link(name = "Accelerate", kind = "framework")]
    extern "C" {
        fn vImageScale_ARGB8888(
            src: *const VImageBuffer,
            dest: *const VImageBuffer,
            temp_buffer: *mut c_void,
            flags: u32,
        ) -> isize;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVPixelBufferCreateWithBytes(
            allocator: CFAllocatorRef,
            width: usize,
            height: usize,
            pixel_format_type: u32,
            base_address: *mut c_void,
            bytes_per_row: usize,
            release_callback: Option<extern "C" fn(*mut c_void, *const c_void)>,
            release_ref_con: *mut c_void,
            pixel_buffer_attributes: CFDictionaryRef,
            pixel_buffer_out: *mut CVPixelBufferRef,
        ) -> i32;
        fn CVPixelBufferRelease(texture: CVPixelBufferRef);
    }

    #[link(name = "CoreMedia", kind = "framework")]
    extern "C" {
        fn CMSampleBufferGetDataBuffer(sbuf: CMSampleBufferRef) -> CMBlockBufferRef;
        fn CMBlockBufferGetDataLength(the_buffer: CMBlockBufferRef) -> usize;
        fn CMBlockBufferCopyDataBytes(
            the_source_buffer: CMBlockBufferRef,
            offset_to_data: usize,
            data_length: usize,
            destination: *mut c_void,
        ) -> i32;
    }

    type VTCompressionOutputCallback = extern "C" fn(
        output_callback_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: i32,
        info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    );

    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        static kVTCompressionPropertyKey_Quality: CFStringRef;
        fn VTCompressionSessionCreate(
            allocator: CFAllocatorRef,
            width: i32,
            height: i32,
            codec_type: u32,
            encoder_specification: CFDictionaryRef,
            source_image_buffer_attributes: CFDictionaryRef,
            compressed_data_allocator: CFAllocatorRef,
            output_callback: Option<VTCompressionOutputCallback>,
            output_callback_ref_con: *mut c_void,
            compression_session_out: *mut VTCompressionSessionRef,
        ) -> i32;
        fn VTSessionSetProperty(
            session: VTCompressionSessionRef,
            property_key: CFStringRef,
            property_value: CFTypeRef,
        ) -> i32;
        fn VTCompressionSessionPrepareToEncodeFrames(session: VTCompressionSessionRef) -> i32;
        fn VTCompressionSessionEncodeFrame(
            session: VTCompressionSessionRef,
            image_buffer: CVPixelBufferRef,
            presentation_time_stamp: CMTime,
            duration: CMTime,
            frame_properties: CFDictionaryRef,
            source_frame_ref_con: *mut c_void,
            info_flags_out: *mut u32,
        ) -> i32;
        fn VTCompressionSessionCompleteFrames(
            session: VTCompressionSessionRef,
            complete_until_pts: CMTime,
        ) -> i32;
        fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
    }

    extern "C" fn vt_jpeg_callback(
        _output_ref: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: i32,
        _info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    ) {
        if status != 0 || sample_buffer.is_null() || source_frame_ref_con.is_null() {
            return;
        }
        unsafe {
            let slot = &mut *(source_frame_ref_con as *mut Option<Vec<u8>>);
            let bb = CMSampleBufferGetDataBuffer(sample_buffer);
            if bb.is_null() {
                return;
            }
            let len = CMBlockBufferGetDataLength(bb);
            if len == 0 {
                return;
            }
            let mut out = vec![0u8; len];
            if CMBlockBufferCopyDataBytes(bb, 0, len, out.as_mut_ptr().cast()) == 0 {
                *slot = Some(out);
            }
        }
    }

    struct CachedVtJpeg {
        width: usize,
        height: usize,
        quality: u8,
        frame_idx: i64,
        session: VTCompressionSessionRef,
    }

    impl Drop for CachedVtJpeg {
        fn drop(&mut self) {
            if !self.session.is_null() {
                unsafe {
                    VTCompressionSessionInvalidate(self.session);
                    CFRelease(self.session as CFTypeRef);
                }
            }
        }
    }

    impl CachedVtJpeg {
        fn new(width: usize, height: usize, quality: u8) -> Option<Self> {
            unsafe {
                let mut session: VTCompressionSessionRef = null_mut();
                let st = VTCompressionSessionCreate(
                    null(),
                    width as i32,
                    height as i32,
                    K_CM_VIDEO_CODEC_JPEG,
                    null(),
                    null(),
                    null(),
                    Some(vt_jpeg_callback),
                    null_mut(),
                    &mut session,
                );
                if st != 0 || session.is_null() {
                    return None;
                }
                let q_f32 = (quality.clamp(1, 100) as f32) / 100.0;
                let q_num = OwnedCf(CFNumberCreate(
                    null(),
                    K_CF_NUMBER_FLOAT32_TYPE,
                    (&q_f32 as *const f32).cast(),
                ));
                if !q_num.0.is_null() {
                    let _ =
                        VTSessionSetProperty(session, kVTCompressionPropertyKey_Quality, q_num.0);
                }
                if VTCompressionSessionPrepareToEncodeFrames(session) != 0 {
                    VTCompressionSessionInvalidate(session);
                    CFRelease(session as CFTypeRef);
                    return None;
                }
                Some(Self {
                    width,
                    height,
                    quality,
                    frame_idx: 0,
                    session,
                })
            }
        }
    }

    /// Zero-copy Apple Silicon hardware Media Engine JPEG encoder via VideoToolbox.
    /// Uses a thread-local cached `VTCompressionSession` so repeated desktop encodes at the same
    /// resolution pay zero setup cost (~4.7 ms for 2560x1654 BGRA on M1 Max).
    pub(super) fn vt_encode_bgra_jpeg(
        bgra: &[u8],
        w: usize,
        h: usize,
        stride: usize,
        quality: u8,
    ) -> Option<Vec<u8>> {
        // VideoToolbox hardware JPEG requires reasonable dimensions (>= 64x64) and aligned stride.
        if w < 64
            || h < 64
            || w > 16384
            || h > 16384
            || stride < w * 4
            || bgra.len() < stride.saturating_mul(h)
        {
            return None;
        }
        thread_local! {
            static VT_CACHE: RefCell<Option<CachedVtJpeg>> = const { RefCell::new(None) };
        }
        VT_CACHE.with(|cell| {
            let mut guard = cell.borrow_mut();
            let matches = guard
                .as_ref()
                .is_some_and(|c| c.width == w && c.height == h && c.quality == quality);
            if !matches {
                *guard = CachedVtJpeg::new(w, h, quality);
            }
            let cached = guard.as_mut()?;
            unsafe {
                let mut pb: CVPixelBufferRef = null_mut();
                let st = CVPixelBufferCreateWithBytes(
                    null(),
                    w,
                    h,
                    K_CV_PIXEL_FORMAT_32BGRA,
                    bgra.as_ptr() as *mut c_void,
                    stride,
                    None,
                    null_mut(),
                    null(),
                    &mut pb,
                );
                if st != 0 || pb.is_null() {
                    return None;
                }
                let mut output: Option<Vec<u8>> = None;
                cached.frame_idx += 1;
                let pts = CMTime {
                    value: cached.frame_idx,
                    timescale: 30,
                    flags: K_CM_TIME_VALID,
                    epoch: 0,
                };
                let enc_st = VTCompressionSessionEncodeFrame(
                    cached.session,
                    pb,
                    pts,
                    K_CM_TIME_INVALID,
                    null(),
                    (&mut output as *mut Option<Vec<u8>>).cast(),
                    null_mut(),
                );
                let comp_st = if enc_st == 0 {
                    VTCompressionSessionCompleteFrames(cached.session, K_CM_TIME_INVALID)
                } else {
                    enc_st
                };
                CVPixelBufferRelease(pb);
                if comp_st != 0 {
                    // Reset session on unexpected hardware error so next call recovers cleanly.
                    *guard = None;
                    return None;
                }
                output
            }
        })
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFDataCreateMutable(allocator: CFAllocatorRef, capacity: isize) -> CFMutableDataRef;
        fn CFDataGetLength(the_data: CFDataRef) -> isize;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: bool,
        ) -> CFStringRef;
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
        fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const c_void,
            size: usize,
            release_data: Option<extern "C" fn(*mut c_void, *const c_void, usize)>,
        ) -> CGDataProviderRef;
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: CGColorSpaceRef,
            bitmap_info: u32,
            provider: CGDataProviderRef,
            decode: *const f64,
            should_interpolate: bool,
            intent: u32,
        ) -> CGImageRef;
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageDestinationLossyCompressionQuality: CFStringRef;
        fn CGImageDestinationCreateWithData(
            data: CFMutableDataRef,
            uti: CFStringRef,
            count: usize,
            options: CFDictionaryRef,
        ) -> CGImageDestinationRef;
        fn CGImageDestinationAddImage(
            idst: CGImageDestinationRef,
            image: CGImageRef,
            properties: CFDictionaryRef,
        );
        fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> bool;
    }

    struct OwnedCf(CFTypeRef);
    impl Drop for OwnedCf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct SendPtr(CFTypeRef);
    unsafe impl Send for SendPtr {}
    unsafe impl Sync for SendPtr {}

    fn srgb_colorspace() -> CGColorSpaceRef {
        static CS: OnceLock<SendPtr> = OnceLock::new();
        CS.get_or_init(|| unsafe { SendPtr(CGColorSpaceCreateDeviceRGB()) })
            .0
    }

    fn uti_jpeg() -> CFStringRef {
        static UTI: OnceLock<SendPtr> = OnceLock::new();
        UTI.get_or_init(|| unsafe {
            let s = b"public.jpeg";
            SendPtr(CFStringCreateWithBytes(
                null(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                false,
            ))
        })
        .0
    }

    fn uti_png() -> CFStringRef {
        static UTI: OnceLock<SendPtr> = OnceLock::new();
        UTI.get_or_init(|| unsafe {
            let s = b"public.png";
            SendPtr(CFStringCreateWithBytes(
                null(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                false,
            ))
        })
        .0
    }

    pub(super) fn vimage_scale_bgra(
        src: &[u8],
        src_w: usize,
        src_h: usize,
        src_stride: usize,
        dst_w: usize,
        dst_h: usize,
        dst: &mut [u8],
    ) -> bool {
        if src_w == 0
            || src_h == 0
            || dst_w == 0
            || dst_h == 0
            || src_stride < src_w * 4
            || src.len() < src_stride.saturating_mul(src_h)
            || dst.len() < dst_w.saturating_mul(dst_h).saturating_mul(4)
        {
            return false;
        }
        let src_buf = VImageBuffer {
            data: src.as_ptr() as *mut c_void,
            height: src_h,
            width: src_w,
            row_bytes: src_stride,
        };
        let dst_buf = VImageBuffer {
            data: dst.as_mut_ptr() as *mut c_void,
            height: dst_h,
            width: dst_w,
            row_bytes: dst_w * 4,
        };
        let err = unsafe {
            vImageScale_ARGB8888(
                &src_buf,
                &dst_buf,
                null_mut(),
                KV_IMAGE_HIGH_QUALITY_RESAMPLING,
            )
        };
        err == KV_IMAGE_NO_ERROR
    }

    pub(super) fn imageio_encode_bgra(
        bgra: &[u8],
        w: usize,
        h: usize,
        stride: usize,
        jpeg_quality: Option<u8>,
    ) -> Option<Vec<u8>> {
        if w == 0 || h == 0 || stride < w * 4 || bgra.len() < stride.saturating_mul(h) {
            return None;
        }
        imageio_encode_raw(
            bgra.as_ptr(),
            stride * h,
            w,
            h,
            32,
            stride,
            BITMAP_INFO_BGRA_NONE_SKIP_FIRST,
            jpeg_quality,
        )
    }

    pub(super) fn imageio_encode_rgb(
        rgb: &[u8],
        w: usize,
        h: usize,
        quality: u8,
    ) -> Option<Vec<u8>> {
        let stride = w.checked_mul(3)?;
        let len = stride.checked_mul(h)?;
        if w == 0 || h == 0 || rgb.len() < len {
            return None;
        }
        imageio_encode_raw(
            rgb.as_ptr(),
            len,
            w,
            h,
            24,
            stride,
            BITMAP_INFO_RGB_NONE,
            Some(quality),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn imageio_encode_raw(
        ptr: *const u8,
        byte_len: usize,
        w: usize,
        h: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        bitmap_info: u32,
        jpeg_quality: Option<u8>,
    ) -> Option<Vec<u8>> {
        unsafe {
            let cs = srgb_colorspace();
            if cs.is_null() {
                return None;
            }
            // Borrow `ptr` strictly for the synchronous lifetime of CGImageDestinationFinalize.
            let provider = OwnedCf(CGDataProviderCreateWithData(
                null_mut(),
                ptr as *const c_void,
                byte_len,
                None,
            ));
            if provider.0.is_null() {
                return None;
            }
            let cg_img = OwnedCf(CGImageCreate(
                w,
                h,
                8,
                bits_per_pixel,
                bytes_per_row,
                cs,
                bitmap_info,
                provider.0,
                null(),
                false,
                K_CG_RENDERING_INTENT_DEFAULT,
            ));
            if cg_img.0.is_null() {
                return None;
            }
            let out_data = OwnedCf(CFDataCreateMutable(null(), 0) as CFTypeRef);
            if out_data.0.is_null() {
                return None;
            }
            let uti = if jpeg_quality.is_some() {
                uti_jpeg()
            } else {
                uti_png()
            };
            if uti.is_null() {
                return None;
            }
            let dest = OwnedCf(CGImageDestinationCreateWithData(
                out_data.0 as CFMutableDataRef,
                uti,
                1,
                null(),
            ) as CFTypeRef);
            if dest.0.is_null() {
                return None;
            }
            let (_q_num, props) = if let Some(q) = jpeg_quality {
                let q_f64 = (q.clamp(1, 100) as f64) / 100.0;
                let num = OwnedCf(CFNumberCreate(
                    null(),
                    K_CF_NUMBER_FLOAT64_TYPE,
                    (&q_f64 as *const f64).cast(),
                ));
                if num.0.is_null() {
                    return None;
                }
                let keys = [kCGImageDestinationLossyCompressionQuality];
                let vals = [num.0];
                let dict = OwnedCf(CFDictionaryCreate(
                    null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                    std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
                ));
                (Some(num), Some(dict))
            } else {
                (None, None)
            };
            CGImageDestinationAddImage(
                dest.0 as CGImageDestinationRef,
                cg_img.0,
                props.as_ref().map_or(null(), |d| d.0),
            );
            if !CGImageDestinationFinalize(dest.0 as CGImageDestinationRef) {
                return None;
            }
            let len = CFDataGetLength(out_data.0);
            if len <= 0 {
                return None;
            }
            let src_ptr = CFDataGetBytePtr(out_data.0);
            if src_ptr.is_null() {
                return None;
            }
            Some(std::slice::from_raw_parts(src_ptr, len as usize).to_vec())
        }
    }
}
