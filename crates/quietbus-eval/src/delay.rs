//! Finds the real delay from the audio alone.

use realfft::num_complex::Complex;
use realfft::RealFftPlanner;

use crate::spectrum::hann;

const SEGMENT_SECONDS: f32 = 0.65;
/// The peak must stand this far above the rest to count as an echo of the input.
const CLEAR_PEAK: f32 = 10.0;

/// Delay of `output` behind `input` in frames, up to about 0.3 seconds.
///
/// Estimates the impulse response that best explains `output` and returns its
/// highest point. Tone changes and moving gains blur that point but do not move
/// it, unlike a plain correlation. `None` means the two are not clearly related.
#[must_use]
pub fn measure_delay(input: &[f32], output: &[f32], sample_rate: u32) -> Option<usize> {
    let size = ((sample_rate as f32 * SEGMENT_SECONDS) as usize).next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(size);
    let inverse = planner.plan_fft_inverse(size);
    let window = hann(size);
    let mut cross = vec![Complex::new(0.0_f32, 0.0); size / 2 + 1];
    let mut power = vec![0.0_f32; size / 2 + 1];
    let (mut time, mut x) = (forward.make_input_vec(), forward.make_output_vec());
    let mut y = forward.make_output_vec();

    let len = input.len().min(output.len());
    for start in (0..(len + 1).saturating_sub(size)).step_by(size / 2) {
        for (audio, spectrum) in [(input, &mut x), (output, &mut y)] {
            for ((t, s), w) in time.iter_mut().zip(&audio[start..]).zip(&window) {
                *t = s * w;
            }
            forward.process(&mut time, spectrum).ok()?;
        }
        for (((c, p), x), y) in cross.iter_mut().zip(&mut power).zip(&x).zip(&y) {
            *c += y * x.conj();
            *p += x.norm_sqr();
        }
    }
    let floor = power.iter().sum::<f32>() / power.len() as f32 * 1.0e-6;
    if floor <= 0.0 {
        return None;
    }
    for (c, p) in cross.iter_mut().zip(&power) {
        *c /= p + floor;
    }
    // The inverse transform needs purely real ends.
    cross[0].im = 0.0;
    cross[size / 2].im = 0.0;
    let mut response = inverse.make_output_vec();
    inverse.process(&mut cross, &mut response).ok()?;

    let rms = (response.iter().map(|h| h * h).sum::<f32>() / size as f32).sqrt();
    let (delay, peak) = response[..size / 2]
        .iter()
        .map(|h| h.abs())
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    (peak > 0.0 && peak > rms * CLEAR_PEAK).then_some(delay)
}
