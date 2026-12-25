//! RNNoise's network on the CPU. Ported from nnnoiseless, see `LICENSE-RNNOISE`.

use crate::backend::{
    Activation, BackendError, DenseWeights, GruWeights, RnnBackend, RnnOutput, RnnWeights, BANDS,
    FEATURES,
};
use crate::weights::{
    rnnoise_weights, DENOISE_INPUTS, DENOISE_SIZE, DENSE_SIZE, NOISE_INPUTS, NOISE_SIZE, VAD_SIZE,
};

const WEIGHT_SCALE: f32 = 1.0 / 256.0;
/// State below this is dropped, before it turns into slow subnormal numbers.
const TINY: f32 = 1.0e-20;

/// Runs the network on the calling thread. It never allocates and never fails.
#[derive(Clone, Debug)]
pub struct CpuBackend {
    weights: RnnWeights,
    vad: [f32; VAD_SIZE],
    noise: [f32; NOISE_SIZE],
    denoise: [f32; DENOISE_SIZE],
}

impl CpuBackend {
    /// Loads the built-in weights.
    #[must_use]
    pub fn new() -> Self {
        Self {
            weights: rnnoise_weights(),
            vad: [0.0; VAD_SIZE],
            noise: [0.0; NOISE_SIZE],
            denoise: [0.0; DENOISE_SIZE],
        }
    }
}

impl Default for CpuBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RnnBackend for CpuBackend {
    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        let weights = &self.weights;
        let first: [f32; DENSE_SIZE] = dense(&weights.input_dense, features);
        gru(&weights.vad_gru, &mut self.vad, &first);
        let [voice_activity] = dense(&weights.vad_output, &self.vad);

        let noise_input: [f32; NOISE_INPUTS] = join(&first, &self.vad, features);
        gru(&weights.noise_gru, &mut self.noise, &noise_input);

        let denoise_input: [f32; DENOISE_INPUTS] = join(&self.vad, &self.noise, features);
        gru(&weights.denoise_gru, &mut self.denoise, &denoise_input);
        let gains: [f32; BANDS] = dense(&weights.denoise_output, &self.denoise);
        Ok(RnnOutput {
            gains,
            voice_activity,
        })
    }

    fn reset(&mut self) {
        self.vad.fill(0.0);
        self.noise.fill(0.0);
        self.denoise.fill(0.0);
    }
}

impl<T: RnnBackend + ?Sized> RnnBackend for Box<T> {
    fn infer(&mut self, features: &[f32; FEATURES]) -> Result<RnnOutput, BackendError> {
        (**self).infer(features)
    }

    fn reset(&mut self) {
        (**self).reset();
    }
}

fn join<const N: usize>(a: &[f32], b: &[f32], c: &[f32]) -> [f32; N] {
    let mut out = [0.0; N];
    for (slot, value) in out.iter_mut().zip(a.iter().chain(b).chain(c)) {
        *slot = *value;
    }
    out
}

fn dense<const N: usize>(layer: &DenseWeights, input: &[f32]) -> [f32; N] {
    let mut out = [0.0; N];
    start_from(&mut out, layer.bias);
    add_products(&mut out, layer.weights, layer.neurons, 0, input);
    out.map(|sum| activate(layer.activation, sum))
}

fn gru<const N: usize>(layer: &GruWeights, state: &mut [f32; N], input: &[f32]) {
    let sums = |gate: usize, recurrent: &[f32; N]| {
        let offset = gate * N;
        let mut out = [0.0; N];
        start_from(&mut out, &layer.bias[offset..]);
        add_products(&mut out, layer.input_weights, 3 * N, offset, input);
        add_products(&mut out, layer.recurrent_weights, 3 * N, offset, recurrent);
        out
    };
    let update = sums(0, state).map(|sum| activate(Activation::Sigmoid, sum));
    let mut remembered = sums(1, state).map(|sum| activate(Activation::Sigmoid, sum));
    for (gate, old) in remembered.iter_mut().zip(state.iter()) {
        *gate *= old;
    }
    let candidate = sums(2, &remembered).map(|sum| activate(layer.activation, sum));
    for ((old, z), new) in state.iter_mut().zip(update).zip(candidate) {
        let next = z * *old + (1.0 - z) * new;
        *old = if next.abs() < TINY { 0.0 } else { next };
    }
}

fn start_from(sums: &mut [f32], bias: &[i8]) {
    for (sum, bias) in sums.iter_mut().zip(bias) {
        *sum = f32::from(*bias);
    }
}

/// Adds `input` times its column of `weights`. Each column holds `stride` values.
fn add_products(sums: &mut [f32], weights: &[i8], stride: usize, offset: usize, input: &[f32]) {
    for (column, x) in weights.chunks_exact(stride).zip(input) {
        for (sum, weight) in sums.iter_mut().zip(&column[offset..]) {
            *sum += f32::from(*weight) * x;
        }
    }
}

fn activate(activation: Activation, sum: f32) -> f32 {
    let x = sum * WEIGHT_SCALE;
    match activation {
        Activation::Tanh => tanh(x),
        Activation::Sigmoid => 0.5 + 0.5 * tanh(0.5 * x),
        Activation::Relu => x.max(0.0),
    }
}

/// The table approximation the weights were trained with.
fn tanh(x: f32) -> f32 {
    // Written so that NaN takes the first exit and cannot reach the table.
    if x.is_nan() || x >= 8.0 {
        return 1.0;
    }
    if x <= -8.0 {
        return -1.0;
    }
    let (x, sign) = if x < 0.0 { (-x, -1.0) } else { (x, 1.0) };
    let step = (0.5 + 25.0 * x).floor();
    let rest = x - 0.04 * step;
    let y = TANH[step as usize];
    let slope = 1.0 - y * y;
    sign * (y + rest * slope * (1.0 - y * rest))
}

/// tanh in steps of 0.04, to six digits.
#[rustfmt::skip]
const TANH: [f32; 201] = [
    0.000000, 0.039979, 0.079830, 0.119427, 0.158649, 0.197375, 0.235496, 0.272905, 0.309507,
    0.345214, 0.379949, 0.413644, 0.446244, 0.477700, 0.507977, 0.537050, 0.564900, 0.591519,
    0.616909, 0.641077, 0.664037, 0.685809, 0.706419, 0.725897, 0.744277, 0.761594, 0.777888,
    0.793199, 0.807569, 0.821040, 0.833655, 0.845456, 0.856485, 0.866784, 0.876393, 0.885352,
    0.893698, 0.901468, 0.908698, 0.915420, 0.921669, 0.927473, 0.932862, 0.937863, 0.942503,
    0.946806, 0.950795, 0.954492, 0.957917, 0.961090, 0.964028, 0.966747, 0.969265, 0.971594,
    0.973749, 0.975743, 0.977587, 0.979293, 0.980869, 0.982327, 0.983675, 0.984921, 0.986072,
    0.987136, 0.988119, 0.989027, 0.989867, 0.990642, 0.991359, 0.992020, 0.992631, 0.993196,
    0.993718, 0.994199, 0.994644, 0.995055, 0.995434, 0.995784, 0.996108, 0.996407, 0.996682,
    0.996937, 0.997172, 0.997389, 0.997590, 0.997775, 0.997946, 0.998104, 0.998249, 0.998384,
    0.998508, 0.998623, 0.998728, 0.998826, 0.998916, 0.999000, 0.999076, 0.999147, 0.999213,
    0.999273, 0.999329, 0.999381, 0.999428, 0.999472, 0.999513, 0.999550, 0.999585, 0.999617,
    0.999646, 0.999673, 0.999699, 0.999722, 0.999743, 0.999763, 0.999781, 0.999798, 0.999813,
    0.999828, 0.999841, 0.999853, 0.999865, 0.999875, 0.999885, 0.999893, 0.999902, 0.999909,
    0.999916, 0.999923, 0.999929, 0.999934, 0.999939, 0.999944, 0.999948, 0.999952, 0.999956,
    0.999959, 0.999962, 0.999965, 0.999968, 0.999970, 0.999973, 0.999975, 0.999977, 0.999978,
    0.999980, 0.999982, 0.999983, 0.999984, 0.999986, 0.999987, 0.999988, 0.999989, 0.999990,
    0.999990, 0.999991, 0.999992, 0.999992, 0.999993, 0.999994, 0.999994, 0.999994, 0.999995,
    0.999995, 0.999996, 0.999996, 0.999996, 0.999997, 0.999997, 0.999997, 0.999997, 0.999997,
    0.999998, 0.999998, 0.999998, 0.999998, 0.999998, 0.999998, 0.999999, 0.999999, 0.999999,
    0.999999, 0.999999, 0.999999, 0.999999, 0.999999, 0.999999, 0.999999, 0.999999, 0.999999,
    0.999999, 1.000000, 1.000000, 1.000000, 1.000000, 1.000000, 1.000000, 1.000000, 1.000000,
    1.000000, 1.000000, 1.000000,
];
