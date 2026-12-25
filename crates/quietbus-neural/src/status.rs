//! What the UI can see of a running denoiser.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::backend::BackendError;

/// Where the model runs now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveCompute {
    /// On the CPU.
    Cpu,
    /// On the GPU or another accelerator.
    Accelerator,
    /// Nowhere. The CPU model panicked too, so only the raw voice is left.
    Stopped,
}

/// Why the CPU took over from the accelerator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// The accelerator never started. Holds the reason for the user.
    NotStarted(Arc<str>),
    /// The accelerator reported an error.
    Failed(BackendError),
    /// The accelerator returned numbers that are not audio.
    BadOutput,
    /// Too many results came too late.
    TooSlow,
    /// The accelerator's code panicked.
    Panicked,
}

impl fmt::Display for Fallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotStarted(reason) => write!(f, "the accelerator did not start: {reason}"),
            Self::Failed(error) => write!(f, "the accelerator stopped working: {error}"),
            Self::BadOutput => f.write_str("the accelerator returned unusable audio"),
            Self::TooSlow => f.write_str("the accelerator was too slow"),
            Self::Panicked => f.write_str("the accelerator crashed"),
        }
    }
}

/// Reads a denoiser's state from any thread.
#[derive(Clone, Debug)]
pub struct DenoiserStatus(Source);

#[derive(Clone, Debug)]
enum Source {
    /// The model runs on the audio thread and never moves.
    Inline(Option<Fallback>),
    Worker(Arc<Shared>),
}

impl DenoiserStatus {
    pub(crate) fn inline(fallback: Option<Fallback>) -> Self {
        Self(Source::Inline(fallback))
    }

    pub(crate) fn worker(shared: Arc<Shared>) -> Self {
        Self(Source::Worker(shared))
    }

    /// Where the model runs now.
    #[must_use]
    pub fn active(&self) -> ActiveCompute {
        match &self.0 {
            Source::Worker(shared) if shared.has_stopped() => ActiveCompute::Stopped,
            Source::Worker(shared) if shared.fallback().is_none() => ActiveCompute::Accelerator,
            _ => ActiveCompute::Cpu,
        }
    }

    /// Why the CPU took over, if it did.
    #[must_use]
    pub fn fallback(&self) -> Option<Fallback> {
        match &self.0 {
            Source::Inline(fallback) => fallback.clone(),
            Source::Worker(shared) => shared.fallback(),
        }
    }

    /// Hops the worker did not deliver clean and in time, so the raw voice was
    /// needed. Always 0 for a model that runs on the audio thread.
    #[must_use]
    pub fn missed_hops(&self) -> u64 {
        match &self.0 {
            Source::Inline(_) => 0,
            Source::Worker(shared) => shared.missed.load(Ordering::Relaxed),
        }
    }
}

const FAILED: u64 = 1;
const BAD_OUTPUT: u64 = 2;
const TOO_SLOW: u64 = 3;
const PANICKED: u64 = 4;

/// Numbers the audio thread and the worker tell each other. Audio itself goes
/// through the queues, which also order the memory, so these can be relaxed.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    /// Results of hops before this one are of no use any more.
    first_open: AtomicU64,
    missed: AtomicU64,
    /// The audio thread has run out of patience with the accelerator.
    too_slow: AtomicBool,
    /// Zero while the accelerator is in use. Otherwise the kind of fallback,
    /// with the error number in the upper half.
    fallback: AtomicU64,
    model_stopped: AtomicBool,
    stop: AtomicBool,
}

impl Shared {
    pub(crate) fn set_first_open(&self, sequence: u64) {
        self.first_open.store(sequence, Ordering::Relaxed);
    }

    pub(crate) fn is_closed(&self, sequence: u64) -> bool {
        sequence < self.first_open.load(Ordering::Relaxed)
    }

    pub(crate) fn count_missed(&self) {
        self.missed.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_too_slow(&self, too_slow: bool) {
        self.too_slow.store(too_slow, Ordering::Relaxed);
    }

    pub(crate) fn is_too_slow(&self) -> bool {
        self.too_slow.load(Ordering::Relaxed)
    }

    pub(crate) fn failed(&self, error: BackendError) {
        let code = u64::from(error.code as u32);
        self.fallback
            .store((code << 32) | FAILED, Ordering::Relaxed);
    }

    pub(crate) fn bad_output(&self) {
        self.fallback.store(BAD_OUTPUT, Ordering::Relaxed);
    }

    pub(crate) fn too_slow(&self) {
        self.fallback.store(TOO_SLOW, Ordering::Relaxed);
    }

    pub(crate) fn panicked(&self) {
        self.fallback.store(PANICKED, Ordering::Relaxed);
    }

    pub(crate) fn model_stopped(&self) {
        self.model_stopped.store(true, Ordering::Relaxed);
    }

    fn has_stopped(&self) -> bool {
        self.model_stopped.load(Ordering::Relaxed)
    }

    fn fallback(&self) -> Option<Fallback> {
        let stored = self.fallback.load(Ordering::Relaxed);
        match stored & 0xffff_ffff {
            0 => None,
            FAILED => Some(Fallback::Failed(BackendError {
                code: (stored >> 32) as u32 as i32,
            })),
            BAD_OUTPUT => Some(Fallback::BadOutput),
            PANICKED => Some(Fallback::Panicked),
            _ => Some(Fallback::TooSlow),
        }
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}
