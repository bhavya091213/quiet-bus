//! Measures the CPU use of a whole denoiser, worker thread included, while the
//! device is stopped and while it plays. Opens no audio device; takes a minute.
//! Run with `cargo run --release -p quietbus-neural --example worker_cpu`.
#![allow(unsafe_code)] // Needed only to read the process's CPU time.

#[cfg(unix)]
mod measure {
    use std::time::{Duration, Instant};

    use quietbus_core::denoise::{Denoiser, NeuralModel};
    use quietbus_neural::{build, NeuralDenoiser, NeuralOptions};

    const PERIOD: Duration = Duration::from_secs(10);
    const BLOCK: usize = 128;
    const RATE: f64 = 48_000.0;

    pub fn run() -> Result<(), Box<dyn std::error::Error>> {
        report("playing, no denoiser", || play(None))?;
        for model in [
            NeuralModel::RnNoise,
            NeuralModel::DeepFilterNet3,
            NeuralModel::DpdfNet2,
        ] {
            let mut denoiser = build(model, NeuralOptions::default())?;
            // Lets the worker notice that nothing arrives.
            std::thread::sleep(Duration::from_secs(1));
            report(&format!("{model:?}, stopped"), || {
                std::thread::sleep(PERIOD);
                0
            })?;
            report(&format!("{model:?}, playing"), || play(Some(&mut denoiser)))?;
        }
        Ok(())
    }

    fn report(name: &str, work: impl FnOnce() -> usize) -> std::io::Result<()> {
        let (started, before) = (Instant::now(), usage()?);
        let failed = work();
        let (wall, after) = (started.elapsed().as_secs_f64(), usage()?);
        let share = (after.0 - before.0) / wall * 100.0;
        let switches = (after.1 - before.1) as f64 / wall;
        println!(
            "{name}: {share:.2}% of one core, {switches:.0} context switches/s, \
             {failed} failed blocks"
        );
        Ok(())
    }

    /// Delivers blocks at the pace of a device. Counts the failed ones.
    fn play(mut denoiser: Option<&mut NeuralDenoiser>) -> usize {
        let started = Instant::now();
        let (mut seed, mut failed) = (1_u32, 0);
        let mut output = [0.0; BLOCK];
        for block in 1..=(PERIOD.as_secs_f64() * RATE) as usize / BLOCK {
            let input: [f32; BLOCK] =
                std::array::from_fn(|n| sample((block * BLOCK + n) as f64, &mut seed));
            if let Some(denoiser) = &mut denoiser {
                failed += usize::from(denoiser.process(&input, &mut output).is_err());
            }
            let due = Duration::from_secs_f64((block * BLOCK) as f64 / RATE);
            std::thread::sleep(due.saturating_sub(started.elapsed()));
        }
        failed
    }

    /// A tone in syllables over steady noise.
    fn sample(n: f64, seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = f64::from(*seed) / f64::from(u32::MAX) - 0.5;
        let t = n / RATE;
        (noise * 0.06 + (t * 1_500.0).sin() * 0.2 * (t * 9.0).sin().max(0.0)) as f32
    }

    /// CPU seconds and context switches of this process so far.
    fn usage() -> std::io::Result<(f64, i64)> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: the pointer is valid for writing one `rusage`.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: all-zero bytes are a valid `rusage`, and the call filled it in.
        let usage = unsafe { usage.assume_init() };
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        let switches = usage.ru_nvcsw + usage.ru_nivcsw;
        Ok((seconds(usage.ru_utime) + seconds(usage.ru_stime), switches))
    }
}

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    measure::run()
}

#[cfg(not(unix))]
fn main() {
    println!("This measurement is only written for macOS and Linux so far.");
}
