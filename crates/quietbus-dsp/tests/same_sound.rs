//! The fast strip must sound like the plain one it replaced.
//!
//! Allowed difference, as error level against signal level, for the hand-picked
//! settings in this file at 16, 48, 96 and 192 kHz:
//! - steady settings: -115 dB, from the short log and power formulas
//! - changing settings: -95 dB, but -72 dB at 96 kHz and -60 dB at 192 kHz
//!
//! These are not limits for every setting. `random_settings` has the wider ones.
//!
//! Changes are allowed more because the old filters were noisier there. A band
//! moved back to 0 dB kept adding its own rounding noise for good; now it goes
//! silent. `a_band_back_at_zero_leaves_no_trace` checks that this is the reason.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod random_settings;
mod reference;

use std::f32::consts::PI;
use std::sync::Arc;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};
use reference::ReferenceStrip;

const STEADY_LIMIT_DB: f64 = -115.0;
const CHANGING_LIMIT_DB: f64 = -95.0;
/// Low filters round worse the higher the sample rate.
const CHANGING_LIMIT_96K_DB: f64 = -72.0;
const CHANGING_LIMIT_192K_DB: f64 = -60.0;
/// Odd on purpose, so blocks never line up with internal groups of samples.
const BLOCK_FRAMES: usize = 333;

const EVERYTHING_ON: StripSettings = StripSettings {
    input_gain_db: 6.0,
    high_pass_on: 1.0,
    high_pass_hz: 90.0,
    low_gain_db: 4.0,
    low_hz: 150.0,
    mid_gain_db: -3.0,
    mid_hz: 800.0,
    mid_q: 1.4,
    high_gain_db: 5.0,
    high_hz: 7_000.0,
    deesser_on: 1.0,
    deesser_hz: 5_500.0,
    deesser_threshold_db: -35.0,
    deesser_max_db: 10.0,
    compressor_on: 1.0,
    compressor_threshold_db: -24.0,
    compressor_ratio: 4.0,
    compressor_attack_ms: 3.0,
    compressor_release_ms: 120.0,
    compressor_makeup_db: 6.0,
    output_gain_db: 2.0,
    mute: 0.0,
    limiter_on: 1.0,
    limiter_ceiling_db: -3.0,
};

fn noise(len: usize) -> Vec<f32> {
    let mut state = 0x1234_5678_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// Buzzing syllables, hissing consonants and real pauses, about four a second.
/// The second channel is quieter and slightly late, like a stereo recording.
fn speech_like(frames: usize, channels: usize, rate: f32) -> Vec<f32> {
    let hiss = noise(frames);
    let voice: Vec<f32> = (0..frames)
        .map(|n| {
            let t = n as f32 / rate;
            let syllable = (t * 4.0).fract();
            let loudness = 0.2 + 0.8 * (t * 0.7).fract();
            let pitch = 110.0 + 30.0 * (2.0 * PI * 0.5 * t).sin();
            let buzz: f32 = (1..12)
                .map(|h| (2.0 * PI * pitch * h as f32 * t).sin() / h as f32)
                .sum();
            let vowel = (PI * (syllable / 0.5).min(1.0)).sin() * buzz * 0.4;
            let consonant = if (0.55..0.7).contains(&syllable) {
                hiss[n] - hiss[n.saturating_sub(1)]
            } else {
                0.0
            };
            loudness * (vowel + 0.2 * consonant)
        })
        .collect();
    (0..frames * channels)
        .map(|i| match i % channels {
            0 => voice[i / channels],
            _ => 0.6 * voice[(i / channels).saturating_sub(9)],
        })
        .collect()
}

/// Runs both strips over the same audio, moving to the next settings at the
/// start of every `hold`th block.
fn compare(
    name: &str,
    input: &[f32],
    channels: usize,
    rate: f32,
    settings: &[StripSettings],
    hold: usize,
) -> f64 {
    let shared = Arc::new(SharedSettings::new(settings[0]));
    let mut fast = ChannelStrip::new(rate, channels, Arc::clone(&shared)).unwrap();
    let mut plain = ReferenceStrip::new(rate, channels, settings[0]);
    let (mut heard, mut expected) = (input.to_vec(), input.to_vec());
    let blocks = heard
        .chunks_mut(BLOCK_FRAMES * channels)
        .zip(expected.chunks_mut(BLOCK_FRAMES * channels));
    for (n, (a, b)) in blocks.enumerate() {
        if n > 0 && n % hold == 0 {
            let next = settings[n / hold % settings.len()];
            shared.store(next);
            plain.set(shared.load());
        }
        fast.process(a);
        plain.process(b);
    }
    assert!(heard.iter().all(|s| s.is_finite()));
    let level = error_db(&heard, &expected);
    println!("{name}, {channels} ch, {rate} Hz: {level:.1} dB");
    level
}

/// Level of the difference between two signals, against the second one.
fn error_db(heard: &[f32], expected: &[f32]) -> f64 {
    let (mut error, mut signal) = (0.0_f64, 0.0_f64);
    for (a, b) in heard.iter().zip(expected) {
        error += f64::from(a - b).powi(2);
        signal += f64::from(*b).powi(2);
    }
    assert!(signal > 0.0, "nothing to compare");
    10.0 * (error / signal).max(1.0e-30).log10()
}

/// Every signal and channel count, from the lowest sample rate to the highest.
fn compare_everywhere(name: &str, settings: &[StripSettings], hold: usize) {
    for rate in [16_000.0, 48_000.0, 96_000.0, 192_000.0] {
        let limit = if settings.len() == 1 {
            STEADY_LIMIT_DB
        } else if rate <= 48_000.0 {
            CHANGING_LIMIT_DB
        } else if rate <= 96_000.0 {
            CHANGING_LIMIT_96K_DB
        } else {
            CHANGING_LIMIT_192K_DB
        };
        for channels in [1, 2] {
            let frames = rate as usize * 4;
            let noise: Vec<f32> = noise(frames * channels).iter().map(|s| s * 0.5).collect();
            let speech = speech_like(frames, channels, rate);
            let run = |signal: &str, input: &[f32]| {
                let name = format!("{name}, {signal}");
                let level = compare(&name, input, channels, rate, settings, hold);
                assert!(
                    level < limit,
                    "{name}, {channels} ch, {rate} Hz: {level:.1} dB"
                );
            };
            run("noise", &noise);
            run("speech", &speech);
        }
    }
}

#[test]
fn steady_settings_sound_the_same() {
    compare_everywhere("default", &[StripSettings::default()], usize::MAX);
    compare_everywhere("everything on", &[EVERYTHING_ON], usize::MAX);
    let loud = StripSettings {
        output_gain_db: 24.0,
        ..EVERYTHING_ON
    };
    compare_everywhere("limiter working hard", &[loud], usize::MAX);
}

#[test]
fn changing_settings_sounds_the_same() {
    let default = StripSettings::default();
    let steps = [
        default,
        EVERYTHING_ON,
        StripSettings {
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
            high_pass_on: 0.0,
            limiter_ceiling_db: -20.0,
            ..EVERYTHING_ON
        },
        StripSettings {
            deesser_on: 0.0,
            compressor_ratio: 20.0,
            compressor_makeup_db: 20.0,
            input_gain_db: -12.0,
            ..EVERYTHING_ON
        },
        StripSettings {
            mute: 1.0,
            ..EVERYTHING_ON
        },
        StripSettings {
            compressor_on: 0.0,
            limiter_on: 0.0,
            low_gain_db: -18.0,
            low_hz: 40.0,
            ..EVERYTHING_ON
        },
    ];
    compare_everywhere("slow changes", &steps, 50);
    // Shorter than a glide at 48 kHz, so new targets arrive mid-way.
    compare_everywhere("constant changes", &steps, 1);
}

#[test]
fn a_band_back_at_zero_leaves_no_trace() {
    const RATE: f32 = 96_000.0;
    let flat = StripSettings {
        high_pass_on: 0.0,
        limiter_on: 0.0,
        low_hz: 40.0,
        ..StripSettings::default()
    };
    let bent = StripSettings {
        low_gain_db: -18.0,
        ..flat
    };
    let shared = Arc::new(SharedSettings::new(bent));
    let mut fast = ChannelStrip::new(RATE, 1, Arc::clone(&shared)).unwrap();
    let mut plain = ReferenceStrip::new(RATE, 1, bent);
    let delay = fast.latency_frames();
    let input: Vec<f32> = noise(384_000).iter().map(|s| s * 0.5).collect();
    let (mut heard, mut before) = (input.clone(), input.clone());
    fast.process(&mut heard[..192_000]);
    plain.process(&mut before[..192_000]);
    shared.store(flat);
    plain.set(flat);
    fast.process(&mut heard[192_000..]);
    plain.process(&mut before[192_000..]);
    // One second after the change, a flat strip should only delay its input.
    let ideal = &input[288_000 - delay..384_000 - delay];
    assert_eq!(&heard[288_000..], ideal);
    assert!(error_db(&before[288_000..], ideal) > -80.0);
}

/// A sine at 1 kHz whose level changes at the given frames.
fn stepped_sine(levels: &[(usize, f32)]) -> Vec<f32> {
    let mut phase = 0;
    levels
        .iter()
        .flat_map(|(frames, level)| std::iter::repeat_n(*level, *frames))
        .map(|level| {
            phase += 1;
            level * (2.0 * PI * 1_000.0 * phase as f32 / 48_000.0).sin()
        })
        .collect()
}

/// Lowers the ceiling at `change` and compares the 100 ms that follow, so a
/// short fault is not hidden by seconds of matching audio.
fn after_lower_ceiling(input: &[f32], change: usize, ceiling_db: f32) -> f64 {
    const RATE: f32 = 48_000.0;
    let before = StripSettings {
        high_pass_on: 0.0,
        ..StripSettings::default()
    };
    let after = StripSettings {
        limiter_ceiling_db: ceiling_db,
        ..before
    };
    let shared = Arc::new(SharedSettings::new(before));
    let mut fast = ChannelStrip::new(RATE, 1, Arc::clone(&shared)).unwrap();
    let mut plain = ReferenceStrip::new(RATE, 1, before);
    let (mut heard, mut expected) = (input.to_vec(), input.to_vec());
    fast.process(&mut heard[..change]);
    plain.process(&mut expected[..change]);
    shared.store(after);
    plain.set(after);
    fast.process(&mut heard[change..]);
    plain.process(&mut expected[change..]);
    let window = change..change + 4_800;
    error_db(&heard[window.clone()], &expected[window])
}

#[test]
fn an_idle_limiter_forgets_old_peaks_before_its_ceiling_drops() {
    // A pop, then audio just under the ceiling until the limiter goes idle.
    for (quiet, ceiling_db) in [(0.01, -30.0), (0.05, -20.0)] {
        let input = stepped_sine(&[(4_800, 1.5), (96_000, 0.85), (60_000, quiet)]);
        let level = after_lower_ceiling(&input, 148_800, ceiling_db);
        assert!(level < CHANGING_LIMIT_DB, "to {ceiling_db} dB: {level:.1}");
    }
}

#[test]
fn an_idle_limiter_sees_peaks_still_in_its_delay_when_the_ceiling_drops() {
    let input = stepped_sine(&[(47_990, 0.85), (12_000, 0.02)]);
    let level = after_lower_ceiling(&input, 48_000, -20.0);
    assert!(level < CHANGING_LIMIT_DB, "{level:.1}");
}
