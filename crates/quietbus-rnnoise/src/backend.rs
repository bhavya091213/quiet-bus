//! The network step of RNNoise, separate from the audio work around it.

use std::fmt;

/// Values the network hears for each hop.
pub const FEATURES: usize = 42;
/// Frequency bands the network sets a gain for.
pub const BANDS: usize = 22;

/// What the network decides for one hop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RnnOutput {
    /// How much of each band to keep, from 0.0 to 1.0.
    pub gains: [f32; BANDS],
    /// How likely the hop holds a voice, from 0.0 to 1.0.
    pub voice_activity: f32,
}

/// A backend could not run this hop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackendError {
    /// The backend's own error number, for a bug report.
    pub code: i32,
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the noise model failed with code {}", self.code)
    }
}

impl std::error::Error for BackendError {}

/// Runs the network and owns its memory of past hops.
pub trait RnnBackend: Send {
    /// Runs one hop and moves the memory on.
    ///
    /// # Errors
    /// Fails when the hop could not be computed. The memory is then unknown, so
    /// the caller must reset the backend before it uses it again.
    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError>;

    /// Forgets all past hops, without allocating. A failure shows up in the next
    /// [`RnnBackend::infer`].
    fn reset(&mut self);
}

/// The curve applied to a layer's sums.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    /// Hyperbolic tangent.
    Tanh,
    /// Logistic curve.
    Sigmoid,
    /// Zero for negative values.
    Relu,
}

/// A fully connected layer.
///
/// The weight from input `i` to neuron `n` is `weights[i * neurons + n]`. Every
/// sum, bias included, is multiplied by 1/256 before the activation.
#[derive(Clone, Copy, Debug)]
pub struct DenseWeights {
    /// Number of inputs.
    pub inputs: usize,
    /// Number of neurons.
    pub neurons: usize,
    /// Curve applied to the sums.
    pub activation: Activation,
    /// `inputs * neurons` values.
    pub weights: &'static [i8],
    /// `neurons` values.
    pub bias: &'static [i8],
}

/// A gated recurrent layer.
///
/// Rows hold the update gate, the reset gate and the candidate, in that order:
/// the weight from input `i` to neuron `n` of gate `g` is
/// `input_weights[i * 3 * neurons + g * neurons + n]`. The scale is the same as
/// for [`DenseWeights`]. The new state is `z * state + (1 - z) * candidate`, and
/// the reset gate multiplies the state before the recurrent product.
#[derive(Clone, Copy, Debug)]
pub struct GruWeights {
    /// Number of inputs.
    pub inputs: usize,
    /// Number of neurons, which is also the size of the state.
    pub neurons: usize,
    /// Curve applied to the candidate. The gates always use a sigmoid.
    pub activation: Activation,
    /// `inputs * 3 * neurons` values.
    pub input_weights: &'static [i8],
    /// `neurons * 3 * neurons` values.
    pub recurrent_weights: &'static [i8],
    /// `3 * neurons` values.
    pub bias: &'static [i8],
}

/// Every layer of RNNoise.
///
/// The noise layer hears the dense output, the voice state and the features. The
/// denoise layer hears the voice state, the noise state and the features.
#[derive(Clone, Copy, Debug)]
pub struct RnnWeights {
    /// Features to the first layer.
    pub input_dense: DenseWeights,
    /// Voice activity memory.
    pub vad_gru: GruWeights,
    /// Noise memory.
    pub noise_gru: GruWeights,
    /// Memory behind the gains.
    pub denoise_gru: GruWeights,
    /// Denoise state to the band gains.
    pub denoise_output: DenseWeights,
    /// Voice state to the voice activity value.
    pub vad_output: DenseWeights,
}
