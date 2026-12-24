//! Synthetic sounds and measurements. Repeatable, so results do not wander.
#![allow(dead_code)] // Each test binary uses its own part of this module.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::f32::consts::TAU;
use std::time::Duration;

use quietbus_core::denoise::Denoiser;
use quietbus_denoise::{NoiseProfile, RoomControl, RoomDenoiser};

pub const RATE: f32 = 48_000.0;
pub const BLOCK: usize = 128;
pub const LEARN: Duration = Duration::from_secs(4);

pub fn seconds(s: f32) -> usize {
    (s * RATE) as usize
}

/// White noise in -1.0..1.0.
pub fn white(len: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// A fan: a deep rush, some hiss and motor hum. About -47 dBFS.
pub fn fan(len: usize, seed: u32) -> Vec<f32> {
    let mut rush = 0.0;
    white(len, seed)
        .iter()
        .enumerate()
        .map(|(n, w)| {
            rush += 0.05 * (w - rush);
            let hum = (TAU * 120.0 * n as f32 / RATE).sin();
            0.03 * rush + 0.0015 * w + 0.003 * hum
        })
        .collect()
}

/// Spoken-like syllables: gliding harmonics under three formants, four
/// syllables in 1.6 seconds, each dying away over its second half, then a
/// pause of 0.8 seconds. Peaks near -14 dBFS.
pub fn voice(len: usize) -> Vec<f32> {
    let mut phase = 0.0_f32;
    (0..len)
        .map(|n| {
            let t = n as f32 / RATE;
            let pitch = 130.0 + 20.0 * (TAU * 0.7 * t).sin();
            phase = (phase + pitch / RATE).fract();
            let tone: f32 = (1..=40)
                .map(|h| formants(h as f32 * pitch) * (TAU * phase * h as f32).sin())
                .sum();
            0.12 * syllable(t) * tone
        })
        .collect()
}

fn formants(hz: f32) -> f32 {
    let bump = |centre: f32, width: f32, gain: f32| gain / (1.0 + ((hz - centre) / width).powi(2));
    bump(500.0, 150.0, 1.0) + bump(1_500.0, 200.0, 0.5) + bump(2_600.0, 300.0, 0.25)
}

/// Loudness of the syllable that is sounding at `t`.
pub fn syllable(t: f32) -> f32 {
    let t = t % 2.4;
    if t >= 1.6 {
        return 0.0;
    }
    let part = (t % 0.4) / 0.4;
    match part {
        p if p < 0.05 => p / 0.05,
        p if p < 0.4 => 1.0,
        // 40 dB down by the end of the syllable.
        p => 10.0_f32.powf(-2.0 * (p - 0.4) / 0.6),
    }
}

/// Someone who talks without ever stopping for breath: a new vowel four times a
/// second, with only the short dips between syllables. About -21 dBFS.
pub fn chatter(len: usize) -> Vec<f32> {
    const VOWELS: [[f32; 3]; 5] = [
        [700.0, 1_200.0, 2_600.0],
        [300.0, 2_300.0, 3_000.0],
        [500.0, 1_000.0, 2_500.0],
        [400.0, 2_000.0, 2_600.0],
        [600.0, 1_700.0, 2_500.0],
    ];
    let mut phase = 0.0_f32;
    (0..len)
        .map(|n| {
            let t = n as f32 / RATE;
            let part = (t * 4.0).fract();
            let centres = VOWELS[(t * 4.0) as usize * 3 % VOWELS.len()];
            let pitch = 130.0 + 20.0 * (TAU * 0.7 * t).sin();
            phase = (phase + pitch / RATE).fract();
            let tone: f32 = (1..=60)
                .map(|h| {
                    let hz = h as f32 * pitch;
                    let loudness: f32 = centres
                        .iter()
                        .map(|centre| 1.0 / (1.0 + ((hz - centre) / 200.0).powi(2)))
                        .sum();
                    loudness * (TAU * phase * h as f32).sin()
                })
                .sum();
            // Full for 70% of the syllable, then a dip of 30 dB and back.
            let dip = ((part - 0.7) / 0.3).max(0.0);
            0.05 * tone * 10.0_f32.powf(-1.5 * (std::f32::consts::PI * dip).sin())
        })
        .collect()
}

pub fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a + b).collect()
}

pub fn level_db(audio: &[f32]) -> f32 {
    let power = audio.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / audio.len() as f64;
    10.0 * (power.max(1.0e-20)).log10() as f32
}

/// One band of `audio`, by a steep windowed-sinc filter centred on each frame.
pub fn band(audio: &[f32], low: f32, high: f32) -> Vec<f32> {
    const HALF: isize = 480;
    let taps: Vec<f32> = (-HALF..=HALF)
        .map(|n| {
            let t = n as f32 / RATE;
            let sinc = |f: f32| match n {
                0 => 2.0 * f / RATE,
                _ => (TAU * f * t).sin() / (std::f32::consts::PI * n as f32),
            };
            let window = 0.5 + 0.5 * (std::f32::consts::PI * n as f32 / HALF as f32).cos();
            (sinc(high) - sinc(low)) * window
        })
        .collect();
    audio
        .windows(taps.len())
        .map(|w| w.iter().zip(&taps).map(|(a, b)| a * b).sum())
        .collect()
}

pub fn run(denoiser: &mut RoomDenoiser, input: &[f32]) -> Vec<f32> {
    let mut output = vec![0.0; input.len()];
    for (x, y) in input.chunks(BLOCK).zip(output.chunks_mut(BLOCK)) {
        denoiser.process(x, y).unwrap();
    }
    output
}

/// A denoiser that has just learned the fan, set to `amount`.
pub fn trained(amount: f32) -> (RoomControl, RoomDenoiser, NoiseProfile) {
    let (mut control, mut denoiser) = RoomDenoiser::new(RATE).unwrap();
    control.set_amount(amount);
    control.start_learning(LEARN).unwrap();
    run(&mut denoiser, &fan(seconds(5.0), 0x1234_5678));
    let profile = control.take_learned().unwrap().unwrap();
    (control, denoiser, profile)
}
