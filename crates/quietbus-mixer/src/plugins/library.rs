//! Where plugins come from.

use std::path::{Path, PathBuf};
use std::time::Duration;

use quietbus_plugins::host::{PluginError, PluginInstance};
use quietbus_plugins::scan::{self, ScanResult};
use quietbus_plugins::vst3::{PluginClass, Vst3Plugin};

/// Finds and opens plugins. Shared between threads, so a scan can run in the
/// background; the plugins it opens cannot leave the thread that opened them.
pub trait PluginLibrary: Send + Sync {
    /// The plugin files on this computer. None of them is opened.
    fn files(&self) -> Vec<PathBuf>;

    /// What is inside a file. May take seconds, so never call it on the main
    /// thread.
    fn scan(&self, file: &Path) -> ScanResult;

    /// Loads one plugin. Call it on the main thread only.
    ///
    /// # Errors
    /// Fails when the file is gone, broken or does not hold this class.
    fn open(
        &self,
        file: &Path,
        class: &PluginClass,
    ) -> Result<Box<dyn PluginInstance>, PluginError>;
}

/// The VST3 plugins installed on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPlugins {
    scanner: PathBuf,
    limit: Duration,
}

impl InstalledPlugins {
    /// `scanner` is the `quietbus-plugin-scan` program. `limit` is how long it
    /// may take for one file.
    #[must_use]
    pub fn new(scanner: PathBuf, limit: Duration) -> Self {
        Self { scanner, limit }
    }
}

impl PluginLibrary for InstalledPlugins {
    fn files(&self) -> Vec<PathBuf> {
        scan::find_files(&scan::standard_folders())
    }

    fn scan(&self, file: &Path) -> ScanResult {
        scan::scan_file(&self.scanner, file, self.limit).unwrap_or_else(|error| {
            ScanResult::Unusable(format!("The plugin scanner could not run: {error}."))
        })
    }

    fn open(
        &self,
        file: &Path,
        class: &PluginClass,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        Ok(Box::new(Vst3Plugin::load(file, class)?))
    }
}
