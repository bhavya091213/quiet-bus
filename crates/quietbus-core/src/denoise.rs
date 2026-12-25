//! Noise removal interface. Implementations arrive in a later milestone.

/// A neural noise removal model the user can pick.
///
/// Every model hears a little of what comes next, which adds delay that no
/// processor can remove. The real figure comes from
/// [`Denoiser::latency_frames`], never from this list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NeuralModel {
    /// No neural model. Keeps the mic path under 10 ms.
    #[default]
    None,
    /// RNNoise: smallest and cheapest, about 20 ms.
    RnNoise,
    /// DeepFilterNet3: much cleaner, about 40 ms.
    DeepFilterNet3,
    /// DPDFNet-2 at 48 kHz: heavier than DeepFilterNet3, about 60 ms. Too slow
    /// for now, so no build offers it.
    DpdfNet2,
    /// DPDFNet-8 at 48 kHz: the heaviest, about 60 ms. Not offered either.
    DpdfNet8,
}

/// Everything a user can change about noise removal on one strip.
///
/// The room profile and a neural model can run together: the profile first
/// takes out steady noise, then the model handles the rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DenoiseSettings {
    /// Turn down steady noise (fan, AC, hum) using a sample of the room.
    /// Adds no look-ahead delay.
    pub room_profile: bool,
    /// How much the room profile may remove, from 0.0 to 1.0.
    pub room_amount: f32,
    /// Neural model to run after the room profile.
    pub model: NeuralModel,
    /// How much of the model's result to use, from 0.0 to 1.0.
    pub model_amount: f32,
    /// Where the neural model runs.
    pub compute: ComputeTarget,
}

impl Default for DenoiseSettings {
    fn default() -> Self {
        Self {
            room_profile: true,
            room_amount: 0.7,
            model: NeuralModel::None,
            model_amount: 1.0,
            compute: ComputeTarget::Auto,
        }
    }
}

/// Where a neural model runs. EQ and dynamics always run on the CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComputeTarget {
    /// Quietbus picks. Today that means the CPU.
    #[default]
    Auto,
    /// Always the CPU.
    Cpu,
    /// GPU or Neural Engine. The models of `quietbus-neural` have no such version
    /// yet: they run on the CPU, and its `NeuralDenoiser::compute` says so. On
    /// Windows, `quietbus-hip` runs RNNoise on an AMD GPU.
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
    /// Every call moves the model's timeline on by `input.len()` frames, even
    /// one that fails, so later output keeps its place in time.
    ///
    /// # Errors
    /// On error the caller discards `output` and uses the raw input, delayed by
    /// [`Denoiser::latency_frames`] so that nothing is skipped or repeated.
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed>;

    /// Delay added, in frames. Never changes.
    fn latency_frames(&self) -> usize;

    /// The only sample rate this model understands.
    fn sample_rate(&self) -> f32;

    /// Forgets all past audio, without allocating. The caller ignores the next
    /// `latency_frames` frames of output.
    fn reset(&mut self);
}
