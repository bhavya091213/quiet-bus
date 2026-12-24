//! Plays a scene through a denoiser or the full strip and measures the result.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quietbus_core::denoise::Denoiser;
use quietbus_core::mic_chain::MicChain;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{SharedSettings, StripSettings};

use crate::score::{peak_db, score, Scores};
use crate::{measure_delay, Choice, Cost, EvalError, Meter, Pace, Scene, Setup};

/// Something to measure.
pub struct Subject {
    /// Name for tables and file names.
    pub name: String,
    pace: Pace,
    max_block: usize,
    processor: Box<dyn BlockProcessor>,
    failures: Arc<AtomicU32>,
}

impl Subject {
    /// A denoiser on its own.
    ///
    /// # Errors
    /// Returns an error when it does not start or needs another sample rate.
    pub fn denoiser(choice: Choice, setup: Setup) -> Result<Self, EvalError> {
        let denoiser = build(choice, setup)?;
        if denoiser.sample_rate() != setup.sample_rate as f32 {
            let reason = format!("it only works at {} Hz", denoiser.sample_rate());
            return Err(EvalError::Build(choice.id.into(), reason));
        }
        let failures = Arc::new(AtomicU32::new(0));
        let processor = Box::new(Bare {
            clean: vec![0.0; setup.max_block],
            dry_delay: vec![0.0; denoiser.latency_frames()],
            position: 0,
            denoiser,
            failures: Arc::clone(&failures),
        });
        Ok(Self {
            name: choice.id.into(),
            pace: choice.pace,
            max_block: setup.max_block,
            processor,
            failures,
        })
    }

    /// A denoiser followed by the channel strip, as the app runs them.
    ///
    /// # Errors
    /// Returns an error when either does not start.
    pub fn strip(choice: Choice, setup: Setup, strip: StripSettings) -> Result<Self, EvalError> {
        let shared = Arc::new(SharedSettings::new(strip));
        let chain = MicChain::new(
            setup.sample_rate as f32,
            shared,
            Some(build(choice, setup)?),
        )
        .map_err(|error| EvalError::Build(choice.id.into(), error.to_string()))?;
        Ok(Self {
            name: format!("{}+strip", choice.id),
            pace: choice.pace,
            max_block: setup.max_block,
            failures: chain.failure_counter(),
            processor: Box::new(chain),
        })
    }
}

fn build(choice: Choice, setup: Setup) -> Result<Box<dyn Denoiser>, EvalError> {
    if setup.max_block == 0 {
        return Err(EvalError::Input(
            "the block must have at least 1 frame".into(),
        ));
    }
    (choice.build)(setup).map_err(|e| EvalError::Build(choice.id.into(), e.to_string()))
}

/// Runs a denoiser under the same promise as the mic chain: a failed block
/// becomes the raw input at the same delay.
struct Bare {
    denoiser: Box<dyn Denoiser>,
    clean: Vec<f32>,
    dry_delay: Vec<f32>,
    position: usize,
    failures: Arc<AtomicU32>,
}

impl BlockProcessor for Bare {
    fn process(&mut self, block: &mut [f32]) {
        let clean = &mut self.clean[..block.len()];
        let done = self.denoiser.process(block, clean).is_ok();
        let usable = done && clean.iter().all(|s| s.is_finite());
        if !usable {
            self.failures.fetch_add(1, Ordering::Relaxed);
        }
        for (sample, clean) in block.iter_mut().zip(clean) {
            if let Some(slot) = self.dry_delay.get_mut(self.position) {
                std::mem::swap(slot, sample);
                self.position = (self.position + 1) % self.dry_delay.len();
            }
            if usable {
                *sample = *clean;
            }
        }
    }

    fn latency_frames(&self) -> usize {
        self.dry_delay.len()
    }
}

/// Everything measured for one subject on one scene.
#[derive(Clone, Debug)]
pub struct Evaluation {
    /// Name of the subject.
    pub subject: String,
    /// Name of the scene.
    pub scene: String,
    /// Samples per second.
    pub rate: u32,
    /// Sound quality.
    pub scores: Scores,
    /// Delay the code promises, in frames.
    pub reported_delay: usize,
    /// Delay found in the audio, in frames.
    pub measured_delay: Option<usize>,
    /// Highest level in dBFS before and after. Only the pops count, if any.
    pub peak_db: (f64, f64),
    /// CPU spent.
    pub cost: Cost,
    /// Length of the audio in seconds.
    pub seconds: f64,
    /// Blocks for which the raw mic was used instead.
    pub failures: u32,
    /// The processed audio, as late as it really arrives.
    pub output: Vec<f32>,
}

/// Runs `subject` over the scene once. Use a new subject for every scene.
#[must_use]
pub fn evaluate(scene: &Scene, mut subject: Subject) -> Evaluation {
    let mut output = scene.noisy.clone();
    let meter = Meter::start();
    play(&mut subject, &mut output, scene.rate);
    let cost = meter.stop();

    let from = scene.scored_from.min(output.len());
    let measured = measure_delay(&scene.noisy[from..], &output[from..], scene.rate);
    let reported = subject.processor.latency_frames();
    // A wrong promise shows in the delay column, not as a distorted voice.
    let delay = measured.unwrap_or(reported);
    Evaluation {
        subject: subject.name,
        scene: scene.name.clone(),
        rate: scene.rate,
        scores: score(scene, &output, delay),
        reported_delay: reported,
        measured_delay: measured,
        peak_db: (peak(scene, &scene.noisy, 0), peak(scene, &output, delay)),
        cost,
        seconds: output.len() as f64 / f64::from(scene.rate),
        failures: subject.failures.load(Ordering::Relaxed),
        output,
    }
}

/// Feeds blocks no faster than a device would. After a stall it does not catch
/// up in a burst: the scores are about sound, and a busy machine would otherwise
/// make a model miss deadlines that it meets in the app.
fn play(subject: &mut Subject, audio: &mut [f32], rate: u32) {
    let mut due = Instant::now();
    for block in audio.chunks_mut(subject.max_block) {
        if subject.pace == Pace::RealTime {
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            due = Instant::now() + Duration::from_secs_f64(block.len() as f64 / f64::from(rate));
        }
        subject.processor.process(block);
    }
}

fn peak(scene: &Scene, audio: &[f32], delay: usize) -> f64 {
    let part = |from: usize, to: usize| {
        let to = (to + delay).min(audio.len());
        peak_db(&audio[(from + delay).min(to)..to])
    };
    if scene.pops.is_empty() {
        return part(scene.scored_from, scene.noisy.len());
    }
    scene
        .pops
        .iter()
        .map(|p| part(p.start, p.end))
        .fold(f64::NEG_INFINITY, f64::max)
}
