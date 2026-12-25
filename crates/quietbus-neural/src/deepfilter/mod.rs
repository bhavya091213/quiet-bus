//! DeepFilterNet3: spectral gains for the whole band, then a short filter per
//! bin for the lowest 4.8 kHz.
//!
//! Ported from libDF (MIT or Apache-2.0); see `THIRD_PARTY.md`.

mod features;
mod network;

use quietbus_core::denoise::ComputeTarget;
use realfft::num_complex::Complex32;

use crate::frame::{FrameModel, ModelError, HOP};
use crate::stft::{Spectrum, BINS, WINDOW};
use features::Features;
use network::{Network, Prediction, TractNetwork, DF_BINS, DF_ORDER};

/// Frames the network hears before it answers for one.
const LOOKAHEAD: usize = 2;
/// Mean power below which a hop counts as silence, about -70 dBFS.
const SILENCE: f32 = 1.0e-7;
const SILENT_HOPS: usize = 5;

/// Much cleaner than RNNoise, with about twice the delay.
pub struct DeepFilterNet3 {
    network: Box<dyn Network>,
    spectrum: Spectrum,
    features: Features,
    prediction: Prediction,
    /// Noisy spectra, oldest first.
    history: [Vec<Complex32>; DF_ORDER],
    clean: Vec<Complex32>,
    silent_hops: usize,
}

impl DeepFilterNet3 {
    /// Loads the built-in weights. Only the CPU exists so far, so every target
    /// runs there; [`FrameModel::compute`] says so.
    ///
    /// # Errors
    /// Returns an error when the runtime rejects the network.
    pub fn new(_target: ComputeTarget) -> Result<Self, ModelError> {
        // An accelerator is another `Network`, chosen here from the target.
        Ok(Self {
            network: Box::new(TractNetwork::new()?),
            spectrum: Spectrum::new(),
            features: Features::new(),
            prediction: Prediction::default(),
            history: std::array::from_fn(|_| vec![Complex32::default(); BINS]),
            clean: vec![Complex32::default(); BINS],
            silent_hops: 0,
        })
    }

    /// Runs every stage on every frame that is not silent, instead of only what
    /// the frame needs. This is the most the model can cost; use it to measure.
    #[must_use]
    pub fn with_every_stage(mut self) -> Self {
        self.network.run_every_stage();
        self
    }

    fn apply_prediction(&mut self) {
        let target = &self.history[DF_ORDER - 1 - LOOKAHEAD];
        self.clean.copy_from_slice(target);
        if let Some(gains) = &self.prediction.gains {
            self.features.apply_gains(gains, &mut self.clean);
        }
        if let Some(taps) = &self.prediction.filter {
            for (bin, taps) in taps.chunks_exact(DF_ORDER).enumerate().take(DF_BINS) {
                let frames = self.history.iter().zip(taps);
                self.clean[bin] = frames.map(|(frame, tap)| frame[bin] * tap).sum();
            }
        }
    }
}

impl FrameModel for DeepFilterNet3 {
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError> {
        let power = input.iter().map(|s| s * s).sum::<f32>() / HOP as f32;
        self.silent_hops = if power < SILENCE {
            self.silent_hops + 1
        } else {
            0
        };
        self.history.rotate_left(1);
        let newest = &mut self.history[DF_ORDER - 1];
        self.spectrum.analyse(input, newest)?;
        newest.iter_mut().for_each(|bin| *bin /= WINDOW as f32);
        if self.silent_hops > SILENT_HOPS {
            self.clean.fill(Complex32::default());
        } else {
            self.features.update(newest);
            self.network.run(&self.features, &mut self.prediction)?;
            self.apply_prediction();
        }
        self.spectrum.synthesise(&mut self.clean, output)
    }

    fn delay_hops(&self) -> usize {
        LOOKAHEAD + 1
    }

    fn reset(&mut self) -> Result<(), ModelError> {
        self.network.reset()?;
        self.spectrum = Spectrum::new();
        self.features = Features::new();
        self.history
            .iter_mut()
            .for_each(|h| h.fill(Complex32::default()));
        self.silent_hops = 0;
        Ok(())
    }

    fn compute(&self) -> ComputeTarget {
        self.network.compute()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// libDF's default thresholds drop the filter on loud, clean speech, which the
    /// lowest 4.8 kHz depend on.
    #[test]
    fn never_uses_the_gains_without_the_filter() {
        let mut model = DeepFilterNet3::new(ComputeTarget::Cpu).unwrap();
        let mut used = 0;
        for hop in 0..300 {
            let input = std::array::from_fn(|n| syllable((hop * HOP + n) as f32 / 48_000.0));
            model.process(&input, &mut [0.0; HOP]).unwrap();
            if let Some(gains) = &model.prediction.gains {
                let silenced = gains.iter().all(|gain| *gain == 0.0);
                assert!(silenced || model.prediction.filter.is_some(), "hop {hop}");
                used += usize::from(!silenced);
            }
        }
        assert!(used > 100, "only {used} hops had gains");
    }

    fn syllable(t: f32) -> f32 {
        let phase = std::f32::consts::TAU * 120.0 * t - 6.0 * (t * 4.0).cos();
        let buzz: f32 = (1..20).map(|h| (phase * h as f32).sin() / h as f32).sum();
        buzz * 0.15 * (t * 9.0).sin().max(0.0)
    }
}
