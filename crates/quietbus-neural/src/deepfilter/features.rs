//! The features the network was trained on.

use realfft::num_complex::Complex32;

use super::network::DF_BINS;
use crate::frame::MODEL_RATE;
use crate::stft::{BINS, WINDOW};

pub(super) const BANDS: usize = 32;
const MIN_BAND_BINS: i32 = 2;
/// Smoothing for a one second time constant, rounded as in training.
const ALPHA: f32 = 0.99;

/// Network input, with the running averages used to level it.
pub(super) struct Features {
    widths: [usize; BANDS],
    band_mean: [f32; BANDS],
    bin_mean: [f32; DF_BINS],
    pub(super) bands: [f32; BANDS],
    /// All real parts, then all imaginary parts.
    pub(super) low_bins: [f32; 2 * DF_BINS],
}

impl Features {
    pub(super) fn new() -> Self {
        let ramp = |n: usize, len: usize, from: f32, to: f32| {
            from + n as f32 * ((to - from) / (len - 1) as f32)
        };
        Self {
            widths: band_widths(),
            band_mean: std::array::from_fn(|n| ramp(n, BANDS, -60.0, -90.0)),
            bin_mean: std::array::from_fn(|n| ramp(n, DF_BINS, 0.001, 0.0001)),
            bands: [0.0; BANDS],
            low_bins: [0.0; 2 * DF_BINS],
        }
    }

    pub(super) fn update(&mut self, spectrum: &[Complex32]) {
        let mut start = 0;
        for ((band, mean), width) in self
            .bands
            .iter_mut()
            .zip(&mut self.band_mean)
            .zip(self.widths)
        {
            let bins = &spectrum[start..start + width];
            let power = bins.iter().map(Complex32::norm_sqr).sum::<f32>() / width as f32;
            let level = (power + 1.0e-10).log10() * 10.0;
            *mean = level * (1.0 - ALPHA) + *mean * ALPHA;
            *band = (level - *mean) / 40.0;
            start += width;
        }
        let (re, im) = self.low_bins.split_at_mut(DF_BINS);
        for (n, mean) in self.bin_mean.iter_mut().enumerate() {
            let bin = spectrum[n];
            *mean = bin.norm() * (1.0 - ALPHA) + *mean * ALPHA;
            let scale = mean.sqrt().recip();
            (re[n], im[n]) = (bin.re * scale, bin.im * scale);
        }
    }

    pub(super) fn apply_gains(&self, gains: &[f32; BANDS], spectrum: &mut [Complex32]) {
        let mut rest = spectrum;
        for (gain, width) in gains.iter().zip(self.widths) {
            let (band, after) = rest.split_at_mut(width);
            band.iter_mut().for_each(|bin| *bin *= *gain);
            rest = after;
        }
    }
}

/// Bins per band, evenly spaced on the ERB hearing scale.
fn band_widths() -> [usize; BANDS] {
    const Q: f32 = 9.265;
    let top = Q * ((MODEL_RATE / 2) as f32 / (24.7 * Q)).ln_1p();
    let bin_hz = MODEL_RATE as f32 / WINDOW as f32;
    let (mut previous, mut borrowed) = (0, 0);
    let mut widths = std::array::from_fn(|n| {
        let erb = (n + 1) as f32 * (top / BANDS as f32);
        let edge = (24.7 * Q * ((erb / Q).exp() - 1.0) / bin_hz).round() as i32;
        let wanted = edge - previous - borrowed;
        previous = edge;
        borrowed = (MIN_BAND_BINS - wanted).max(0);
        wanted.max(MIN_BAND_BINS) as usize
    });
    let others: usize = widths[..BANDS - 1].iter().sum();
    widths[BANDS - 1] = BINS - others;
    widths
}
