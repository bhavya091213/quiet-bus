//! Lets users put their own plugins on a mic or app strip.
//!
//! [`scan`] finds plugins in a child process. [`PluginRack`] lives on the UI
//! thread and owns them. [`PluginChain`] is the audio-thread half. See
//! `docs/PLUGINS.md` for the decisions behind this.

#![allow(unsafe_code)] // Plugins are foreign code behind a C interface.

mod chain;
mod declick;
mod gate;
pub mod host;
mod live;
mod params;
mod rack;
pub mod scan;
pub mod vst3;

pub use chain::{Fault, PluginChain};
pub use live::{ChainFeed, LiveChain};
pub use rack::{PluginRack, RackEvent, SlotId, SlotInfo};
