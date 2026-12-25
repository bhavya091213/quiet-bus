//! The strip as it was before it was made faster, one frame at a time.
//!
//! Frozen on purpose: `tests/same_sound.rs` measures the shipped strip against
//! it. Change it only when the sound is meant to change.

mod biquad;
mod compressor;
mod deesser;
mod limiter;
mod peak_window;
mod ramp;
mod strip;

pub(crate) use strip::ReferenceStrip;

use quietbus_dsp::{sanitise, StripSettings, MAX_CHANNELS};

fn approach(value: f32, target: f32, coefficient: f32) -> f32 {
    let distance = value - target;
    if distance.abs() < 1.0e-6 {
        target
    } else {
        target + coefficient * distance
    }
}

fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-9).log10()
}

fn time_coefficient(ms: f32, sample_rate: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * sample_rate)).exp()
}
