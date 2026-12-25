//! Checks that nothing the mixer puts on an audio thread allocates.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use common::plugins::FakePlugin;
use common::{mixer, strip_of, Computer, FakeNoise, Kind};
use quietbus_core::denoise::NeuralModel;
use quietbus_mixer::{Mixer, Offered, PluginBoard, StripConfig, StripId};
use quietbus_plugins::PluginRack;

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

fn cleaned(mut config: StripConfig) -> StripConfig {
    config.noise.model = NeuralModel::RnNoise;
    config
}

#[test]
fn processing_never_allocates_at_any_block_length() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    assert!(mixer.change_strip(&StripId::Mic, cleaned(StripConfig::for_mic())));
    let discord = cleaned(StripConfig::for_app());
    assert!(mixer.change_strip(&strip_of("Discord"), discord));
    mixer.set_mic_on(true);
    mixer.set_apps_on(true);
    let kinds = computer.open();
    assert_eq!(kinds.len(), 4, "mic, output, Discord, Spotify");

    // Longer than the scratch buffers, and an odd one with half a frame.
    let mut audio = vec![0.3_f32; 8_192];
    for kind in &kinds {
        let is_this = |k: &Kind| k == kind;
        for length in [0, 1, 64, 1_023, 2_050, 8_192] {
            let before = ALLOCATIONS.with(Cell::get);
            computer.process(is_this, &mut audio[..length]);
            let after = ALLOCATIONS.with(Cell::get);
            assert_eq!(after, before, "{kind:?} with {length} samples");
        }
    }

    // Shutting, staying shut and opening again.
    let line = mixer.snapshot().mic.strip.line;
    let hold = line.hold();
    let before = ALLOCATIONS.with(Cell::get);
    computer.process(|k| matches!(k, Kind::Mic(_)), &mut audio);
    assert_eq!(audio.last(), Some(&0.0));
    drop(hold);
    computer.process(|k| matches!(k, Kind::Mic(_)), &mut audio);
    let after = ALLOCATIONS.with(Cell::get);
    assert_eq!(after, before, "while held");
}

#[test]
fn plugins_never_allocate_while_they_play_or_are_replaced() {
    for model in [NeuralModel::None, NeuralModel::RnNoise] {
        let computer = Computer::new();
        let board = Arc::new(PluginBoard::default());
        let noise = Arc::new(FakeNoise::default());
        let platform = Box::new(computer.clone());
        let mut mixer = Mixer::with_plugins(platform, noise, None, Arc::clone(&board));
        for id in board.strips() {
            let mut config = StripConfig::for_app();
            config.noise.model = model;
            assert!(mixer.change_strip(&id, config));
        }
        mixer.set_mic_on(true);
        mixer.set_apps_on(true);
        let mut audio = vec![0.3_f32; 8_192];
        for gain in [2.0, 3.0] {
            for id in board.strips() {
                let plugins = board.strip(&id).unwrap();
                let mut rack = PluginRack::new();
                rack.push(Box::new(FakePlugin { gain, delay: 0 }));
                let chain = rack.prepare(plugins.format().unwrap()).unwrap();
                assert_eq!(plugins.offer(chain), Offered::Playing);
            }
            for kind in computer.open() {
                let before = ALLOCATIONS.with(Cell::get);
                computer.process(|k| *k == kind, &mut audio);
                let after = ALLOCATIONS.with(Cell::get);
                assert_eq!(after, before, "{kind:?} with {model:?}");
            }
        }
    }
}

#[test]
fn a_host_can_keep_the_mixer_on_its_own_thread() {
    let (mut mixer, _) = mixer(&Computer::new());
    let snapshot = std::thread::spawn(move || {
        mixer.set_mic_on(true);
        mixer.snapshot()
    });
    assert!(snapshot.join().unwrap().mic.is_on);
}
