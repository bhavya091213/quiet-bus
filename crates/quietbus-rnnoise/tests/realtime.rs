//! Checks that the audio thread's end of the worker never allocates.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::thread;
use std::time::{Duration, Instant};

use quietbus_core::denoise::Denoiser;
use quietbus_rnnoise::{BackendError, HopModel, WorkerDenoiser, HOP};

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

/// Copies the audio, and fails from the given hop on.
struct Copier {
    hops_left: usize,
}

impl HopModel for Copier {
    fn process_hop(
        &mut self,
        input: &[f32; HOP],
        output: &mut [f32; HOP],
    ) -> Result<(), BackendError> {
        *output = *input;
        self.hops_left = self.hops_left.saturating_sub(1);
        if self.hops_left == 0 {
            return Err(BackendError { code: 1 });
        }
        Ok(())
    }
    fn skip_hop(&mut self, _: &[f32; HOP]) {}
    fn delay_frames(&self) -> usize {
        0
    }
    fn reset(&mut self) {}
}

fn worker(hops_until_failure: usize) -> WorkerDenoiser {
    let accelerator = Box::new(Copier {
        hops_left: hops_until_failure,
    });
    let cpu = Box::new(Copier {
        hops_left: usize::MAX,
    });
    WorkerDenoiser::new(accelerator, cpu).unwrap()
}

/// Runs one block and returns whether it brought back the voice.
fn play(denoiser: &mut WorkerDenoiser, frames: usize) -> bool {
    let input = [0.5; 1_000];
    let mut output = [0.0; 1_000];
    let output = &mut output[..frames];
    let before = ALLOCATIONS.with(Cell::get);
    let ok = denoiser.process(&input[..frames], output).is_ok();
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
    ok && output.iter().all(|s| *s == 0.5)
}

fn reset(denoiser: &mut WorkerDenoiser) {
    let before = ALLOCATIONS.with(Cell::get);
    denoiser.reset();
    assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn a_worker_that_keeps_up_or_fails_never_allocates_on_the_audio_thread() {
    let mut denoiser = worker(20);
    let start = Instant::now();
    let mut clean = 0;
    while (clean < 50 || denoiser.status().fallback().is_none())
        && start.elapsed() < Duration::from_secs(20)
    {
        clean += usize::from(play(&mut denoiser, 441));
        thread::sleep(Duration::from_millis(5));
    }
    assert!(clean >= 50, "{clean}");
    assert!(denoiser.status().fallback().is_some());
    reset(&mut denoiser);
}

#[test]
fn full_queues_and_late_hops_never_allocate_on_the_audio_thread() {
    let mut denoiser = worker(usize::MAX);
    // Far faster than real time, so the worker cannot keep up.
    for round in 0..200 {
        for frames in [1, 64, 128, 441, 480, 1_000] {
            play(&mut denoiser, frames);
        }
        if round % 50 == 49 {
            reset(&mut denoiser);
        }
    }
    assert!(denoiser.status().missed_hops() > 0);
}
