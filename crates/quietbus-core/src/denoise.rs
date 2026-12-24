//! Noise removal interface. Implementations arrive in a later milestone.

/// How hard noise removal works. Neural models add delay that no processor can
/// remove, because they need to hear a little of what comes next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strength {
    /// No noise removal and no added delay.
    Off,
    /// Turns down steady noise (fan, AC, hum) using a sample of the room.
    /// No look-ahead, so the mic path can stay under 10 ms.
    #[default]
    Instant,
    /// Small neural model, about 20 ms of delay.
    Light,
    /// Larger neural model, about 40 ms of delay. Best on keyboards and voices.
    Strong,
}

/// Where a neural model runs. EQ and dynamics always run on the CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComputeTarget {
    /// Quietbus picks. Today that means the CPU.
    #[default]
    Auto,
    /// Always the CPU.
    Cpu,
    /// GPU or Neural Engine, falling back to the CPU if it misses deadlines.
    Accelerator,
}

/// A denoiser could not produce this block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DenoiseFailed;

/// Removes noise from mono audio on the real-time thread.
///
/// The real-time rules of [`BlockProcessor`](crate::processor::BlockProcessor)
/// apply. Accelerated models must run on a worker thread behind a lock-free
/// queue and report a missed deadline as [`DenoiseFailed`], never wait for it.
pub trait Denoiser: Send {
    /// Fills `output` from `input`. Both slices have the same length.
    ///
    /// # Errors
    /// On error the caller discards `output` and uses the raw input instead.
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed>;

    /// Delay added, in frames.
    fn latency_frames(&self) -> usize;
}
