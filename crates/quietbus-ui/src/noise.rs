//! Noise removal choices, and where the window gets the models from.

use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, Denoiser, NeuralModel};
use quietbus_core::platform::MIC_SAMPLE_RATE;

/// The state of the room sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RoomSample {
    /// The user has not sampled the room yet.
    Missing,
    /// Listening to the room. Holds progress from 0.0 to 1.0.
    Listening(f32),
    /// Ready to use.
    Ready,
}

/// The noise removers in this build. The window owns no model itself.
///
/// Called from the UI thread and from backends that rebuild a stream, never
/// from an audio thread.
pub trait NoiseLibrary: Send + Sync {
    /// Delay `model` adds, in frames at 48 kHz. `None` when it is not included.
    fn latency_frames(&self, model: NeuralModel) -> Option<usize>;

    /// True when neural models can run on a GPU or Neural Engine here.
    fn has_accelerator(&self) -> bool;

    /// Builds the remover for these settings, or `None` when nothing is on.
    ///
    /// # Errors
    /// Says in plain words why a model could not start.
    fn build(&self, settings: &DenoiseSettings) -> Result<Option<Box<dyn Denoiser>>, String>;

    /// Changes how much is removed, while audio keeps running.
    fn set_amounts(&self, room: f32, model: f32);

    /// Starts learning the room from the running mic.
    fn sample_room(&self);

    /// Whether the room has been sampled.
    fn room_sample(&self) -> RoomSample;
}

/// A build without any noise removal.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoNoiseRemoval;

impl NoiseLibrary for NoNoiseRemoval {
    fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        (model == NeuralModel::None).then_some(0)
    }

    fn has_accelerator(&self) -> bool {
        false
    }

    fn build(&self, _settings: &DenoiseSettings) -> Result<Option<Box<dyn Denoiser>>, String> {
        Ok(None)
    }

    fn set_amounts(&self, _room: f32, _model: f32) {}

    fn sample_room(&self) {}

    fn room_sample(&self) -> RoomSample {
        RoomSample::Missing
    }
}

/// Models in the order they are listed, lightest first, with a short label.
pub const MODELS: [(NeuralModel, &str, &str); 5] = [
    (NeuralModel::None, "Off", "No voice model"),
    (NeuralModel::RnNoise, "RNNoise", "Light on the CPU"),
    (
        NeuralModel::DeepFilterNet3,
        "DeepFilterNet3",
        "Much cleaner",
    ),
    (NeuralModel::DpdfNet2, "DPDFNet-2", "Heavier"),
    (NeuralModel::DpdfNet8, "DPDFNet-8", "Heaviest"),
];

/// The rows of [`MODELS`] that this build can run, which are all the window lists.
#[must_use]
pub fn included_models(
    library: &dyn NoiseLibrary,
) -> Vec<(NeuralModel, &'static str, &'static str)> {
    let rows = MODELS.into_iter();
    rows.filter(|(model, ..)| library.latency_frames(*model).is_some())
        .collect()
}

/// Ready-made combinations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Room sample only: no added delay.
    Gaming,
    /// Room sample and DeepFilterNet3.
    Meeting,
    /// Room sample and the strongest model in this build.
    Maximum,
}

impl Preset {
    /// Every preset, lightest first.
    pub const ALL: [Self; 3] = [Self::Gaming, Self::Meeting, Self::Maximum];

    /// Name on the button.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Gaming => "Gaming",
            Self::Meeting => "Meeting",
            Self::Maximum => "Maximum",
        }
    }

    fn model(self, library: &dyn NoiseLibrary) -> Option<NeuralModel> {
        let included = |model: &NeuralModel| library.latency_frames(*model).is_some();
        match self {
            Self::Gaming => Some(NeuralModel::None),
            Self::Meeting => Some(NeuralModel::DeepFilterNet3).filter(included),
            Self::Maximum => MODELS
                .iter()
                .rev()
                .map(|(model, ..)| *model)
                .find(included)
                .filter(|model| *model != NeuralModel::None),
        }
    }

    /// The settings after choosing this preset. Amounts and the compute choice
    /// stay. `None` when this build lacks the model.
    #[must_use]
    pub fn apply(
        self,
        settings: DenoiseSettings,
        library: &dyn NoiseLibrary,
    ) -> Option<DenoiseSettings> {
        Some(DenoiseSettings {
            room_profile: true,
            model: self.model(library)?,
            ..settings
        })
    }
}

/// True when going from `old` to `new` needs a new stream.
#[must_use]
pub fn needs_restart(old: &DenoiseSettings, new: &DenoiseSettings) -> bool {
    old.model != new.model
        || old.room_profile != new.room_profile
        || (new.model != NeuralModel::None && old.compute != new.compute)
}

/// Frames at the mic rate as whole milliseconds.
#[must_use]
pub fn frames_to_ms(frames: usize) -> f32 {
    frames as f32 / MIC_SAMPLE_RATE * 1_000.0
}

/// Says what the delay of a choice means for the user.
#[must_use]
pub fn delay_in_words(ms: f32) -> String {
    if ms < 1.0 {
        return "Adds no delay. Best for fast games.".into();
    }
    let meaning = if ms <= 25.0 {
        "Fine for calls and most games."
    } else if ms <= 50.0 {
        "Fine for calls, late for fast games."
    } else {
        "Best kept for recordings and slow calls."
    };
    format!("Adds {ms:.0} ms. {meaning}")
}

/// Where a model runs, with the label for each choice.
pub const COMPUTE: [(ComputeTarget, &str); 3] = [
    (ComputeTarget::Auto, "Auto"),
    (ComputeTarget::Cpu, "CPU"),
    (ComputeTarget::Accelerator, "GPU / Neural"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Knows only the two lightest models.
    struct Small;
    impl NoiseLibrary for Small {
        fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
            match model {
                NeuralModel::None => Some(0),
                NeuralModel::RnNoise => Some(960),
                _ => None,
            }
        }
        fn has_accelerator(&self) -> bool {
            false
        }
        fn build(&self, _: &DenoiseSettings) -> Result<Option<Box<dyn Denoiser>>, String> {
            Ok(None)
        }
        fn set_amounts(&self, _: f32, _: f32) {}
        fn sample_room(&self) {}
        fn room_sample(&self) -> RoomSample {
            RoomSample::Ready
        }
    }

    #[test]
    fn presets_only_offer_models_in_this_build() {
        let start = DenoiseSettings::default();
        assert_eq!(Preset::Meeting.apply(start, &Small), None);
        let strongest = Preset::Maximum.apply(start, &Small).unwrap();
        assert_eq!(strongest.model, NeuralModel::RnNoise);
        assert_eq!(Preset::Maximum.apply(start, &NoNoiseRemoval), None);
    }

    #[test]
    fn moving_an_amount_never_restarts_the_mic() {
        let old = DenoiseSettings::default();
        let amounts = DenoiseSettings {
            room_amount: 0.1,
            model_amount: 0.2,
            // Without a model there is nothing to move to another processor.
            compute: ComputeTarget::Accelerator,
            ..old
        };
        assert!(!needs_restart(&old, &amounts));
        let model = DenoiseSettings {
            model: NeuralModel::RnNoise,
            ..old
        };
        assert!(needs_restart(&old, &model));
    }

    #[test]
    fn delay_is_told_in_plain_words() {
        assert_eq!(delay_in_words(0.0), "Adds no delay. Best for fast games.");
        assert!(delay_in_words(frames_to_ms(960)).starts_with("Adds 20 ms."));
    }
}
