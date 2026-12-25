//! Neural noise removal.
//!
//! A model splits into audio work, which always runs on the CPU, and a network,
//! which runs behind [`RnnBackend`] on the CPU or on an accelerator.

mod backend;
mod hop;
mod select;
mod status;
mod worker;

pub use backend::{
    Activation, BackendError, DenseWeights, GruWeights, RnnBackend, RnnOutput, RnnWeights, BANDS,
    FEATURES,
};
pub use hop::{HopModel, HOP};
pub use select::{select_denoiser, ModelConstructors, ModelResult, SelectError, SelectedDenoiser};
pub use status::{ActiveCompute, DenoiserStatus, Fallback};
pub use worker::{WorkerDenoiser, WorkerError};
