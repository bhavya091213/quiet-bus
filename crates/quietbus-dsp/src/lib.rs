//! Real-time-safe audio effects shared by every Quietbus platform.
//!
//! Everything here allocates in its constructor only. `process` calls never
//! allocate, lock, block or make system calls, so they can run inside an OS
//! audio callback.

mod biquad;
mod compressor;
mod deesser;
mod envelope;
mod fast_math;
mod limiter;
mod peak_window;
mod ramp;
mod settings;
mod strip;

pub use settings::{SharedSettings, StripSettings};
pub use strip::{ChannelStrip, StripError};

/// Most channels a strip accepts (stereo).
pub const MAX_CHANNELS: usize = 2;

/// Most frames the effects handle at once. Small enough to stay in the fastest
/// cache, large enough that per-block checks cost next to nothing per sample.
pub(crate) const MAX_BLOCK: usize = 32;

/// Far above any real signal, but low enough that no later stage can overflow.
const MAX_INPUT: f32 = 64.0;

/// Makes one device sample safe: NaN and infinity become silence, and absurd
/// levels are clamped. Anything with feedback needs this in front of it.
#[inline]
#[must_use]
pub fn sanitise(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-MAX_INPUT, MAX_INPUT)
    } else {
        0.0
    }
}

/// Moves a level in dB towards `target`, landing on it instead of decaying
/// into slow subnormal numbers.
#[inline]
pub(crate) fn approach(value: f32, target: f32, coefficient: f32) -> f32 {
    let distance = value - target;
    if distance.abs() < 1.0e-6 {
        target
    } else {
        target + coefficient * distance
    }
}

pub(crate) fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[cfg(test)]
pub(crate) fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-9).log10()
}

/// One-pole smoothing coefficient for a time constant in milliseconds.
pub(crate) fn time_coefficient(ms: f32, sample_rate: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * sample_rate)).exp()
}
