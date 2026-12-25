//! RNNoise with everything wired up, for callers that only have settings.

use std::error::Error;

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};

use crate::backend::{BackendError, RnnBackend, RnnOutput, FEATURES};
use crate::frame::InlineDenoiser;
use crate::rnnoise::{CpuBackend, RNNoise};
use crate::select::{
    select_denoiser, ModelConstructors, ModelResult, SelectError, SelectedDenoiser,
};
use crate::worker::WorkerStart;

/// What a backend's constructor returns.
pub type BackendResult = Result<Box<dyn RnnBackend>, Box<dyn Error + Send + Sync>>;

/// How to run RNNoise's network on an accelerator.
#[derive(Clone, Copy)]
pub struct RnnAccelerator<'a> {
    /// Builds the backend. Called only when the settings ask for an accelerator.
    pub build: &'a dyn Fn() -> BackendResult,
    /// Prepares the thread that calls the backend, if it needs that.
    pub worker_start: Option<&'a WorkerStart>,
}

struct Boxed(Box<dyn RnnBackend>);

impl RnnBackend for Boxed {
    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        self.0.infer(features)
    }
    fn reset(&mut self) {
        self.0.reset();
    }
}

/// Builds the denoiser that `settings` ask for, at their model amount. `None`
/// means no neural model. An amount outside 0.0 to 1.0 is moved to the nearest
/// limit.
///
/// Pass `None` for `accelerator` when this build has no support for one. The
/// rules of [`select_denoiser`] apply.
///
/// # Errors
/// Fails when the model does not exist yet or the amount is not finite.
pub fn rnnoise_denoiser(
    settings: &DenoiseSettings,
    accelerator: Option<RnnAccelerator<'_>>,
) -> Result<Option<SelectedDenoiser>, SelectError> {
    let amount = settings.model_amount;
    if settings.model == NeuralModel::RnNoise && !amount.is_finite() {
        return Err(SelectError::BadAmount(amount));
    }
    // `RNNoise::new` clamps the amount.
    let cpu = || -> ModelResult { Ok(Box::new(RNNoise::new(CpuBackend::new(), amount))) };
    let build = accelerator.map(|accelerator| {
        move || -> ModelResult {
            let backend = Boxed((accelerator.build)()?);
            Ok(Box::new(RNNoise::new(backend, amount)))
        }
    });
    select_denoiser(
        settings,
        ModelConstructors {
            cpu: &cpu,
            inline: &|model| Box::new(InlineDenoiser::new(model)),
            accelerator: build
                .as_ref()
                .map(|build| build as &dyn Fn() -> ModelResult),
            worker_start: accelerator.and_then(|accelerator| accelerator.worker_start),
        },
    )
}
