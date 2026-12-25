//! A neural model that loads in the background and fades in.

use std::sync::Arc;

use quietbus_core::denoise::{DenoiseFailed, Denoiser, NeuralModel};
use quietbus_neural::{NeuralDenoiser, NeuralError, NeuralOptions};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::status::{sentence, Status};

/// Time to go from no effect to the full effect.
const FADE_SECONDS: f32 = 0.02;

/// Starts a model. Replaced in tests.
pub(crate) type Load =
    Arc<dyn Fn(NeuralModel, NeuralOptions) -> Result<NeuralDenoiser, NeuralError> + Send + Sync>;

/// The audio thread's side of one model.
pub(crate) struct ModelStage {
    arriving: Consumer<Box<NeuralDenoiser>>,
    running: Option<Box<NeuralDenoiser>>,
    status: Arc<Status>,
    /// Frames until a new model gives sound.
    settling: usize,
    /// The input, held back as long as the model holds its own output.
    dry: Vec<f32>,
    position: usize,
    /// Part of the output that comes from the model.
    share: f32,
    max_step: f32,
    /// The newest output, to start from when the model drops out.
    last: f32,
    /// Step left by a drop-out, faded away by `step_gain` so it does not click.
    step: f32,
    step_gain: f32,
    max_block: usize,
}

impl ModelStage {
    /// Returns at once, while the model loads on another thread.
    pub(crate) fn start(
        model: NeuralModel,
        options: NeuralOptions,
        load: Load,
        status: Arc<Status>,
    ) -> Result<Self, String> {
        let latency = quietbus_neural::latency_frames(model, &options)
            .ok_or("This noise model does not work here. Pick another.")?;
        let (sample_rate, max_block) = (options.sample_rate, options.max_block);
        let (send, arriving) = RingBuffer::new(1);
        status.expect_model();
        let loader_status = Arc::clone(&status);
        std::thread::Builder::new()
            .name("quietbus-model-load".into())
            .spawn(move || {
                let load = || load(model, options);
                let problem = deliver(send, latency, &loader_status, load).err();
                loader_status.loaded(problem);
            })
            .map_err(|error| sentence(&NeuralError::Thread(error)))
            .map(drop)?;
        Ok(Self {
            arriving,
            running: None,
            status,
            settling: latency,
            dry: vec![0.0; latency],
            position: 0,
            share: 0.0,
            max_step: 1.0 / (FADE_SECONDS * sample_rate as f32),
            last: 0.0,
            step: 0.0,
            step_gain: 0.0,
            max_block,
        })
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.dry.len()
    }

    /// `amount` is the part of the model's result to use. A block the model
    /// misses plays the input at the same delay, so whatever the room profile
    /// removed stays removed. [`Status`] counts it.
    pub(crate) fn process(&mut self, input: &[f32], output: &mut [f32], amount: f32) {
        let has_failed = self.run_model(input, output).is_err();
        let is_heard = self.settling == 0 && self.status.is_everyone_ready();
        let target = if is_heard && amount.is_finite() {
            amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if has_failed && (target > 0.0 || self.share > 0.0) {
            self.status.missed();
        }
        let mut has_dropped_out = has_failed && self.share > 0.0;
        let target = if has_failed { 0.0 } else { target };
        if has_failed {
            self.share = 0.0;
        }
        for (x, y) in input.iter().zip(output) {
            let mut dry = *x;
            if let Some(slot) = self.dry.get_mut(self.position) {
                std::mem::swap(slot, &mut dry);
                self.position = (self.position + 1) % self.dry.len();
            }
            let step = (target - self.share).clamp(-self.max_step, self.max_step);
            self.share += step;
            if std::mem::take(&mut has_dropped_out) {
                self.step = self.last - dry;
                self.step_gain = 1.0;
            }
            *y = dry + self.share * (*y - dry) + self.step_gain * self.step;
            self.step_gain = (self.step_gain - self.max_step).max(0.0);
            self.last = *y;
        }
    }

    /// Leaves finite sound in `output`, whether or not there is a model.
    fn run_model(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        if self.running.is_none() {
            self.running = self.arriving.pop().ok();
        }
        let Some(model) = &mut self.running else {
            output.fill(0.0);
            return Ok(());
        };
        let result = model.process(input, output);
        if self.settling > 0 {
            self.settling = self.settling.saturating_sub(input.len());
            if self.settling == 0 {
                self.status.settled();
            }
            // Silence so far, which must not count as a missed deadline.
            return Ok(());
        }
        if result.is_err() && input.len() > self.max_block {
            self.status.saw_large_block();
        }
        result
    }

    /// Real-time safe.
    pub(crate) fn reset(&mut self) {
        self.dry.fill(0.0);
        self.last = 0.0;
        self.step_gain = 0.0;
        if let Some(model) = &mut self.running {
            model.reset();
        }
    }
}

/// Loads the model and passes it to the audio thread.
fn deliver(
    mut send: Producer<Box<NeuralDenoiser>>,
    latency: usize,
    status: &Status,
    load: impl FnOnce() -> Result<NeuralDenoiser, NeuralError>,
) -> Result<(), String> {
    if send.is_abandoned() {
        // The user already picked something else.
        return Ok(());
    }
    let model = load().map_err(|error| sentence(&error))?;
    if model.latency_frames() != latency {
        // It would be out of step with the delay the strip was promised.
        return Err("The noise model does not fit this version of Quietbus.".into());
    }
    status.watch(model.health());
    // There is always room: nothing else is ever sent.
    drop(send.push(Box::new(model)));
    Ok(())
}
