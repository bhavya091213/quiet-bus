//! Measures RNNoise on the CPU, paced like live audio: one 10 ms hop every 10 ms.
//! Run with `cargo run --release -p quietbus-rnnoise --example rnnoise_bench`.
//! Add `-- 60` for 60 seconds per mode instead of 20.

use std::error::Error;
use std::process::Command;
use std::sync::mpsc::{channel, Sender};
use std::thread;
use std::time::{Duration, Instant};

use quietbus_core::denoise::Denoiser;
use quietbus_rnnoise::{
    BackendError, CpuBackend, HopModel, InlineDenoiser, RNNoise, WorkerDenoiser, HOP,
};

const PERIOD: Duration = Duration::from_millis(10);
const HOPS_PER_SECOND: usize = 100;
const DEFAULT_SECONDS: usize = 20;

/// Measures every call into a model, and sends the times when it is dropped.
struct Timed<M> {
    model: M,
    times: Vec<Duration>,
    done: Sender<Vec<Duration>>,
}

impl<M: HopModel> HopModel for Timed<M> {
    fn process_hop(
        &mut self,
        input: &[f32; HOP],
        output: &mut [f32; HOP],
    ) -> Result<(), BackendError> {
        let started = Instant::now();
        let result = self.model.process_hop(input, output);
        self.times.push(started.elapsed());
        result
    }
    fn skip_hop(&mut self, input: &[f32; HOP]) {
        self.model.skip_hop(input);
    }
    fn delay_frames(&self) -> usize {
        self.model.delay_frames()
    }
    fn reset(&mut self) {
        self.model.reset();
    }
}

impl<M> Drop for Timed<M> {
    fn drop(&mut self) {
        // The other end is gone only when the benchmark has failed.
        let _ = self.done.send(std::mem::take(&mut self.times));
    }
}

fn rnnoise() -> RNNoise<CpuBackend> {
    RNNoise::new(CpuBackend::new(), 1.0)
}

/// One second of a buzzing voice in noise. Silence would skip the network.
fn noisy_voice() -> Vec<f32> {
    let mut noise = 0x9e37_79b9_u32;
    (0..HOPS_PER_SECOND * HOP)
        .map(|n| {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let hiss = noise as f32 / u32::MAX as f32 - 0.5;
            let buzz = (n % 320) as f32 / 320.0 - 0.5;
            0.3 * buzz + 0.1 * hiss
        })
        .collect()
}

/// Returns how long each call on the audio thread took.
fn play(denoiser: &mut dyn Denoiser, seconds: usize) -> Vec<Duration> {
    let input = noisy_voice();
    let mut output = [0.0; HOP];
    let hops = input.chunks_exact(HOP).cycle();
    let mut times = Vec::with_capacity(seconds * HOPS_PER_SECOND);
    let mut due = Instant::now();
    for hop in hops.take(seconds * HOPS_PER_SECOND) {
        thread::sleep(due.saturating_duration_since(Instant::now()));
        due += PERIOD;
        let started = Instant::now();
        // The worker counts its failures, and the CPU model has none.
        let _ = denoiser.process(hop, &mut output);
        times.push(started.elapsed());
    }
    times
}

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let at = |share: f64| {
        let rank = (times.len() as f64 * share).ceil() as usize;
        let time = times.get(rank.saturating_sub(1)).copied();
        time.unwrap_or_default().as_secs_f64() * 1.0e6
    };
    println!(
        "{name:<24} {:>6} {:>9.1} {:>9.1} {:>9.1} {:>9.1}",
        times.len(),
        at(0.5),
        at(0.99),
        at(0.999),
        at(1.0),
    );
}

fn processor() -> Option<String> {
    let (program, arguments): (_, &[&str]) = if cfg!(windows) {
        let key = r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        ("reg", &["query", key, "/v", "ProcessorNameString"])
    } else if cfg!(target_os = "macos") {
        ("sysctl", &["-n", "machdep.cpu.brand_string"])
    } else {
        return None;
    };
    let output = Command::new(program).args(arguments).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let name = text.trim().rsplit("REG_SZ").next()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn main() -> Result<(), Box<dyn Error>> {
    let seconds = match std::env::args().nth(1) {
        Some(argument) => argument.parse()?,
        None => DEFAULT_SECONDS,
    };
    let name = processor().unwrap_or_else(|| "unknown".into());
    println!("processor: {name}");
    println!("RNNoise on the CPU, {seconds} s per mode, times in microseconds");
    println!("                           hops    median       p99     p99.9       max");

    let mut inline = InlineDenoiser::new(Box::new(rnnoise()));
    let times = play(&mut inline, seconds);
    let missed = times.iter().filter(|time| **time > PERIOD).count();
    report("inline", times);
    println!("  missed hops (over 10 ms): {missed}");

    let (done, model_times) = channel();
    let timed = Timed {
        model: rnnoise(),
        times: Vec::with_capacity(seconds * HOPS_PER_SECOND),
        done,
    };
    let mut worker = WorkerDenoiser::new(Box::new(timed), Box::new(rnnoise()))?;
    let status = worker.status();
    let times = play(&mut worker, seconds);
    drop(worker);
    report("worker, audio thread", times);
    report("worker, its own thread", model_times.recv()?);
    println!("  missed hops: {}", status.missed_hops());
    if let Some(reason) = status.fallback() {
        println!("  moved to the second CPU model: {reason}");
    }
    Ok(())
}
