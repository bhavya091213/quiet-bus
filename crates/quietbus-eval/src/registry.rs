//! Every noise removal choice the tool can measure.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::{DenoiseFailed, DenoiseSettings, Denoiser, NeuralModel};
use quietbus_mixer::{NoiseAmounts, NoiseFactory, NoiseRequest, StripId};
use quietbus_noise::{NoiseOptions, NoiseRemoval};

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

/// All choices, in table order. They are built by the factory that the app
/// uses, so a new model takes one line here.
#[must_use]
pub fn choices() -> Vec<Choice> {
    use NeuralModel::{DeepFilterNet3, RnNoise};
    vec![
        Choice::new("none", Pace::Fast, |s| Ok(Started::new(Untouched(s)))),
        Choice::new("room", Pace::Fast, |s| joined(s, true, NeuralModel::None)),
        Choice::new("rnnoise", Pace::RealTime, |s| joined(s, false, RnNoise)),
        Choice::new("room+rnnoise", Pace::RealTime, |s| joined(s, true, RnNoise)),
        Choice::new("dfn3", Pace::RealTime, |s| joined(s, false, DeepFilterNet3)),
        Choice::new("room+dfn3", Pace::RealTime, |s| {
            joined(s, true, DeepFilterNet3)
        }),
    ]
}

/// The room profile, a model or both, with the amounts a new user gets.
fn joined(setup: Setup, room_profile: bool, model: NeuralModel) -> Built {
    let options = NoiseOptions {
        max_block: setup.max_block,
        ..NoiseOptions::default()
    };
    let noise = NoiseRemoval::new(options);
    let settings = DenoiseSettings {
        room_profile,
        model,
        ..DenoiseSettings::default()
    };
    let built = noise.build(NoiseRequest {
        strip: StripId::Mic,
        channel: 0,
        sample_rate: setup.sample_rate as f32,
        settings,
        amounts: Arc::new(NoiseAmounts::new(&settings)),
        room_profile: None,
    })?;
    let denoiser = built.ok_or("nothing to remove")?;
    // The app plays on meanwhile; here it would only shorten the lead-in.
    while noise.is_loading(&StripId::Mic) {
        std::thread::sleep(Duration::from_millis(5));
    }
    if room_profile {
        // Takes less time than the noise that opens a scene.
        noise.start_learning()?;
    }
    let status = move || {
        if let Some(problem) = noise.problem(&StripId::Mic) {
            return Some(problem);
        }
        // A refused room passes audio through, which must not look like a score.
        match noise.take_learned() {
            _ if !room_profile => None,
            Some(Ok(_)) => None,
            Some(Err(reason)) => Some(format!("room not learned: {reason}")),
            None => Some("room not learned: the audio ended first".into()),
        }
    };
    Ok(Started {
        denoiser,
        status: Some(Box::new(status)),
    })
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
