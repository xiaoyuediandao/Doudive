//! A changing background can keep the energy envelope raised after an
//! utterance. Look for repeated structure within quiet 20 ms packets.
//! Only a bit history and a short decay survive the call. The original
//! samples still go to both cloud streams and the local review buffer.
use super::{QUIET_ONSET, SAMPLE_RATE};

const PACKET: usize = SAMPLE_RATE as usize / 50;
const HALF: usize = PACKET / 2;

#[derive(Default)]
pub(super) struct Room {
    recent: u8,
    remaining: u8,
}

impl Room {
    pub(super) fn background(&mut self, rms: f32, samples: &[f32]) -> bool {
        // Only the realtime input clock guarantees fixed-size packets.
        if samples.len() != PACKET {
            *self = Self::default();
            return false;
        }
        let strong = rms > 0.04;
        let periodic = rms >= QUIET_ONSET / 2. && repeats(samples, rms);
        self.recent = (self.recent << 1) | u8::from(periodic);
        self.remaining = self.remaining.saturating_sub(1);
        if strong || (self.recent & 0b1111).count_ones() >= 2 {
            // Bridge consonants between vowels. Two packets give only
            // brief support, sustained evidence buys up to 100 ms.
            let frames = if self.recent.count_ones() >= 3 { 6 } else { 4 };
            self.remaining = self.remaining.max(frames);
        }
        self.remaining == 0
    }
}

#[inline]
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len().min(b.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let mut acc0 = vdupq_n_f32(0.0);
        let mut acc1 = vdupq_n_f32(0.0);
        let pa = a.as_ptr();
        let pb = b.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            acc0 = vfmaq_f32(acc0, vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
            acc1 = vfmaq_f32(acc1, vld1q_f32(pa.add(i + 4)), vld1q_f32(pb.add(i + 4)));
            i += 8;
        }
        let mut sum = vaddvq_f32(vaddq_f32(acc0, acc1));
        while i < len {
            sum += *pa.add(i) * *pb.add(i);
            i += 1;
        }
        sum
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        a[..len].iter().zip(&b[..len]).map(|(x, y)| x * y).sum()
    }
}

fn repeats(samples: &[f32], rms: f32) -> bool {
    // Pairwise averaging at 8 kHz. The common scale cancels below.
    let mut wave = [0f32; HALF];
    for (pair, x) in samples.as_chunks::<2>().0.iter().zip(&mut wave) {
        *x = pair[0] + pair[1];
    }
    // Suppress predictable low frequencies before measuring recurrence.
    // A quiet motor hum can otherwise look periodic even between words.
    let adjacent = dot_f32(&wave[..HALF - 1], &wave[1..]);
    let power = dot_f32(&wave, &wave);
    let slope = (adjacent / power.max(1e-12)).clamp(0., 0.96);
    for i in (1..HALF).rev() {
        wave[i] -= wave[i - 1] * slope;
    }
    wave[0] = wave[1];
    if slope > 0.92 && rms < 0.025 {
        for i in (2..HALF).rev() {
            wave[i] -= wave[i - 1] * 0.6;
        }
        wave[0] = wave[2];
        wave[1] = wave[2];
    }
    let power = dot_f32(&wave, &wave);
    if power <= 1e-10 {
        return false;
    }
    // Require clearer evidence when the packet is quiet or bass-heavy.
    let threshold = if slope > 0.90 {
        (1.0 - 24. * rms).clamp(0.30, 0.55)
    } else {
        (0.70 - 15. * rms).clamp(0.30, 0.48)
    };
    let thresh_sq = threshold * threshold;
    // Normalized autocorrelation over about 76–444 Hz. Maintain both
    // overlapping energies incrementally and penalize short overlaps.
    let (mut left, mut right) = (power, power);
    for lag in 1..=105 {
        let overlap = HALF - lag;
        left -= wave[overlap] * wave[overlap];
        right -= wave[lag - 1] * wave[lag - 1];
        if lag < 18 || left <= 0. || right <= 0. {
            continue;
        }
        let dot = dot_f32(&wave[..overlap], &wave[lag..]);
        let penalty = ((HALF / 2) as f32 / overlap as f32).max(1.);
        if dot > 0. && dot * dot > thresh_sq * left * right * penalty {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioPipeline, VadEvent};

    #[test]
    fn low_modulated_hum_and_random_energy_must_not_start_billable_turns() {
        for hz in [0., 50., 80., 110.] {
            let pipe = AudioPipeline::realtime();
            let mut noise = 101_u32;
            let mut phase = 0.0_f32;
            for frame in 0..500 {
                let mut signal = [0.0; PACKET];
                let level = if frame % 3 == 0 { 0.016 } else { 0.005 };
                for sample in &mut signal {
                    noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                    let random = noise as f32 / u32::MAX as f32 * 2. - 1.;
                    phase += hz * std::f32::consts::TAU / SAMPLE_RATE as f32;
                    *sample = level
                        * if hz == 0. {
                            1.732 * random
                        } else {
                            1.32 * phase.sin() + 0.42 * random
                        };
                }
                assert!(
                    pipe.push_f32_samples(&signal).is_none(),
                    "{hz} Hz at {frame}"
                );
            }
            assert!(!pipe.is_in_speech());
        }
    }

    #[test]
    fn support_bridges_a_consonant_but_cannot_leak_across_sessions() {
        let mut room = Room::default();
        let vowel: [f32; PACKET] = std::array::from_fn(|i| {
            let t = i as f32 * 0.079;
            0.012 * t.sin() + 0.004 * (3. * t).sin()
        });
        assert!(room.background(0.009, &vowel));
        assert!(!room.background(0.009, &vowel));
        assert!(!room.background(0.009, &[0.; PACKET]));
        assert!(!room.background(0.009, &[0.; PACKET / 2]));
        assert!(room.background(0.009, &vowel));
        let pipe = AudioPipeline::realtime();
        for _ in 0..3 {
            pipe.push_f32_samples(&vowel);
        }
        pipe.set_listening(false);
        pipe.set_listening(true);
        assert!(pipe.push_f32_samples(&[0.0; PACKET]).is_none());
        let inner = pipe.inner.lock();
        assert_eq!(inner.room.recent, 0);
        assert_eq!(inner.room.remaining, 0);
    }

    #[test]
    fn a_soft_correction_after_quiet_keeps_its_original_leading_samples() {
        let pipe = AudioPipeline::realtime();
        for _ in 0..60 {
            assert!(pipe.push_f32_samples(&[0.; PACKET]).is_none());
        }
        let mut expected = Vec::new();
        let mut opened = false;
        for (i, rms) in [
            0.004, 0.012, 0.026, 0.025, 0.027, 0.029, 0.028, 0.026, 0.025, 0.028, 0.027, 0.012,
            0.005, 0.004, 0.024, 0.025, 0.018, 0.016, 0.024, 0.009, 0.006,
        ]
        .into_iter()
        .enumerate()
        {
            let block: [f32; PACKET] = std::array::from_fn(|j| {
                rms * std::f32::consts::SQRT_2 * (((i * PACKET + j) as f32) * 0.079).sin()
            });
            expected.extend(block.iter().map(|v| (v * 32767.) as i16));
            match pipe.push_f32_samples(&block) {
                Some(VadEvent::SpeechStarted) => {
                    assert!(!opened);
                    opened = true;
                }
                None => {}
                _ => panic!("cut a short correction"),
            }
        }
        assert!(opened);
        for _ in 0..85 {
            if let Some(VadEvent::SpeechEnded { pcm16, .. }) = pipe.push_f32_samples(&[0.; PACKET])
            {
                assert!(pcm16.windows(expected.len()).any(|w| w == expected));
                return;
            }
        }
        panic!("did not finish the correction");
    }
}
