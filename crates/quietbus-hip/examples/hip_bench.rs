//! Times one RNNoise-sized hop every 10 ms, on the GPU and on the CPU.
//!
//! Late hops count at the time they gave up. Hops skipped because the GPU was
//! still busy with a late one have no time and are counted apart.
//!
//! `cargo run --release -p quietbus-hip --example hip_bench [seconds]`

use std::time::{Duration, Instant};

use quietbus_hip::rnnoise::{self, Random};
use quietbus_hip::{detect, Error, GpuNetwork};

const HOP: Duration = Duration::from_millis(10);
/// The whole time a hop has before the next one arrives.
const DEADLINE: Duration = HOP;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds = std::env::args().nth(1).map_or(Ok(30), |arg| arg.parse())?;
    let hops = (seconds * 100u64).clamp(1, 60_000);
    let network = rnnoise::random_network(1)?;
    let info = detect()?;
    println!("{} ({}), {hops} hops", info.name, info.architecture);

    let start = Instant::now();
    let mut gpu = GpuNetwork::new(&network)?;
    println!("Compile, load and first run: {:?}", start.elapsed());

    let (mut gpu_state, mut cpu_state) = (network.new_state(), network.new_state());
    let mut random = Random(1);
    let mut input = [0.0; rnnoise::INPUTS];
    let mut gpu_output = [0.0; rnnoise::OUTPUTS];
    let mut cpu_output = gpu_output;
    let (mut gpu_times, mut cpu_times) = (Vec::new(), Vec::new());
    let (mut missed, mut skipped, mut largest_difference) = (0, 0, 0.0f32);

    let mut next = Instant::now();
    for _ in 0..hops {
        next += HOP;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        input.fill_with(|| random.signed());

        let start = Instant::now();
        let result = gpu.run(&mut gpu_state, &input, &mut gpu_output, DEADLINE);
        let gpu_time = start.elapsed();
        let start = Instant::now();
        network.run_cpu(&mut cpu_state, &input, &mut cpu_output)?;
        cpu_times.push(start.elapsed());
        match result {
            Ok(()) => {
                gpu_times.push(gpu_time);
                for (gpu, cpu) in gpu_output.iter().zip(cpu_output) {
                    largest_difference = largest_difference.max((gpu - cpu).abs());
                }
            }
            Err(Error::DeadlineMissed { .. }) => {
                gpu_times.push(gpu_time);
                missed += 1;
                gpu_state = cpu_state.clone();
            }
            Err(Error::Busy) => {
                skipped += 1;
                gpu_state = cpu_state.clone();
            }
            Err(error) => return Err(error.into()),
        }
    }
    report("GPU round trip", &mut gpu_times);
    report("CPU", &mut cpu_times);
    println!("Missed {DEADLINE:?}: {missed}. Skipped while busy: {skipped}.");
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
