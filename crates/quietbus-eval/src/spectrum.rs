//! Short-time band levels, weighted by how well people hear each band.

use realfft::RealFftPlanner;

const FRAME_SECONDS: f32 = 0.021;
const LOWEST_HZ: f32 = 40.0;
const HIGHEST_HZ: f32 = 20_000.0;
const THIRD_OCTAVE: f32 = 1.259_921;

/// Band power (mean square) for every short frame.
pub(crate) struct Spectrogram {
    /// One row per frame, one value per band.
    pub(crate) frames: Vec<Vec<f64>>,
    /// A-weighting of each band, as a power factor.
    pub(crate) hearing: Vec<f64>,
}

impl Spectrogram {
    pub(crate) fn new(audio: &[f32], sample_rate: u32) -> Self {
        let rate = sample_rate as f32;
        let size = ((rate * FRAME_SECONDS) as usize)
            .next_power_of_two()
            .max(64);
        let hop = size / 2;
        let bin_hz = rate / size as f32;
        let bands = band_edges(rate, bin_hz, size / 2);
        let hearing = bands
            .windows(2)
            .map(|edge| a_weight(f64::from((edge[0] * edge[1]) as f32).sqrt() * f64::from(bin_hz)))
            .collect();

        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(size);
        let window = hann(size);
        let window_power: f64 = window.iter().map(|w| f64::from(*w).powi(2)).sum();
        // Each bin also stands for its mirror image.
        let scale = 2.0 / (window_power * size as f64);
        let mut spectrum = fft.make_output_vec();
        let mut time = fft.make_input_vec();
        let mut frames = Vec::new();
        for start in (0..(audio.len() + 1).saturating_sub(size)).step_by(hop) {
            for ((t, x), w) in time.iter_mut().zip(&audio[start..]).zip(&window) {
                *t = x * w;
            }
            // Only fails for wrong buffer lengths, and these come from the plan.
            if fft.process(&mut time, &mut spectrum).is_err() {
                break;
            }
            let row = bands
                .windows(2)
                .map(|edge| {
                    let bins = &spectrum[edge[0]..edge[1]];
                    scale * bins.iter().map(|b| f64::from(b.norm_sqr())).sum::<f64>()
                })
                .collect();
            frames.push(row);
        }
        Self { frames, hearing }
    }

    /// Weighted level of each frame.
    pub(crate) fn loudness(&self) -> Vec<f64> {
        self.frames
            .iter()
            .map(|row| row.iter().zip(&self.hearing).map(|(p, w)| p * w).sum())
            .collect()
    }
}

/// First bin of each band, then the end of the last. At least two bins each.
fn band_edges(rate: f32, bin_hz: f32, last_bin: usize) -> Vec<usize> {
    let top = HIGHEST_HZ.min(rate / 2.0);
    let mut edges = vec![((LOWEST_HZ / bin_hz).round() as usize).max(1)];
    let mut hz = LOWEST_HZ;
    while hz < top {
        hz *= THIRD_OCTAVE;
        let bin = ((hz.min(top) / bin_hz).round() as usize).min(last_bin);
        if edges.last().is_some_and(|last| bin >= last + 2) {
            edges.push(bin);
        }
    }
    edges
}

pub(crate) fn hann(size: usize) -> Vec<f32> {
    (0..size)
        .map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / size as f32).cos())
        .collect()
}

/// The standard A curve (IEC 61672) as a power factor, 1.0 at 1 kHz.
fn a_weight(hz: f64) -> f64 {
    let f = hz * hz;
    let curve = 12_194.0_f64.powi(2) * f * f
        / ((f + 20.6_f64.powi(2))
            * ((f + 107.7_f64.powi(2)) * (f + 737.9_f64.powi(2))).sqrt()
            * (f + 12_194.0_f64.powi(2)));
    (curve * 1.258_9).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sine_has_its_textbook_power() {
        let sine: Vec<f32> = (0..48_000)
            .map(|n| 0.5 * (std::f32::consts::TAU * 1_000.0 * n as f32 / 48_000.0).sin())
            .collect();
        let spectrogram = Spectrogram::new(&sine, 48_000);
        let total: f64 = spectrogram.frames[10].iter().sum();
        assert!((total - 0.125).abs() < 0.001, "{total}");
    }

    #[test]
    fn hearing_curve_matches_the_standard() {
        // Published A-weighting values.
        for (hz, db) in [(100.0, -19.1), (1_000.0, 0.0), (4_000.0, 1.0)] {
            let ours = 10.0 * a_weight(hz).log10();
            assert!((ours - db).abs() < 0.1, "{hz} Hz: {ours} dB");
        }
    }
}
