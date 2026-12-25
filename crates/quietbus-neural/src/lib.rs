//! Neural noise removal.
//!
//! A model splits into audio work, which always runs on the CPU, and a network,
//! which runs behind [`RnnBackend`] on the CPU or on an accelerator.

mod backend;
mod frame;
mod hop;
mod rnnoise;
mod rnnoise_denoiser;
mod select;
mod status;
mod weights;
mod worker;

pub use backend::{
    Activation, BackendError, DenseWeights, GruWeights, RnnBackend, RnnOutput, RnnWeights, BANDS,
    FEATURES,
};
pub use frame::{InlineDenoiser, SAMPLE_RATE};
pub use hop::{HopModel, HOP};
pub use rnnoise::{CpuBackend, RNNoise, BAD_OUTPUT};
pub use rnnoise_denoiser::{rnnoise_denoiser, BackendResult, RnnAccelerator};
pub use select::{select_denoiser, ModelConstructors, ModelResult, SelectError, SelectedDenoiser};
pub use status::{ActiveCompute, DenoiserStatus, Fallback};
pub use weights::rnnoise_weights;
pub use worker::{WorkerDenoiser, WorkerError, WorkerStart};
