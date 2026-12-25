//! The worker inside the real mic chain.

use quietbus_core::mic_chain::MicChain;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{SharedSettings, StripSettings};

use super::super::*;
use super::rig::{Act, Fake, DELAY};

/// The most the test voice moves in one frame. A switch between raw and clean
/// audio may start this far off, because it continues from the last sample.
const ONE_STEP: f32 = 0.4 * 0.013 + 0.2 * 0.0021 + 1.0e-4;

struct ByHand(AudioEnd);

impl Denoiser for ByHand {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        self.0.process(input, output)
    }
    fn latency_frames(&self) -> usize {
        self.0.latency_frames()
    }
    fn sample_rate(&self) -> f32 {
        SAMPLE_RATE
    }
    fn reset(&mut self) {
        self.0.reset();
    }
}

fn voice(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| (n as f32 * 0.013).sin() * 0.4 + (n as f32 * 0.0021).sin() * 0.2)
        .collect()
}

#[test]
fn the_voice_never_skips_or_repeats_whatever_goes_wrong() {
    let plain = StripSettings {
        high_pass_on: 0.0,
        ..StripSettings::default()
    };
    let script: Vec<Act> = (0..120)
        .map(|hop| if hop == 100 { Act::Fail } else { Act::Clean })
        .collect();
    for size in [1, 64, 128, 441, 480, 1_000] {
        let (accelerator, _log) = Fake::boxed(1.0, DELAY, &script);
        let (cpu, _cpu_log) = Fake::boxed(1.0, DELAY, &[]);
        let (audio, mut engine, shared) = connect(accelerator, cpu).unwrap();
        let settings = Arc::new(SharedSettings::new(plain));
        let mut chain =
            MicChain::new(SAMPLE_RATE, settings, Some(Box::new(ByHand(audio)))).unwrap();
        let input = voice(200 * HOP);
        let mut heard = input.clone();
        let mut played = 0;
        for block in heard.chunks_mut(size) {
            chain.process(block);
            played += block.len();
            // The worker is stuck for four hops.
            if !(40 * HOP..44 * HOP).contains(&played) {
                while engine.step() {}
            }
        }
        let delay = chain.latency_frames();
        assert!(delay >= 2 * HOP + DELAY);
        let worst = (delay..heard.len())
            .map(|n| (heard[n] - input[n - delay]).abs())
            .fold(0.0, f32::max);
        assert!(worst < ONE_STEP, "block {size}: {worst}");
        let status = DenoiserStatus::worker(shared);
        assert!(status.missed_hops() > 0);
        assert!(status.fallback().is_some());
    }
}
