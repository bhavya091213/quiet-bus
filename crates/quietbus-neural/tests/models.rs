//! What the real models do to sound.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::time::Duration;

use quietbus_core::denoise::{ComputeTarget, Denoiser, NeuralModel};
use quietbus_neural::{
    build, DeepFilterNet3, DpdfNet, FrameModel, ModelError, NeuralDenoiser, NeuralOptions, RnNoise,
    HOP,
};

const SECOND: usize = 48_000;

fn models() -> [(&'static str, Box<dyn FrameModel>); 3] {
    let target = ComputeTarget::Accelerator;
    let deep = DeepFilterNet3::new(target).unwrap();
    [
        ("RNNoise", Box::new(RnNoise::new())),
        ("DeepFilterNet3", Box::new(deep)),
        ("DPDFNet-2", Box::new(DpdfNet::two_blocks(target).unwrap())),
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

/// A gliding pitch through changing vowels, in syllables. DPDFNet takes a voice
/// that stays on one vowel for noise and removes it.
fn voice(len: usize) -> Vec<f32> {
    let sample = |n: usize| {
        let t = n as f64 / SECOND as f64;
        let turn = |hz: f64| std::f64::consts::TAU * hz * t;
        let pitch = 120.0 * (1.0 + 0.3 * turn(0.7).sin());
        // The integral of the pitch, with some vibrato.
        let phase =
            turn(120.0) - 120.0 * (0.3 / 0.7 * turn(0.7).cos() + 0.02 / 5.0 * turn(5.0).cos());
        let vowels = [
            (500.0 + 250.0 * turn(1.3).sin(), 120.0, 1.0),
            (1_500.0 + 600.0 * (turn(0.9) + 1.0).sin(), 160.0, 0.6),
            (2_600.0, 220.0, 0.35),
        ];
        let buzz: f64 = (1..40)
            .map(|h| {
                let h = f64::from(h);
                let peak = |(hz, width, gain): (f64, f64, f64)| {
                    gain * (-((h * pitch - hz) / width).powi(2)).exp()
                };
                (phase * h).sin() / h.sqrt() * (vowels.map(peak).iter().sum::<f64>() + 0.01)
            })
            .sum();
        (buzz * 0.12 * turn(3.0).sin().max(0.0).sqrt()) as f32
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
        // RNNoise measures 11.5 dB on this noise; the others far more.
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
        // The networks trim this artificial voice, since they learned real ones.
        // DPDFNet-2 takes 7.9 dB, and so does its official version.
        let most = if name == "DPDFNet-2" { 10.0 } else { 5.0 };
        assert!(change.abs() < most, "{name}: {change} dB");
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

/// `build` leaves DPDFNet-2 out, because it misses deadlines; see
/// `docs/DECISIONS.md`. No pacing here, for the same reason.
#[test]
fn dpdfnet_loads_through_the_worker_and_reports_its_delay() {
    let load = || -> Result<Box<dyn FrameModel>, ModelError> {
        Ok(Box::new(DpdfNet::two_blocks(ComputeTarget::Cpu)?))
    };
    let denoiser = NeuralDenoiser::new(Box::new(load), NeuralOptions::default()).unwrap();
    assert_eq!(denoiser.compute(), ComputeTarget::Cpu);
    // Five hops in the model, one to fill a hop, one block and the 5 ms deadline.
    assert_eq!(denoiser.latency_frames(), 6 * HOP + 128 + 240);
}

/// No accelerator exists yet, so nobody may be told that one is in use.
#[test]
fn asking_for_an_accelerator_reports_the_cpu() {
    for model in [NeuralModel::RnNoise, NeuralModel::DeepFilterNet3] {
        let options = NeuralOptions {
            compute: ComputeTarget::Accelerator,
            ..NeuralOptions::default()
        };
        let denoiser = build(model, options).unwrap();
        assert_eq!(denoiser.compute(), ComputeTarget::Cpu, "{model:?}");
    }
}

/// Models may stop their network during silence. Speech after it has to sound as
/// if there had been no pause. The first round is no yardstick: DPDFNet-2 treats
/// this artificial voice differently once it knows it.
#[test]
fn speech_after_a_long_silence_comes_through() {
    let speech = voice(2 * SECOND);
    let silence = vec![0.0; 5 * SECOND];
    let paused = [speech.as_slice(), &silence, &speech].concat();
    let unbroken = [speech.as_slice(), &speech].concat();
    for (name, mut model) in models() {
        let delay = model.delay_hops() * HOP;
        let output = run(model.as_mut(), &paused);
        // Well after the first speech has left the model.
        let quiet = &output[3 * SECOND..7 * SECOND];
        assert!(quiet.iter().all(|s| s.abs() < 1.0e-3), "{name} not quiet");
        let after_pause = level_db(&output[7 * SECOND + delay..]);
        model.reset().unwrap();
        let without = level_db(&run(model.as_mut(), &unbroken)[2 * SECOND + delay..]);
        println!("{name}: {after_pause:.1} dB after a pause, {without:.1} dB without");
        assert!((after_pause - without).abs() < 1.0, "{name}");
    }
}

/// Compares 0.7 to 0.8 seconds with the official streaming code on onnxruntime,
/// which `reference/official.py` ran.
#[test]
fn dpdfnet_matches_the_official_implementation() {
    let input: Vec<f32> = voice(SECOND)
        .iter()
        .zip(noise(SECOND))
        .map(|(a, b)| a + b)
        .collect();
    let output = run(
        &mut DpdfNet::two_blocks(ComputeTarget::Cpu).unwrap(),
        &input,
    );
    let official = include_bytes!("data/dpdfnet2_official.f32").chunks_exact(4);
    let official = official.map(|b| f32::from_le_bytes(b.try_into().unwrap()));
    let ours = &output[SECOND * 7 / 10..SECOND * 8 / 10];
    let worst = ours.iter().zip(official).map(|(a, b)| (a - b).abs());
    let worst = worst.fold(0.0, f32::max);
    println!("largest difference {worst:e}");
    assert!(level_db(ours) > -45.0, "nothing left to compare");
    assert!(worst < 1.0e-3, "{worst}");
}
