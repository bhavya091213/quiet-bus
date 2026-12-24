//! Everything that can go wrong, worded for the person at the terminal.

use std::fmt;
use std::path::PathBuf;

/// Why an evaluation could not run.
#[derive(Debug)]
pub enum EvalError {
    /// A WAV file could not be read or written.
    Wav(PathBuf, hound::Error),
    /// A file system problem.
    Io(PathBuf, std::io::Error),
    /// The input cannot be used, with the reason.
    Input(String),
    /// A denoiser or strip did not start, with its name and the reason.
    Build(String, String),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wav(path, error) => write!(f, "{}: {error}", path.display()),
            Self::Io(path, error) => write!(f, "{}: {error}", path.display()),
            Self::Input(reason) => f.write_str(reason),
            Self::Build(name, reason) => write!(f, "{name} did not start: {reason}"),
        }
    }
}

impl std::error::Error for EvalError {}
