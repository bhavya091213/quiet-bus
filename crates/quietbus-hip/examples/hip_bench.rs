//! Times RNNoise's trained network on one hop every 10 ms, on the GPU and on the
//! CPU.
//!
//! Failed hops, which include late ones, are counted apart from the times.
//!
//! `cargo run --release -p quietbus-hip --example hip_bench [seconds]`

use std::time::{Duration, Instant};

use quietbus_hip::rnnoise::Random;
use quietbus_hip::{detect, HipBackend};
use quietbus_rnnoise::{CpuBackend, RnnBackend, FEATURES};

const HOP: Duration = Duration::from_millis(10);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds = std::env::args().nth(1).map_or(Ok(20), |arg| arg.parse())?;
    let hops = u64::clamp(seconds, 1, 600) * 100;
    let info = detect()?;
    println!("{} ({}), {hops} hops", info.name, info.architecture);

    let start = Instant::now();
    let mut gpu = HipBackend::new()?;
    println!("Compile, load and first run: {:?}", start.elapsed());

    let mut cpu = CpuBackend::new();
    let mut random = Random(1);
    let mut features = [0.0; FEATURES];
    let (mut gpu_times, mut cpu_times) = (Vec::new(), Vec::new());
    let (mut failed, mut largest_difference) = (0, 0.0f32);

    let mut next = Instant::now();
    for _ in 0..hops {
        next += HOP;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        features.fill_with(|| random.signed());

        let start = Instant::now();
        let result = gpu.infer(&features);
        let gpu_time = start.elapsed();
        let start = Instant::now();
        let expected = cpu.infer(&features)?;
        cpu_times.push(start.elapsed());
        match result {
            Ok(output) => {
                gpu_times.push(gpu_time);
                let voice = (output.voice_activity - expected.voice_activity).abs();
                largest_difference = output
                    .gains
                    .iter()
                    .zip(expected.gains)
                    .map(|(gpu, cpu)| (gpu - cpu).abs())
                    .fold(largest_difference.max(voice), f32::max);
            }
            Err(error) => {
                println!("{error} after {gpu_time:?}");
                failed += 1;
                // Both start over, so that they stay comparable.
                gpu.reset();
                cpu.reset();
            }
        }
    }
    report("GPU round trip", &mut gpu_times);
    report("CPU", &mut cpu_times);
    println!("Failed within {:?}: {failed}", HipBackend::DEADLINE);
    println!("Largest difference between GPU and CPU: {largest_difference:e}");
    Ok(())
}

fn report(name: &str, times: &mut [Duration]) {
    times.sort_unstable();
    let at = |per_mille: usize| {
        let index = (times.len() * per_mille).div_ceil(1000).saturating_sub(1);
        times.get(index).copied().unwrap_or_default()
    };
    println!(
        "{name}: median {:?}, p99 {:?}, p99.9 {:?}, max {:?}",
        at(500),
        at(990),
        at(999),
        at(1000)
    );
}
