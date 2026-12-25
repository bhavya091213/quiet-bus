//! RNNoise's 22 frequency bands. Ported from nnnoiseless, see `LICENSE-RNNOISE`.

use realfft::num_complex::Complex32;

use crate::backend::BANDS;
use crate::hop::HOP;

/// Frames in one analysis window: this hop and the one before it.
pub(super) const WINDOW: usize = 2 * HOP;
/// Frequency bins of one window.
pub(super) const BINS: usize = HOP + 1;

/// First frequency bin of each band. Bins past the last one (20 kHz) get no gain.
const EDGES: [usize; BANDS] = [
    0, 4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 112, 136, 160, 192, 240, 312, 400,
];

/// Energy shared by two spectra, per band.
pub(super) fn correlate(x: &[Complex32; BINS], p: &[Complex32; BINS]) -> [f32; BANDS] {
    let mut out = [0.0; BANDS];
    for (band, edge) in EDGES.windows(2).enumerate() {
        let size = (edge[1] - edge[0]) as f32;
        for (j, bin) in (edge[0]..edge[1]).enumerate() {
            let share = j as f32 / size;
            let energy = x[bin].re * p[bin].re + x[bin].im * p[bin].im;
            out[band] += (1.0 - share) * energy;
            out[band + 1] += share * energy;
        }
    }
    out[0] *= 2.0;
    out[BANDS - 1] *= 2.0;
    out
}

/// Spreads one gain per band over the frequency bins.
pub(super) fn interpolate(gains: &[f32; BANDS]) -> [f32; BINS] {
    let mut out = [0.0; BINS];
    for (band, edge) in EDGES.windows(2).enumerate() {
        let size = (edge[1] - edge[0]) as f32;
        for (j, value) in out[edge[0]..edge[1]].iter_mut().enumerate() {
            let share = j as f32 / size;
            *value = (1.0 - share) * gains[band] + share * gains[band + 1];
        }
    }
    out
}

/// Constants worked out once, before audio starts.
pub(super) struct Tables {
    pub(super) window: [f32; WINDOW],
    /// Undoes the gain of the forward transform.
    pub(super) norm: f32,
    cosines: [[f32; BANDS]; BANDS],
}

impl Tables {
    pub(super) fn new() -> Self {
        use std::f64::consts::PI;
        let rise = |i: usize| {
            let sin = (0.5 * PI * (i as f64 + 0.5) / HOP as f64).sin();
            (0.5 * PI * sin * sin).sin() as f32
        };
        let window: [f32; WINDOW] = std::array::from_fn(|i| rise(i.min(WINDOW - 1 - i)));
        let cosines = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                let value = ((i as f64 + 0.5) * j as f64 * PI / BANDS as f64).cos() as f32;
                if j == 0 {
                    value * 0.5_f32.sqrt()
                } else {
                    value
                }
            })
        });
        Self {
            norm: 1.0 / window.iter().map(|w| w * w).sum::<f32>(),
            window,
            cosines,
        }
    }

    /// Discrete cosine transform over the bands.
    pub(super) fn dct(&self, bands: &[f32; BANDS]) -> [f32; BANDS] {
        let scale = (2.0 / BANDS as f64).sqrt();
        std::array::from_fn(|i| {
            let mut sum = 0.0;
            for (value, row) in bands.iter().zip(&self.cosines) {
                sum += value * row[i];
            }
            (f64::from(sum) * scale) as f32
        })
    }
}
