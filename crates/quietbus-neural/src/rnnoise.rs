//! RNNoise, through the pure Rust port in the `nnnoiseless` crate.
//!
//! Its FFT helper sets itself up on first use, so it too belongs on the worker.

use nnnoiseless::DenoiseState;

use crate::frame::{FrameModel, ModelError, HOP};

/// The port expects samples in the range of 16-bit integers.
const SCALE: f32 = 32_768.0;

/// The cheapest model.
pub struct RnNoise {
    state: Box<DenoiseState<'static>>,
}

impl RnNoise {
    pub(crate) const DELAY_HOPS: usize = 1;

    /// Loads the built-in weights.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
        }
    }
}

impl Default for RnNoise {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameModel for RnNoise {
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError> {
        self.state.process_frame(output, &input.map(|s| s * SCALE));
        output.iter_mut().for_each(|s| *s /= SCALE);
        Ok(())
    }

    fn delay_hops(&self) -> usize {
        Self::DELAY_HOPS
    }

    fn reset(&mut self) -> Result<(), ModelError> {
        *self = Self::new();
        Ok(())
    }
}
