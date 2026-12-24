//! Checks the promises an audio callback depends on.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripError, StripSettings};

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

const EVERYTHING_ON: StripSettings = StripSettings {
    input_gain_db: 6.0,
    high_pass_on: 1.0,
    high_pass_hz: 90.0,
    low_gain_db: 4.0,
    low_hz: 150.0,
    mid_gain_db: -3.0,
    mid_hz: 800.0,
    mid_q: 1.4,
    high_gain_db: 5.0,
    high_hz: 7_000.0,
    deesser_on: 1.0,
    deesser_hz: 5_500.0,
    deesser_threshold_db: -35.0,
    deesser_max_db: 10.0,
    compressor_on: 1.0,
    compressor_threshold_db: -24.0,
    compressor_ratio: 4.0,
    compressor_attack_ms: 3.0,
    compressor_release_ms: 120.0,
    compressor_makeup_db: 6.0,
    output_gain_db: 2.0,
    mute: 0.0,
    limiter_on: 1.0,
    limiter_ceiling_db: -3.0,
};

fn strip(settings: StripSettings) -> (Arc<SharedSettings>, ChannelStrip) {
    let shared = Arc::new(SharedSettings::new(settings));
    let strip = ChannelStrip::new(48_000.0, 2, Arc::clone(&shared)).unwrap();
    (shared, strip)
}

/// Repeatable white noise in -1.0..1.0.
fn noise(len: usize) -> Vec<f32> {
    let mut state = 0x1234_5678_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

#[test]
fn processing_never_allocates_even_when_settings_change() {
    let (shared, mut strip) = strip(StripSettings::default());
    let mut block = noise(960);
    let before = ALLOCATIONS.with(Cell::get);
    for _ in 0..50 {
        strip.process(&mut block);
        shared.store(EVERYTHING_ON);
        strip.process(&mut block);
        shared.store(StripSettings::default());
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn recovers_after_bad_samples() {
    let (_, mut strip) = strip(EVERYTHING_ON);
    let mut bad = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX];
    strip.process(&mut bad);
    let mut block = noise(96_000);
    strip.process(&mut block);
    assert!(block.iter().all(|s| s.is_finite()));
    assert!(block[90_000..].iter().any(|s| s.abs() > 0.01));
}

#[test]
fn output_never_passes_the_ceiling() {
    let (_, mut strip) = strip(EVERYTHING_ON);
    let mut block: Vec<f32> = noise(96_000).iter().map(|s| s * 20.0).collect();
    strip.process(&mut block);
    let ceiling = 10.0_f32.powf(-3.0 / 20.0) + 1.0e-6;
    assert!(block.iter().all(|s| s.abs() <= ceiling));
}

#[test]
fn block_size_does_not_change_the_sound() {
    let input = noise(9_600);
    let mut whole = input.clone();
    strip(EVERYTHING_ON).1.process(&mut whole);
    let mut pieces = input;
    let mut split = strip(EVERYTHING_ON).1;
    for block in pieces.chunks_mut(2 * 37) {
        split.process(block);
    }
    assert_eq!(whole, pieces);
}

#[test]
fn rejects_formats_it_cannot_handle() {
    let shared = Arc::new(SharedSettings::new(StripSettings::default()));
    let build = |rate, channels| ChannelStrip::new(rate, channels, Arc::clone(&shared)).err();
    assert_eq!(build(48_000.0, 0), Some(StripError::UnsupportedChannels(0)));
    assert_eq!(build(48_000.0, 6), Some(StripError::UnsupportedChannels(6)));
    assert!(build(f32::NAN, 2).is_some());
    assert!(build(8_000.0, 2).is_some());
}
