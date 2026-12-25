//! Drives the callbacks with hand-made buffers instead of devices.
#![allow(unsafe_code)] // Builds the C structures and counts allocations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr::NonNull;

use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeMonitor};
use quietbus_core::mic_chain::MicChain;
use quietbus_dsp::{SharedSettings, StripSettings};

use super::*;

struct CountingAllocator;

thread_local! {
    pub static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller keeps the allocator's rules.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Room for a list of two streams, laid out like Core Audio's.
#[repr(C)]
struct TwoStreams {
    count: u32,
    buffers: [AudioBuffer; 2],
}

/// Calls `callback` with streams given as channel count and samples.
pub fn call(callback: &mut impl IoCallback, streams: [(u32, &mut [f32]); 2], time: Option<f64>) {
    let mut list = TwoStreams {
        count: 2,
        buffers: streams.map(|(channels, samples)| AudioBuffer {
            mNumberChannels: channels,
            mDataByteSize: size_of_val(samples) as u32,
            mData: if samples.is_empty() {
                std::ptr::null_mut()
            } else {
                samples.as_mut_ptr().cast()
            },
        }),
    };
    // SAFETY: the layout matches `AudioBufferList`, and the borrowed samples
    // outlive the call.
    let buffers = unsafe { Buffers::new(NonNull::from(&mut list).cast::<AudioBufferList>()) };
    callback.call(buffers, time);
}

/// Makes the processor's effect visible.
pub struct Double;
impl BlockProcessor for Double {
    fn process(&mut self, block: &mut [f32]) {
        block.iter_mut().for_each(|s| *s *= 2.0);
    }
    fn latency_frames(&self) -> usize {
        0
    }
}

const BLOCK: usize = 64;

fn path(
    channel: u16,
    processor: Box<dyn BlockProcessor>,
) -> (MicInput, MicOutput, Arc<Health>, BridgeMonitor) {
    let (writer, reader) = clock_bridge(BridgeConfig {
        input_rate: 48_000.0,
        output_rate: 48_000.0,
        channels: 1,
        target_ms: 5.0,
        input_block: BLOCK,
        max_block: 4 * BLOCK,
    })
    .unwrap();
    let health = Arc::new(Health::default());
    let monitor = reader.monitor();
    let input = MicInput::new(channel, writer, BLOCK, Arc::clone(&health));
    let output = MicOutput::new(reader, processor, BLOCK, Arc::clone(&health));
    (input, output, health, monitor)
}

#[test]
fn the_chosen_channel_reaches_the_first_two_output_channels() {
    // The third input channel is the first one of the second stream.
    let (mut input, mut output, health, monitor) = path(2, Box::new(Double));
    let mut last = Vec::new();
    for _ in 0..200 {
        let mut jacks_1_and_2 = [0.9_f32; 2 * BLOCK];
        let mut others: Vec<f32> = [0.25, 0.7].repeat(BLOCK);
        call(
            &mut input,
            [(2, &mut jacks_1_and_2), (2, &mut others)],
            None,
        );
        let mut played = vec![9.0; 4 * BLOCK];
        call(&mut output, [(4, &mut played), (2, &mut [])], None);
        last = played;
    }
    for frame in last.chunks_exact(4) {
        assert!((frame[0] - 0.5).abs() < 0.01, "{frame:?}");
        assert_eq!(frame[0], frame[1]);
        assert_eq!(frame[2..], [0.0, 0.0]);
    }
    assert_eq!(monitor.dropouts(), 0);
    assert_eq!(health.input_calls.load(Ordering::Relaxed), 200);
    assert_eq!(health.output_calls.load(Ordering::Relaxed), 200);
    health.begin();
    assert_eq!(health.input_calls.load(Ordering::Relaxed), 0);
    assert_eq!(health.output_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn a_block_larger_than_the_scratch_space_is_fully_played() {
    let (mut input, mut output, ..) = path(0, Box::new(Double));
    let mut played = vec![9.0; 3 * BLOCK + 5];
    for _ in 0..50 {
        let mut voice = vec![0.25; 3 * BLOCK + 5];
        call(&mut input, [(1, &mut voice), (1, &mut [])], None);
        played.fill(9.0);
        call(&mut output, [(1, &mut played), (1, &mut [])], None);
    }
    assert!(played.iter().all(|s| (s - 0.5).abs() < 0.01));
}

#[test]
fn counts_blocks_the_device_skipped() {
    let (mut input, _, health, _) = path(0, Box::new(Double));
    for time in [1_000.0, 1_064.0, 1_128.0, 1_256.0, 1_320.0] {
        call(
            &mut input,
            [(1, &mut [0.1; BLOCK]), (1, &mut [])],
            Some(time),
        );
    }
    assert_eq!(health.skips.load(Ordering::Relaxed), 1);
}

#[test]
fn notices_a_mic_that_sends_only_zeros() {
    let (mut input, _, health, _) = path(0, Box::new(Double));
    let silent = || health.silent_frames.load(Ordering::Relaxed);
    for _ in 0..3 {
        call(&mut input, [(1, &mut [0.0; BLOCK]), (1, &mut [])], None);
    }
    assert_eq!(silent(), 3 * BLOCK as u64);
    call(&mut input, [(1, &mut [1.0e-6; BLOCK]), (1, &mut [])], None);
    assert_eq!(silent(), 0);
}

#[test]
fn the_callbacks_never_allocate() {
    let settings = Arc::new(SharedSettings::new(StripSettings::default()));
    let chain = MicChain::new(48_000.0, settings, None).unwrap();
    let (mut input, mut output, ..) = path(0, Box::new(chain));
    let (mut voice, mut played) = ([0.1; 2 * BLOCK], [0.0; 2 * BLOCK]);
    let before = ALLOCATIONS.with(Cell::get);
    for _ in 0..100 {
        call(&mut input, [(2, &mut voice), (1, &mut [])], Some(0.0));
        call(&mut output, [(2, &mut played), (1, &mut [])], Some(0.0));
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}
