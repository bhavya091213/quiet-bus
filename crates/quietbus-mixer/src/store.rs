//! The settings file. A crash while saving leaves the old file whole, and a
//! file that cannot be read is moved aside, never thrown away.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Config;

const VERSION: u32 = 1;
const FILE_NAME: &str = "settings.json";

/// Read first, because the rest of a newer file may look different.
#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Serialize)]
struct SavedRef<'a> {
    version: u32,
    settings: &'a Config,
}

#[derive(Deserialize)]
struct Saved {
    settings: Config,
}

/// What [`Store::load`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    /// The saved settings, or the defaults.
    pub config: Config,
    /// What to tell the user when the file could not be used.
    pub problem: Option<String>,
    /// False when saving would destroy a file we could not read or move.
    pub can_save: bool,
}

/// Where the settings live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    /// Uses `settings.json` in this folder. The folder is made when needed.
    #[must_use]
    pub fn in_folder(folder: &Path) -> Self {
        Self {
            path: folder.join(FILE_NAME),
        }
    }

    /// The usual place: `Library/Application Support/Quietbus` on macOS and
    /// `Quietbus` in the roaming app data on Windows. `None` when the system
    /// does not say where that is.
    #[must_use]
    pub fn in_config_folder() -> Option<Self> {
        let base = if cfg!(target_os = "macos") {
            folder_from("HOME")?.join("Library/Application Support")
        } else if cfg!(windows) {
            folder_from("APPDATA")?
        } else {
            folder_from("XDG_CONFIG_HOME").or_else(|| Some(folder_from("HOME")?.join(".config")))?
        };
        Some(Self::in_folder(&base.join("Quietbus")))
    }

    /// The settings file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the settings. Never fails: a missing file means defaults, and a
    /// damaged one is moved aside first.
    #[must_use]
    pub fn load(&self) -> Loaded {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Loaded {
                    config: Config::default(),
                    problem: None,
                    can_save: true,
                }
            }
            Err(error) => {
                return Loaded {
                    config: Config::default(),
                    problem: Some(format!(
                        "Your settings could not be read, so changes will not be saved: {error}."
                    )),
                    can_save: false,
                }
            }
        };
        match serde_json::from_slice::<Header>(&bytes) {
            Ok(header) if header.version > VERSION => {
                self.set_aside("newer", "Your settings come from a newer Quietbus.")
            }
            Ok(header) if header.version == VERSION => match serde_json::from_slice(&bytes) {
                Ok(Saved { settings }) => Loaded {
                    config: settings.sanitised(),
                    problem: None,
                    can_save: true,
                },
                Err(_) => self.set_aside("damaged", "Your settings file was damaged."),
            },
            _ => self.set_aside("damaged", "Your settings file was damaged."),
        }
    }

    fn set_aside(&self, why: &str, what_happened: &str) -> Loaded {
        let (outcome, can_save) = match self.move_aside(why) {
            Ok(kept) => (format!("The old file is kept as {}.", kept.display()), true),
            Err(error) => (
                format!("It could not be moved aside, so changes will not be saved: {error}."),
                false,
            ),
        };
        Loaded {
            config: Config::default(),
            problem: Some(format!("{what_happened} Quietbus started fresh. {outcome}")),
            can_save,
        }
    }

    /// Renames the file to a name no earlier copy has, and returns that.
    fn move_aside(&self, why: &str) -> io::Result<PathBuf> {
        let mut number = 1_u32;
        loop {
            let name = match number {
                1 => format!("settings.{why}.json"),
                _ => format!("settings.{why}-{number}.json"),
            };
            let kept = self.path.with_file_name(name);
            // An empty file reserves the name, as renaming would replace a copy.
            match File::create_new(&kept) {
                Ok(_) => {
                    return match fs::rename(&self.path, &kept) {
                        Ok(()) => Ok(kept),
                        Err(error) => {
                            // Still empty: only the reservation goes.
                            let _ = fs::remove_file(&kept);
                            Err(error)
                        }
                    };
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// Replaces the file in one step.
    ///
    /// # Errors
    /// Fails when the folder or file cannot be written. The old file is intact.
    pub fn save(&self, config: &Config) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let saved = SavedRef {
            version: VERSION,
            settings: config,
        };
        let json = serde_json::to_vec_pretty(&saved)?;
        let unfinished = self.path.with_extension("json.tmp");
        let mut file = File::create(&unfinished)?;
        file.write_all(&json)?;
        // Without this a power cut could leave the new name on an empty file.
        file.sync_all()?;
        drop(file);
        fs::rename(&unfinished, &self.path)
    }
}

fn folder_from(variable: &str) -> Option<PathBuf> {
    let value: OsString = std::env::var_os(variable)?;
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}
