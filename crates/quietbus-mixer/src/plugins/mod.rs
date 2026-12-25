//! Plugins on strips: the desk on the main thread owns them, and the board
//! connects it to the mixer. The split is explained in `docs/PLUGINS.md`.

mod board;
mod desk;
mod library;
mod saved;

pub use board::{Offered, PluginBoard, StripPlugins};
pub use desk::{DeskEvent, PluginCondition, PluginDesk, PluginId, PluginInfo};
pub use library::{InstalledPlugins, PluginLibrary};
pub use saved::SavedPlugin;
pub(crate) use saved::{read_list, read_map};
