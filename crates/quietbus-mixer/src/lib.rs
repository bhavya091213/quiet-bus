//! The part of Quietbus between the window and the operating system.
//!
//! [`Mixer`] keeps one strip for the mic and one for every app, starts and
//! restarts their streams, and remembers what the user chose. It draws nothing
//! and contains no noise model: those arrive through [`NoiseFactory`].
//!
//! A host calls [`Mixer::tick`] about once a second, also while its window is
//! closed, and [`Mixer::snapshot`] whenever it wants to draw. Opening a stream
//! may load a noise model, so a host that must never pause can own the mixer on
//! a thread of its own and pass snapshots across.

mod chain;
mod config;
mod line;
mod meter;
mod mixer;
mod noise;
mod plugins;
mod runner;
mod snapshot;
mod store;
mod strip;
mod words;

pub use config::{Config, MicInput, RoomSample, StripConfig};
pub use line::{Hold, StripLine};
pub use mixer::Mixer;
pub use noise::{
    needs_restart, NoNoiseRemoval, NoiseAmounts, NoiseFactory, NoiseRequest, Preset, RoomProfile,
    MODELS,
};
pub use plugins::{
    DeskEvent, InstalledPlugins, Offered, PluginBoard, PluginCondition, PluginDesk, PluginId,
    PluginInfo, PluginLibrary, SavedPlugin, StripPlugins,
};
pub use quietbus_plugins::host::{PluginError, PluginInstance};
pub use quietbus_plugins::scan::ScanResult;
pub use quietbus_plugins::vst3::PluginClass;
pub use quietbus_plugins::Fault;
pub use snapshot::{AppSnapshot, Condition, MicSnapshot, Room, Snapshot, StripSnapshot};
pub use store::{Loaded, Store};
pub use strip::StripId;
