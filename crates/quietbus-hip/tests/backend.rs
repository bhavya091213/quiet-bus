//! RNNoise with its network on the GPU, against the same on the CPU. Skipped
//! without a supported GPU.

#![allow(clippy::unwrap_used)] // The helpers here are test code too.

mod common;

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, NeuralModel};
use quietbus_core::mic_chain::MicChain;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{SharedSettings, StripSettings};
use quietbus_hip::rnnoise::Random;
use quietbus_hip::{Error, HipBackend, MAX_DEADLINE};
use quietbus_rnnoise::{
    select_denoiser, ActiveCompute, CpuBackend, HopModel, InlineDenoiser, ModelConstructors,
    ModelResult, RNNoise, RnnBackend, RnnOutput, SelectedDenoiser, WorkerDenoiser, FEATURES, HOP,
};

/// Keeps the tests from slowing each other down.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn bits(output: &RnnOutput) -> Vec<u32> {
    let values = output.gains.iter().chain([&output.voice_activity]);
    values.map(|value| value.to_bits()).collect()
}

/// Quiet, normal, loud and constant hops, and jumps between them.
fn features(random: &mut Random, hop: usize) -> [f32; FEATURES] {
    let size = [0.0, 0.01, 1.0, 4.0, 30.0][hop / 7 % 5];
    let offset = random.signed();
    std::array::from_fn(|_| size * (offset + random.signed()))
}

#[test]
fn the_backend_matches_the_cpu() {
    let _guard = ONE_AT_A_TIME.lock();
    if !common::gpu_present() {
        return;
    }
    let mut gpu = HipBackend::with_deadline(MAX_DEADLINE).unwrap();
    let mut cpu = CpuBackend::new();
    let mut random = Random(9);
    for hop in 0..2_000 {
        if hop == 1_500 {
            gpu.reset();
            cpu.reset();
        }
        let features = features(&mut random, hop);
        let expected = cpu.infer(&features).unwrap();
        let output = gpu.infer(&features).unwrap();
        assert_eq!(bits(&output), bits(&expected), "hop {hop}");
    }
}

#[test]
fn late_hops_match_the_cpu_until_there_are_too_many() {
    let _guard = ONE_AT_A_TIME.lock();
    if !common::gpu_present() {
        return;
    }
    // No GPU is that fast, so every hop is late, or finds the last one running.
    let mut gpu = HipBackend::with_deadline(Duration::ZERO).unwrap();
    let mut cpu = CpuBackend::new();
    let mut random = Random(5);
    for hop in 0..9 {
        let features = features(&mut random, 7 * hop);
        let expected = cpu.infer(&features).unwrap();
        let output = gpu.infer(&features).unwrap();
        assert_eq!(bits(&output), bits(&expected), "hop {hop}");
    }
    let code = gpu.infer(&[0.5; FEATURES]).unwrap_err().code;
    assert!(code == -1 || code == -2, "{code}");
    let refused = HipBackend::with_deadline(2 * MAX_DEADLINE).err();
    assert!(matches!(refused, Some(Error::Invalid(_))));
}

/// Something like speech: bursts of a gliding tone with overtones, in noise.
fn noisy_voice(hops: usize) -> Vec<f32> {
    let mut random = Random(21);
    let mut phase = 0.0f32;
    (0..hops * HOP)
        .map(|n| {
            let t = n as f32 / 48_000.0;
            phase += (140.0 + 40.0 * (3.0 * t).sin()) / 48_000.0;
            let turn = std::f32::consts::TAU * phase.fract();
            let tone: f32 = (1..9).map(|k| (turn * k as f32).sin() / k as f32).sum();
            0.15 * tone * (9.0 * t).sin().max(0.0) + 0.03 * random.signed()
        })
        .collect()
}

#[test]
fn the_model_gives_the_same_audio_on_the_gpu() {
    let _guard = ONE_AT_A_TIME.lock();
    if !common::gpu_present() {
        return;
    }
    let mut gpu = RNNoise::new(HipBackend::with_deadline(MAX_DEADLINE).unwrap(), 1.0);
    let mut cpu = RNNoise::new(CpuBackend::new(), 1.0);
    let voice = noisy_voice(500);
    let (mut output, mut expected) = ([0.0; HOP], [0.0; HOP]);
    let mut loudest = 0.0f32;
    for (hop, input) in voice.chunks_exact(HOP).enumerate() {
        let input = input.try_into().unwrap();
        gpu.process_hop(input, &mut output).unwrap();
        cpu.process_hop(input, &mut expected).unwrap();
        assert_eq!(output, expected, "hop {hop}");
        loudest = expected.iter().fold(loudest, |max, x| max.max(x.abs()));
    }
    assert!(loudest > 0.05, "the voice is gone: {loudest}");
}

/// Plays the voice through the mic chain at real speed. `None` if a hop was
/// late, because the raw voice then plays instead.
fn through_the_chain(accelerator: Box<dyn HopModel>, voice: &[f32]) -> Option<Vec<f32>> {
    let cpu = RNNoise::new(CpuBackend::new(), 1.0);
    let worker = WorkerDenoiser::new(accelerator, Box::new(cpu)).unwrap();
    let status = worker.status();
    let settings = Arc::new(SharedSettings::new(StripSettings::default()));
    let mut chain = MicChain::new(48_000.0, settings, Some(Box::new(worker))).unwrap();
    let mut heard = voice.to_vec();
    for block in heard.chunks_mut(HOP) {
        chain.process(block);
        std::thread::sleep(Duration::from_millis(10));
    }
    let clean = status.missed_hops() == 0 && status.active() == ActiveCompute::Accelerator;
    if !clean {
        eprintln!("{} missed, {:?}", status.missed_hops(), status.fallback());
    }
    clean.then_some(heard)
}

#[test]
fn the_whole_mic_path_gives_the_same_audio_on_the_gpu() {
    let _guard = ONE_AT_A_TIME.lock();
    if !common::gpu_present() {
        return;
    }
    let voice = noisy_voice(200);
    // Another program can delay a hop, so one clean run out of three is enough.
    let run = |build: &dyn Fn() -> Box<dyn HopModel>| {
        (0..3).find_map(|_| through_the_chain(build(), &voice))
    };
    let gpu = run(&|| Box::new(RNNoise::new(HipBackend::new().unwrap(), 1.0)));
    let cpu = run(&|| Box::new(RNNoise::new(CpuBackend::new(), 1.0)));
    let (gpu, cpu) = (gpu.unwrap(), cpu.unwrap());
    assert!(cpu.iter().any(|x| x.abs() > 0.05));
    assert!(gpu == cpu, "the GPU changed the audio");
}

fn select_accelerator() -> SelectedDenoiser {
    let cpu = || -> ModelResult { Ok(Box::new(RNNoise::new(CpuBackend::new(), 1.0))) };
    let gpu = || -> ModelResult { Ok(Box::new(RNNoise::new(HipBackend::new()?, 1.0))) };
    let settings = DenoiseSettings {
        model: NeuralModel::RnNoise,
        compute: ComputeTarget::Accelerator,
        ..DenoiseSettings::default()
    };
    let models = ModelConstructors {
        cpu: &cpu,
        inline: &|model| Box::new(InlineDenoiser::new(model)),
        accelerator: Some(&gpu),
        worker_start: None,
    };
    select_denoiser(&settings, models).unwrap().unwrap()
}

/// Hides the GPU from a second process that runs only this test.
#[test]
fn a_missing_gpu_gives_way_to_the_cpu_and_says_why() {
    const HIDE: &str = "HIP_VISIBLE_DEVICES";
    if std::env::var_os(HIDE).is_none_or(|value| value != "-1") {
        let name = "a_missing_gpu_gives_way_to_the_cpu_and_says_why";
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(HIDE, "-1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        return;
    }
    let reason = HipBackend::new().unwrap_err();
    let expected = matches!(
        reason,
        Error::Unsupported | Error::DriverMissing { .. } | Error::NoDevice
    );
    assert!(expected, "{reason}");
    let mut selected = select_accelerator();
    assert_eq!(selected.status.active(), ActiveCompute::Cpu);
    let said = selected.status.fallback().unwrap().to_string();
    assert!(said.contains(&reason.to_string()), "{said}");

    let voice = noisy_voice(50);
    let mut heard = vec![0.0; voice.len()];
    for (input, output) in voice.chunks(HOP).zip(heard.chunks_mut(HOP)) {
        selected.denoiser.process(input, output).unwrap();
    }
    assert!(heard.iter().any(|x| x.abs() > 0.05));
}
