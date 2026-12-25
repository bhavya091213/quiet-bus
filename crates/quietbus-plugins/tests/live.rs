//! Replacing plugins under a running stream.

use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;
use quietbus_plugins::host::*;
use quietbus_plugins::{LiveChain, PluginChain, PluginRack};

const FORMAT: StreamFormat = StreamFormat {
    sample_rate: 48_000.0,
    channels: 2,
};

/// Multiplies by a number and reports a delay without having one.
struct Gain(f32, usize);

struct Audio(f32);

impl PluginProcessor for Audio {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), ProcessError> {
        for (from, to) in input.iter().zip(output) {
            *to = from * self.0;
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
            processor: Box::new(Audio(self.0)),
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

#[allow(clippy::unwrap_used)] // The fake never refuses.
fn chain(gain: f32, delay: usize) -> PluginChain {
    let mut rack = PluginRack::new();
    rack.push(Box::new(Gain(gain, delay)));
    rack.prepare(FORMAT).ok().unwrap()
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
