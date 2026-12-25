//! The ready-made RNNoise denoiser, from settings alone.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::thread;
use std::time::{Duration, Instant};

use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, Denoiser, NeuralModel};
use quietbus_rnnoise::{
    rnnoise_denoiser, ActiveCompute, BackendError, BackendResult, CpuBackend, InlineDenoiser,
    RNNoise, RnnAccelerator, RnnBackend, RnnOutput, SelectError, BANDS, FEATURES, HOP,
};

fn settings(compute: ComputeTarget, model_amount: f32) -> DenoiseSettings {
    DenoiseSettings {
        model: NeuralModel::RnNoise,
        model_amount,
        compute,
        ..DenoiseSettings::default()
    }
}

fn accelerator(build: &dyn Fn() -> BackendResult) -> Option<RnnAccelerator<'_>> {
    Some(RnnAccelerator {
        build,
        worker_start: None,
    })
}

fn run(denoiser: &mut dyn Denoiser) -> Vec<f32> {
    let input: Vec<f32> = (0..50 * HOP)
        .map(|n| (n as f32 * 0.03).sin() * 0.3 + ((n * 7_919) % 1_000) as f32 * 1.0e-4)
        .collect();
    let mut output = vec![0.0; input.len()];
    denoiser.process(&input, &mut output).unwrap();
    output
}

fn at(amount: f32) -> Vec<f32> {
    let selected = rnnoise_denoiser(&settings(ComputeTarget::Cpu, amount), None);
    run(&mut *selected.unwrap().unwrap().denoiser)
}

fn by_hand(amount: f32) -> Vec<f32> {
    let model = RNNoise::new(CpuBackend::new(), amount);
    run(&mut InlineDenoiser::new(Box::new(model)))
}

#[test]
fn the_amount_reaches_the_model_and_is_clamped() {
    for amount in [0.0, 0.4, 1.0] {
        assert_eq!(at(amount), by_hand(amount));
    }
    assert_ne!(at(0.0), at(0.4));
    assert_ne!(at(0.4), at(1.0));
    assert_eq!(at(-3.0), at(0.0));
    assert_eq!(at(7.0), at(1.0));
}

#[test]
fn an_amount_that_is_not_finite_is_an_error() {
    for amount in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let error = rnnoise_denoiser(&settings(ComputeTarget::Cpu, amount), None).err();
        assert!(matches!(error, Some(SelectError::BadAmount(_))));
    }
}

#[test]
fn no_model_needs_no_amount() {
    let none = DenoiseSettings {
        model_amount: f32::NAN,
        ..DenoiseSettings::default()
    };
    assert!(rnnoise_denoiser(&none, None).unwrap().is_none());
}

#[test]
fn the_accelerator_is_used_or_explained() {
    let wanted = settings(ComputeTarget::Accelerator, 1.0);
    let works = || -> BackendResult { Ok(Box::new(CpuBackend::new())) };
    let selected = rnnoise_denoiser(&wanted, accelerator(&works))
        .unwrap()
        .unwrap();
    assert_eq!(selected.status.active(), ActiveCompute::Accelerator);
    assert_eq!(selected.denoiser.latency_frames(), 3 * HOP);

    let broken = || -> BackendResult { Err("no GPU".into()) };
    let selected = rnnoise_denoiser(&wanted, accelerator(&broken))
        .unwrap()
        .unwrap();
    assert_eq!(selected.status.active(), ActiveCompute::Cpu);
    assert_eq!(selected.denoiser.latency_frames(), 2 * HOP);
    let reason = selected.status.fallback().unwrap().to_string();
    assert!(reason.contains("no GPU"), "{reason}");
}

/// Removes everything, so only the untouched share of the voice is left.
struct Mute;

impl RnnBackend for Mute {
    fn infer(&mut self, _: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        Ok(RnnOutput {
            gains: [0.0; BANDS],
            voice_activity: 0.0,
        })
    }
    fn reset(&mut self) {}
}

/// The loudest sample in ten clean hops, however long the worker takes.
fn peak_through_the_worker(amount: f32) -> f32 {
    let build = || -> BackendResult { Ok(Box::new(Mute)) };
    let wanted = settings(ComputeTarget::Accelerator, amount);
    let mut selected = rnnoise_denoiser(&wanted, accelerator(&build))
        .unwrap()
        .unwrap();
    let input: [f32; HOP] = std::array::from_fn(|n| if n % 48 < 24 { 0.5 } else { -0.5 });
    let mut output = [0.0; HOP];
    let (mut clean, mut peak) = (0, 0.0_f32);
    let start = Instant::now();
    while clean < 10 && start.elapsed() < Duration::from_secs(20) {
        if selected.denoiser.process(&input, &mut output).is_ok() {
            clean += 1;
            peak = output.iter().fold(peak, |peak, s| peak.max(s.abs()));
        }
        // Slower than real time, so a busy machine does not make the worker late.
        thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(clean, 10);
    assert_eq!(selected.status.fallback(), None);
    peak
}

#[test]
fn the_amount_reaches_the_accelerator_model() {
    assert!(peak_through_the_worker(1.0) < 1.0e-6);
    assert!(peak_through_the_worker(0.0) > 0.4);
}
