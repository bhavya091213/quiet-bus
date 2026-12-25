//! Remembers which plugins were starting, in case Quietbus crashes.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

/// A plugin's file and class, as in [`SavedPlugin`](crate::SavedPlugin).
pub(super) type Identity = (String, String);

/// A small file that names the plugins on trial. A crash leaves it behind.
pub(super) struct Marker {
    path: PathBuf,
    written: Vec<Identity>,
}

impl Marker {
    /// Also returns the plugins that a crash left in the file.
    pub(super) fn open(path: PathBuf) -> (Self, io::Result<Vec<Identity>>) {
        let found = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Vec<Identity>>(&bytes).map_err(Into::into),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        };
        let written = found.as_ref().cloned().unwrap_or_default();
        (Self { path, written }, found)
    }

    /// Replaces the file in one step, if its content changes.
    pub(super) fn write(&mut self, plugins: Vec<Identity>) -> io::Result<()> {
        if plugins == self.written {
            return Ok(());
        }
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let unfinished = self.path.with_extension("json.tmp");
        fs::write(&unfinished, serde_json::to_vec(&plugins)?)?;
        fs::rename(&unfinished, &self.path)?;
        self.written = plugins;
        Ok(())
    }
}
