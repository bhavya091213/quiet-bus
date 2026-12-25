//! Stand-in for systems where the GPU path does not exist.

use std::convert::Infallible;
use std::time::Duration;

use crate::{DeviceInfo, Error, Network, NetworkState};

/// Describes the GPU. Always fails on this system.
///
/// # Errors
/// Always [`Error::Unsupported`].
pub fn detect() -> Result<DeviceInfo, Error> {
    Err(Error::Unsupported)
}

/// A network loaded on the GPU. Cannot exist on this system.
#[derive(Debug)]
pub struct GpuNetwork(Infallible);

impl GpuNetwork {
    /// Loads `network` onto the GPU. Always fails on this system.
    ///
    /// # Errors
    /// Always [`Error::Unsupported`].
    pub fn new(_network: &Network) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }

    /// Runs one hop. Never reached on this system.
    ///
    /// # Errors
    /// None: no value of this type exists.
    pub fn run(
        &mut self,
        _state: &mut NetworkState,
        _input: &[f32],
        _output: &mut [f32],
        _deadline: Duration,
    ) -> Result<(), Error> {
        match self.0 {}
    }
}
