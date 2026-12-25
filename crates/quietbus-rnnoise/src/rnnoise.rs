//! RNNoise: the smallest neural model.
//!
//! Ported from nnnoiseless, see `LICENSE-RNNOISE`. The network runs behind
//! [`RnnBackend`], so an accelerator can take over that step alone.

mod bands;
mod features;
mod network;
mod pitch;
#[cfg(test)]
mod tests;

pub use network::CpuBackend;

use quietbus_dsp::sanitise;

use crate::backend::{BackendError, RnnBackend, RnnOutput, BANDS, FEATURES};
use crate::hop::{HopModel, HOP};
use features::Analysis;

/// The error code for a backend that returned a value that is not a number.
pub const BAD_OUTPUT: i32 = i32::MIN;

/// The network was trained on 16-bit samples.
const FULL_SCALE: f32 = 32_768.0;
/// The most a band's gain may fall in one hop. Keeps word endings audible.
const RELEASE: f32 = 0.6;

/// RNNoise at 48 kHz, with its network on any backend.
pub struct RNNoise<B> {
    analysis: Analysis,
    backend: B,
    amount: f32,
    /// Gains of the last hop, also used when a hop gets none of its own.
    gains: [f32; BANDS],
    voice_activity: f32,
}

impl<B: RnnBackend> RNNoise<B> {
    /// Builds the model. `amount` is how much of its result to use, from 0.0 to
    /// 1.0. NaN counts as 1.0. The rest is the input without its rumble (below
    /// about 20 Hz), at the same delay.
    #[must_use]
    pub fn new(backend: B, amount: f32) -> Self {
        Self {
            analysis: Analysis::new(),
            backend,
            amount: if amount.is_nan() {
                1.0
            } else {
                amount.clamp(0.0, 1.0)
            },
            gains: [0.0; BANDS],
            voice_activity: 0.0,
        }
    }

    /// How likely the last hop held a voice, from 0.0 to 1.0.
    #[must_use]
    pub fn voice_activity(&self) -> f32 {
        self.voice_activity
    }

    fn listen(&mut self, input: &[f32; HOP]) -> Option<[f32; FEATURES]> {
        self.analysis
            .push(input.iter().map(|x| sanitise(*x) * FULL_SCALE));
        self.analysis.analyse()
    }

    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        let result = self.backend.infer(features).and_then(checked);
        if result.is_err() {
            // Its memory is unknown now.
            self.backend.reset();
        }
        result
    }
}

impl<B: RnnBackend> HopModel for RNNoise<B> {
    fn process_hop(
        &mut self,
        input: &[f32; HOP],
        output: &mut [f32; HOP],
    ) -> Result<(), BackendError> {
        let mut result = Ok(());
        self.voice_activity = 0.0;
        // Silence passes unchanged and leaves the network's memory alone.
        if let Some(features) = self.listen(input) {
            match self.infer(&features) {
                Ok(found) => {
                    self.voice_activity = found.voice_activity;
                    self.analysis.strengthen_pitch(&found.gains);
                    for (gain, new) in self.gains.iter_mut().zip(found.gains) {
                        *gain = new.max(RELEASE * *gain);
                    }
                }
                Err(error) => result = Err(error),
            }
            self.analysis.apply(&self.gains);
        }
        let clean = self.analysis.synthesise();
        let pairs = clean.iter().zip(self.analysis.uncleaned());
        for (out, (clean, raw)) in output.iter_mut().zip(pairs) {
            *out = (clean * self.amount + raw * (1.0 - self.amount)) / FULL_SCALE;
        }
        result
    }

    fn skip_hop(&mut self, input: &[f32; HOP]) {
        if self.listen(input).is_some() {
            self.analysis.apply(&self.gains);
        }
        // The next hop overlaps with this one, so it still has to be built.
        let _unheard = self.analysis.synthesise();
    }

    fn delay_frames(&self) -> usize {
        // Each window covers two hops, and the older one is ready to play.
        HOP
    }

    fn reset(&mut self) {
        self.analysis.reset();
        self.backend.reset();
        self.gains = [0.0; BANDS];
        self.voice_activity = 0.0;
    }
}

fn checked(output: RnnOutput) -> Result<RnnOutput, BackendError> {
    if !output.voice_activity.is_finite() || output.gains.iter().any(|g| !g.is_finite()) {
        return Err(BackendError { code: BAD_OUTPUT });
    }
    Ok(RnnOutput {
        gains: output.gains.map(|g| g.clamp(0.0, 1.0)),
        voice_activity: output.voice_activity.clamp(0.0, 1.0),
    })
}
