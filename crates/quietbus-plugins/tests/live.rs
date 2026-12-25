//! Replacing plugins under a running stream.

use std::sync::Arc;

use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};
use quietbus_plugins::host::*;
use quietbus_plugins::{Fault, LiveChain, PluginChain, PluginRack};

const FORMAT: StreamFormat = StreamFormat {
    sample_rate: 48_000.0,
    channels: 2,
};

/// Multiplies by a number and reports a delay without having one. The last
/// number is how much of its output it feeds back: above 1 it is unstable.
struct Gain(f32, usize, f32);

struct Audio {
    gain: f32,
    feedback: f32,
    held: [f32; 2],
}

impl PluginProcessor for Audio {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), ProcessError> {
        for (from, to) in input.chunks(2).zip(output.chunks_mut(2)) {
            for ((from, to), held) in from.iter().zip(to).zip(&mut self.held) {
                *held = from * self.gain + *held * self.feedback;
                *to = *held;
            }
        }
        Ok(())
    }
}

#[allow(unsafe_code)] // Only to match the trait.
impl PluginInstance for Gain {
    fn name(&self) -> &str {
        "Gain"
    }
    fn activate(&mut self, _: AudioConfig) -> Result<Activated, PluginError> {
        Ok(Activated {
            processor: Box::new(Audio {
                gain: self.0,
                feedback: self.2,
                held: [0.0; 2],
            }),
            latency_frames: self.1,
        })
    }
    fn deactivate(&mut self) -> Result<(), PluginError> {
        Ok(())
    }
    fn parameters(&self) -> Vec<ParameterInfo> {
        Vec::new()
    }
    fn parameter(&self, _: u32) -> f64 {
        0.0
    }
    fn set_parameter(&mut self, id: u32, _: f64) -> Result<(), PluginError> {
        Err(PluginError::Parameter(id))
    }
    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        Ok(Vec::new())
    }
    fn restore_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
    fn take_requests(&mut self) -> Requests {
        Requests::default()
    }
    unsafe fn open_editor(&mut self, _: *mut std::ffi::c_void) -> Result<(u32, u32), PluginError> {
        Err(PluginError::Unsupported("no editor".into()))
    }
    fn close_editor(&mut self) {}
}

fn chain(gain: f32, delay: usize) -> PluginChain {
    rack_with(Gain(gain, delay, 0.0)).1
}

#[allow(clippy::unwrap_used)] // The fake never refuses.
fn rack_with(plugin: Gain) -> (PluginRack, PluginChain) {
    let mut rack = PluginRack::new();
    rack.push(Box::new(plugin));
    let chain = rack.prepare(FORMAT).ok().unwrap();
    (rack, chain)
}

/// Plays a constant 0.5 and returns the output.
fn play(live: &mut LiveChain, frames: usize) -> Vec<f32> {
    let mut audio = vec![0.5; frames * 2];
    audio.chunks_mut(128).for_each(|b| live.process(b));
    audio
}

#[test]
fn a_new_chain_takes_over_without_a_click() {
    let (mut live, feed) = LiveChain::new(chain(1.0, 0));
    assert_eq!(play(&mut live, 128), vec![0.5; 256]);
    assert!(feed.offer(chain(0.2, 0)).is_ok());
    let audio = play(&mut live, 960);
    let steps = audio.chunks(2).zip(audio.chunks(2).skip(1));
    let worst = steps.map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0, f32::max);
    assert!((audio[0] - 0.5).abs() < 1.0e-6 && worst < 0.003, "{worst}");
    assert!((audio[1_919] - 0.1).abs() < 1.0e-6);
}

#[test]
fn another_delay_or_format_is_refused() {
    let (live, feed) = LiveChain::new(chain(1.0, 64));
    assert_eq!(live.latency_frames(), 64);
    assert!(feed.offer(chain(1.0, 65)).is_err());
    assert!(feed.offer(chain(1.0, 64)).is_ok());
}

#[test]
fn the_newest_of_several_offers_wins() {
    let (mut live, feed) = LiveChain::new(chain(1.0, 0));
    for gain in [0.2, 0.4, 0.6] {
        assert!(feed.offer(chain(gain, 0)).is_ok());
    }
    assert!((play(&mut live, 960)[1_919] - 0.3).abs() < 1.0e-6);
    assert!(feed.offer(chain(0.8, 0)).is_ok());
    assert!((play(&mut live, 960)[1_919] - 0.4).abs() < 1.0e-6);
}

#[test]
fn a_dropped_stream_leaves_its_newest_chain() {
    let (live, feed) = LiveChain::new(chain(1.0, 0));
    assert!(feed.reclaim().is_none());
    assert!(feed.offer(chain(0.2, 0)).is_ok());
    drop(live);
    let (mut live, _feed) = LiveChain::new(feed.reclaim().unwrap());
    assert!((play(&mut live, 960)[1_919] - 0.1).abs() < 1.0e-6);
    assert!(feed.reclaim().is_none());
}

#[test]
fn offers_from_another_thread_are_safe() {
    let (mut live, feed) = LiveChain::new(chain(1.0, 0));
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for _ in 0..500 {
                assert!(feed.offer(chain(1.0, 0)).is_ok());
            }
        });
        for _ in 0..500 {
            assert!(play(&mut live, 128)
                .iter()
                .all(|s| (s - 0.5).abs() < 1.0e-5));
        }
    });
}

/// Feedbacks that overflow within one block, soon and slowly.
const UNSTABLE: [f32; 4] = [8.0, 1.5, 1.05, -1.05];

/// Plays until the plugin is switched off for its bad samples. Every block up
/// to then must be finite. The last one is where the audio passes it by.
fn play_until_fault(live: &mut LiveChain, rack: &PluginRack) -> Vec<f32> {
    for _ in 0..1_000 {
        let block = play(live, 64);
        assert!(block.iter().all(|s| s.is_finite()));
        if rack.slots()[0].fault.is_some() {
            assert_eq!(rack.slots()[0].fault, Some(Fault::BadSamples));
            return block;
        }
    }
    unreachable!("the plugin never overflowed")
}

#[test]
fn an_unstable_plugin_is_passed_by_within_ten_milliseconds() {
    for feedback in UNSTABLE {
        let (rack, chain) = rack_with(Gain(1.0, 0, feedback));
        let (mut live, _feed) = LiveChain::new(chain);
        let edge = play_until_fault(&mut live, &rack);
        assert!(edge.iter().all(|s| s.abs() < 3.0), "{feedback}");
        play(&mut live, 480);
        assert_eq!(play(&mut live, 480), vec![0.5; 960], "{feedback}");
    }
}

#[test]
fn replacing_an_unstable_plugin_brings_the_sound_back() {
    for feedback in UNSTABLE {
        let (_rack, unstable) = rack_with(Gain(1.0, 0, feedback));
        let (mut live, feed) = LiveChain::new(unstable);
        // Loud by now, and for some of them not yet a fault.
        play(&mut live, 256);
        assert!(feed.offer(chain(1.0, 0)).is_ok());
        play(&mut live, 512);
        assert_eq!(play(&mut live, 480), vec![0.5; 960], "{feedback}");
    }
}

#[test]
fn a_strip_is_heard_again_after_its_plugin_became_unstable() {
    for feedback in UNSTABLE {
        let (rack, chain) = rack_with(Gain(1.0, 0, feedback));
        let (mut live, _feed) = LiveChain::new(chain);
        let settings = StripSettings {
            high_pass_on: 0.0,
            ..StripSettings::default()
        };
        let settings = Arc::new(SharedSettings::new(settings));
        let mut strip = ChannelStrip::new(FORMAT.sample_rate, 2, settings).unwrap();
        let mut heard = Vec::new();
        for start in (0..96_000).step_by(64) {
            let sine = |frame: usize| 0.1 * (frame as f32 * 0.0576).sin();
            let mut block: Vec<f32> = (start..start + 64).flat_map(|f| [sine(f); 2]).collect();
            live.process(&mut block);
            strip.process(&mut block);
            heard.extend(block);
        }
        assert_eq!(rack.slots()[0].fault, Some(Fault::BadSamples));
        let end = &heard[heard.len() - 9_600..];
        let highest = end.iter().copied().fold(f32::MIN, f32::max);
        let lowest = end.iter().copied().fold(f32::MAX, f32::min);
        assert!(
            highest > 0.05 && lowest < -0.05,
            "{feedback}: {lowest} to {highest}"
        );
        assert!(
            (highest + lowest).abs() < 0.02,
            "{feedback}: {lowest} to {highest}"
        );
    }
}

#[test]
fn bad_input_leaves_no_trace_when_a_chain_is_replaced() {
    for bad in [f32::NAN, f32::INFINITY, 1.0e30] {
        // An empty chain passes audio on unchecked.
        let empty = PluginRack::new().prepare(FORMAT).ok().unwrap();
        let (mut live, feed) = LiveChain::new(empty);
        live.process(&mut [bad; 128]);
        assert!(feed.offer(chain(1.0, 0)).is_ok());
        play(&mut live, 512);
        assert_eq!(play(&mut live, 480), vec![0.5; 960], "{bad}");
    }
}
