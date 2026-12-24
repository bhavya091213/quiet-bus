//! Every noise removal choice the tool can measure.

use std::error::Error;

use quietbus_core::denoise::{DenoiseFailed, Denoiser};

/// The stream a denoiser is built for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    /// Samples per second.
    pub sample_rate: u32,
    /// Largest block it will get.
    pub max_block: usize,
}

/// How fast blocks may be fed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// As fast as possible: all work happens inside `process`.
    Fast,
    /// As a sound card would, for models that work on their own thread and
    /// would miss every deadline otherwise.
    RealTime,
}

type Built = Result<Box<dyn Denoiser>, Box<dyn Error>>;

/// One line of the registry.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    /// Name on the command line and in file names.
    pub id: &'static str,
    /// How fast it may be fed.
    pub pace: Pace,
    /// Builds it, ready to hear the five seconds of noise that open a scene.
    pub build: fn(Setup) -> Built,
}

impl Choice {
    /// Describes one choice.
    #[must_use]
    pub const fn new(id: &'static str, pace: Pace, build: fn(Setup) -> Built) -> Self {
        Self { id, pace, build }
    }
}

/// All choices, in table order. Add a denoiser with one line here, for example:
///
/// ```ignore
/// Choice::new("room", Pace::Fast, |s| room(s)),
/// Choice::new("rnnoise", Pace::RealTime, |s| neural(NeuralModel::RnNoise, s)),
/// ```
///
/// `room` must ask its control to start learning before it returns.
#[must_use]
pub fn choices() -> Vec<Choice> {
    vec![Choice::new("none", Pace::Fast, |s| {
        Ok(Box::new(Untouched(s)))
    })]
}

/// Looks a choice up by its name.
#[must_use]
pub fn find_choice(id: &str) -> Option<Choice> {
    choices().into_iter().find(|c| c.id == id)
}

/// No noise removal: the row to compare every other row with.
struct Untouched(Setup);

impl Denoiser for Untouched {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        output.copy_from_slice(input);
        Ok(())
    }

    fn latency_frames(&self) -> usize {
        0
    }

    fn sample_rate(&self) -> f32 {
        self.0.sample_rate as f32
    }

    fn reset(&mut self) {}
}
