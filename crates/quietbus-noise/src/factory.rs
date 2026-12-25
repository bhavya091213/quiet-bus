//! Builds removers for the mixer.

use std::sync::{Arc, Mutex, Weak};

use quietbus_core::denoise::{ComputeTarget, Denoiser, NeuralModel};
use quietbus_core::platform::MIC_SAMPLE_RATE;
use quietbus_mixer::{NoiseFactory, NoiseRequest, RoomProfile, StripId};
use quietbus_neural::NeuralOptions;

use crate::model::{Load, ModelStage};
use crate::remover::Remover;
use crate::room::MicRoom;
use crate::status::{lock, Status};

/// Windows sound devices usually ask for 10 ms at a time; the macOS backend
/// asks for 64 frames.
const USUAL_BLOCK: usize = if cfg!(windows) { 480 } else { 128 };

/// How models are run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseOptions {
    /// Largest block a sound device delivers, in frames. It is part of every
    /// model's delay. With longer blocks a model misses its deadlines.
    pub max_block: usize,
    /// Time a model gets for 10 ms of sound, on top of `max_block`. It is part
    /// of the delay as well.
    pub deadline_ms: f32,
}

impl Default for NoiseOptions {
    fn default() -> Self {
        Self {
            max_block: USUAL_BLOCK,
            deadline_ms: NeuralOptions::default().deadline_ms,
        }
    }
}

/// All noise removal in this build.
pub struct NoiseRemoval {
    options: NoiseOptions,
    load: Load,
    room: Mutex<MicRoom>,
    strips: Mutex<Vec<(StripId, Weak<Status>)>>,
}

impl Default for NoiseRemoval {
    fn default() -> Self {
        Self::new(NoiseOptions::default())
    }
}

impl NoiseRemoval {
    /// Loads nothing yet.
    #[must_use]
    pub fn new(options: NoiseOptions) -> Self {
        Self::with_loader(options, Arc::new(quietbus_neural::build))
    }

    pub(crate) fn with_loader(options: NoiseOptions, load: Load) -> Self {
        Self {
            options,
            load,
            room: Mutex::default(),
            strips: Mutex::default(),
        }
    }

    /// True while a model of this strip is loading. The strip plays meanwhile.
    #[must_use]
    pub fn is_loading(&self, strip: &StripId) -> bool {
        self.status(strip).is_some_and(|s| s.is_loading())
    }

    fn neural_options(&self, sample_rate: f32, compute: ComputeTarget) -> NeuralOptions {
        NeuralOptions {
            sample_rate: sample_rate.round() as u32,
            max_block: self.options.max_block,
            deadline_ms: self.options.deadline_ms,
            compute,
            on_worker_start: None,
        }
    }

    fn status(&self, strip: &StripId) -> Option<Arc<Status>> {
        let strips = lock(&self.strips);
        let found = strips.iter().find(|(id, _)| id == strip);
        found.and_then(|(_, status)| status.upgrade())
    }

    /// Channel 0 starts a new strip; the others join it.
    fn join_strip(&self, strip: &StripId, channel: usize) -> Arc<Status> {
        if let Some(status) = self.status(strip).filter(|_| channel > 0) {
            return status;
        }
        let status = Arc::new(Status::default());
        let mut strips = lock(&self.strips);
        strips.retain(|(id, status)| id != strip && status.strong_count() > 0);
        strips.push((strip.clone(), Arc::downgrade(&status)));
        status
    }
}

impl NoiseFactory for NoiseRemoval {
    fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        if model == NeuralModel::None {
            return Some(0);
        }
        let options = self.neural_options(MIC_SAMPLE_RATE, ComputeTarget::Auto);
        quietbus_neural::latency_frames(model, &options)
    }

    fn has_accelerator(&self) -> bool {
        // Every model runs on the CPU so far.
        false
    }

    fn build(&self, request: NoiseRequest) -> Result<Option<Box<dyn Denoiser>>, String> {
        let NoiseRequest {
            strip,
            channel,
            sample_rate,
            settings,
            amounts,
            room_profile,
        } = request;
        let status = self.join_strip(&strip, channel);
        // Only the mic has a room to learn. For an app the profile would let
        // everything through.
        let room = if strip != StripId::Mic {
            None
        } else if settings.room_profile {
            let mut room = lock(&self.room);
            Some(room.open(sample_rate, room_profile, &status)?)
        } else {
            lock(&self.room).close();
            None
        };
        let model = if settings.model == NeuralModel::None {
            None
        } else {
            let options = self.neural_options(sample_rate, settings.compute);
            let load = Arc::clone(&self.load);
            let status = Arc::clone(&status);
            Some(ModelStage::start(settings.model, options, load, status)?)
        };
        if room.is_none() && model.is_none() {
            return Ok(None);
        }
        let remover = Remover::new(sample_rate, amounts, room, model, status);
        Ok(Some(Box::new(remover)))
    }

    fn problem(&self, strip: &StripId) -> Option<String> {
        self.status(strip).and_then(|status| status.problem())
    }

    fn missed_blocks(&self, strip: &StripId) -> u32 {
        self.status(strip)
            .map_or(0, |status| status.missed_blocks())
    }

    fn start_learning(&self) -> Result<(), String> {
        lock(&self.room).start_learning()
    }

    fn learning_progress(&self) -> Option<f32> {
        lock(&self.room).progress()
    }

    fn take_learned(&self) -> Option<Result<RoomProfile, String>> {
        lock(&self.room).take_learned()
    }
}

#[cfg(test)]
#[path = "factory_tests.rs"]
mod tests;
