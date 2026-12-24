//! Fourier transforms and the features the network was trained on.

use std::f64::consts::PI;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use super::network::DF_BINS;
use crate::frame::{ModelError, HOP, MODEL_RATE};

const WINDOW: usize = 2 * HOP;
pub(super) const BINS: usize = HOP + 1;
pub(super) const BANDS: usize = 32;
const MIN_BAND_BINS: i32 = 2;
/// Smoothing for a one second time constant, rounded as in training.
const ALPHA: f32 = 0.99;

pub(super) struct Spectrum {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    previous: [f32; HOP],
    overlap: [f32; HOP],
    time: Vec<f32>,
}

impl Spectrum {
    pub(super) fn new() -> Self {
        let mut planner = RealFftPlanner::new();
        // Vorbis window.
        let window = (0..WINDOW).map(|n| {
            let s = (0.5 * PI * (n as f64 + 0.5) / HOP as f64).sin();
            (0.5 * PI * s * s).sin() as f32
        });
        Self {
            forward: planner.plan_fft_forward(WINDOW),
            inverse: planner.plan_fft_inverse(WINDOW),
            window: window.collect(),
            previous: [0.0; HOP],
            overlap: [0.0; HOP],
            time: vec![0.0; WINDOW],
        }
    }

    pub(super) fn analyse(
        &mut self,
        input: &[f32; HOP],
        out: &mut [Complex32],
    ) -> Result<(), ModelError> {
        let samples = self.previous.iter().chain(input);
        for ((t, x), w) in self.time.iter_mut().zip(samples).zip(&self.window) {
            *t = x * w;
        }
        self.previous = *input;
        self.forward.process(&mut self.time, out)?;
        out.iter_mut().for_each(|bin| *bin /= WINDOW as f32);
        Ok(())
    }

    pub(super) fn synthesise(
        &mut self,
        spectrum: &mut [Complex32],
        out: &mut [f32; HOP],
    ) -> Result<(), ModelError> {
        // A real signal has no phase here, and the transform insists on it.
        spectrum[0].im = 0.0;
        spectrum[BINS - 1].im = 0.0;
        self.inverse.process(spectrum, &mut self.time)?;
        self.time
            .iter_mut()
            .zip(&self.window)
            .for_each(|(t, w)| *t *= w);
        let (now, next) = self.time.split_at(HOP);
        for ((y, a), b) in out.iter_mut().zip(now).zip(&self.overlap) {
            *y = a + b;
        }
        self.overlap.copy_from_slice(next);
        Ok(())
    }
}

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
