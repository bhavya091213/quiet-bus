//! RNNoise on the audio thread, through the public interface.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f32::consts::TAU;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use quietbus_core::denoise::Denoiser;
use quietbus_core::mic_chain::MicChain;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{SharedSettings, StripSettings};
use quietbus_rnnoise::{
    BackendError, CpuBackend, InlineDenoiser, RNNoise, RnnBackend, RnnOutput, BANDS, FEATURES,
};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const DELAY: usize = 960;
const SECOND: usize = 48_000;
const ODD_SIZES: [usize; 6] = [1, 37, 128, 441, 480, 1_000];

/// Keeps every band, so only the delay is left.
struct KeepAll;

impl RnnBackend for KeepAll {
    fn infer(&mut self, _: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        Ok(RnnOutput {
            gains: [1.0; BANDS],
            voice_activity: 1.0,
        })
    }
    fn reset(&mut self) {}
}

fn rnnoise(amount: f32) -> Box<dyn Denoiser> {
    let model = RNNoise::new(CpuBackend::new(), amount);
    Box::new(InlineDenoiser::new(Box::new(model)))
}

fn run(denoiser: &mut dyn Denoiser, input: &[f32], block: usize) -> Vec<f32> {
    let mut output = vec![0.0; input.len()];
    for (x, y) in input.chunks(block).zip(output.chunks_mut(block)) {
        denoiser.process(x, y).unwrap();
    }
    output
}

/// Repeatable white noise in -1.0..1.0.
fn noise(len: usize) -> Vec<f32> {
    let mut state = 0x9e37_79b9_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// Sounds like slow vowels: a gliding pitch, two moving formants, syllables.
fn voice(len: usize) -> Vec<f32> {
    let mut phase = 0.0_f32;
    (0..len)
        .map(|n| {
            let t = n as f32 / SECOND as f32;
            let pitch = 130.0 + 25.0 * (TAU * 0.7 * t).sin();
            phase = (phase + pitch / SECOND as f32).fract();
            let formants = [
                (500.0 + 200.0 * (TAU * 1.1 * t).sin(), 90.0, 1.0),
                (1_500.0 + 400.0 * (TAU * 0.8 * t).sin(), 130.0, 0.5),
                (2_600.0, 200.0, 0.25),
            ];
            let sum: f32 = (1..=30)
                .map(|h| {
                    let hz = h as f32 * pitch;
                    let level: f32 = formants
                        .iter()
                        .map(|(at, width, gain)| gain / (1.0 + ((hz - at) / width).powi(2)))
                        .sum();
                    (TAU * phase * h as f32).sin() * (level + 0.02)
                })
                .sum();
            let syllable = (TAU * 3.0 * t).sin().max(0.0).sqrt();
            0.15 * sum * syllable
        })
        .collect()
}

fn power(audio: &[f32]) -> f32 {
    audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32
}

fn db(ratio: f32) -> f32 {
    10.0 * ratio.log10()
}

#[test]
fn the_reported_delay_is_exact_for_every_block_size() {
    let input: Vec<f32> = (0..SECOND)
        .map(|n| {
            let t = n as f32 / SECOND as f32;
            // A chirp from 1 to 5 kHz has only one place where it fits.
            0.3 * (TAU * (1_000.0 + 2_000.0 * t) * t).sin()
        })
        .collect();
    let mut first: Option<Vec<f32>> = None;
    for size in ODD_SIZES {
        let mut denoiser = InlineDenoiser::new(Box::new(RNNoise::new(KeepAll, 1.0)));
        assert_eq!(denoiser.latency_frames(), DELAY);
        let output = run(&mut denoiser, &input, size);
        let error_at = |delay: usize| {
            let pairs = output[4_800..].iter().zip(&input[4_800 - delay..]);
            let gap: Vec<f32> = pairs.map(|(a, b)| a - b).collect();
            power(&gap) / power(&input)
        };
        let exact = error_at(DELAY);
        assert!(exact < 1.0e-3, "{exact}");
        assert!(error_at(DELAY - 1) > 10.0 * exact);
        assert!(error_at(DELAY + 1) > 10.0 * exact);
        assert_eq!(first.get_or_insert_with(|| output.clone()), &output);
    }
}

#[test]
fn noise_goes_down() {
    let input: Vec<f32> = noise(5 * SECOND).iter().map(|s| 0.05 * s).collect();
    let output = run(&mut *rnnoise(1.0), &input, 128);
    let change = db(power(&output[2 * SECOND..]) / power(&input[2 * SECOND..]));
    assert!(change < -15.0, "{change} dB");
}

#[test]
fn a_voice_survives_while_the_noise_around_it_goes_down() {
    let clean = voice(6 * SECOND);
    let mixed: Vec<f32> = noise(clean.len())
        .iter()
        .zip(&clean)
        .map(|(n, v)| 0.02 * n + v)
        .collect();
    let output = run(&mut *rnnoise(1.0), &mixed, 128);
    let from = 2 * SECOND;
    let wanted = &clean[from - DELAY..clean.len() - DELAY];
    let kept = db(power(&output[from..]) / power(wanted));
    assert!(kept.abs() < 3.0, "the voice changed by {kept} dB");
    let error = |audio: &[f32]| {
        let gap: Vec<f32> = audio.iter().zip(wanted).map(|(a, b)| a - b).collect();
        power(&gap)
    };
    let before = error(&mixed[from - DELAY..mixed.len() - DELAY]);
    let after = error(&output[from..]);
    assert!(after < before, "the error went from {before} to {after}");
}

#[test]
fn the_amount_mixes_at_the_same_delay() {
    let input: Vec<f32> = noise(SECOND).iter().map(|s| 0.05 * s).collect();
    let outputs = [0.0, 0.5, 1.0].map(|amount| {
        let mut denoiser = rnnoise(amount);
        assert_eq!(denoiser.latency_frames(), DELAY);
        run(&mut *denoiser, &input, 128)
    });
    for ((none, half), full) in outputs[0].iter().zip(&outputs[1]).zip(&outputs[2]) {
        assert!((half - (none + full) / 2.0).abs() < 1.0e-6);
    }
    let gap: Vec<f32> = outputs[0][DELAY..]
        .iter()
        .zip(&input)
        .map(|(a, b)| a - b)
        .collect();
    let change = db(power(&gap) / power(&input));
    assert!(
        change < -20.0,
        "an amount of zero still changed {change} dB"
    );
}

#[test]
fn processing_and_reset_never_allocate() {
    let mut denoiser = rnnoise(0.8);
    let mut input = voice(SECOND);
    input[SECOND / 2..SECOND / 2 + 4_800].fill(0.0);
    let mut output = vec![0.0; input.len()];
    let before = ALLOCATIONS.with(Cell::get);
    for size in ODD_SIZES {
        for (x, y) in input.chunks(size).zip(output.chunks_mut(size)) {
            denoiser.process(x, y).unwrap();
        }
        denoiser.reset();
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn works_inside_the_mic_chain() {
    let settings = Arc::new(SharedSettings::new(StripSettings::default()));
    let without = MicChain::new(48_000.0, Arc::clone(&settings), None).unwrap();
    let mut chain = MicChain::new(48_000.0, settings, Some(rnnoise(1.0))).unwrap();
    assert_eq!(chain.latency_frames(), without.latency_frames() + DELAY);

    let input: Vec<f32> = noise(4 * SECOND).iter().map(|s| 0.05 * s).collect();
    let mut audio = input.clone();
    audio.chunks_mut(441).for_each(|b| chain.process(b));
    assert_eq!(chain.failure_counter().load(Ordering::Relaxed), 0);
    let change = db(power(&audio[2 * SECOND..]) / power(&input[2 * SECOND..]));
    assert!(change < -15.0, "{change} dB");
}
