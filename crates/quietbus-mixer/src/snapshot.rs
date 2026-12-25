//! What a window needs to draw the mixer, copied out in one go.

use quietbus_core::platform::{AppId, Device, OutputTarget, StreamStats};

use crate::config::{MicInput, StripConfig};
use crate::line::StripLine;
use crate::noise::Preset;

/// What a strip is doing, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    /// Not running because the user has not asked for it.
    Off,
    /// Opening, or waiting for the user to answer a permission question.
    Starting,
    /// Audio flows.
    Running,
    /// The app is mixed and plays plain silence, as many do between sounds.
    Silent,
    /// Not working, and what to do about it.
    Problem(String),
}

/// One strip.
#[derive(Clone, Debug, PartialEq)]
pub struct StripSnapshot {
    /// The settings as the user left them.
    pub config: StripConfig,
    /// What it is doing.
    pub condition: Condition,
    /// Recent peak as a linear sample value; 1.0 is full scale.
    pub level: f32,
    /// Reaches the strip's audio while the mixer is busy.
    pub line: StripLine,
    /// Delay and dropouts, while a stream is open.
    pub stats: Option<StreamStats>,
    /// Delay of the chosen noise model, in frames at 48 kHz. `None` when it
    /// does not run here.
    pub noise_delay_frames: Option<usize>,
    /// Delay of the plugins that play now, in frames of the stream. Zero while
    /// the strip is stopped. A delay that `stats` reports already contains it
    /// where the system counts processing.
    pub plugin_delay_frames: usize,
    /// Why noise removal is not working although the strip may be.
    pub noise_problem: Option<String>,
    /// Blocks that kept their noise because removal failed or was late.
    pub noise_failures: u32,
}

/// The state of the room sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Room {
    /// The user has not sampled the room yet.
    Missing,
    /// Listening to the room. Holds progress from 0.0 to 1.0.
    Listening(f32),
    /// Ready to use.
    Ready,
}

/// The microphone strip and its choices.
#[derive(Clone, Debug, PartialEq)]
pub struct MicSnapshot {
    /// The strip.
    pub strip: StripSnapshot,
    /// Whether the user wants the mic on.
    pub is_on: bool,
    /// Every input to choose from.
    pub inputs: Vec<MicInput>,
    /// The input in use. It may be missing from `inputs` while unplugged.
    pub input: Option<MicInput>,
    /// True when the input follows the system's default.
    pub follows_default: bool,
    /// Name other apps show for the virtual mic. `None` when not installed.
    pub virtual_mic: Option<String>,
    /// The preset that matches the current noise settings.
    pub preset: Option<Preset>,
    /// The room sample.
    pub room: Room,
    /// Why the last attempt to sample the room failed.
    pub room_problem: Option<String>,
}

/// One running app.
#[derive(Clone, Debug, PartialEq)]
pub struct AppSnapshot {
    /// Which app. Pass it back in [`StripId::App`](crate::StripId::App).
    pub id: AppId,
    /// A small number that stays with this app until Quietbus quits, for window
    /// toolkits that need one.
    pub number: usize,
    /// Name to show the user.
    pub name: String,
    /// True while it plays.
    pub is_playing: bool,
    /// The strip.
    pub strip: StripSnapshot,
}

/// The whole mixer at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    /// The microphone.
    pub mic: MicSnapshot,
    /// Whether the user wants apps mixed.
    pub apps_on: bool,
    /// Why no app can be mixed.
    pub apps_problem: Option<String>,
    /// Apps that run now, in the order they were first seen.
    pub apps: Vec<AppSnapshot>,
    /// Where apps are heard.
    pub output: OutputTarget,
    /// Delay and dropouts of the output apps share. Add the delay to a strip's
    /// own to know how late that app is heard.
    pub output_stats: Option<StreamStats>,
    /// Devices that can play, without virtual ones.
    pub outputs: Vec<Device>,
    /// Why settings could not be read or saved.
    pub settings_problem: Option<String>,
}
