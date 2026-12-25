//! Neural noise removal for the mic path.
//!
//! Every model runs on a worker thread. The audio thread only copies samples to
//! and from lock-free queues, and reports a late result instead of waiting.
//!
//! To add a model, implement [`FrameModel`] in one file and list it in [`build`]
//! and [`latency_frames`].

mod deepfilter;
mod denoiser;
mod dpdfnet;
mod frame;
mod resample;
mod rnnoise;
mod silence;
mod stft;
mod worker;

use std::any::Any;
use std::fmt;

use quietbus_core::denoise::{ComputeTarget, NeuralModel};

pub use deepfilter::DeepFilterNet3;
pub use denoiser::NeuralDenoiser;
pub use dpdfnet::DpdfNet;
pub use frame::{FrameModel, ModelError, ModelLoader, HOP, MODEL_RATE};
pub use rnnoise::RnNoise;
pub use worker::WorkerHealth;

/// Set-up that a worker thread has to undo before it ends, in its `Drop`.
pub type WorkerGuard = Box<dyn Any>;

/// Prepares a worker thread, from that thread.
pub type WorkerHook = Box<dyn FnOnce() -> WorkerGuard + Send>;

/// How to run a model.
pub struct NeuralOptions {
    /// Rate of the audio device. 44.1 and 48 kHz are tested.
    pub sample_rate: u32,
    /// Largest block the device delivers at once. It is part of the delay:
    /// larger blocks than this make the model miss its deadline.
    pub max_block: usize,
    /// Time the worker gets for one 10 ms frame, on top of `max_block`. Longer
    /// is safer on a busy machine and adds the same amount of delay.
    pub deadline_ms: f32,
    /// Where to run the model. No model has an accelerated version yet, so every
    /// target runs on the CPU. Show [`NeuralDenoiser::compute`] to the user, not
    /// this wish.
    pub compute: ComputeTarget,
    /// Runs first on the worker thread, so that a backend can raise its priority
    /// or join the device's audio workgroup. The guard it returns is dropped on
    /// the same thread, after the model, however the thread ends. Leave the
    /// workgroup there: ending a thread that is still in one is undefined
    /// behaviour.
    pub on_worker_start: Option<WorkerHook>,
}

impl Default for NeuralOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            max_block: 128,
            deadline_ms: 5.0,
            compute: ComputeTarget::Auto,
            on_worker_start: None,
        }
    }
}

/// Why a model could not be started.
#[derive(Debug)]
#[non_exhaustive]
pub enum NeuralError {
    /// This build does not contain the model.
    Unsupported(NeuralModel),
    /// The rate, block size or deadline is out of range.
    BadOptions,
    /// The model itself failed to load.
    Load(ModelError),
    /// The system refused to start a thread.
    Thread(std::io::Error),
}

impl fmt::Display for NeuralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(model) => write!(f, "{model:?} is not available in this build"),
            Self::BadOptions => f.write_str("unsupported sample rate, block size or deadline"),
            Self::Load(error) => write!(f, "the noise model did not load: {error}"),
            Self::Thread(error) => write!(f, "no thread for the noise model: {error}"),
        }
    }
}

impl std::error::Error for NeuralError {}

/// Delay that [`build`] will add with these options, in device frames, without
/// loading the model. `None` when this build does not contain the model or the
/// options are out of range.
#[must_use]
pub fn latency_frames(model: NeuralModel, options: &NeuralOptions) -> Option<usize> {
    let delay_hops = match model {
        NeuralModel::RnNoise => RnNoise::DELAY_HOPS,
        NeuralModel::DeepFilterNet3 => DeepFilterNet3::DELAY_HOPS,
        _ => return None,
    };
    denoiser::latency(delay_hops, options)
}

/// Loads a model and starts its worker. Slow: never call it on an audio thread.
///
/// DPDFNet-2 and DPDFNet-8 are [`NeuralError::Unsupported`]: they miss too many
/// deadlines. To measure [`DpdfNet`], pass it to [`NeuralDenoiser::new`].
///
/// # Errors
/// Returns an error when the model is not available or cannot start.
pub fn build(model: NeuralModel, options: NeuralOptions) -> Result<NeuralDenoiser, NeuralError> {
    let target = options.compute;
    let load: ModelLoader = match model {
        NeuralModel::RnNoise => Box::new(|| Ok(Box::new(RnNoise::new()))),
        NeuralModel::DeepFilterNet3 => Box::new(move || Ok(Box::new(DeepFilterNet3::new(target)?))),
        other => return Err(NeuralError::Unsupported(other)),
    };
    NeuralDenoiser::new(load, options)
}
