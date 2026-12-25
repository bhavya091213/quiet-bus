//! What the real models do to sound.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::time::Duration;

use quietbus_core::denoise::{ComputeTarget, Denoiser, NeuralModel};
use quietbus_neural::{build, DeepFilterNet3, FrameModel, NeuralOptions, RnNoise, HOP};

const SECOND: usize = 48_000;

fn models() -> [(&'static str, Box<dyn FrameModel>); 2] {
    let deep = DeepFilterNet3::new(ComputeTarget::Accelerator).unwrap();
    [
        ("RNNoise", Box::new(RnNoise::new())),
        ("DeepFilterNet3", Box::new(deep)),
    ]
}

fn noise(len: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed as f32 / u32::MAX as f32 - 0.5) * 0.06
    };
    (0..len).map(|_| next()).collect()
}

/// A buzz through two vowel-like resonances, in syllables.
fn voice(len: usize) -> Vec<f32> {
    let sample = |n: usize| {
        let t = n as f64 / SECOND as f64;
        let pitch = std::f64::consts::TAU * 120.0 * t + 3.0 * (t * 4.0).sin();
        let buzz: f64 = (1..30)
            .map(|h| {
                let hz = f64::from(h) * 120.0;
                let peak = |centre: f64| (-((hz - centre) / 180.0).powi(2)).exp();
                (pitch * f64::from(h)).sin() * (peak(600.0) + 0.5 * peak(1_500.0) + 0.05)
            })
            .sum();
        (buzz * 0.12 * (t * 9.0).sin().max(0.0)) as f32
    };
    (0..len).map(sample).collect()
}

fn run(model: &mut dyn FrameModel, input: &[f32]) -> Vec<f32> {
    let mut output = vec![0.0; input.len()];
    for (x, y) in input.chunks_exact(HOP).zip(output.chunks_exact_mut(HOP)) {
        let out: &mut [f32; HOP] = y.try_into().unwrap();
        model.process(x.try_into().unwrap(), out).unwrap();
    }
    output
}

fn level_db(audio: &[f32]) -> f32 {
    10.0 * (audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32).log10()
}

fn best_match(input: &[f32], output: &[f32]) -> usize {
    let score = |lag: usize| -> f32 {
        let pairs = output[lag..].iter().zip(input);
        pairs.map(|(y, x)| x * y).sum()
    };
    (0..2_400)
        .max_by(|a, b| score(*a).total_cmp(&score(*b)))
        .unwrap()
}

#[test]
fn removes_steady_noise() {
    let input = noise(4 * SECOND);
    for (name, mut model) in models() {
        let output = run(model.as_mut(), &input);
        let removed = level_db(&input[2 * SECOND..]) - level_db(&output[2 * SECOND..]);
        println!("{name} removed {removed:.1} dB");
        // RNNoise measures 11.5 dB on this noise; DeepFilterNet3 far more.
        let least = if name == "RNNoise" { 9.0 } else { 20.0 };
        assert!(removed > least, "{name}: {removed} dB");
    }
}

#[test]
fn keeps_a_voice_at_its_level_and_reported_delay() {
    let input = voice(4 * SECOND);
    for (name, mut model) in models() {
        let output = run(model.as_mut(), &input);
        let change = level_db(&output[SECOND..]) - level_db(&input[SECOND..]);
        let delay = model.delay_hops() * HOP;
        let found = best_match(&input, &output);
        println!("{name} changed the voice by {change:.1} dB, delay {found}");
        // DeepFilterNet3 trims this artificial voice by 3.7 dB, since it was
        // trained on real ones.
        assert!(change.abs() < 5.0, "{name}: {change} dB");
        assert!(found.abs_diff(delay) <= 4, "{name}: {found}, not {delay}");
    }
}

#[test]
fn a_reset_model_repeats_itself_exactly() {
    let input: Vec<f32> = voice(SECOND)
        .iter()
        .zip(noise(SECOND))
        .map(|(a, b)| a + b)
        .collect();
    for (name, mut model) in models() {
        let first = run(model.as_mut(), &input);
        model.reset().unwrap();
        assert!(first == run(model.as_mut(), &input), "{name}");
    }
}

#[test]
fn works_in_real_time_through_the_worker() {
    for model in [NeuralModel::RnNoise, NeuralModel::DeepFilterNet3] {
        let options = NeuralOptions {
            sample_rate: 44_100,
            max_block: 441,
            deadline_ms: 250.0,
            ..NeuralOptions::default()
        };
        let mut denoiser = build(model, options).unwrap();
        assert_eq!(denoiser.compute(), ComputeTarget::Cpu);
        let input = noise(441 * 150);
        let mut output = vec![0.0; input.len()];
        for (x, y) in input.chunks(441).zip(output.chunks_mut(441)) {
            denoiser.process(x, y).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        let end = 441 * 120;
        let removed = level_db(&input[end..]) - level_db(&output[end..]);
        // RNNoise wavers between 3 and 16 dB on steady white noise, also when it
        // runs without the worker or the rate conversion.
        let rnnoise = model == NeuralModel::RnNoise;
        let least = if rnnoise { 2.0 } else { 20.0 };
        assert!(removed > least, "{model:?}: {removed} dB");
    }
}
