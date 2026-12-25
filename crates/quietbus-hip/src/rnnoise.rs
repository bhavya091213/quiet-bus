//! How RNNoise v0.1 connects its layers, from `compute_rnn` in its `rnn.c`
//! (BSD-3, see `NOTICE-RNNOISE`). The weights come from the caller.

use crate::{Activation, Dense, Error, Gru, Network, NetworkBuilder};

/// Features per hop.
pub const INPUTS: usize = 42;
/// Band gains per hop. They come first in the output.
pub const GAINS: usize = 22;
/// Gains, then one voice activity value.
pub const OUTPUTS: usize = GAINS + 1;

/// Every layer of the network. [`unpack`] turns RNNoise's own
/// numbers into these, in the same order.
#[derive(Clone, Copy, Debug)]
pub struct Weights<'a> {
    /// 42 to 24, tanh.
    pub input_dense: Dense<'a>,
    /// 24 to 24, ReLU.
    pub vad_gru: Gru<'a>,
    /// 24 to 1, sigmoid.
    pub vad_output: Dense<'a>,
    /// 90 to 48, ReLU.
    pub noise_gru: Gru<'a>,
    /// 114 to 96, ReLU.
    pub denoise_gru: Gru<'a>,
    /// 96 to 22, sigmoid.
    pub denoise_output: Dense<'a>,
}

/// Scales RNNoise's stored weights by 1/256. This is exact, so scaling here and
/// not after each sum gives the same result.
pub fn unpack(stored: &[i8]) -> Vec<f32> {
    stored.iter().map(|&w| f32::from(w) / 256.0).collect()
}

/// Connects the layers. Sizes other than RNNoise's own are accepted as long as
/// they fit together and the output stays [`OUTPUTS`] long.
///
/// # Errors
/// [`Error::Invalid`] when a layer's weights do not match its inputs.
pub fn network(weights: &Weights<'_>) -> Result<Network, Error> {
    let mut builder = NetworkBuilder::new(INPUTS)?;
    let features = builder.input();
    let dense = builder.dense(&[features], weights.input_dense)?;
    let vad = builder.gru(&[dense], weights.vad_gru)?;
    let voice = builder.dense(&[vad], weights.vad_output)?;
    let noise = builder.gru(&[dense, vad, features], weights.noise_gru)?;
    let denoise = builder.gru(&[vad, noise, features], weights.denoise_gru)?;
    let gains = builder.dense(&[denoise], weights.denoise_output)?;
    let network = builder.finish(&[gains, voice])?;
    if network.output_len() == OUTPUTS {
        Ok(network)
    } else {
        Err(Error::Invalid(format!(
            "RNNoise needs {OUTPUTS} outputs, not {}",
            network.output_len()
        )))
    }
}

/// RNNoise's shape filled with random weights, for tests and benchmarks. It
/// removes no noise.
///
/// # Errors
/// None in practice: the sizes are fixed and valid.
#[doc(hidden)]
pub fn random_network(seed: u32) -> Result<Network, Error> {
    let mut random = Random(seed);
    let mut dense = |inputs: usize, neurons: usize| {
        (
            random.weights(neurons, 32),
            random.weights(inputs * neurons, 64),
        )
    };
    let (dense_24, dense_1, dense_22) = (dense(INPUTS, 24), dense(24, 1), dense(96, GAINS));
    let mut gru = |inputs: usize, neurons: usize| {
        (
            random.weights(3 * neurons, 32),
            random.weights(3 * inputs * neurons, 48),
            random.weights(3 * neurons * neurons, 24),
        )
    };
    let (gru_24, gru_48, gru_96) = (gru(24, 24), gru(90, 48), gru(114, 96));
    network(&Weights {
        input_dense: Dense {
            neurons: 24,
            activation: Activation::Tanh,
            bias: &dense_24.0,
            weights: &dense_24.1,
        },
        vad_gru: relu_gru(24, &gru_24),
        vad_output: sigmoid_dense(1, &dense_1),
        noise_gru: relu_gru(48, &gru_48),
        denoise_gru: relu_gru(96, &gru_96),
        denoise_output: sigmoid_dense(GAINS, &dense_22),
    })
}

fn sigmoid_dense(neurons: usize, (bias, weights): &(Vec<f32>, Vec<f32>)) -> Dense<'_> {
    Dense {
        neurons,
        activation: Activation::Sigmoid,
        bias,
        weights,
    }
}

fn relu_gru(neurons: usize, layer: &(Vec<f32>, Vec<f32>, Vec<f32>)) -> Gru<'_> {
    let (bias, weights, recurrent_weights) = layer;
    Gru {
        neurons,
        activation: Activation::Relu,
        bias,
        weights,
        recurrent_weights,
    }
}

/// A small xorshift generator, so tests need no dependency.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct Random(pub u32);

impl Random {
    /// The next number. Never use a seed of zero.
    pub fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// A number from -1.0 to 1.0.
    pub fn signed(&mut self) -> f32 {
        self.next_u32() as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// Whole steps of 1/256 up to `limit` steps, the way RNNoise stores them.
    fn weights(&mut self, len: usize, limit: i32) -> Vec<f32> {
        (0..len)
            .map(|_| (self.signed() * limit as f32).round() / 256.0)
            .collect()
    }
}
