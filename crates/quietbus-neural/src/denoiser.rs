//! Connects a 48 kHz model to a device of any supported rate.

use quietbus_core::denoise::{ComputeTarget, DenoiseFailed, Denoiser};

use crate::frame::{ModelLoader, MODEL_RATE};
use crate::resample::{taps, Resampler};
use crate::worker::{Remote, WorkerHealth};
use crate::{NeuralError, NeuralOptions};

/// Device frames handled at a time when resampling.
const CHUNK: usize = 256;
const RATES: std::ops::RangeInclusive<u32> = 16_000..=192_000;
const MAX_BLOCK: usize = 16_384;
const MAX_DEADLINE_MS: f32 = 500.0;

/// Time the worker gets, in model frames. `None` for options out of range.
fn slack(options: &NeuralOptions) -> Option<usize> {
    let block_ok = (1..=MAX_BLOCK).contains(&options.max_block);
    let deadline_ok = (0.0..=MAX_DEADLINE_MS).contains(&options.deadline_ms);
    if !RATES.contains(&options.sample_rate) || !block_ok || !deadline_ok {
        return None;
    }
    let (device, internal) = (options.sample_rate as usize, MODEL_RATE as usize);
    let deadline = (options.deadline_ms * MODEL_RATE as f32 / 1_000.0) as usize;
    Some((options.max_block * internal).div_ceil(device) + deadline)
}

/// Whole delay of a model that is `delay_hops` behind, in device frames.
pub(crate) fn latency(delay_hops: usize, options: &NeuralOptions) -> Option<usize> {
    let model = Remote::latency_for(delay_hops, slack(options)?);
    let (device, internal) = (options.sample_rate as usize, MODEL_RATE as usize);
    Some(if device == internal {
        model
    } else {
        Plan::new(device, internal, model).latency()
    })
}

/// A neural model as the mic chain sees it.
pub struct NeuralDenoiser {
    remote: Remote,
    converter: Option<Converter>,
    sample_rate: u32,
    latency: usize,
    compute: ComputeTarget,
}

struct Converter {
    up: Resampler,
    down: Resampler,
    raw: Vec<f32>,
    clean: Vec<f32>,
    /// Device frames that still contain part of a failed stretch.
    tainted: usize,
    taint_frames: usize,
}

impl NeuralDenoiser {
    /// Starts any model that implements [`FrameModel`](crate::FrameModel).
    /// Waits until it has loaded.
    ///
    /// # Errors
    /// Returns an error for options out of range, or when the model cannot start.
    pub fn new(load: ModelLoader, options: NeuralOptions) -> Result<Self, NeuralError> {
        let rate = options.sample_rate;
        let slack = slack(&options).ok_or(NeuralError::BadOptions)?;
        let (device, internal) = (rate as usize, MODEL_RATE as usize);
        let (remote, compute) = Remote::start(load, slack, options)?;
        let (converter, latency) = if device == internal {
            (None, remote.latency())
        } else {
            let (converter, latency) = Converter::new(device, internal, remote.latency());
            (Some(converter), latency)
        };
        Ok(Self {
            remote,
            converter,
            sample_rate: rate,
            latency,
            compute,
        })
    }

    /// Where the model really runs, for the UI.
    #[must_use]
    pub fn compute(&self) -> ComputeTarget {
        self.compute
    }

    /// A handle that shows whether the worker still runs. Take it before the
    /// denoiser moves to the audio thread.
    #[must_use]
    pub fn health(&self) -> WorkerHealth {
        self.remote.health()
    }
}

/// How two resampling filters and a model add up to whole device frames.
struct Plan {
    dev: usize,
    int: usize,
    half_in: usize,
    half_out: usize,
    /// Delay of the model and the second filter, in device frames.
    rest: usize,
}

impl Plan {
    fn new(device: usize, internal: usize, model_latency: usize) -> Self {
        let divisor = gcd(device, internal);
        let (dev, int) = (device / divisor, internal / divisor);
        let half_out = taps(dev, int) / 2;
        Self {
            dev,
            int,
            half_in: taps(int, dev) / 2,
            half_out,
            // Lengthen the second filter's delay until the total is a whole frame.
            rest: ((half_out + model_latency) * dev).div_ceil(int),
        }
    }

    fn latency(&self) -> usize {
        self.half_in + self.rest
    }
}

impl Converter {
    /// Also returns the whole delay, which is an exact number of device frames.
    fn new(device: usize, internal: usize, model_latency: usize) -> (Self, usize) {
        let plan = Plan::new(device, internal, model_latency);
        let latency = plan.latency();
        let Plan {
            dev,
            int,
            half_in,
            half_out,
            rest,
        } = plan;
        let down_delay = rest * int - model_latency * dev;
        let most = CHUNK * int / dev + 2;
        let converter = Self {
            up: Resampler::new(int, dev, half_in * int, CHUNK),
            down: Resampler::new(dev, int, down_delay, most),
            raw: vec![0.0; most],
            clean: vec![0.0; most],
            tainted: 0,
            taint_frames: (2 * half_out + 2) * dev / int + 2,
        };
        (converter, latency)
    }

    fn process(
        &mut self,
        remote: &mut Remote,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), DenoiseFailed> {
        let made = self.up.process(input, &mut self.raw);
        let clean = &mut self.clean[..made];
        if remote.process(&self.raw[..made], clean).is_err() {
            self.tainted = self.taint_frames + input.len();
        }
        let filled = self.down.process(clean, output);
        debug_assert_eq!(filled, output.len());
        let failed = self.tainted > 0;
        self.tainted = self.tainted.saturating_sub(input.len());
        if failed {
            Err(DenoiseFailed)
        } else {
            Ok(())
        }
    }
}

impl Denoiser for NeuralDenoiser {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        let Some(converter) = &mut self.converter else {
            return self.remote.process(input, output);
        };
        let mut result = Ok(());
        for (x, y) in input.chunks(CHUNK).zip(output.chunks_mut(CHUNK)) {
            result = converter.process(&mut self.remote, x, y).and(result);
        }
        result
    }

    fn latency_frames(&self) -> usize {
        self.latency
    }

    fn sample_rate(&self) -> f32 {
        self.sample_rate as f32
    }

    fn reset(&mut self) {
        // The filters forget old audio by themselves within the ignored stretch.
        self.remote.reset();
        if let Some(converter) = &mut self.converter {
            converter.tainted = 0;
        }
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}
