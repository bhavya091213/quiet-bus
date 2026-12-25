//! Everything that is remembered between runs, and its JSON form.
//!
//! The audio crates know nothing about saving, so their types are mirrored
//! here. A field added there stops this file from compiling until it is added
//! here too, so no setting is forgotten by accident.

use std::collections::BTreeMap;

use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, NeuralModel};
use quietbus_core::platform::{AppId, DeviceId, OutputTarget};
use quietbus_dsp::StripSettings;
use serde::{Deserialize, Serialize};

use crate::noise::{sanitised, RoomProfile};
use crate::plugins::{read_list, read_map, SavedPlugin};
use crate::strip::StripId;

/// One mic input the user can pick: a device and one of its channels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicInput {
    /// The device.
    #[serde(with = "DeviceIdForm")]
    pub device: DeviceId,
    /// Zero-based channel.
    pub channel: u16,
    /// What to show. Kept so that an unplugged device still has a name.
    pub label: String,
}

impl MicInput {
    /// True when both mean the same socket, whatever it is called now.
    #[must_use]
    pub fn is_same_input(&self, other: &Self) -> bool {
        self.device == other.device && self.channel == other.channel
    }
}

/// What the user can change on one strip.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StripConfig {
    /// The effects. Values stay when an effect is switched off.
    #[serde(with = "StripSettingsForm")]
    pub sound: StripSettings,
    /// Switch for the rumble filter and the three bands together.
    /// `StripSettings` has none, so off reaches the audio thread as a flat EQ.
    pub eq_on: bool,
    /// Noise removal.
    #[serde(with = "DenoiseSettingsForm")]
    pub noise: DenoiseSettings,
}

impl StripConfig {
    /// A strip for a voice: rumble filter, pop limiter and room profile on.
    #[must_use]
    pub fn for_mic() -> Self {
        Self {
            sound: StripSettings::default(),
            eq_on: true,
            noise: DenoiseSettings::default(),
        }
    }

    /// A strip for an app. Only the pop limiter is on, so music keeps its bass
    /// and nothing the user hears is delayed by a noise model.
    #[must_use]
    pub fn for_app() -> Self {
        Self {
            sound: StripSettings {
                high_pass_hz: 20.0,
                ..StripSettings::default()
            },
            eq_on: false,
            noise: DenoiseSettings {
                room_profile: false,
                ..DenoiseSettings::default()
            },
        }
    }

    /// A copy with legal numbers. An app has no room to learn, so its room
    /// profile stays off.
    pub(crate) fn sanitised(self, id: &StripId) -> Self {
        let noise = sanitised(self.noise);
        Self {
            sound: self.sound.sanitised(),
            eq_on: self.eq_on,
            noise: DenoiseSettings {
                room_profile: noise.room_profile && *id == StripId::Mic,
                ..noise
            },
        }
    }

    /// What the audio thread gets.
    pub(crate) fn heard(&self) -> StripSettings {
        if self.eq_on {
            return self.sound;
        }
        StripSettings {
            high_pass_on: 0.0,
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
            ..self.sound
        }
    }
}

/// A learned room and the input it was learned through. It holds that mic's
/// noise level, so it fits no other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoomSample {
    /// The input.
    pub input: MicInput,
    /// What was learned.
    pub profile: RoomProfile,
}

/// Everything that is saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Whether the mic is sent to the virtual mic.
    pub mic_on: bool,
    /// The chosen input. `None` follows the system's default.
    pub mic_input: Option<MicInput>,
    /// The newest system default that was a real mic. It stays in use while the
    /// virtual mic is the default.
    pub last_default_input: Option<MicInput>,
    /// The mic strip.
    pub mic: StripConfig,
    /// Whether apps are mixed.
    pub apps_on: bool,
    /// Where apps are heard.
    #[serde(with = "OutputTargetForm")]
    pub output: OutputTarget,
    /// Strips the user has changed, by [`AppId`](quietbus_core::platform::AppId).
    pub apps: BTreeMap<String, StripConfig>,
    /// The learned rooms, one for each input that was sampled.
    pub rooms: Vec<RoomSample>,
    /// The mic's plugins, in the order they run. They are not in
    /// [`StripConfig`], which is copied with every move of a fader.
    #[serde(deserialize_with = "read_list")]
    pub mic_plugins: Vec<SavedPlugin>,
    /// The plugins of every app that has some.
    #[serde(deserialize_with = "read_map")]
    pub app_plugins: BTreeMap<String, Vec<SavedPlugin>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mic_on: false,
            mic_input: None,
            last_default_input: None,
            mic: StripConfig::for_mic(),
            apps_on: false,
            output: OutputTarget::SystemDefault,
            apps: BTreeMap::new(),
            rooms: Vec::new(),
            mic_plugins: Vec::new(),
            app_plugins: BTreeMap::new(),
        }
    }
}

impl Config {
    /// A copy in which every number is legal, whatever the file said.
    pub(crate) fn sanitised(self) -> Self {
        let app = |(id, strip): (String, StripConfig)| {
            let strip = strip.sanitised(&StripId::App(AppId(id.clone())));
            (id, strip)
        };
        Self {
            mic: self.mic.sanitised(&StripId::Mic),
            apps: self.apps.into_iter().map(app).collect(),
            ..self
        }
    }

    pub(crate) fn room_of(&self, device: &DeviceId, channel: u16) -> Option<&RoomProfile> {
        let is_it = |s: &&RoomSample| s.input.device == *device && s.input.channel == channel;
        self.rooms.iter().find(is_it).map(|s| &s.profile)
    }

    /// Replaces what was learned through this input before.
    pub(crate) fn keep_room(&mut self, input: MicInput, profile: RoomProfile) {
        self.rooms.retain(|s| !s.input.is_same_input(&input));
        self.rooms.push(RoomSample { input, profile });
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "DeviceId")]
struct DeviceIdForm(String);

#[derive(Serialize, Deserialize)]
#[serde(remote = "OutputTarget", rename_all = "snake_case")]
enum OutputTargetForm {
    SystemDefault,
    Device {
        #[serde(with = "DeviceIdForm")]
        id: DeviceId,
        first_channel: Option<u16>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ComputeTarget", rename_all = "snake_case")]
enum ComputeTargetForm {
    Auto,
    Cpu,
    Accelerator,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "DenoiseSettings", default = "DenoiseSettings::default")]
struct DenoiseSettingsForm {
    room_profile: bool,
    room_amount: f32,
    #[serde(with = "model_name")]
    model: NeuralModel,
    model_amount: f32,
    #[serde(with = "ComputeTargetForm")]
    compute: ComputeTarget,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "StripSettings", default = "StripSettings::default")]
struct StripSettingsForm {
    input_gain_db: f32,
    high_pass_on: f32,
    high_pass_hz: f32,
    low_gain_db: f32,
    low_hz: f32,
    mid_gain_db: f32,
    mid_hz: f32,
    mid_q: f32,
    high_gain_db: f32,
    high_hz: f32,
    deesser_on: f32,
    deesser_hz: f32,
    deesser_threshold_db: f32,
    deesser_max_db: f32,
    compressor_on: f32,
    compressor_threshold_db: f32,
    compressor_ratio: f32,
    compressor_attack_ms: f32,
    compressor_release_ms: f32,
    compressor_makeup_db: f32,
    output_gain_db: f32,
    mute: f32,
    limiter_on: f32,
    limiter_ceiling_db: f32,
}

/// Models by name, because their list grows.
mod model_name {
    use super::NeuralModel;
    use serde::{Deserialize, Deserializer, Serializer};

    const NAMES: [(NeuralModel, &str); 5] = [
        (NeuralModel::None, "none"),
        (NeuralModel::RnNoise, "rnnoise"),
        (NeuralModel::DeepFilterNet3, "deepfilternet3"),
        (NeuralModel::DpdfNet2, "dpdfnet2"),
        (NeuralModel::DpdfNet8, "dpdfnet8"),
    ];

    pub(super) fn serialize<S: Serializer>(model: &NeuralModel, to: S) -> Result<S::Ok, S::Error> {
        let known = NAMES.iter().find(|(m, _)| m == model);
        let (_, name) = known
            .ok_or_else(|| serde::ser::Error::custom(format!("{model:?} has no saved name")))?;
        to.serialize_str(name)
    }

    /// A model this build has never heard of becomes no model, so one retired
    /// name does not cost the user every other setting.
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<NeuralModel, D::Error> {
        let name = String::deserialize(from)?;
        let known = NAMES.iter().find(|(_, n)| *n == name);
        Ok(known.map_or(NeuralModel::None, |(model, _)| *model))
    }
}
