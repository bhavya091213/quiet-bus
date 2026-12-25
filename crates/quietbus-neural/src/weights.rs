//! RNNoise's trained weights. See `LICENSE-RNNOISE`.

use crate::backend::{Activation, DenseWeights, GruWeights, RnnWeights, BANDS, FEATURES};

/// Neurons in the first layer.
pub(crate) const DENSE_SIZE: usize = 24;
/// Size of the voice activity state.
pub(crate) const VAD_SIZE: usize = 24;
/// Size of the noise state.
pub(crate) const NOISE_SIZE: usize = 48;
/// Size of the denoise state.
pub(crate) const DENOISE_SIZE: usize = 96;
/// Inputs of the noise layer.
pub(crate) const NOISE_INPUTS: usize = DENSE_SIZE + VAD_SIZE + FEATURES;
/// Inputs of the denoise layer.
pub(crate) const DENOISE_INPUTS: usize = VAD_SIZE + NOISE_SIZE + FEATURES;

const FILE: &[u8; 87_521] = include_bytes!("rnnoise/weights.rnn");
static BYTES: [i8; FILE.len()] = signed(FILE);
/// Read by the compiler, so a damaged file cannot be built.
static WEIGHTS: RnnWeights = parse(&BYTES);

/// The weights and layer sizes of the built-in RNNoise model.
#[must_use]
pub fn rnnoise_weights() -> RnnWeights {
    WEIGHTS
}

const fn signed<const N: usize>(bytes: &[u8; N]) -> [i8; N] {
    let mut out = [0; N];
    let mut i = 0;
    while i < N {
        out[i] = bytes[i] as i8;
        i += 1;
    }
    out
}

const fn parse(bytes: &'static [i8]) -> RnnWeights {
    let (input_dense, bytes) = dense(bytes, FEATURES, DENSE_SIZE);
    let (vad_gru, bytes) = gru(bytes, DENSE_SIZE, VAD_SIZE);
    let (noise_gru, bytes) = gru(bytes, NOISE_INPUTS, NOISE_SIZE);
    let (denoise_gru, bytes) = gru(bytes, DENOISE_INPUTS, DENOISE_SIZE);
    let (denoise_output, bytes) = dense(bytes, DENOISE_SIZE, BANDS);
    let (vad_output, bytes) = dense(bytes, VAD_SIZE, 1);
    assert!(bytes.is_empty());
    RnnWeights {
        input_dense,
        vad_gru,
        noise_gru,
        denoise_gru,
        denoise_output,
        vad_output,
    }
}

/// Checks a layer's three-byte header: inputs, neurons, activation.
const fn header(
    bytes: &'static [i8],
    inputs: usize,
    neurons: usize,
) -> (Activation, &'static [i8]) {
    assert!(bytes[0] as usize == inputs && bytes[1] as usize == neurons);
    let activation = match bytes[2] {
        0 => Activation::Tanh,
        1 => Activation::Sigmoid,
        code => {
            assert!(code == 2);
            Activation::Relu
        }
    };
    (activation, bytes.split_at(3).1)
}

const fn dense(
    bytes: &'static [i8],
    inputs: usize,
    neurons: usize,
) -> (DenseWeights, &'static [i8]) {
    let (activation, bytes) = header(bytes, inputs, neurons);
    let (weights, bytes) = bytes.split_at(inputs * neurons);
    let (bias, bytes) = bytes.split_at(neurons);
    let layer = DenseWeights {
        inputs,
        neurons,
        activation,
        weights,
        bias,
    };
    (layer, bytes)
}

const fn gru(bytes: &'static [i8], inputs: usize, neurons: usize) -> (GruWeights, &'static [i8]) {
    let (activation, bytes) = header(bytes, inputs, neurons);
    let (input_weights, bytes) = bytes.split_at(3 * inputs * neurons);
    let (recurrent_weights, bytes) = bytes.split_at(3 * neurons * neurons);
    let (bias, bytes) = bytes.split_at(3 * neurons);
    let layer = GruWeights {
        inputs,
        neurons,
        activation,
        input_weights,
        recurrent_weights,
        bias,
    };
    (layer, bytes)
}
