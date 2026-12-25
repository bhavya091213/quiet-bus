//! Runs a model on its own thread, for accelerators the audio thread must not
//! wait for.
//!
//! The audio thread collects blocks into hops and trades them for cleaned hops
//! over two queues. It never wakes the worker, because that is a system call.
//! The worker looks for new hops about every millisecond instead.

mod audio;
mod engine;
mod patience;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::fmt;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use rtrb::RingBuffer;

use crate::frame::SAMPLE_RATE;
use crate::hop::{HopModel, HOP};
use crate::status::{DenoiserStatus, Shared};
use audio::AudioEnd;
use engine::Engine;

const POLL: Duration = Duration::from_millis(1);
/// How long a drop waits for a model that does not return. A healthy one needs a
/// few milliseconds, and freeing a GPU can take half a second more.
const STOP_PATIENCE: Duration = Duration::from_secs(2);
/// Hops each queue holds: 160 ms, far more than a healthy worker needs.
const QUEUE_HOPS: usize = 16;

/// Prepares the worker thread, for example its priority and flush-to-zero. Runs
/// once on that thread before any model does. What it returns is dropped there
/// after the models, so it can undo the work. Use `Box::new(())` for nothing.
pub type WorkerStart = Arc<dyn Fn() -> Box<dyn Any> + Send + Sync>;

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
/// panics, returns bad audio or misses too many deadlines: 5 in a row, or about
/// 10 more than 1% of all hops. The CPU model then runs on the same thread, at
/// the same delay.
///
/// A block over 960 frames always fails, because it needs results of audio it
/// only just brought in, and the caller plays the raw voice. Blocks of 482 to
/// 960 frames fail only when they start late enough in a hop.
///
/// Dropping it waits for the thread, for up to 2 seconds if a call into the model
/// hangs. The thread is then left behind. Never drop it on the audio thread.
pub struct WorkerDenoiser {
    audio: AudioEnd,
    status: DenoiserStatus,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerDenoiser {
    /// Starts the thread as the system sets it up. See [`Self::with_start`].
    ///
    /// # Errors
    /// Fails when the models differ in delay or the thread cannot start.
    pub fn new(
        accelerator: Box<dyn HopModel>,
        cpu: Box<dyn HopModel>,
    ) -> Result<Self, WorkerError> {
        Self::with_start(accelerator, cpu, None)
    }

    /// Starts the thread and runs `start` on it first.
    ///
    /// Every call into `accelerator` must return within a bounded time, even
    /// when the device hangs. Otherwise the CPU cannot take over.
    ///
    /// # Errors
    /// Fails when the models differ in delay or the thread cannot start.
    pub fn with_start(
        accelerator: Box<dyn HopModel>,
        cpu: Box<dyn HopModel>,
        start: Option<WorkerStart>,
    ) -> Result<Self, WorkerError> {
        let (audio, engine, shared) = connect(accelerator, cpu)?;
        let stop = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("quietbus-denoise".into())
            .spawn(move || {
                // Without the preparation the model may be late, but it runs. The
                // panic hook has reported why.
                let _guard = start.map(|start| catch_unwind(AssertUnwindSafe(|| start())));
                // Dropped before the guard.
                let mut engine = engine;
                while !stop.is_stopping() && !engine.has_stopped() {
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
            let started = Instant::now();
            while !thread.is_finished() {
                if started.elapsed() >= STOP_PATIENCE {
                    return;
                }
                thread::sleep(POLL);
            }
            // An error means a panic while the thread cleaned up, which the panic
            // hook reported.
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
