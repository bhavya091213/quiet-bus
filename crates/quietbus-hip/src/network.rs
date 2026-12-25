//! Describes a network once, for both the CPU and the GPU.
//!
//! All values of one hop sit in one array: the inputs, then each layer's output
//! in the order the layers were added. A GRU's output is also its memory, so
//! the array from one hop is the state for the next.
//!
//! The layer arithmetic is ported from RNNoise and nnnoiseless (BSD-3, see
//! `NOTICE-RNNOISE`). The CPU and GPU versions add up each neuron in the same
//! order and without fused multiply-add, so their results match bit for bit.

use std::ops::Range;

use crate::activation::{sigmoid, TANSIG_TABLE, TANSIG_TABLE_LEN};
use crate::{Activation, Error};

// The kernel is compiled with these limits. They bound how long one launch can
// keep the GPU, which also draws the screen.
pub(crate) const MAX_NEURONS: usize = 128;
pub(crate) const MAX_VALUES: usize = 1024;
pub(crate) const MAX_LAYERS: usize = 16;
pub(crate) const MAX_SLOTS: usize = 4;

/// Words the kernel reads per layer. See `struct Layer` in `kernel.hip`.
pub(crate) const LAYER_WORDS: usize = 8 + 2 * MAX_SLOTS;

/// A run of values that a layer can read: the inputs or a layer's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    offset: usize,
    len: usize,
}

impl Slot {
    fn range(self) -> Range<usize> {
        self.offset..self.offset + self.len
    }
}

/// Weights of a fully connected layer, in RNNoise's order.
#[derive(Clone, Copy, Debug)]
pub struct Dense<'a> {
    /// Number of outputs.
    pub neurons: usize,
    /// Applied to each output.
    pub activation: Activation,
    /// One per neuron.
    pub bias: &'a [f32],
    /// `weights[input * neurons + neuron]`.
    pub weights: &'a [f32],
}

/// Weights of a gated recurrent layer, in RNNoise's order. Each array holds the
/// update gate, then the reset gate, then the candidate output.
#[derive(Clone, Copy, Debug)]
pub struct Gru<'a> {
    /// Number of outputs, which are also the layer's memory.
    pub neurons: usize,
    /// Applied to the candidate output. Both gates use a sigmoid.
    pub activation: Activation,
    /// `bias[gate * neurons + neuron]`.
    pub bias: &'a [f32],
    /// `weights[(input * 3 + gate) * neurons + neuron]`.
    pub weights: &'a [f32],
    /// `recurrent_weights[(memory * 3 + gate) * neurons + neuron]`.
    pub recurrent_weights: &'a [f32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Dense = 0,
    Gru = 1,
}

/// Offsets point into [`Network::weights`].
#[derive(Clone, Debug)]
struct Layer {
    kind: Kind,
    activation: Activation,
    output: Slot,
    inputs: Vec<Slot>,
    bias: usize,
    weights: usize,
    recurrent: usize,
}

/// Adds layers one at a time, each reading the inputs or earlier layers.
#[derive(Clone, Debug)]
pub struct NetworkBuilder {
    input: Slot,
    values: usize,
    layers: Vec<Layer>,
    weights: Vec<f32>,
}

impl NetworkBuilder {
    /// Starts a network that reads `inputs` values per hop.
    ///
    /// # Errors
    /// [`Error::Invalid`] when `inputs` is zero or too large.
    pub fn new(inputs: usize) -> Result<Self, Error> {
        if inputs == 0 || inputs > MAX_VALUES {
            return Err(Error::Invalid(format!(
                "a network needs 1 to {MAX_VALUES} inputs, not {inputs}"
            )));
        }
        Ok(Self {
            input: Slot {
                offset: 0,
                len: inputs,
            },
            values: inputs,
            layers: Vec::new(),
            weights: TANSIG_TABLE.to_vec(),
        })
    }

    /// The network's inputs.
    pub fn input(&self) -> Slot {
        self.input
    }

    /// Adds a fully connected layer that reads `inputs` one after another.
    ///
    /// # Errors
    /// [`Error::Invalid`] when a size is wrong or a weight is not finite.
    pub fn dense(&mut self, inputs: &[Slot], layer: Dense<'_>) -> Result<Slot, Error> {
        let len = self.input_len(inputs)?;
        let n = check_neurons(layer.neurons)?;
        check("dense bias", layer.bias, n)?;
        check("dense weights", layer.weights, len * n)?;
        self.push(
            Kind::Dense,
            layer.activation,
            n,
            inputs,
            [layer.bias, layer.weights, &[]],
        )
    }

    /// Adds a gated recurrent layer that reads `inputs` one after another.
    ///
    /// # Errors
    /// [`Error::Invalid`] when a size is wrong or a weight is not finite.
    pub fn gru(&mut self, inputs: &[Slot], layer: Gru<'_>) -> Result<Slot, Error> {
        let len = self.input_len(inputs)?;
        let n = check_neurons(layer.neurons)?;
        check("GRU bias", layer.bias, 3 * n)?;
        check("GRU weights", layer.weights, 3 * len * n)?;
        check("GRU recurrent weights", layer.recurrent_weights, 3 * n * n)?;
        self.push(
            Kind::Gru,
            layer.activation,
            n,
            inputs,
            [layer.bias, layer.weights, layer.recurrent_weights],
        )
    }

    /// Ends the network. Its output is `outputs`, one after another.
    ///
    /// # Errors
    /// [`Error::Invalid`] without any layer or output.
    pub fn finish(self, outputs: &[Slot]) -> Result<Network, Error> {
        if self.layers.is_empty() || outputs.is_empty() {
            return Err(Error::Invalid(
                "a network needs at least one layer and one output".into(),
            ));
        }
        self.check_slots(outputs)?;
        Ok(Network {
            inputs: self.input.len,
            values: self.values,
            layers: self.layers,
            weights: self.weights,
            outputs: outputs.to_vec(),
        })
    }

    fn check_slots(&self, slots: &[Slot]) -> Result<(), Error> {
        // A slot can come from another builder.
        if slots.iter().all(|slot| slot.range().end <= self.values) {
            Ok(())
        } else {
            Err(Error::Invalid("a slot is not part of this network".into()))
        }
    }

    fn input_len(&self, inputs: &[Slot]) -> Result<usize, Error> {
        if inputs.is_empty() || inputs.len() > MAX_SLOTS {
            return Err(Error::Invalid(format!(
                "a layer reads 1 to {MAX_SLOTS} slots, not {}",
                inputs.len()
            )));
        }
        self.check_slots(inputs)?;
        Ok(inputs.iter().map(|slot| slot.len).sum())
    }

    fn push(
        &mut self,
        kind: Kind,
        activation: Activation,
        neurons: usize,
        inputs: &[Slot],
        [bias, weights, recurrent]: [&[f32]; 3],
    ) -> Result<Slot, Error> {
        if self.layers.len() == MAX_LAYERS || self.values + neurons > MAX_VALUES {
            return Err(Error::Invalid(format!(
                "a network holds at most {MAX_LAYERS} layers and {MAX_VALUES} values"
            )));
        }
        let output = Slot {
            offset: self.values,
            len: neurons,
        };
        let bias_at = self.weights.len();
        let weights_at = bias_at + bias.len();
        self.layers.push(Layer {
            kind,
            activation,
            output,
            inputs: inputs.to_vec(),
            bias: bias_at,
            weights: weights_at,
            recurrent: weights_at + weights.len(),
        });
        for part in [bias, weights, recurrent] {
            self.weights.extend_from_slice(part);
        }
        self.values += neurons;
        Ok(output)
    }
}

fn check_neurons(neurons: usize) -> Result<usize, Error> {
    if (1..=MAX_NEURONS).contains(&neurons) {
        Ok(neurons)
    } else {
        Err(Error::Invalid(format!(
            "a layer has 1 to {MAX_NEURONS} neurons, not {neurons}"
        )))
    }
}

fn check(what: &str, values: &[f32], expected: usize) -> Result<(), Error> {
    if values.len() != expected {
        Err(Error::Invalid(format!(
            "{what}: expected {expected} values, got {}",
            values.len()
        )))
    } else if values.iter().any(|value| !value.is_finite()) {
        Err(Error::Invalid(format!("{what}: a value is not finite")))
    } else {
        Ok(())
    }
}

/// A checked network that can run on the CPU or be loaded onto the GPU.
#[derive(Clone, Debug)]
pub struct Network {
    inputs: usize,
    values: usize,
    layers: Vec<Layer>,
    /// The tansig table, then every layer's weights.
    weights: Vec<f32>,
    outputs: Vec<Slot>,
}

/// What a network remembers between hops. The CPU and the GPU can share one,
/// so a caller can switch between them at any hop.
#[derive(Clone, Debug)]
pub struct NetworkState {
    pub(crate) values: Vec<f32>,
    /// Room for the CPU version: three sums per neuron.
    scratch: Vec<f32>,
}

impl NetworkState {
    /// Forgets everything, without allocating.
    pub fn reset(&mut self) {
        self.values.fill(0.0);
    }
}

impl Network {
    /// Values read per hop.
    pub fn input_len(&self) -> usize {
        self.inputs
    }

    /// Values produced per hop.
    pub fn output_len(&self) -> usize {
        self.outputs.iter().map(|slot| slot.len).sum()
    }

    /// An empty memory for this network.
    pub fn new_state(&self) -> NetworkState {
        NetworkState {
            values: vec![0.0; self.values],
            scratch: vec![0.0; 3 * MAX_NEURONS],
        }
    }

    /// Runs one hop on the CPU, without allocating.
    ///
    /// # Errors
    /// [`Error::Invalid`] when a length does not match, before changing
    /// anything.
    pub fn run_cpu(
        &self,
        state: &mut NetworkState,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), Error> {
        self.check_run(state, input, output)?;
        state.values[..self.inputs].copy_from_slice(input);
        for layer in &self.layers {
            self.run_layer(layer, state);
        }
        self.copy_outputs(&state.values, output);
        Ok(())
    }

    pub(crate) fn check_run(
        &self,
        state: &NetworkState,
        input: &[f32],
        output: &[f32],
    ) -> Result<(), Error> {
        for (what, got, expected) in [
            ("input", input.len(), self.inputs),
            ("output", output.len(), self.output_len()),
            ("state", state.values.len(), self.values),
        ] {
            if got != expected {
                return Err(Error::Invalid(format!(
                    "{what}: expected {expected} values, got {got}"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn copy_outputs(&self, values: &[f32], output: &mut [f32]) {
        let mut rest = output;
        for slot in &self.outputs {
            let (part, tail) = rest.split_at_mut(slot.len);
            part.copy_from_slice(&values[slot.range()]);
            rest = tail;
        }
    }

    fn run_layer(&self, layer: &Layer, state: &mut NetworkState) {
        let NetworkState { values, scratch } = state;
        let n = layer.output.len;
        let stride = match layer.kind {
            Kind::Dense => n,
            Kind::Gru => 3 * n,
        };
        let sums = &mut scratch[..stride];
        sums.copy_from_slice(&self.weights[layer.bias..][..stride]);
        let inputs = layer.inputs.iter().flat_map(|slot| &values[slot.range()]);
        let columns = self.weights[layer.weights..].chunks_exact(stride);
        for (column, &x) in columns.zip(inputs) {
            add_scaled(sums, column, x);
        }
        let memory = &mut values[layer.output.range()];
        if layer.kind == Kind::Dense {
            for (value, sum) in memory.iter_mut().zip(sums) {
                *value = layer.activation.apply(*sum);
            }
            return;
        }

        let (gates, candidate) = sums.split_at_mut(2 * n);
        let recurrent = &self.weights[layer.recurrent..][..stride * n];
        for (column, &x) in recurrent.chunks_exact(stride).zip(memory.iter()) {
            add_scaled(gates, column, x);
        }
        for gate in gates.iter_mut() {
            *gate = sigmoid(*gate);
        }
        let (update, reset) = gates.split_at(n);
        let kept = memory.iter().zip(reset).map(|(x, r)| x * r);
        for (column, x) in recurrent.chunks_exact(stride).zip(kept) {
            add_scaled(candidate, &column[2 * n..], x);
        }
        for ((value, sum), &z) in memory.iter_mut().zip(candidate).zip(update) {
            *value = z * *value + (1.0 - z) * layer.activation.apply(*sum);
        }
    }
}

fn add_scaled(sums: &mut [f32], weights: &[f32], x: f32) {
    for (sum, weight) in sums.iter_mut().zip(weights) {
        *sum += weight * x;
    }
}

/// What the GPU needs to know.
#[cfg_attr(
    not(all(windows, target_arch = "x86_64")),
    allow(dead_code) // The kernel exists only there.
)]
impl Network {
    pub(crate) fn values_len(&self) -> usize {
        self.values
    }

    pub(crate) fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub(crate) fn weights(&self) -> &[f32] {
        &self.weights
    }

    /// Each layer as the words of `struct Layer` in `kernel.hip`.
    pub(crate) fn layer_words(&self) -> Vec<u32> {
        self.layers
            .iter()
            .flat_map(|layer| {
                let mut words = [0; LAYER_WORDS];
                let head = [
                    layer.kind as usize,
                    layer.activation as usize,
                    layer.output.len,
                    layer.output.offset,
                    layer.bias,
                    layer.weights,
                    layer.recurrent,
                    layer.inputs.len(),
                ];
                let slots = layer.inputs.iter().flat_map(|slot| [slot.offset, slot.len]);
                for (word, value) in words.iter_mut().zip(head.into_iter().chain(slots)) {
                    // Cannot wrap: see the check below.
                    *word = value as u32;
                }
                words
            })
            .collect()
    }
}

/// The largest network's weights still have 32-bit offsets.
const _: () = {
    let widest = 3 * MAX_NEURONS * (MAX_VALUES * MAX_SLOTS + MAX_NEURONS + 1);
    assert!(TANSIG_TABLE_LEN + MAX_LAYERS * widest <= u32::MAX as usize);
};

#[cfg(test)]
mod tests {
    use super::*;

    fn dense<'a>(neurons: usize, bias: &'a [f32], weights: &'a [f32]) -> Dense<'a> {
        Dense {
            neurons,
            activation: Activation::Relu,
            bias,
            weights,
        }
    }

    #[test]
    fn dense_reads_weights_input_by_input() {
        let mut builder = NetworkBuilder::new(2).unwrap();
        let input = builder.input();
        let weights = [1.0, 2.0, 3.0, 10.0, 20.0, 30.0];
        let out = builder
            .dense(&[input], dense(3, &[0.5, 0.0, -100.0], &weights))
            .unwrap();
        let network = builder.finish(&[out]).unwrap();
        let mut output = [0.0; 3];
        network
            .run_cpu(&mut network.new_state(), &[1.0, 2.0], &mut output)
            .unwrap();
        assert_eq!(output, [21.5, 42.0, 0.0]);
    }

    /// Straight from the textbook form, one neuron at a time.
    #[test]
    fn gru_matches_a_direct_calculation() {
        let (bias, weights) = ([0.1, -0.2, 0.3, 0.4, 0.5, -0.1], [0.5; 6]);
        let recurrent: Vec<f32> = (0..12).map(|i| i as f32 * 0.05).collect();
        let mut builder = NetworkBuilder::new(1).unwrap();
        let input = builder.input();
        let gru = Gru {
            neurons: 2,
            activation: Activation::Relu,
            bias: &bias,
            weights: &weights,
            recurrent_weights: &recurrent,
        };
        let out = builder.gru(&[input], gru).unwrap();
        let network = builder.finish(&[out]).unwrap();
        let mut state = network.new_state();
        let mut expected = [0.0f32; 2];
        for x in [1.0f32, -0.5, 2.0] {
            let h = expected;
            let sum = |gate: usize, i: usize, scale: [f32; 2]| {
                let at = |memory: usize| recurrent[(memory * 3 + gate) * 2 + i];
                bias[gate * 2 + i] + 0.5 * x + at(0) * h[0] * scale[0] + at(1) * h[1] * scale[1]
            };
            let reset = [0, 1].map(|i| sigmoid(sum(1, i, [1.0, 1.0])));
            for (i, value) in expected.iter_mut().enumerate() {
                let z = sigmoid(sum(0, i, [1.0, 1.0]));
                *value = z * h[i] + (1.0 - z) * sum(2, i, reset).max(0.0);
            }
            let mut output = [0.0; 2];
            network.run_cpu(&mut state, &[x], &mut output).unwrap();
            for (got, want) in output.iter().zip(expected) {
                assert!((got - want).abs() < 1e-6, "{got} {want}");
            }
        }
    }

    #[test]
    fn wrong_sizes_and_values_are_refused() {
        const TOO_WIDE: usize = MAX_NEURONS + 1;
        assert!(NetworkBuilder::new(0).is_err());
        assert!(NetworkBuilder::new(MAX_VALUES + 1).is_err());
        let mut builder = NetworkBuilder::new(2).unwrap();
        let input = builder.input();
        let wide = [0.0; 2 * TOO_WIDE];
        let refused = [
            builder.dense(&[input], dense(1, &[0.0], &[0.0])),
            builder.dense(&[input], dense(1, &[], &[0.0; 2])),
            builder.dense(&[input], dense(1, &[f32::NAN], &[0.0; 2])),
            builder.dense(&[input], dense(0, &[], &[])),
            builder.dense(&[], dense(1, &[0.0], &[])),
            builder.dense(&[input; MAX_SLOTS + 1], dense(1, &[0.0], &[0.0; 10])),
            builder.dense(&[input], dense(TOO_WIDE, &wide[..TOO_WIDE], &wide)),
            builder.dense(&[Slot { offset: 1, len: 2 }], dense(1, &[0.0], &[0.0; 2])),
        ];
        for result in refused {
            assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
        }
        assert!(builder.clone().finish(&[input]).is_err());
        for _ in 0..MAX_LAYERS {
            builder
                .dense(&[input], dense(1, &[0.0], &[0.0; 2]))
                .unwrap();
        }
        assert!(builder
            .dense(&[input], dense(1, &[0.0], &[0.0; 2]))
            .is_err());
    }

    #[test]
    fn a_refused_run_changes_nothing() {
        let network = crate::rnnoise::random_network(1).unwrap();
        let mut state = network.new_state();
        let (input, mut output) = ([0.5; 42], [7.0; 23]);
        assert!(network
            .run_cpu(&mut state, &input[1..], &mut output)
            .is_err());
        assert!(network
            .run_cpu(&mut state, &input, &mut output[1..])
            .is_err());
        assert!(state.values.iter().all(|&value| value == 0.0));
        assert_eq!(output, [7.0; 23]);
    }

    #[test]
    fn layer_words_match_the_kernel_layout() {
        let network = crate::rnnoise::random_network(1).unwrap();
        let words = network.layer_words();
        assert_eq!(words.len(), 6 * LAYER_WORDS);
        // The noise GRU: dense, voice activity and features feed 48 neurons.
        let noise = &words[3 * LAYER_WORDS..][..LAYER_WORDS];
        assert_eq!(noise[..4], [1, 2, 48, 91]);
        assert_eq!(noise[7..], [3, 42, 24, 66, 24, 0, 42, 0, 0]);
        assert_eq!(noise[5], noise[4] + 3 * 48);
        assert_eq!(noise[6], noise[5] + 3 * 48 * 90);
        let last = &words[5 * LAYER_WORDS..];
        assert_eq!(last[6] as usize, network.weights().len());
    }
}
