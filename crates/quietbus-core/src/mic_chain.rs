//! Mono microphone path: noise removal, an optional insert, then the channel strip.

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use quietbus_dsp::{sanitise, ChannelStrip, SharedSettings, StripError};

use crate::declick::Declick;
use crate::denoise::Denoiser;
use crate::processor::BlockProcessor;

const SCRATCH_FRAMES: usize = 1_024;

/// Why a mic chain could not be built.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MicChainError {
    /// The channel strip refused the format.
    Strip(StripError),
    /// The noise model only works at another sample rate.
    ModelRate {
        /// What the model needs.
        model: f32,
        /// What the stream has.
        stream: f32,
    },
}

impl fmt::Display for MicChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Strip(error) => error.fmt(f),
            Self::ModelRate { model, stream } => {
                write!(f, "the noise model needs {model} Hz, not {stream} Hz")
            }
        }
    }
}

impl std::error::Error for MicChainError {}

/// Processes a mono mic. If noise removal fails, the raw voice goes through at
/// the same delay, so nothing is skipped or repeated.
pub struct MicChain {
    denoise: Option<DenoiseStage>,
    insert: Option<Box<dyn BlockProcessor>>,
    strip: ChannelStrip,
    failures: Arc<AtomicU32>,
}

impl MicChain {
    /// Builds the chain. Pass `None` to run without noise removal.
    ///
    /// # Errors
    /// Returns an error when the strip or the model cannot use the sample rate.
    pub fn new(
        sample_rate: f32,
        settings: Arc<SharedSettings>,
        denoiser: Option<Box<dyn Denoiser>>,
    ) -> Result<Self, MicChainError> {
        let strip = ChannelStrip::new(sample_rate, 1, settings).map_err(MicChainError::Strip)?;
        if let Some(model) = denoiser.as_ref().map(|d| d.sample_rate()) {
            if model != sample_rate {
                return Err(MicChainError::ModelRate {
                    model,
                    stream: sample_rate,
                });
            }
        }
        let failures = Arc::new(AtomicU32::new(0));
        Ok(Self {
            denoise: denoiser.map(|d| DenoiseStage::new(d, sample_rate, Arc::clone(&failures))),
            insert: None,
            strip,
            failures,
        })
    }

    /// Runs a mono processor, such as the user's plugins, after noise removal
    /// and before the strip with its limiter. Its delay counts.
    #[must_use]
    pub fn with_insert(self, insert: Box<dyn BlockProcessor>) -> Self {
        Self {
            insert: Some(insert),
            ..self
        }
    }

    /// Counts blocks that fell back to the raw mic. The UI can read it any time.
    #[must_use]
    pub fn failure_counter(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.failures)
    }
}

impl BlockProcessor for MicChain {
    fn process(&mut self, mono: &mut [f32]) {
        if let Some(stage) = &mut self.denoise {
            for block in mono.chunks_mut(SCRATCH_FRAMES) {
                stage.process(block);
            }
        }
        if let Some(insert) = &mut self.insert {
            insert.process(mono);
        }
        self.strip.process(mono);
    }

    fn latency_frames(&self) -> usize {
        let denoise = self.denoise.as_ref().map_or(0, |s| s.dry_delay.len());
        let insert = self.insert.as_ref().map_or(0, |i| i.latency_frames());
        denoise + insert + self.strip.latency_frames()
    }
}

struct DenoiseStage {
    denoiser: Box<dyn Denoiser>,
    clean: Vec<f32>,
    /// Raw audio, held back as long as the model holds its own output.
    dry_delay: Vec<f32>,
    position: usize,
    /// Frames until the model has heard enough again after a reset.
    warming_up: usize,
    was_clean: bool,
    declick: Declick,
    failures: Arc<AtomicU32>,
}

impl DenoiseStage {
    fn new(denoiser: Box<dyn Denoiser>, sample_rate: f32, failures: Arc<AtomicU32>) -> Self {
        Self {
            clean: vec![0.0; SCRATCH_FRAMES],
            dry_delay: vec![0.0; denoiser.latency_frames()],
            denoiser,
            position: 0,
            warming_up: 0,
            was_clean: true,
            declick: Declick::new(sample_rate),
            failures,
        }
    }

    /// `block` holds at most `SCRATCH_FRAMES`.
    fn process(&mut self, block: &mut [f32]) {
        // One bad sample would otherwise stay in the model's memory for good.
        block.iter_mut().for_each(|s| *s = sanitise(*s));
        let clean = &mut self.clean[..block.len()];
        let succeeded = self.denoiser.process(block, clean).is_ok();
        let finite = clean.iter().all(|s| s.is_finite());
        let use_clean = succeeded && finite && self.warming_up == 0;
        self.warming_up = self.warming_up.saturating_sub(block.len());
        if !use_clean {
            self.failures.fetch_add(1, Ordering::Relaxed);
        }
        if succeeded && !finite {
            self.denoiser.reset();
            self.warming_up = self.dry_delay.len();
        }
        if use_clean != self.was_clean {
            self.was_clean = use_clean;
            self.declick.jump();
        }
        for (sample, clean) in block.iter_mut().zip(clean) {
            let mut dry = *sample;
            if let Some(slot) = self.dry_delay.get_mut(self.position) {
                std::mem::swap(slot, &mut dry);
                self.position = (self.position + 1) % self.dry_delay.len();
            }
            *sample = self.declick.tick(0, if use_clean { *clean } else { dry });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::denoise::DenoiseFailed;
    use quietbus_dsp::StripSettings;
    use std::collections::VecDeque;

    const DELAY: usize = 960;
    const BLOCK: usize = 128;
    /// The most the test voice moves in one frame. A switch may start this far
    /// off, because it continues from the last sample that was heard.
    const ONE_STEP: f32 = 0.4 * 0.013 + 0.2 * 0.0021 + 1.0e-4;

    #[derive(Clone, Copy, PartialEq)]
    enum Trouble {
        Error,
        NanOutput,
    }

    /// Delays like a real model, remembers bad values and fails on request.
    struct Fake {
        line: VecDeque<f32>,
        memory: f32,
        calls: usize,
        trouble: Option<(usize, Trouble)>,
    }

    impl Fake {
        fn boxed(trouble: Option<(usize, Trouble)>) -> Box<dyn Denoiser> {
            Box::new(Self {
                line: vec![0.0; DELAY].into(),
                memory: 0.0,
                calls: 0,
                trouble,
            })
        }
    }

    impl Denoiser for Fake {
        fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
            self.calls += 1;
            let now = self.trouble.filter(|(call, _)| *call == self.calls);
            if let Some((_, Trouble::NanOutput)) = now {
                self.memory = f32::NAN;
            }
            for (x, y) in input.iter().zip(output) {
                self.memory = 0.5 * self.memory + 0.0 * x;
                self.line.push_back(*x);
                *y = self.line.pop_front().unwrap() + self.memory;
            }
            match now {
                Some((_, Trouble::Error)) => Err(DenoiseFailed),
                _ => Ok(()),
            }
        }
        fn latency_frames(&self) -> usize {
            DELAY
        }
        fn sample_rate(&self) -> f32 {
            48_000.0
        }
        fn reset(&mut self) {
            self.memory = 0.0;
            self.line = vec![0.0; DELAY].into();
        }
    }

    fn chain(denoiser: Option<Box<dyn Denoiser>>) -> MicChain {
        let plain = StripSettings {
            high_pass_on: 0.0,
            ..StripSettings::default()
        };
        MicChain::new(48_000.0, Arc::new(SharedSettings::new(plain)), denoiser).unwrap()
    }

    fn voice() -> Vec<f32> {
        (0..200 * BLOCK)
            .map(|n| (n as f32 * 0.013).sin() * 0.4 + (n as f32 * 0.0021).sin() * 0.2)
            .collect()
    }

    /// Largest difference from the input, delayed as the chain promises.
    fn misalignment(input: &[f32], trouble: Option<(usize, Trouble)>) -> (f32, u32) {
        let mut chain = chain(Some(Fake::boxed(trouble)));
        let delay = chain.latency_frames();
        let mut audio = input.to_vec();
        audio.chunks_mut(BLOCK).for_each(|b| chain.process(b));
        let worst = (delay..audio.len())
            .map(|n| (audio[n] - sanitise(input[n - delay])).abs())
            .fold(0.0, f32::max);
        (worst, chain.failures.load(Ordering::Relaxed))
    }

    /// Ten times louder, and claims a delay.
    struct Loud;

    impl BlockProcessor for Loud {
        fn process(&mut self, interleaved: &mut [f32]) {
            interleaved.iter_mut().for_each(|s| *s *= 10.0);
        }
        fn latency_frames(&self) -> usize {
            100
        }
    }

    #[test]
    fn an_insert_is_limited_and_its_delay_counts() {
        let plain = chain(None).latency_frames();
        let mut chain = chain(Some(Fake::boxed(None))).with_insert(Box::new(Loud));
        assert_eq!(chain.latency_frames(), plain + DELAY + 100);
        let mut audio = voice();
        audio.chunks_mut(BLOCK).for_each(|b| chain.process(b));
        let peak = audio.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!((0.5..=1.0).contains(&peak), "{peak}");
    }

    #[test]
    fn a_failed_block_neither_skips_nor_repeats_audio() {
        let (worst, failures) = misalignment(&voice(), Some((60, Trouble::Error)));
        assert!(worst < ONE_STEP, "{worst}");
        assert_eq!(failures, 1);
    }

    #[test]
    fn a_broken_model_is_reset_and_used_again() {
        let (worst, failures) = misalignment(&voice(), Some((60, Trouble::NanOutput)));
        assert!(worst < ONE_STEP, "{worst}");
        // The bad block, then 960 frames of warm-up in 128-frame blocks.
        assert_eq!(failures, 9);
    }

    #[test]
    fn bad_samples_never_reach_the_model() {
        let mut input = voice();
        input[5_000] = f32::NAN;
        let mut chain = chain(Some(Fake::boxed(None)));
        input.chunks_mut(BLOCK).for_each(|b| chain.process(b));
        assert_eq!(chain.failures.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn reports_the_delay_of_every_stage() {
        let without = chain(None).latency_frames();
        assert_eq!(
            chain(Some(Fake::boxed(None))).latency_frames(),
            without + DELAY
        );
        assert!(without <= 48, "the strip alone must stay within 1 ms");
    }

    #[test]
    fn refuses_a_model_made_for_another_rate() {
        let settings = Arc::new(SharedSettings::new(StripSettings::default()));
        let error = MicChain::new(96_000.0, settings, Some(Fake::boxed(None))).err();
        assert!(matches!(error, Some(MicChainError::ModelRate { .. })));
    }
}
