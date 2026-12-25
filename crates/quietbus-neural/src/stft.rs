//! The overlapping Fourier transform that every spectral model here uses.

use std::f64::consts::PI;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::frame::{ModelError, HOP};

pub(crate) const WINDOW: usize = 2 * HOP;
pub(crate) const BINS: usize = HOP + 1;

/// One hop of audio in and out of a spectrum. Analysis followed by synthesis
/// gives the input back one hop later, times [`WINDOW`].
pub(crate) struct Spectrum {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    previous: [f32; HOP],
    overlap: [f32; HOP],
    time: Vec<f32>,
}

impl Spectrum {
    pub(crate) fn new() -> Self {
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

    pub(crate) fn analyse(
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
        Ok(())
    }

    pub(crate) fn synthesise(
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
