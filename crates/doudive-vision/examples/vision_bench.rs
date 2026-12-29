use doudive_vision::{
    compute_luma_signature_bgra, encode_frame_crop_jpeg, encode_frame_jpeg,
    encode_ruled_roi_crop_jpeg, find_open_space_with_motion, luma_change_metrics, luma_diff_ratio,
    watch_content_change, DisplayGeometry, RawFrame, SIG_H, SIG_W,
};
use std::hint::black_box;
use std::time::Instant;

fn make_frame(w: u32, h: u32) -> RawFrame {
    let stride = w * 4;
    let mut bgra = vec![0u8; (stride * h) as usize];
    // Synthetic dense UI pattern: fine text-like horizontal/vertical lines + gradients
    for y in 0..h as usize {
        let row = y * stride as usize;
        for x in 0..w as usize {
            let p = row + x * 4;
            let checker = ((x / 3 + y / 5) & 1) as u8;
            bgra[p] = ((x * 7 + y * 3) & 0xFF) as u8;
            bgra[p + 1] = ((x * 5 + y * 11) & 0xFF) as u8 ^ (checker * 90);
            bgra[p + 2] = ((x * 13 + y * 2) & 0xFF) as u8;
            bgra[p + 3] = 255;
        }
    }
    RawFrame::from_bgra(
        1,
        w,
        h,
        stride,
        DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1728.0,
            logical_height: 1117.0,
            scale_factor: 2.0,
        },
        bgra,
    )
}

fn bench<F: FnMut()>(name: &str, iters: u32, mut f: F) {
    // Warmup
    for _ in 0..3 {
        f();
    }
    let t0 = Instant::now();
    for _ in 0..iters {
        f();
    }
    let total = t0.elapsed();
    let per_us = total.as_secs_f64() * 1e6 / iters as f64;
    println!("{name:42} {per_us:10.2} us/iter ({iters} iters)");
}

fn main() {
    let f1920 = make_frame(1920, 1240);
    let f2880 = make_frame(2880, 1862);
    let f3456 = make_frame(3456, 2234);

    let mut sig_b = f2880.luma_sig.clone();
    // Mutate ~12% of pixels across several tiles so fast-equal skip doesn't hide real work
    for y in 12..88 {
        for x in 10..150 {
            if (x + y) % 5 == 0 {
                sig_b[y * SIG_W + x] = sig_b[y * SIG_W + x].wrapping_add(45);
            }
        }
    }
    let mut motion = vec![0u8; SIG_W * SIG_H];
    for y in 20..80 {
        for x in 30..130 {
            motion[y * SIG_W + x] = 80;
        }
    }

    println!("=== doudive-vision release microbenchmarks ===");
    bench("luma_sig_bgra 1920x1240", 2000, || {
        black_box(compute_luma_signature_bgra(
            &f1920.bgra,
            f1920.width as usize,
            f1920.height as usize,
            f1920.bytes_per_row as usize,
        ));
    });
    bench("luma_sig_bgra 2880x1862", 2000, || {
        black_box(compute_luma_signature_bgra(
            &f2880.bgra,
            f2880.width as usize,
            f2880.height as usize,
            f2880.bytes_per_row as usize,
        ));
    });
    bench("luma_sig_bgra 3456x2234", 2000, || {
        black_box(compute_luma_signature_bgra(
            &f3456.bgra,
            f3456.width as usize,
            f3456.height as usize,
            f3456.bytes_per_row as usize,
        ));
    });
    bench("luma_diff_ratio (12% changed)", 20000, || {
        black_box(luma_diff_ratio(&f2880.luma_sig, &sig_b));
    });
    bench("luma_change_metrics (12% changed)", 20000, || {
        black_box(luma_change_metrics(&f2880.luma_sig, &sig_b));
    });
    bench("watch_content_change (12% changed)", 20000, || {
        black_box(watch_content_change(&f2880.luma_sig, &sig_b));
    });
    bench("find_open_space_with_motion", 2000, || {
        black_box(find_open_space_with_motion(
            &f2880.luma_sig,
            Some(&motion),
            260.0,
            160.0,
            None,
            &[[100.0, 200.0, 300.0, 320.0]],
        ));
    });
    bench("encode_frame_jpeg 1920->1600 q82", 25, || {
        let j = encode_frame_jpeg(&f1920, 1600, 82).unwrap();
        black_box(j.len());
    });
    bench("encode_frame_jpeg 2880->2560 q88", 15, || {
        let j = encode_frame_jpeg(&f2880, 2560, 88).unwrap();
        black_box(j.len());
    });
    bench("encode_frame_jpeg 3456->2560 q88", 15, || {
        let j = encode_frame_jpeg(&f3456, 2560, 88).unwrap();
        black_box(j.len());
    });
    bench("encode_frame_crop_jpeg 2880 ROI", 25, || {
        let j = encode_frame_crop_jpeg(&f2880, 250.0, 200.0, 650.0, 600.0, 90).unwrap();
        black_box(j.len());
    });
    bench("encode_ruled_roi_crop_jpeg 2880", 25, || {
        let j =
            encode_ruled_roi_crop_jpeg(&f2880, 250.0, 200.0, 650.0, 600.0, 960, 1280, 89).unwrap();
        black_box(j.len());
    });
    // Also benchmark realistic macOS desktop UI frame at native 2560x1654 (zero-scale path!)
    let mut ui_bgra = vec![242u8; 2560 * 1654 * 4];
    for y in 0..1654usize {
        for x in 0..2560usize {
            let p = (y * 2560 + x) * 4;
            if y < 52 {
                ui_bgra[p] = 36;
                ui_bgra[p + 1] = 36;
                ui_bgra[p + 2] = 40;
            } else if x < 360 {
                ui_bgra[p] = 232;
                ui_bgra[p + 1] = 235;
                ui_bgra[p + 2] = 240;
            } else if (y % 28 < 2) && (x % 16 < 10) {
                ui_bgra[p] = 30;
                ui_bgra[p + 1] = 34;
                ui_bgra[p + 2] = 42;
            }
            ui_bgra[p + 3] = 255;
        }
    }
    let ui2560 = RawFrame::from_bgra(2, 2560, 1654, 2560 * 4, f2880.geometry, ui_bgra);
    bench("encode_frame_jpeg UI 2560->2560 q88", 30, || {
        let j = encode_frame_jpeg(&ui2560, 2560, 88).unwrap();
        black_box(j.len());
    });
}
