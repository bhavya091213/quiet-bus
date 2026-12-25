//! Timing, alignment and real-time safety, with stand-in models.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

use quietbus_core::denoise::{Denoiser, NeuralModel};
use quietbus_neural::{
    build, FrameModel, ModelError, NeuralDenoiser, NeuralError, NeuralOptions, HOP,
};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller upholds the same contract.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller upholds the same contract.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Returns the hop before, and gets stuck or fails on request.
struct Echo {
    last: [f32; HOP],
    calls: usize,
    stall_at: usize,
    fail_at: usize,
}

impl FrameModel for Echo {
    fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP]) -> Result<(), ModelError> {
        self.calls += 1;
        if self.calls == self.stall_at {
            std::thread::sleep(Duration::from_millis(700));
        }
        *output = std::mem::replace(&mut self.last, *input);
        if self.calls == self.fail_at {
            return Err("asked to fail".into());
        }
        Ok(())
    }
    fn delay_hops(&self) -> usize {
        1
    }
    fn reset(&mut self) -> Result<(), ModelError> {
        self.last = [0.0; HOP];
        Ok(())
    }
}

fn echo(sample_rate: u32, stall_at: usize, fail_at: usize) -> NeuralDenoiser {
    // A long deadline keeps these tests steady on a busy machine.
    let options = NeuralOptions {
        sample_rate,
        max_block: 1_024,
        deadline_ms: 250.0,
        ..NeuralOptions::default()
    };
    let model = move || -> Result<Box<dyn FrameModel>, ModelError> {
        Ok(Box::new(Echo {
            last: [0.0; HOP],
            calls: 0,
            stall_at,
            fail_at,
        }))
    };
    NeuralDenoiser::new(Box::new(model), options).unwrap()
}

fn tone(rate: u32, len: usize) -> Vec<f32> {
    let step = std::f32::consts::TAU / rate as f32;
    (0..len)
        // Both tones repeat every second, which keeps the sine exact.
        .map(|n| (n % rate as usize) as f32 * step)
        .map(|t| (t * 440.0).sin() * 0.4 + (t * 3_100.0).sin() * 0.2)
        .collect()
}

/// Plays `input` in blocks of changing size, in real time. Gives the output
/// and, for each frame, whether its block succeeded.
fn play(denoiser: &mut NeuralDenoiser, input: &[f32]) -> (Vec<f32>, Vec<bool>) {
    let mut output = vec![0.0; input.len()];
    let mut good = vec![false; input.len()];
    let sizes = [1, 64, 127, 480, 1_024, 333];
    let (mut at, mut turn) = (0, 0);
    while at < input.len() {
        let end = (at + sizes[turn % sizes.len()]).min(input.len());
        let ok = denoiser.process(&input[at..end], &mut output[at..end]);
        good[at..end].fill(ok.is_ok());
        let seconds = (end - at) as f32 / denoiser.sample_rate();
        std::thread::sleep(Duration::from_secs_f32(seconds));
        (at, turn) = (end, turn + 1);
    }
    (output, good)
}

/// Largest distance from the delayed input, over the frames that count.
fn error(input: &[f32], output: &[f32], delay: usize, good: &[bool], from: usize) -> f32 {
    (from.max(delay + 100)..output.len())
        .filter(|&n| good[n])
        .map(|n| (output[n] - input[n - delay]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn the_reported_delay_is_exact_at_every_rate_and_block_size() {
    for rate in [44_100, 48_000, 96_000] {
        let mut denoiser = echo(rate, 0, 0);
        let input = tone(rate, rate as usize);
        let (output, good) = play(&mut denoiser, &input);
        assert!(good.iter().all(|g| *g), "missed a deadline at {rate}");
        let worst = error(&input, &output, denoiser.latency_frames(), &good, 0);
        assert!(worst < 0.002, "{worst} at {rate}");
    }
}

#[test]
fn late_results_fail_and_later_audio_stays_in_place() {
    for rate in [44_100, 48_000] {
        let mut denoiser = echo(rate, 10, 0);
        let input = tone(rate, 2 * rate as usize);
        let (output, good) = play(&mut denoiser, &input);
        assert!(good.iter().any(|g| !g), "the stall went unnoticed");
        assert!(good[good.len() - 4_800..].iter().all(|g| *g), "no recovery");
        let worst = error(&input, &output, denoiser.latency_frames(), &good, 0);
        assert!(worst < 0.002, "{worst} at {rate}");
    }
}

#[test]
fn a_failing_model_is_reset_and_used_again() {
    let mut denoiser = echo(48_000, 0, 20);
    let input = tone(48_000, 36_000);
    let (output, good) = play(&mut denoiser, &input);
    let failed = good.iter().filter(|g| !**g).count();
    assert!((HOP..6 * HOP).contains(&failed), "{failed}");
    let worst = error(&input, &output, denoiser.latency_frames(), &good, 0);
    assert!(worst < 0.002, "{worst}");
}

#[test]
fn reset_drops_old_audio_and_keeps_time() {
    let mut denoiser = echo(48_000, 0, 0);
    let input = tone(48_000, 40_000);
    play(&mut denoiser, &input[..5_000]);
    denoiser.reset();
    let (output, good) = play(&mut denoiser, &input[5_000..]);
    let delay = denoiser.latency_frames();
    assert!(output[..delay].iter().all(|s| *s == 0.0));
    assert!(good.iter().all(|g| *g));
    assert!(error(&input[5_000..], &output, delay, &good, 0) < 0.002);
}

#[test]
fn the_audio_thread_never_allocates() {
    for rate in [44_100, 48_000] {
        let mut denoiser = echo(rate, 0, 0);
        let input = tone(rate, 1_024);
        let mut output = vec![0.0; 1_024];
        let before = ALLOCATIONS.with(Cell::get);
        for round in 0..200 {
            // Far faster than real time, so this covers full queues as well.
            let _ = denoiser.process(&input, &mut output);
            if round % 50 == 0 {
                denoiser.reset();
            }
        }
        assert_eq!(ALLOCATIONS.with(Cell::get), before);
    }
}

#[test]
fn refuses_what_it_cannot_do() {
    let bad = NeuralOptions {
        sample_rate: 0,
        ..NeuralOptions::default()
    };
    let error = build(NeuralModel::RnNoise, bad).err();
    assert!(matches!(error, Some(NeuralError::BadOptions)));
    let error = build(NeuralModel::DpdfNet8, NeuralOptions::default()).err();
    assert!(matches!(error, Some(NeuralError::Unsupported(_))));
    let broken = Box::new(|| Err("no weights".into()));
    let error = NeuralDenoiser::new(broken, NeuralOptions::default()).err();
    assert!(matches!(error, Some(NeuralError::Load(_))));
}

#[test]
fn the_delay_is_known_before_a_model_loads() {
    for model in [NeuralModel::RnNoise, NeuralModel::DeepFilterNet3] {
        for sample_rate in [44_100, 48_000, 96_000] {
            let options = || NeuralOptions {
                sample_rate,
                max_block: 100,
                ..NeuralOptions::default()
            };
            let promised = quietbus_neural::latency_frames(model, &options());
            let built = build(model, options()).unwrap();
            assert_eq!(promised, Some(built.latency_frames()));
        }
    }
    let options = NeuralOptions::default();
    let missing = quietbus_neural::latency_frames(NeuralModel::DpdfNet8, &options);
    assert_eq!(missing, None);
}
