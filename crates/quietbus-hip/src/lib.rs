//! Runs small recurrent networks on an AMD GPU.
//!
//! It uses only the HIP runtime and compiler that AMD's display driver puts in
//! `System32`; no SDK is needed. Without them, or off Windows, [`detect`] and
//! [`GpuNetwork::new`] return an error and [`Network::run_cpu`] still works.
//!
//! Nothing here is safe to call from an audio thread: a run polls the driver
//! until the GPU finishes or the deadline passes.

mod activation;
mod backend;
mod error;
#[cfg(all(windows, target_arch = "x86_64"))]
mod gpu;
#[cfg(not(all(windows, target_arch = "x86_64")))]
#[path = "unsupported.rs"]
mod gpu;
mod network;
pub mod rnnoise;

pub use activation::Activation;
pub use backend::HipBackend;
pub use error::Error;
pub use gpu::{detect, GpuNetwork};
pub use network::{Dense, Gru, Network, NetworkBuilder, NetworkState, Slot};

/// The GPU that [`GpuNetwork`] would use: a graphics card if there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Marketing name, such as "AMD Radeon RX 6900 XT".
    pub name: String,
    /// Compiler target, such as "gfx1030".
    pub architecture: String,
    /// HIP runtime version: major, minor, patch.
    pub runtime_version: (u32, u32, u32),
    /// Version of the driver's compiler library: major, minor.
    pub compiler_version: (usize, usize),
}

/// The longest deadline [`GpuNetwork::run`] accepts.
pub const MAX_DEADLINE: std::time::Duration = std::time::Duration::from_secs(1);
