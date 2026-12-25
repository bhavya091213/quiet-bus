//! Checks that a remover never allocates on the audio thread.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};
use quietbus_mixer::{NoiseAmounts, NoiseFactory, NoiseRequest, StripId};
use quietbus_noise::{NoiseOptions, NoiseRemoval};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller keeps the promises `System.alloc` needs.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn nothing_allocates_while_a_model_loads_arrives_and_runs() {
    let input = vec![0.1; 4_096];
    let mut output = vec![0.0; 4_096];
    for (room_profile, model) in [
        (true, NeuralModel::None),
        (false, NeuralModel::RnNoise),
        (true, NeuralModel::RnNoise),
        (true, NeuralModel::DeepFilterNet3),
    ] {
        let noise = NoiseRemoval::new(NoiseOptions {
            max_block: input.len(),
            ..NoiseOptions::default()
        });
        let settings = DenoiseSettings {
            room_profile,
            model,
            ..DenoiseSettings::default()
        };
        let request = NoiseRequest {
            strip: StripId::Mic,
            channel: 0,
            sample_rate: 48_000.0,
            settings,
            amounts: Arc::new(NoiseAmounts::new(&settings)),
            room_profile: None,
        };
        let mut denoiser = noise.build(request).unwrap().unwrap();
        if room_profile {
            noise.start_learning().unwrap();
        }
        // First while it may still be loading, then with the model.
        for _ in 0..2 {
            for length in [0, 1, 64, 1_023, 2_050, 4_096] {
                let before = ALLOCATIONS.with(Cell::get);
                let _ = denoiser.process(&input[..length], &mut output[..length]);
                denoiser.reset();
                let after = ALLOCATIONS.with(Cell::get);
                assert_eq!(after, before, "{model:?} with {length} samples");
            }
            while noise.is_loading(&StripId::Mic) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(noise.problem(&StripId::Mic), None);
    }
}
