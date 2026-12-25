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

/// Asked once after a run: what kept the denoiser from doing its job, if anything.
pub type Status = Box<dyn FnMut() -> Option<String>>;

/// A denoiser that is ready to run.
pub struct Started {
    /// The denoiser.
    pub denoiser: Box<dyn Denoiser>,
    /// For denoisers that can give up without failing a block.
    pub status: Option<Status>,
}

impl Started {
    /// A denoiser whose failed blocks tell everything.
    #[must_use]
    pub fn new(denoiser: impl Denoiser + 'static) -> Self {
        Self {
            denoiser: Box::new(denoiser),
            status: None,
        }
    }

    /// Adds a question to ask after the run.
    #[must_use]
    pub fn with_status(self, status: impl FnMut() -> Option<String> + 'static) -> Self {
        Self {
            status: Some(Box::new(status)),
            ..self
        }
    }
}

type Built = Result<Started, Box<dyn Error>>;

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

/// All choices, in table order. Adding a denoiser takes one line here:
///
/// ```ignore
/// Choice::new("room", Pace::Fast, room),
/// Choice::new("rnnoise", Pace::RealTime, |s| neural(NeuralModel::RnNoise, s)),
/// ```
///
/// and one builder per crate:
///
/// ```ignore
/// fn room(s: Setup) -> Built {
///     let (mut control, denoiser) = RoomDenoiser::new(s.sample_rate as f32)?;
///     // Shorter than the noise that opens a scene.
///     control.start_learning(Duration::from_secs(4))?;
///     // A refused room passes audio through, which must not look like a score.
///     Ok(Started::new(denoiser).with_status(move || match control.take_learned() {
///         Some(Ok(_)) => None,
///         Some(Err(reason)) => Some(format!("room not learned: {reason}")),
///         None => Some("room not learned: the audio ended first".into()),
///     }))
/// }
///
/// fn neural(model: NeuralModel, s: Setup) -> Built {
///     let options = NeuralOptions {
///         sample_rate: s.sample_rate,
///         max_block: s.max_block,
///         ..NeuralOptions::default()
///     };
///     Ok(Started::new(quietbus_neural::build(model, options)?))
/// }
/// ```
#[must_use]
pub fn choices() -> Vec<Choice> {
    vec![Choice::new("none", Pace::Fast, |s| {
        Ok(Started::new(Untouched(s)))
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
