//! What a listener hears while settings change, and what the detectors react to.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};

const RATE: f32 = 48_000.0;

fn plain() -> StripSettings {
    StripSettings {
        high_pass_on: 0.0,
        limiter_on: 0.0,
        ..StripSettings::default()
    }
}

fn mono(settings: StripSettings) -> (Arc<SharedSettings>, ChannelStrip) {
    let shared = Arc::new(SharedSettings::new(settings));
    let strip = ChannelStrip::new(RATE, 1, Arc::clone(&shared)).unwrap();
    (shared, strip)
}

fn tone(freq: f32, level: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| level * (2.0 * PI * freq * n as f32 / RATE).sin())
        .collect()
}

fn peak(block: &[f32]) -> f32 {
    block.iter().fold(0.0, |max, s| max.max(s.abs()))
}

/// Level of one frequency, so a quiet tone can be read next to a loud one.
fn level_at(freq: f32, block: &[f32]) -> f32 {
    let (mut re, mut im) = (0.0_f64, 0.0_f64);
    for (n, s) in block.iter().enumerate() {
        let angle = f64::from(2.0 * PI * freq) * n as f64 / f64::from(RATE);
        re += f64::from(*s) * angle.cos();
        im += f64::from(*s) * angle.sin();
    }
    (2.0 * re.hypot(im) / block.len() as f64) as f32
}

/// Largest sample step when `after` lands on a waveform peak, either at the
/// input or at the output of the limiter's delay.
fn biggest_step(before: StripSettings, after: StripSettings) -> f32 {
    step_at(24_060, before, after).max(step_at(24_107, before, after))
}

fn step_at(change: usize, before: StripSettings, after: StripSettings) -> f32 {
    let (shared, mut strip) = mono(before);
    let mut audio = tone(200.0, 0.3, 48_000);
    let (first, second) = audio.split_at_mut(change);
    strip.process(first);
    shared.store(after);
    strip.process(second);
    audio[12_000..]
        .windows(2)
        .fold(0.0, |max, w| max.max((w[1] - w[0]).abs()))
}

#[test]
fn changing_settings_never_clicks() {
    let base = plain();
    let cases = [
        (
            "gain",
            base,
            StripSettings {
                input_gain_db: -12.0,
                ..base
            },
        ),
        (
            "eq",
            base,
            StripSettings {
                low_gain_db: -18.0,
                low_hz: 600.0,
                ..base
            },
        ),
        (
            "high-pass",
            base,
            StripSettings {
                high_pass_on: 1.0,
                high_pass_hz: 500.0,
                ..base
            },
        ),
        (
            "de-esser",
            base,
            StripSettings {
                deesser_on: 1.0,
                deesser_hz: 2_000.0,
                deesser_threshold_db: -60.0,
                ..base
            },
        ),
        (
            "compressor",
            base,
            StripSettings {
                compressor_on: 1.0,
                compressor_makeup_db: 12.0,
                ..base
            },
        ),
        (
            "limiter on",
            base,
            StripSettings {
                limiter_on: 1.0,
                limiter_ceiling_db: -20.0,
                ..base
            },
        ),
        (
            "ceiling",
            StripSettings {
                limiter_on: 1.0,
                limiter_ceiling_db: 0.0,
                ..base
            },
            StripSettings {
                limiter_on: 1.0,
                limiter_ceiling_db: -20.0,
                ..base
            },
        ),
    ];
    let steps: Vec<_> = cases
        .iter()
        .flat_map(|(name, a, b)| {
            [
                (*name, "on", biggest_step(*a, *b)),
                (*name, "off", biggest_step(*b, *a)),
            ]
        })
        .collect();
    // 12 dB of make-up legitimately makes the tone itself four times steeper.
    let clicks: Vec<_> = steps.iter().filter(|(.., step)| *step > 0.035).collect();
    assert!(clicks.is_empty(), "{clicks:?}");
}

#[test]
fn compressor_starts_fresh_when_switched_on() {
    let on = StripSettings {
        compressor_on: 1.0,
        compressor_threshold_db: -40.0,
        compressor_ratio: 20.0,
        compressor_release_ms: 500.0,
        ..plain()
    };
    let (shared, mut strip) = mono(on);
    strip.process(&mut tone(200.0, 1.0, 48_000));
    shared.store(plain());
    strip.process(&mut tone(200.0, 0.005, 48_000));
    shared.store(on);
    let mut quiet = tone(200.0, 0.005, 2_400);
    strip.process(&mut quiet);
    // The first frames were still in the limiter's delay before the switch.
    let heard = peak(&quiet[500..]);
    assert!(heard > 0.0045, "{heard}");
}

#[test]
fn deesser_ignores_loud_mid_tones() {
    let on = StripSettings {
        deesser_on: 1.0,
        ..plain()
    };
    for mid in [500.0, 1_000.0] {
        let (_, mut strip) = mono(on);
        let mut audio: Vec<f32> = tone(mid, 0.5, 48_000)
            .iter()
            .zip(tone(9_000.0, 0.01, 48_000))
            .map(|(a, b)| a + b)
            .collect();
        strip.process(&mut audio);
        let kept = level_at(9_000.0, &audio[24_000..]);
        assert!(kept > 0.0095, "{mid} Hz left {kept} of 0.01");
    }
}

#[test]
fn a_reader_never_applies_half_of_an_update() {
    let quiet = plain();
    let loud = StripSettings {
        input_gain_db: 24.0,
        limiter_on: 1.0,
        ..plain()
    };
    let (shared, _) = mono(quiet);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                shared.store(loud);
                shared.store(quiet);
            }
        });
        let torn = (0..20_000)
            .map(|_| shared.load())
            .filter(|s| *s != loud && *s != quiet)
            .count();
        done.store(true, Ordering::Relaxed);
        assert_eq!(torn, 0);
    });
}

#[test]
fn mute_reaches_exact_silence_and_the_fader_leaves_the_compressor_alone() {
    let on = StripSettings {
        compressor_on: 1.0,
        compressor_ratio: 4.0,
        ..plain()
    };
    let settled = |settings| {
        let (_, mut strip) = mono(settings);
        let mut audio = tone(200.0, 0.8, 48_000);
        strip.process(&mut audio);
        peak(&audio[24_000..])
    };
    assert_eq!(settled(StripSettings { mute: 1.0, ..on }), 0.0);
    let ratio = settled(on)
        / settled(StripSettings {
            output_gain_db: -12.0,
            ..on
        });
    assert!((20.0 * ratio.log10() - 12.0).abs() < 0.05);
}
