//! Neural noise removal.
//!
//! A model splits into audio work, which always runs on the CPU, and a network,
//! which runs behind [`RnnBackend`] on the CPU or on an accelerator.

mod backend;

pub use backend::{
    Activation, BackendError, DenseWeights, GruWeights, RnnBackend, RnnOutput, RnnWeights, BANDS,
    FEATURES,
};
