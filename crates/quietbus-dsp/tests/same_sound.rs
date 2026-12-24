//! The fast strip must sound like the plain one it replaced.
//!
//! Allowed difference: the error stays 90 dB below the signal, and no single
//! sample is off by more than 0.0002 (-74 dBFS). The strip is not bit-exact
//! because it uses short log and power formulas and rounds less often.
//! While the limiter recovers, the old code also stopped 0.001 dB short of
//! full level; the new code gets there. That is most of the allowance.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod reference;

use std::f32::consts::PI;
use std::sync::Arc;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};
use reference::ReferenceStrip;

const MAX_ERROR_DB: f64 = -90.0;
const MAX_SAMPLE_ERROR: f32 = 2.0e-4;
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
) {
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
    let (mut error, mut signal, mut worst) = (0.0_f64, 0.0_f64, 0.0_f32);
    for (a, b) in heard.iter().zip(&expected) {
        assert!(a.is_finite());
        error += f64::from(a - b).powi(2);
        signal += f64::from(*b).powi(2);
        worst = worst.max((a - b).abs());
    }
    assert!(signal > 0.0, "{name}: nothing to compare");
    let error_db = 10.0 * (error / signal).max(1.0e-30).log10();
    println!("{name}, {channels} ch, {rate} Hz: {error_db:.1} dB, worst sample {worst:.2e}");
    assert!(
        error_db < MAX_ERROR_DB && worst < MAX_SAMPLE_ERROR,
        "{name}, {channels} ch, {rate} Hz: error {error_db:.1} dB, worst sample {worst:.2e}"
    );
}

/// Every signal, channel count and a low, usual and high sample rate.
fn compare_everywhere(name: &str, settings: &[StripSettings], hold: usize) {
    for rate in [16_000.0, 48_000.0, 96_000.0] {
        for channels in [1, 2] {
            let frames = rate as usize * 4;
            let noise: Vec<f32> = noise(frames * channels).iter().map(|s| s * 0.5).collect();
            let speech = speech_like(frames, channels, rate);
            let run = |signal: &str, input: &[f32]| {
                let name = format!("{name}, {signal}");
                compare(&name, input, channels, rate, settings, hold);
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
