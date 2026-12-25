//! Runs real VST3 plugins through the chain, as an audio thread would.
#![allow(unsafe_code)] // Needed only to count allocations.
#![allow(clippy::unwrap_used)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::effect;
use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;
use quietbus_plugins::host::{PluginError, PluginInstance};
use quietbus_plugins::{Fault, LiveChain, PluginRack, RackEvent};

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
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const MONO: StreamFormat = StreamFormat {
    sample_rate: 48_000.0,
    channels: 1,
};
const STEREO: StreamFormat = StreamFormat {
    sample_rate: 48_000.0,
    channels: 2,
};

fn sine(len: usize) -> Vec<f32> {
    (0..len).map(|i| (i as f32 * 0.02).sin() * 0.5).collect()
}

/// Largest step between neighbours; the test sine alone makes 0.01.
fn biggest_step(samples: &[f32]) -> f32 {
    let steps = samples.windows(2).map(|w| (w[1] - w[0]).abs());
    steps.fold(0.0, f32::max)
}

#[test]
fn a_setting_reaches_the_plugin() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Gain"));
    let mut chain = rack.prepare(STEREO).unwrap();
    rack.plugin(id).unwrap().set_parameter(0, 0.5).unwrap();
    let mut block = vec![0.8; 5_000];
    chain.process(&mut block);
    assert!(block.iter().all(|s| (s - 0.4).abs() < 1.0e-6));
    let refused = rack.plugin(id).unwrap().set_parameter(9, 0.5);
    assert_eq!(refused, Err(PluginError::Parameter(9)));
}

#[test]
fn delays_add_up_and_are_true() {
    let mut rack = PluginRack::new();
    rack.push(effect("Delay"));
    rack.push(effect("Gain"));
    rack.push(effect("Delay"));
    let mut chain = rack.prepare(MONO).unwrap();
    assert_eq!(chain.latency_frames(), 128);
    let each: Vec<usize> = rack.slots().iter().map(|s| s.latency_frames).collect();
    assert_eq!(each, [64, 0, 64]);
    assert!((rack.slots()[0].latency_ms - 1.333).abs() < 0.001);
    let mut block = vec![0.0; 3_000];
    block[0] = 1.0;
    chain.process(&mut block);
    assert_eq!(block.iter().position(|s| *s > 0.5), Some(128));
}

#[test]
fn bypass_is_smooth_and_keeps_the_delay() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Delay"));
    rack.plugin(id).unwrap().set_parameter(0, 0.0).unwrap();
    let mut chain = rack.prepare(MONO).unwrap();
    let input = sine(9_600);
    let mut heard = input.clone();
    for (index, block) in heard.chunks_mut(480).enumerate() {
        rack.set_bypass(id, index >= 10).unwrap();
        chain.process(block);
    }
    assert!(heard[..4_800].iter().all(|s| *s == 0.0));
    assert!(biggest_step(&heard) < 0.02);
    for (out, dry) in heard[6_000..].iter().zip(&input[6_000 - 64..]) {
        assert!((out - dry).abs() < 1.0e-5);
    }
}

#[test]
fn a_new_delay_is_announced_and_used_after_a_restart() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Shifting"));
    let chain = rack.prepare(MONO).unwrap();
    assert_eq!(chain.latency_frames(), 64);
    assert!(rack.poll().is_empty());
    rack.plugin(id).unwrap().set_parameter(1, 1.0).unwrap();
    assert_eq!(rack.poll(), [RackEvent::RestartNeeded(id)]);
    assert_eq!(chain.latency_frames(), 64);
    assert_eq!(rack.prepare(MONO).unwrap().latency_frames(), 256);
    assert_eq!(rack.slots()[0].latency_frames, 256);
}

#[test]
fn a_delay_announced_while_starting_needs_no_restart() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Restless"));
    for _ in 0..3 {
        assert_eq!(rack.prepare(MONO).unwrap().latency_frames(), 64);
        assert!(rack.poll().is_empty());
    }
    // Preparing answers a wish for a restart, but not one for a reload.
    rack.plugin(id).unwrap().set_parameter(1, 1.0).unwrap();
    rack.prepare(MONO).unwrap();
    assert_eq!(rack.poll(), [RackEvent::ReloadNeeded(id)]);
    assert!(rack.poll().is_empty());
}

#[test]
fn settings_that_appear_on_connecting_work() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Split"));
    let mut chain = rack.prepare(STEREO).unwrap();
    let plugin = rack.plugin(id).unwrap();
    assert_eq!(plugin.parameters().len(), 2);
    plugin.set_parameter(0, 0.5).unwrap();
    let mut block = [0.8; 64];
    chain.process(&mut block);
    assert!(block.iter().all(|s| (s - 0.4).abs() < 1.0e-6));
    // This one makes the plugin turn its own gain, as its window would.
    rack.plugin(id).unwrap().set_parameter(1, 0.25).unwrap();
    let mut block = [0.8; 64];
    chain.process(&mut block);
    assert!(block.iter().all(|s| (s - 0.2).abs() < 1.0e-6));
}

#[test]
fn a_change_survives_a_failed_block() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Hiccup"));
    let mut chain = rack.prepare(MONO).unwrap();
    rack.plugin(id).unwrap().set_parameter(0, 0.25).unwrap();
    // The plugin refuses the first of these blocks.
    let mut heard = [1.0; 9_600];
    heard.chunks_mut(480).for_each(|b| chain.process(b));
    assert!(heard[9_000..].iter().all(|s| *s == 0.25));
}

#[test]
fn saving_during_a_block_keeps_the_change_in_it() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Slow"));
    let mut chain = rack.prepare(MONO).unwrap();
    rack.plugin(id).unwrap().set_parameter(0, 0.25).unwrap();
    let audio = std::thread::spawn(move || chain.process(&mut [1.0; 64]));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let saved = rack.plugin(id).unwrap().save_state().unwrap();
    audio.join().unwrap();
    rack.plugin(id).unwrap().set_parameter(0, 1.0).unwrap();
    rack.plugin(id).unwrap().restore_state(&saved).unwrap();
    let mut block = [1.0; 64];
    rack.prepare(MONO).unwrap().process(&mut block);
    assert_eq!(block, [0.25; 64]);
}

fn plays_dry_after(name: &str, blocks: usize, fault: Fault) {
    let mut rack = PluginRack::new();
    let id = rack.push(effect(name));
    let mut chain = rack.prepare(MONO).unwrap();
    let input = sine(48_000);
    let mut heard = input.clone();
    for (index, block) in heard.chunks_mut(480).enumerate() {
        if index == 5 {
            rack.plugin(id).unwrap().set_parameter(1, 1.0).unwrap();
        }
        chain.process(block);
        assert_eq!(rack.slots()[0].fault.is_some(), index >= 4 + blocks);
    }
    // The switch may bend the wave for a moment, by no more than one step.
    let differences = heard.iter().zip(&input).map(|(a, b)| (a - b).abs());
    assert!(differences.fold(0.0, f32::max) < 0.011);
    assert_eq!(heard[24_000..], input[24_000..]);
    assert_eq!(rack.poll(), [RackEvent::Faulted(id, fault)]);
    assert!(rack.poll().is_empty());
}

#[test]
fn a_plugin_with_bad_samples_is_switched_off() {
    plays_dry_after("Not a number", 1, Fault::BadSamples);
}

#[test]
fn a_plugin_that_keeps_failing_is_switched_off() {
    plays_dry_after("Failing", 10, Fault::KeepsFailing);
}

#[test]
fn a_removed_plugin_leaves_the_running_chain_smoothly() {
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Delay"));
    rack.plugin(id).unwrap().set_parameter(0, 0.0).unwrap();
    let mut chain = rack.prepare(MONO).unwrap();
    let mut heard = sine(9_600);
    let (before, after) = heard.split_at_mut(4_830);
    chain.process(before);
    rack.remove(id).unwrap();
    chain.process(after);
    assert!(biggest_step(&heard) < 0.02);
    assert!(heard[6_000..].iter().any(|s| *s > 0.4));
}

#[test]
fn removing_plugins_while_another_thread_plays_is_safe() {
    let mut rack = PluginRack::new();
    let ids = [rack.push(effect("Gain")), rack.push(effect("Delay"))];
    let mut chain = rack.prepare(STEREO).unwrap();
    let audio = std::thread::spawn(move || {
        for _ in 0..20_000 {
            let mut block = [0.25; 256];
            chain.process(&mut block);
            assert!(block.iter().all(|s| s.is_finite()));
        }
    });
    for id in ids {
        std::thread::sleep(std::time::Duration::from_millis(5));
        rack.remove(id).unwrap();
    }
    audio.join().unwrap();
}

#[test]
fn a_stereo_plugin_works_on_a_mono_mic() {
    let mut rack = PluginRack::new();
    rack.push(effect("Stereo only"));
    let mut block = sine(480);
    rack.prepare(MONO).unwrap().process(&mut block);
    assert_eq!(block, sine(480));
}

#[test]
fn state_survives_even_if_no_audio_ran() {
    let mut first = effect("Gain");
    first.set_parameter(0, 0.25).unwrap();
    let saved = first.save_state().unwrap();
    let mut rack = PluginRack::new();
    let id = rack.push(effect("Gain"));
    rack.plugin(id).unwrap().restore_state(&saved).unwrap();
    let mut block = [1.0; 64];
    rack.prepare(MONO).unwrap().process(&mut block);
    assert_eq!(block, [0.25; 64]);
    // The plugin itself knows the value now, without our help.
    let saved = rack.plugin(id).unwrap().save_state().unwrap();
    assert_eq!(saved.len(), 4 + 16 + 4 + 8 + 4);

    assert_eq!(
        effect("Delay").restore_state(&saved),
        Err(PluginError::State)
    );
    for cut in 0..saved.len() {
        assert_eq!(first.restore_state(&saved[..cut]), Err(PluginError::State));
    }
}

#[test]
fn processing_never_allocates() {
    let mut rack = PluginRack::new();
    let ids = ["Delay", "Not a number", "Hiccup"].map(|name| rack.push(effect(name)));
    let mut chain = rack.prepare(STEREO).unwrap();
    let mut block = sine(6_000);
    for round in 0..20 {
        let value = f64::from(u8::from(round == 10));
        rack.plugin(ids[1])
            .unwrap()
            .set_parameter(1, value)
            .unwrap();
        rack.plugin(ids[2]).unwrap().set_parameter(0, 0.5).unwrap();
        rack.set_bypass(ids[0], round % 2 == 0).unwrap();
        let before = ALLOCATIONS.with(Cell::get);
        chain.process(&mut block);
        assert_eq!(ALLOCATIONS.with(Cell::get), before);
    }
}

#[test]
fn replacing_a_live_chain_neither_allocates_nor_frees() {
    let format = StreamFormat {
        sample_rate: 48_000.0,
        channels: 2,
    };
    let empty = || PluginRack::new().prepare(format).ok().unwrap();
    let (mut live, feed) = LiveChain::new(empty());
    let mut block = vec![0.1; 256];
    for _ in 0..10 {
        assert!(feed.offer(empty()).is_ok());
        let before = ALLOCATIONS.with(Cell::get);
        live.process(&mut block);
        assert_eq!(ALLOCATIONS.with(Cell::get), before);
    }
}

/// Real VST3 plugins are exchanged while another thread plays them.
#[test]
fn a_playing_plugin_can_be_replaced_without_a_click() {
    let mut rack = PluginRack::new();
    let mut id = rack.push(effect("Gain"));
    let (mut live, feed) = LiveChain::new(rack.prepare(STEREO).ok().unwrap());
    let is_done = std::sync::atomic::AtomicBool::new(false);
    let output = std::thread::scope(|scope| {
        let player = scope.spawn(|| {
            let mut output = Vec::new();
            while !is_done.load(std::sync::atomic::Ordering::Acquire) {
                let mut block = [0.25_f32; 256];
                live.process(&mut block);
                output.extend(block);
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            output
        });
        for round in 0..20 {
            let next = rack.push(effect("Gain"));
            let gain = if round % 2 == 0 { 0.2 } else { 0.9 };
            rack.plugin(next).unwrap().set_parameter(0, gain).unwrap();
            rack.remove(id).unwrap();
            id = next;
            assert!(feed.offer(rack.prepare(STEREO).ok().unwrap()).is_ok());
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        is_done.store(true, std::sync::atomic::Ordering::Release);
        player.join().unwrap()
    });
    let left: Vec<f32> = output.iter().step_by(2).copied().collect();
    let (low, high) = left
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), s| (l.min(*s), h.max(*s)));
    assert!(high - low > 0.05, "the plugins were heard: {low} to {high}");
    assert!(biggest_step(&left) < 0.01, "{}", biggest_step(&left));
}
