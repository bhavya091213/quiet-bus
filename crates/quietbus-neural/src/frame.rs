//! What a model has to provide.

use quietbus_core::denoise::ComputeTarget;

/// Frames a model handles at a time: 10 ms.
pub const HOP: usize = 480;

/// Every model here works at 48 kHz.
pub const MODEL_RATE: u32 = 48_000;

/// Why a model failed to load or run.
pub type ModelError = Box<dyn std::error::Error + Send + Sync>;

/// Creates a model on the worker thread.
pub type ModelLoader = Box<dyn FnOnce() -> Result<Box<dyn FrameModel>, ModelError> + Send>;

/// A noise removal model that works on 10 ms of 48 kHz mono audio at a time.
///
/// It is created on the worker thread and stays there, so it may allocate and
/// need not be `Send`.
pub trait FrameModel {
    /// Cleans one hop. The output is `delay_hops` behind the input.
    ///
    /// # Errors
    /// The worker resets the model after an error and carries on.
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError>;

    /// How far the output is behind the input.
    fn delay_hops(&self) -> usize;

    /// Forgets all past audio.
    ///
    /// # Errors
    /// Returns an error when the model cannot start again.
    fn reset(&mut self) -> Result<(), ModelError>;

    /// Where the model really runs, which may differ from what was asked.
    fn compute(&self) -> ComputeTarget {
        ComputeTarget::Cpu
    }
}
