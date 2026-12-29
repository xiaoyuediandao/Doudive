use doudive_audio::{encode_wav_16k_mono, AudioPipeline};
use std::hint::black_box;
use std::time::Instant;

fn bench<F: FnMut()>(name: &str, iters: u32, mut f: F) {
    for _ in 0..5 {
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
    let pcm_f32: Vec<f32> = (0..320)
        .map(|i| ((i as f32 * 0.17).sin() * 0.15) + ((i as f32 * 0.03).cos() * 0.04))
        .collect();
    let pcm_i16: Vec<i16> = (0..48_000)
        .map(|i| (((i as f32 * 0.08).sin()) * 20000.0) as i16)
        .collect();

    let pipe = AudioPipeline::new();
    pipe.set_listening(true);

    println!("=== doudive-audio release microbenchmarks ===");
    bench("push_f32_samples (320 samples / 20ms)", 50_000, || {
        black_box(pipe.push_f32_samples(&pcm_f32));
    });
    bench("encode_wav_16k_mono (3s / 48k samples)", 20_000, || {
        let w = encode_wav_16k_mono(black_box(&pcm_i16));
        black_box(w);
    });
}
