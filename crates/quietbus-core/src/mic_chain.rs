//! Mono microphone path: noise removal, then the channel strip.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use quietbus_dsp::{ChannelStrip, SharedSettings, StripError};

use crate::denoise::Denoiser;
use crate::processor::BlockProcessor;

const SCRATCH_FRAMES: usize = 1_024;

/// Processes a mono mic. If noise removal fails, the raw voice goes through.
pub struct MicChain {
    denoiser: Option<Box<dyn Denoiser>>,
    strip: ChannelStrip,
    scratch: Vec<f32>,
    failures: Arc<AtomicU32>,
}

impl MicChain {
    /// Builds the chain. Pass `None` to run without noise removal.
    ///
    /// # Errors
    /// Returns an error when the sample rate is not supported.
    pub fn new(
        sample_rate: f32,
        settings: Arc<SharedSettings>,
        denoiser: Option<Box<dyn Denoiser>>,
    ) -> Result<Self, StripError> {
        Ok(Self {
            denoiser,
            strip: ChannelStrip::new(sample_rate, 1, settings)?,
            scratch: vec![0.0; SCRATCH_FRAMES],
            failures: Arc::new(AtomicU32::new(0)),
        })
    }

    /// Counts blocks that fell back to the raw mic. The UI can read it any time.
    #[must_use]
    pub fn failure_counter(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.failures)
    }
}

impl BlockProcessor for MicChain {
    fn process(&mut self, mono: &mut [f32]) {
        if let Some(denoiser) = &mut self.denoiser {
            for block in mono.chunks_mut(SCRATCH_FRAMES) {
                let clean = &mut self.scratch[..block.len()];
                let result = denoiser.process(block, clean);
                if result.is_ok() && clean.iter().all(|s| s.is_finite()) {
                    block.copy_from_slice(clean);
                } else {
                    self.failures.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        self.strip.process(mono);
    }

    fn latency_frames(&self) -> usize {
        let denoise = self.denoiser.as_ref().map_or(0, |d| d.latency_frames());
        denoise + self.strip.latency_frames()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::denoise::DenoiseFailed;
    use quietbus_dsp::StripSettings;

    enum Behaviour {
        Silence,
        Fail,
        Nan,
    }

    struct Fake(Behaviour);

    impl Denoiser for Fake {
        fn process(&mut self, _: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
            match self.0 {
                Behaviour::Silence => output.fill(0.0),
                Behaviour::Nan => output.fill(f32::NAN),
                Behaviour::Fail => {
                    output.fill(0.0);
                    return Err(DenoiseFailed);
                }
            }
            Ok(())
        }

        fn latency_frames(&self) -> usize {
            960
        }
    }

    /// Runs a tone through the chain; returns (output peak, fallback count).
    fn run(behaviour: Behaviour) -> (f32, u32) {
        let settings = Arc::new(SharedSettings::new(StripSettings::default()));
        let mut chain = MicChain::new(48_000.0, settings, Some(Box::new(Fake(behaviour)))).unwrap();
        let failures = chain.failure_counter();
        let mut block: Vec<f32> = (0..4_800).map(|n| (n as f32 * 0.1).sin() * 0.5).collect();
        chain.process(&mut block);
        let peak = block.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        (peak, failures.load(Ordering::Relaxed))
    }

    #[test]
    fn uses_the_denoised_audio_when_it_works() {
        assert_eq!(run(Behaviour::Silence), (0.0, 0));
    }

    #[test]
    fn raw_voice_goes_through_when_noise_removal_breaks() {
        for behaviour in [Behaviour::Fail, Behaviour::Nan] {
            let (peak, failures) = run(behaviour);
            assert!(peak > 0.4);
            assert_eq!(failures, 5);
        }
    }

    #[test]
    fn reports_the_delay_of_every_stage() {
        let settings = Arc::new(SharedSettings::new(StripSettings::default()));
        let build = |denoiser| MicChain::new(48_000.0, Arc::clone(&settings), denoiser).unwrap();
        let without = build(None).latency_frames();
        let with = build(Some(Box::new(Fake(Behaviour::Silence)))).latency_frames();
        assert_eq!(with, without + 960);
        assert!(without <= 48, "the strip alone must stay within 1 ms");
    }
}
