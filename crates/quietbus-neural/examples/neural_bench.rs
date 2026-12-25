//! Measures each model's CPU share and time per 10 ms frame, without threads.
//! The `worker_cpu` example adds the cost of the worker thread.
//! Run with `cargo run --release -p quietbus-neural --example neural_bench`.

use std::hint::black_box;
use std::time::Instant;

use quietbus_core::denoise::ComputeTarget;
use quietbus_neural::{DeepFilterNet3, DpdfNet, FrameModel, ModelError, RnNoise, HOP};

const SECONDS: usize = 60;
const FRAMES: usize = SECONDS * 100;
const FRAME_MS: f64 = 10.0;

fn main() -> Result<(), ModelError> {
    measure("RNNoise", &mut RnNoise::new())?;
    let deep = || DeepFilterNet3::new(ComputeTarget::Cpu);
    // It skips stages on noise and on very clean speech, so this depends on the sound.
    measure("DeepFilterNet3, this signal", &mut deep()?)?;
    measure(
        "DeepFilterNet3, every stage (budget for this)",
        &mut deep()?.with_every_stage(),
    )?;
    measure("DPDFNet-2", &mut DpdfNet::two_blocks(ComputeTarget::Cpu)?)
}

fn measure(name: &str, model: &mut dyn FrameModel) -> Result<(), ModelError> {
    let mut seed = 1_u32;
    let mut output = [0.0; HOP];
    let mut times = Vec::with_capacity(FRAMES);
    for frame in 0..FRAMES {
        let input = std::array::from_fn(|n| voice_in_noise(frame * HOP + n, &mut seed));
        let started = Instant::now();
        model.process(black_box(&input), &mut output)?;
        times.push(started.elapsed().as_secs_f64() * 1_000.0);
        black_box(&output);
    }
    let share = times.iter().sum::<f64>() / (FRAMES as f64 * FRAME_MS) * 100.0;
    times.sort_by(f64::total_cmp);
    let (median, p99) = (times[FRAMES / 2], times[FRAMES * 99 / 100]);
    println!(
        "{name}: {share:.2}% of one core; per frame: median {median:.3} ms, \
         99% {p99:.3} ms, worst {:.3} ms",
        times[FRAMES - 1]
    );
    Ok(())
}

/// A buzz with a changing pitch that comes and goes, over steady noise.
fn voice_in_noise(n: usize, seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    let noise = (*seed as f32 / u32::MAX as f32 - 0.5) * 0.06;
    let t = n as f32 / 48_000.0;
    let pitch = std::f32::consts::TAU * 120.0 * t + 3.0 * (t * 4.0).sin();
    let buzz: f32 = (1..20).map(|h| (pitch * h as f32).sin() / h as f32).sum();
    noise + buzz * 0.15 * (t * 9.0).sin().max(0.0)
}
