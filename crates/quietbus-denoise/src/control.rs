//! The user's side: a handle that talks to the audio thread without waiting.

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::learn::LearnError;
use crate::profile::NoiseProfile;

const QUEUE: usize = 8;
/// In one second, some quiet speech still passed for a steady room.
const SHORTEST_LEARN: f32 = 2.0;
const LONGEST_LEARN: f32 = 30.0;
/// Shown while nothing is being learned.
const IDLE: f32 = -1.0;
/// Same as the default in `DenoiseSettings`.
const DEFAULT_AMOUNT: f32 = 0.7;

/// What the audio thread is asked to do. Plain values: nothing to free there.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::large_enum_variant)] // A box would be freed on the audio thread.
pub(crate) enum Command {
    Learn { seconds: f32 },
    CancelLearning,
    Use(Option<NoiseProfile>),
}

pub(crate) type Learned = Result<NoiseProfile, LearnError>;

/// Two numbers both threads can see at any time.
#[derive(Debug)]
pub(crate) struct Shared {
    amount: AtomicU32,
    progress: AtomicU32,
}

impl Shared {
    pub(crate) fn amount(&self) -> f32 {
        f32::from_bits(self.amount.load(Ordering::Relaxed))
    }

    pub(crate) fn set_amount(&self, amount: f32) {
        let amount = if amount.is_finite() { amount } else { 0.0 };
        self.amount
            .store(amount.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn set_progress(&self, progress: Option<f32>) {
        let value = progress.unwrap_or(IDLE);
        self.progress.store(value.to_bits(), Ordering::Relaxed);
    }
}

/// The audio thread's end of the same queues.
#[derive(Debug)]
pub(crate) struct Link {
    pub(crate) commands: Consumer<Command>,
    pub(crate) learned: Producer<Learned>,
    pub(crate) shared: Arc<Shared>,
}

/// Why a request was not passed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ControlError {
    /// Too many requests are waiting. Audio is probably not running.
    Busy,
    /// The profile was learned at another sample rate. Learn the room again.
    ProfileRate {
        /// Where the profile fits.
        profile: f32,
        /// What the stream has.
        stream: f32,
    },
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("the audio thread is not answering"),
            Self::ProfileRate { profile, stream } => write!(
                f,
                "this noise profile needs {profile} Hz, not {stream} Hz; learn the room again"
            ),
        }
    }
}

impl std::error::Error for ControlError {}

/// Controls a [`RoomDenoiser`](crate::RoomDenoiser) from another thread. No
/// call ever waits, on either side.
#[derive(Debug)]
pub struct RoomControl {
    sample_rate: f32,
    commands: Producer<Command>,
    learned: Consumer<Learned>,
    shared: Arc<Shared>,
}

impl RoomControl {
    pub(crate) fn new(sample_rate: f32) -> (Self, Link) {
        let (command_in, command_out) = RingBuffer::new(QUEUE);
        let (learned_in, learned_out) = RingBuffer::new(QUEUE);
        let shared = Arc::new(Shared {
            amount: AtomicU32::new(DEFAULT_AMOUNT.to_bits()),
            progress: AtomicU32::new(IDLE.to_bits()),
        });
        let link = Link {
            commands: command_out,
            learned: learned_in,
            shared: Arc::clone(&shared),
        };
        let control = Self {
            sample_rate,
            commands: command_in,
            learned: learned_out,
            shared,
        };
        (control, link)
    }

    /// Sets how much noise may be removed, from 0.0 (none) to 1.0 (30 dB).
    pub fn set_amount(&self, amount: f32) {
        self.shared.set_amount(amount);
    }

    /// False once the denoiser is gone, so nothing listens any more.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        !self.commands.is_abandoned()
    }

    /// Listens to the room for 2 to 30 seconds while audio keeps playing. A
    /// good result is used at once; collect it with [`Self::take_learned`].
    ///
    /// # Errors
    /// [`ControlError::Busy`] when audio is not running.
    pub fn start_learning(&mut self, duration: Duration) -> Result<(), ControlError> {
        self.send(Command::Learn {
            seconds: duration.as_secs_f32().clamp(SHORTEST_LEARN, LONGEST_LEARN),
        })
    }

    /// Stops listening and keeps the profile that was in use.
    ///
    /// # Errors
    /// [`ControlError::Busy`] when audio is not running.
    pub fn cancel_learning(&mut self) -> Result<(), ControlError> {
        self.send(Command::CancelLearning)
    }

    /// Uses a saved profile. `None` stops removing noise. Either way, learning
    /// that is still under way ends without a result.
    ///
    /// # Errors
    /// [`ControlError::ProfileRate`] when it does not fit this stream, or
    /// [`ControlError::Busy`] when audio is not running.
    pub fn set_profile(&mut self, profile: Option<NoiseProfile>) -> Result<(), ControlError> {
        if let Some(other) = profile.filter(|p| p.sample_rate() != self.sample_rate) {
            return Err(ControlError::ProfileRate {
                profile: other.sample_rate(),
                stream: self.sample_rate,
            });
        }
        self.send(Command::Use(profile))
    }

    /// How far learning has come, from 0.0 to 1.0, or `None` when idle.
    #[must_use]
    pub fn progress(&self) -> Option<f32> {
        let progress = f32::from_bits(self.shared.progress.load(Ordering::Relaxed));
        (progress >= 0.0).then_some(progress)
    }

    /// The newest finished result, once. Poll it while learning.
    pub fn take_learned(&mut self) -> Option<Result<NoiseProfile, LearnError>> {
        std::iter::from_fn(|| self.learned.pop().ok()).last()
    }

    fn send(&mut self, command: Command) -> Result<(), ControlError> {
        self.commands.push(command).map_err(|_| ControlError::Busy)
    }
}
