//! The audio work around the network: analysis, filtering and synthesis.
//! Ported from nnnoiseless, see `LICENSE-RNNOISE`.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use super::bands::{correlate, interpolate, Tables, BINS, WINDOW};
use super::pitch::{PitchFinder, HISTORY};
use crate::backend::{BANDS, FEATURES};
use crate::hop::HOP;

/// Hops of band shapes kept to judge how much the sound varies.
const SHAPES: usize = 8;
/// Bands whose change over time is a feature.
const DELTAS: usize = 6;
const SILENCE: f32 = 0.04;
/// Filter memory below this is dropped, before it turns into slow subnormal
/// numbers. It lies more than 200 dB below one 16-bit step.
const TINY: f32 = 1.0e-12;

/// A window of audio as a spectrum, with its energy per band.
struct Spectrum {
    bins: [Complex32; BINS],
    energy: [f32; BANDS],
}

impl Spectrum {
    const EMPTY: Self = Self {
        bins: [Complex32 { re: 0.0, im: 0.0 }; BINS],
        energy: [0.0; BANDS],
    };

    fn scale(&mut self, gains: &[f32; BINS]) {
        for (bin, gain) in self.bins.iter_mut().zip(gains) {
            *bin *= gain;
        }
    }
}

/// Audio history and working memory. Samples are in the 16-bit range.
pub(super) struct Analysis {
    tables: Tables,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    window: [f32; WINDOW],

    history: [f32; HISTORY],
    high_pass: [f32; 2],
    overlap: [f32; HOP],
    shapes: [[f32; BANDS]; SHAPES],
    next_shape: usize,
    pitch: PitchFinder,

    signal: Spectrum,
    /// The signal one pitch period earlier.
    lagged: Spectrum,
    /// How well the two match, per band.
    likeness: [f32; BANDS],
}

impl Analysis {
    pub(super) fn new() -> Self {
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(WINDOW);
        let inverse = planner.plan_fft_inverse(WINDOW);
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            tables: Tables::new(),
            forward,
            inverse,
            scratch: vec![Complex32::default(); scratch],
            window: [0.0; WINDOW],
            history: [0.0; HISTORY],
            high_pass: [0.0; 2],
            overlap: [0.0; HOP],
            shapes: [[0.0; BANDS]; SHAPES],
            next_shape: 0,
            pitch: PitchFinder::new(),
            signal: Spectrum::EMPTY,
            lagged: Spectrum::EMPTY,
            likeness: [0.0; BANDS],
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.fill(0.0);
        self.high_pass = [0.0; 2];
        self.overlap.fill(0.0);
        self.shapes = [[0.0; BANDS]; SHAPES];
        self.next_shape = 0;
        self.pitch.reset();
    }

    /// Adds a hop to the history and removes rumble from it.
    pub(super) fn push(&mut self, hop: impl Iterator<Item = f32>) {
        const A: [f64; 2] = [-1.99599_f32 as f64, 0.99600_f32 as f64];
        const B: [f64; 2] = [-2.0, 1.0];
        self.history.copy_within(HOP.., 0);
        let [mut first, mut second] = self.high_pass;
        for (slot, x) in self.history[HISTORY - HOP..].iter_mut().zip(hop) {
            let x = f64::from(x);
            let y = x + f64::from(first);
            first = (f64::from(second) + (B[0] * x - A[0] * y)) as f32;
            second = (B[1] * x - A[1] * y) as f32;
            *slot = y as f32;
        }
        self.high_pass = [first, second].map(|m| if m.abs() < TINY { 0.0 } else { m });
    }

    /// The hop that [`Analysis::synthesise`] returns, before any cleaning.
    pub(super) fn uncleaned(&self) -> &[f32] {
        &self.history[HISTORY - 2 * HOP..HISTORY - HOP]
    }

    /// Describes the newest window to the network. `None` means silence.
    pub(super) fn analyse(&mut self) -> Option<[f32; FEATURES]> {
        self.transform(0);
        let period = self.pitch.find(&self.history);
        self.transform(period);
        self.likeness = correlate(&self.signal.bins, &self.lagged.bins);
        let energies = self.signal.energy.iter().zip(&self.lagged.energy);
        for (value, (now, then)) in self.likeness.iter_mut().zip(energies) {
            *value /= (0.001 + now * then).sqrt();
        }
        if self.signal.energy.iter().sum::<f32>() < SILENCE {
            return None;
        }

        let mut shape = self.tables.dct(&loudness(&self.signal.energy));
        shape[0] -= 12.0;
        shape[1] -= 4.0;
        let at = |age: usize| (self.next_shape + SHAPES - age) % SHAPES;
        let (one_ago, two_ago) = (self.shapes[at(1)], self.shapes[at(2)]);
        self.shapes[self.next_shape] = shape;
        self.next_shape = (self.next_shape + 1) % SHAPES;

        let mut features = [0.0; FEATURES];
        features[..BANDS].copy_from_slice(&shape);
        let voiced = self.tables.dct(&self.likeness);
        for i in 0..DELTAS {
            let (a, b, c) = (shape[i], one_ago[i], two_ago[i]);
            features[i] = a + b + c;
            features[BANDS + i] = a - c;
            features[BANDS + DELTAS + i] = a - 2.0 * b + c;
            features[BANDS + 2 * DELTAS + i] = voiced[i];
        }
        features[BANDS + 2 * DELTAS] -= 1.3;
        features[BANDS + 2 * DELTAS + 1] -= 0.9;
        features[BANDS + 3 * DELTAS] = 0.01 * (period as f32 - 300.0);
        features[BANDS + 3 * DELTAS + 1] = self.variability() - 2.1;
        Some(features)
    }

    /// Transforms the newest window, or the one `lag` frames earlier.
    fn transform(&mut self, lag: usize) {
        let start = HISTORY - WINDOW - lag;
        let audio = &self.history[start..start + WINDOW];
        for ((slot, x), w) in self.window.iter_mut().zip(audio).zip(&self.tables.window) {
            *slot = x * w;
        }
        let spectrum = if lag == 0 {
            &mut self.signal
        } else {
            &mut self.lagged
        };
        let done = self.forward.process_with_scratch(
            &mut self.window,
            &mut spectrum.bins,
            &mut self.scratch,
        );
        // Fails only for wrong buffer lengths, and these never change.
        debug_assert!(done.is_ok());
        let norm = self.tables.norm;
        spectrum.bins.iter_mut().for_each(|bin| *bin *= norm);
        spectrum.energy = correlate(&spectrum.bins, &spectrum.bins);
    }

    /// Average distance from each recent band shape to its nearest neighbour.
    fn variability(&self) -> f32 {
        let mut total = 0.0;
        for (i, a) in self.shapes.iter().enumerate() {
            let mut nearest = 1.0e15_f32;
            for (j, b) in self.shapes.iter().enumerate() {
                if i != j {
                    let mut distance = 0.0;
                    for (a, b) in a.iter().zip(b) {
                        distance += (a - b) * (a - b);
                    }
                    nearest = nearest.min(distance);
                }
            }
            total += nearest;
        }
        total / SHAPES as f32
    }

    /// Fills the gaps between the harmonics of a noisy voice with the voice one
    /// pitch period earlier.
    pub(super) fn strengthen_pitch(&mut self, gains: &[f32; BANDS]) {
        let mix: [f32; BANDS] = std::array::from_fn(|i| {
            let (likeness, gain) = (self.likeness[i], gains[i]);
            let amount = if likeness > gain {
                1.0
            } else {
                let (l, g) = (likeness * likeness, gain * gain);
                l * (1.0 - g) / (0.001 + g * (1.0 - l))
            };
            let level = self.signal.energy[i] / (1.0e-8 + self.lagged.energy[i]);
            amount.clamp(0.0, 1.0).sqrt() * level.sqrt()
        });
        let bins = self.signal.bins.iter_mut().zip(&self.lagged.bins);
        for ((x, p), mix) in bins.zip(interpolate(&mix)) {
            *x += p * mix;
        }
        // The added voice must not make any band louder.
        let louder = correlate(&self.signal.bins, &self.signal.bins);
        let level = std::array::from_fn(|i| (self.signal.energy[i] / (1.0e-8 + louder[i])).sqrt());
        self.signal.scale(&interpolate(&level));
    }

    pub(super) fn apply(&mut self, gains: &[f32; BANDS]) {
        self.signal.scale(&interpolate(gains));
    }

    /// Turns the spectrum back into audio, one hop behind the input.
    pub(super) fn synthesise(&mut self) -> [f32; HOP] {
        // These two are always real. The inverse transform insists on it.
        self.signal.bins[0].im = 0.0;
        self.signal.bins[BINS - 1].im = 0.0;
        let done = self.inverse.process_with_scratch(
            &mut self.signal.bins,
            &mut self.window,
            &mut self.scratch,
        );
        debug_assert!(done.is_ok());
        for (x, w) in self.window.iter_mut().zip(&self.tables.window) {
            *x = *x / 2.0 * w;
        }
        let (now, later) = self.window.split_at(HOP);
        let out = std::array::from_fn(|i| now[i] + self.overlap[i]);
        self.overlap.copy_from_slice(later);
        out
    }
}

/// Band energies on a log scale, with very quiet bands lifted so that they do
/// not dominate the shape.
fn loudness(energy: &[f32; BANDS]) -> [f32; BANDS] {
    let mut loudest = -2.0_f32;
    let mut follow = -2.0_f32;
    energy.map(|e| {
        let level = (1.0e-2 + e).log10().max(loudest - 7.0).max(follow - 1.5);
        loudest = loudest.max(level);
        follow = (follow - 1.5).max(level);
        level
    })
}
