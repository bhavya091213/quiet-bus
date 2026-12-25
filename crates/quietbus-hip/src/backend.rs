//! RNNoise's trained network on the GPU, behind the interface of
//! `quietbus-rnnoise`.

use std::time::Duration;

use quietbus_rnnoise::{
    rnnoise_weights, BackendError, DenseWeights, GruWeights, RnnBackend, RnnOutput, BANDS, FEATURES,
};

use crate::rnnoise::{self, unpack, Weights};
use crate::{Activation, Dense, Error, GpuNetwork, Gru, Network, NetworkState, MAX_DEADLINE};

/// Runs RNNoise's network on the GPU.
///
/// Use it on a worker thread such as `quietbus_rnnoise::WorkerDenoiser`, never on
/// the audio thread: each hop waits for the GPU.
///
/// A late hop is done again on the CPU, which gives the same result, so it goes
/// unnoticed. Any error means that the GPU failed or is late too often, and the
/// caller should move to the CPU.
#[derive(Debug)]
pub struct HipBackend {
    gpu: GpuNetwork,
    network: Network,
    patience: Patience,
    state: NetworkState,
    deadline: Duration,
}

impl HipBackend {
    /// How long [`HipBackend::new`] lets a hop take. It is half of a 10 ms hop.
    /// The rest is for the worker to notice the hop, for the audio work around
    /// the network, and for the CPU to redo the hop after a failure. Audio blocks
    /// that do not divide a hop evenly leave the worker less time, such as 8 ms
    /// with 384 frames, so a late hop can then be heard as the raw voice.
    pub const DEADLINE: Duration = Duration::from_millis(5);

    /// Compiles the network, loads it and does a trial run. This can take
    /// seconds, so keep it off the audio path and off the UI thread.
    ///
    /// # Errors
    /// Fails without a supported AMD GPU and driver, or when they do not work.
    /// The message is meant for the user.
    pub fn new() -> Result<Self, Error> {
        Self::with_deadline(Self::DEADLINE)
    }

    /// As [`HipBackend::new`], with another time limit for each hop.
    ///
    /// # Errors
    /// As [`HipBackend::new`], and [`Error::Invalid`] above [`MAX_DEADLINE`].
    pub fn with_deadline(deadline: Duration) -> Result<Self, Error> {
        if deadline > MAX_DEADLINE {
            return Err(Error::Invalid(format!(
                "a deadline of {deadline:?} is above {MAX_DEADLINE:?}"
            )));
        }
        let network = trained_network()?;
        Ok(Self {
            gpu: GpuNetwork::new(&network)?,
            state: network.new_state(),
            network,
            patience: Patience::default(),
            deadline,
        })
    }
}

impl RnnBackend for HipBackend {
    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        let mut output = [0.0; rnnoise::OUTPUTS];
        let state = &mut self.state;
        let mut result = self.gpu.run(state, features, &mut output, self.deadline);
        if let Err(Error::DeadlineMissed { .. } | Error::Busy) = result {
            // A failed run leaves the state alone, so the CPU can take the hop.
            if self.patience.late() {
                result = self.network.run_cpu(state, features, &mut output);
            }
        } else {
            self.patience.on_time();
        }
        result.map_err(|error| BackendError { code: code(&error) })?;
        let mut gains = [0.0; BANDS];
        gains.copy_from_slice(&output[..BANDS]);
        Ok(RnnOutput {
            gains,
            voice_activity: output[BANDS],
        })
    }

    /// Clears memory that the GPU never sees, so late work cannot interfere.
    fn reset(&mut self) {
        self.state.reset();
    }
}

/// Tells a few late hops from a GPU that is too busy or stuck.
///
/// It puts up with one late hop in a hundred for good, and with a burst of nine.
#[derive(Clone, Copy, Debug, Default)]
struct Patience {
    used: u32,
}

impl Patience {
    /// What one late hop costs, in hops that are on time.
    const LATE: u32 = 100;
    const LIMIT: u32 = 10 * Self::LATE;

    fn on_time(&mut self) {
        self.used = self.used.saturating_sub(1);
    }

    /// False when it is time to give up. It stays false while hops are late.
    fn late(&mut self) -> bool {
        self.used = (self.used + Self::LATE).min(Self::LIMIT);
        self.used < Self::LIMIT
    }
}

/// HIP's own numbers are positive, so this crate's are negative.
fn code(error: &Error) -> i32 {
    match error {
        Error::Hip { code, .. } if *code != 0 => *code,
        Error::DeadlineMissed { .. } => -1,
        Error::Busy => -2,
        Error::NoResult => -3,
        Error::Invalid(_) => -4,
        _ => -5,
    }
}

fn trained_network() -> Result<Network, Error> {
    let weights = rnnoise_weights();
    let input_dense = Unpacked::dense(&weights.input_dense);
    let vad_gru = Unpacked::gru(&weights.vad_gru);
    let vad_output = Unpacked::dense(&weights.vad_output);
    let noise_gru = Unpacked::gru(&weights.noise_gru);
    let denoise_gru = Unpacked::gru(&weights.denoise_gru);
    let denoise_output = Unpacked::dense(&weights.denoise_output);
    rnnoise::network(&Weights {
        input_dense: input_dense.as_dense(),
        vad_gru: vad_gru.as_gru(),
        vad_output: vad_output.as_dense(),
        noise_gru: noise_gru.as_gru(),
        denoise_gru: denoise_gru.as_gru(),
        denoise_output: denoise_output.as_dense(),
    })
}

/// One layer's weights as floats. Both crates keep them in the same order.
struct Unpacked {
    neurons: usize,
    activation: Activation,
    bias: Vec<f32>,
    weights: Vec<f32>,
    /// Empty for a dense layer.
    recurrent: Vec<f32>,
}

impl Unpacked {
    fn dense(layer: &DenseWeights) -> Self {
        Self {
            neurons: layer.neurons,
            activation: activation(layer.activation),
            bias: unpack(layer.bias),
            weights: unpack(layer.weights),
            recurrent: Vec::new(),
        }
    }

    fn gru(layer: &GruWeights) -> Self {
        Self {
            neurons: layer.neurons,
            activation: activation(layer.activation),
            bias: unpack(layer.bias),
            weights: unpack(layer.input_weights),
            recurrent: unpack(layer.recurrent_weights),
        }
    }

    fn as_dense(&self) -> Dense<'_> {
        Dense {
            neurons: self.neurons,
            activation: self.activation,
            bias: &self.bias,
            weights: &self.weights,
        }
    }

    fn as_gru(&self) -> Gru<'_> {
        Gru {
            neurons: self.neurons,
            activation: self.activation,
            bias: &self.bias,
            weights: &self.weights,
            recurrent_weights: &self.recurrent,
        }
    }
}

fn activation(activation: quietbus_rnnoise::Activation) -> Activation {
    match activation {
        quietbus_rnnoise::Activation::Tanh => Activation::Tanh,
        quietbus_rnnoise::Activation::Sigmoid => Activation::Sigmoid,
        quietbus_rnnoise::Activation::Relu => Activation::Relu,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patience_outlasts_a_burst_and_rare_late_hops() {
        let mut patience = Patience::default();
        assert!((0..9).all(|_| patience.late()));
        assert!(!patience.late() && !patience.late());

        let mut patience = Patience::default();
        for hop in 0..100_000 {
            if hop % 101 == 0 {
                assert!(patience.late(), "hop {hop}");
            } else {
                patience.on_time();
            }
        }
        // One in twenty is too many.
        let mut patience = Patience::default();
        assert!((0..1_000).any(|hop| {
            patience.on_time();
            hop % 20 == 0 && !patience.late()
        }));
    }

    #[test]
    fn every_failure_has_its_own_code() {
        let hip = Error::Hip {
            call: "hipStreamQuery",
            code: 709,
            message: String::new(),
        };
        let deadline = Duration::ZERO;
        let errors = [
            hip,
            Error::DeadlineMissed { deadline },
            Error::Busy,
            Error::NoResult,
            Error::Invalid(String::new()),
            Error::Stuck,
        ];
        assert_eq!(errors.each_ref().map(code), [709, -1, -2, -3, -4, -5]);
    }
}
