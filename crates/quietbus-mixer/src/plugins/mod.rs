//! Plugins on strips, except for the main-thread part that owns them. The
//! split is explained in `docs/PLUGINS.md`.

mod board;
mod library;
mod saved;

pub use board::{Offered, PluginBoard, StripPlugins};
pub use library::{InstalledPlugins, PluginLibrary};
pub use saved::SavedPlugin;
pub(crate) use saved::{read_list, read_map};
