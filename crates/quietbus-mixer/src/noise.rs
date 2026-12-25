//! Noise removal choices, and where the mixer gets the removers from.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use quietbus_core::denoise::{DenoiseSettings, Denoiser, NeuralModel};

use crate::strip::StripId;

/// A learned room, in whatever form the factory saves it. The mixer stores it
/// without looking inside.
pub type RoomProfile = serde_json::Value;

/// Every model with a neural network, lightest first.
pub const MODELS: [NeuralModel; 4] = [
    NeuralModel::RnNoise,
    NeuralModel::DeepFilterNet3,
    NeuralModel::DpdfNet2,
    NeuralModel::DpdfNet8,
];

/// How much one strip's noise removers may remove. A slider changes it while
/// audio runs, so a [`Denoiser`] should read it for every block. Reading is
/// safe on the audio thread.
#[derive(Debug)]
pub struct NoiseAmounts {
    room: AtomicU32,
    model: AtomicU32,
}

impl NoiseAmounts {
    /// Starts with the amounts in `settings`.
    #[must_use]
    pub fn new(settings: &DenoiseSettings) -> Self {
        Self {
            room: AtomicU32::new(settings.room_amount.to_bits()),
            model: AtomicU32::new(settings.model_amount.to_bits()),
        }
    }

    /// Takes the amounts from `settings`. Safe while audio runs.
    pub fn store(&self, settings: &DenoiseSettings) {
        self.room
            .store(settings.room_amount.to_bits(), Ordering::Relaxed);
        self.model
            .store(settings.model_amount.to_bits(), Ordering::Relaxed);
    }

    /// How much the room profile may remove, from 0.0 to 1.0.
    #[must_use]
    pub fn room(&self) -> f32 {
        f32::from_bits(self.room.load(Ordering::Relaxed))
    }

    /// How much of the model's result to use, from 0.0 to 1.0.
    #[must_use]
    pub fn model(&self) -> f32 {
        f32::from_bits(self.model.load(Ordering::Relaxed))
    }
}

/// What a noise remover is needed for.
#[derive(Clone, Debug)]
pub struct NoiseRequest {
    /// The strip it will run in.
    pub strip: StripId,
    /// Zero-based channel. A remover is mono, so a stereo app needs two.
    pub channel: usize,
    /// The rate of the stream. [`Denoiser::sample_rate`] must match it.
    pub sample_rate: f32,
    /// The user's choices. At least one remover is on.
    pub settings: DenoiseSettings,
    /// Live amounts. They replace the ones in `settings`.
    pub amounts: Arc<NoiseAmounts>,
    /// The room learned through this strip's input. `None` for every app, and
    /// for an input that was not sampled: another input's room must not be used,
    /// because it holds the noise level of that mic.
    pub room_profile: Option<RoomProfile>,
}

/// Makes the noise removers. The mixer contains none itself.
///
/// Called from the mixer's thread and from backends that rebuild a stream,
/// never from an audio thread.
pub trait NoiseFactory: Send + Sync {
    /// Delay `model` adds, in frames at 48 kHz. `None` when this build does not
    /// include it, or it cannot keep up on this computer.
    fn latency_frames(&self, model: NeuralModel) -> Option<usize>;

    /// True when neural models can run on a GPU or Neural Engine here.
    fn has_accelerator(&self) -> bool;

    /// Builds a remover. `Ok(None)` means there is nothing to remove.
    ///
    /// # Errors
    /// Says in plain words why it could not start. The strip then runs without
    /// noise removal and shows the reason.
    fn build(&self, request: NoiseRequest) -> Result<Option<Box<dyn Denoiser>>, String>;

    /// What went wrong in a strip's newest remover after [`Self::build`], such as
    /// a model that failed while loading in the background.
    fn problem(&self, _strip: &StripId) -> Option<String> {
        None
    }

    /// Blocks this strip's newest stream played without its neural model, because
    /// the model was late. Blocks for which `process` failed are not included.
    fn missed_blocks(&self, _strip: &StripId) -> u32 {
        0
    }

    /// Starts learning the room from the mic strip built last, and forgets any
    /// earlier attempt.
    ///
    /// # Errors
    /// Says in plain words why it cannot listen now.
    fn start_learning(&self) -> Result<(), String>;

    /// How far learning has come, from 0.0 to 1.0, or `None` when idle.
    fn learning_progress(&self) -> Option<f32>;

    /// The newest finished result, once. The running mic already uses it.
    fn take_learned(&self) -> Option<Result<RoomProfile, String>>;
}

/// A build without any noise removal.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoNoiseRemoval;

impl NoiseFactory for NoNoiseRemoval {
    fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        (model == NeuralModel::None).then_some(0)
    }

    fn has_accelerator(&self) -> bool {
        false
    }

    fn build(&self, _request: NoiseRequest) -> Result<Option<Box<dyn Denoiser>>, String> {
        Ok(None)
    }

    fn start_learning(&self) -> Result<(), String> {
        Err("This build has no noise removal.".into())
    }

    fn learning_progress(&self) -> Option<f32> {
        None
    }

    fn take_learned(&self) -> Option<Result<RoomProfile, String>> {
        None
    }
}

/// Ready-made noise removal for the mic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Room profile only: no added delay.
    Gaming,
    /// Room profile and DeepFilterNet3.
    Meeting,
    /// Room profile and the strongest model that runs here.
    Maximum,
}

impl Preset {
    /// Every preset, lightest first.
    pub const ALL: [Self; 3] = [Self::Gaming, Self::Meeting, Self::Maximum];

    /// Name to show the user.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Gaming => "Gaming",
            Self::Meeting => "Meeting",
            Self::Maximum => "Maximum",
        }
    }

    /// The settings after choosing this preset. Amounts and the compute target
    /// stay as they are. `None` when no suitable model runs here.
    #[must_use]
    pub fn apply(
        self,
        settings: DenoiseSettings,
        factory: &dyn NoiseFactory,
    ) -> Option<DenoiseSettings> {
        self.choose(settings, |model| factory.latency_frames(model).is_some())
    }

    /// [`Preset::apply`] for a window that only knows which models run here.
    #[must_use]
    pub fn choose(
        self,
        settings: DenoiseSettings,
        runs_here: impl Fn(NeuralModel) -> bool,
    ) -> Option<DenoiseSettings> {
        let runs_here = |model: &NeuralModel| runs_here(*model);
        let model = match self {
            Self::Gaming => NeuralModel::None,
            Self::Meeting => Some(NeuralModel::DeepFilterNet3).filter(runs_here)?,
            Self::Maximum => MODELS.into_iter().rev().find(runs_here)?,
        };
        Some(DenoiseSettings {
            room_profile: true,
            model,
            ..settings
        })
    }
}

/// True when going from `old` to `new` needs a new stream. Amounts change live.
#[must_use]
pub fn needs_restart(old: &DenoiseSettings, new: &DenoiseSettings) -> bool {
    old.model != new.model
        || old.room_profile != new.room_profile
        || (new.model != NeuralModel::None && old.compute != new.compute)
}

/// A copy with both amounts between 0.0 and 1.0. NaN becomes the default.
pub(crate) fn sanitised(settings: DenoiseSettings) -> DenoiseSettings {
    let default = DenoiseSettings::default();
    let amount = |value: f32, default: f32| {
        if value.is_nan() {
            default
        } else {
            value.clamp(0.0, 1.0)
        }
    };
    DenoiseSettings {
        room_amount: amount(settings.room_amount, default.room_amount),
        model_amount: amount(settings.model_amount, default.model_amount),
        ..settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quietbus_core::denoise::ComputeTarget;

    #[test]
    fn only_changes_that_need_a_new_model_restart_a_stream() {
        let old = DenoiseSettings::default();
        let sliders = DenoiseSettings {
            room_amount: 0.1,
            model_amount: 0.2,
            // Without a model there is nothing to move to another processor.
            compute: ComputeTarget::Accelerator,
            ..old
        };
        assert!(!needs_restart(&old, &sliders));
        let with_model = DenoiseSettings {
            model: NeuralModel::RnNoise,
            ..old
        };
        assert!(needs_restart(&old, &with_model));
        let moved = DenoiseSettings {
            compute: ComputeTarget::Accelerator,
            ..with_model
        };
        assert!(needs_restart(&with_model, &moved));
    }
}
