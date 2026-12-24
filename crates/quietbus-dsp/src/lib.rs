//! Real-time-safe audio effects shared by every Quietbus platform.
//!
//! Everything here allocates in its constructor only. `process` calls never
//! allocate, lock, block or make system calls, so they can run inside an OS
//! audio callback.

mod biquad;
mod compressor;
mod deesser;
mod limiter;
mod settings;
mod strip;

pub use settings::{SharedSettings, StripSettings};
pub use strip::{ChannelStrip, StripError};

/// Most channels a strip accepts (stereo).
pub const MAX_CHANNELS: usize = 2;

pub(crate) fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

pub(crate) fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-9).log10()
}

/// One-pole smoothing coefficient for a time constant in milliseconds.
pub(crate) fn time_coefficient(ms: f32, sample_rate: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * sample_rate)).exp()
}
