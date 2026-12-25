//! The "Instant" noise removal level: turns down steady noise such as a fan, air
//! conditioning or hum, using a few seconds of the room as a guide.
//!
//! Sound is split into bands. A band that is no louder than the learned room is
//! turned down; a band that rises above it opens within a few milliseconds.
//! Nothing looks ahead, so nothing is delayed.
//!
//! ```
//! use std::time::Duration;
//! use quietbus_core::denoise::Denoiser;
//! use quietbus_denoise::RoomDenoiser;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (mut control, mut denoiser) = RoomDenoiser::new(48_000.0)?;
//! // On the UI thread:
//! control.start_learning(Duration::from_secs(3))?;
//! // On the audio thread, for every block:
//! let (input, mut output) = ([0.0; 64], [0.0; 64]);
//! let _ = denoiser.process(&input, &mut output);
//! // Back on the UI thread, until it returns something:
//! let _learned = control.take_learned();
//! # Ok(())
//! # }
//! ```

mod bank;
mod control;
mod denoiser;
mod gate;
mod learn;
mod profile;

pub use control::{ControlError, RoomControl};
pub use denoiser::{RoomDenoiser, UnsupportedRate};
pub use learn::LearnError;
pub use profile::{BandNoise, NoiseProfile, ProfileError};

/// Bands the sound is split into.
pub(crate) const BANDS: usize = 32;

/// Quietest level that is told apart from silence.
pub(crate) const FLOOR_DB: f32 = -120.0;
