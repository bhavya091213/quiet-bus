//! Runs a model on its own thread, for accelerators the audio thread must not
//! wait for.
//!
//! The audio thread collects blocks into hops and trades them for cleaned hops
//! over two queues. It never wakes the worker, because that is a system call.
//! The worker looks for new hops about every millisecond instead.

mod audio;
mod engine;
#[cfg(test)]
mod tests;

use std::fmt;
use std::io;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use rtrb::RingBuffer;

use crate::hop::{HopModel, HOP};
use crate::status::{DenoiserStatus, Shared};
use audio::AudioEnd;
use engine::Engine;

const SAMPLE_RATE: f32 = 48_000.0;
const POLL: Duration = Duration::from_millis(1);
/// Hops each queue holds: 160 ms, far more than a healthy worker needs.
const QUEUE_HOPS: usize = 16;

/// Names a hop. Sequence numbers keep counting through a reset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tag {
    sequence: u64,
    /// First hop since the last reset, which tells the resets apart.
    epoch: u64,
}

/// Raw audio on its way to the worker.
#[derive(Clone, Copy)]
struct Hop {
    tag: Tag,
    audio: [f32; HOP],
}

/// What the worker made of a hop.
#[derive(Clone, Copy)]
struct Answer {
    tag: Tag,
    /// False when the audio must not be heard.
    usable: bool,
    audio: [f32; HOP],
}

/// Why a worker could not start.
#[derive(Debug)]
pub enum WorkerError {
    /// The delay must stay the same when the CPU takes over.
    DifferentDelay {
        /// Delay of the accelerator model, in frames.
        accelerator: usize,
        /// Delay of the CPU model, in frames.
        cpu: usize,
    },
    /// The system refused a new thread.
    Thread(io::Error),
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DifferentDelay { accelerator, cpu } => write!(
                f,
                "the accelerator model delays {accelerator} frames, but the CPU model {cpu}"
            ),
            Self::Thread(error) => write!(f, "cannot start the noise removal thread: {error}"),
        }
    }
}

impl std::error::Error for WorkerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DifferentDelay { .. } => None,
            Self::Thread(error) => Some(error),
        }
    }
}

/// A [`Denoiser`] whose model runs on a thread of its own.
///
/// It starts on the accelerator and moves to the CPU for good when that fails,
/// returns bad audio or keeps missing deadlines. The CPU model then runs on the
/// same thread, at the same delay.
///
/// A block longer than one hop needs results of audio it only just brought in,
/// so it always fails and the caller plays the raw voice.
///
/// Dropping it waits for the thread, which can take as long as one call into
/// the model. Never drop it on the audio thread.
pub struct WorkerDenoiser {
    audio: AudioEnd,
    status: DenoiserStatus,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerDenoiser {
    /// Starts the thread.
    ///
    /// Every call into `accelerator` must return within a bounded time, even
    /// when the device hangs. Otherwise the CPU cannot take over.
    ///
    /// # Errors
    /// Fails when the models differ in delay or the thread cannot start.
    pub fn new(
        accelerator: Box<dyn HopModel>,
        cpu: Box<dyn HopModel>,
    ) -> Result<Self, WorkerError> {
        let (audio, mut engine, shared) = connect(accelerator, cpu)?;
        let stop = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("quietbus-denoise".into())
            .spawn(move || {
                while !stop.is_stopping() {
                    if !engine.step() {
                        thread::sleep(POLL);
                    }
                }
            })
            .map_err(WorkerError::Thread)?;
        Ok(Self {
            audio,
            status: DenoiserStatus::worker(Arc::clone(&shared)),
            shared,
            thread: Some(thread),
        })
    }

    /// A handle for the UI.
    #[must_use]
    pub fn status(&self) -> DenoiserStatus {
        self.status.clone()
    }
}

impl Denoiser for WorkerDenoiser {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        self.audio.process(input, output)
    }

    fn latency_frames(&self) -> usize {
        self.audio.latency_frames()
    }

    fn sample_rate(&self) -> f32 {
        SAMPLE_RATE
    }

    fn reset(&mut self) {
        self.audio.reset();
    }
}

impl Drop for WorkerDenoiser {
    fn drop(&mut self) {
        self.shared.stop();
        if let Some(thread) = self.thread.take() {
            // An error means the model panicked, which the panic hook reported.
            let _ = thread.join();
        }
    }
}

/// Builds both ends without a thread, so tests can step the worker by hand.
fn connect(
    accelerator: Box<dyn HopModel>,
    cpu: Box<dyn HopModel>,
) -> Result<(AudioEnd, Engine, Arc<Shared>), WorkerError> {
    let delay = cpu.delay_frames();
    if accelerator.delay_frames() != delay {
        return Err(WorkerError::DifferentDelay {
            accelerator: accelerator.delay_frames(),
            cpu: delay,
        });
    }
    let shared = Arc::new(Shared::default());
    let (hops_in, hops_out) = RingBuffer::new(QUEUE_HOPS);
    let (answers_in, answers_out) = RingBuffer::new(QUEUE_HOPS);
    let audio = AudioEnd::new(hops_in, answers_out, Arc::clone(&shared), delay);
    let engine = Engine::new(hops_out, answers_in, Arc::clone(&shared), accelerator, cpu);
    Ok((audio, engine, shared))
}
