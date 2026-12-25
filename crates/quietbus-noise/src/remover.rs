//! What runs on the audio thread for one channel.

use std::sync::Arc;

use quietbus_core::denoise::{DenoiseFailed, Denoiser};
use quietbus_denoise::RoomDenoiser;
use quietbus_mixer::NoiseAmounts;

use crate::model::ModelStage;
use crate::status::Status;

const SCRATCH_FRAMES: usize = 1_024;

/// The room profile, a model, or the profile followed by the model.
pub(crate) struct Remover {
    pub(crate) sample_rate: f32,
    pub(crate) amounts: Arc<NoiseAmounts>,
    pub(crate) room: Option<RoomDenoiser>,
    pub(crate) model: Option<ModelStage>,
    /// Sound between the profile and the model.
    between: Vec<f32>,
    /// Keeps the strip's status alive as long as it has a remover.
    _status: Arc<Status>,
}

impl Remover {
    pub(crate) fn new(
        sample_rate: f32,
        amounts: Arc<NoiseAmounts>,
        room: Option<RoomDenoiser>,
        model: Option<ModelStage>,
        status: Arc<Status>,
    ) -> Self {
        Self {
            sample_rate,
            amounts,
            room,
            model,
            between: vec![0.0; SCRATCH_FRAMES],
            _status: status,
        }
    }

    /// Both slices are equally long and fit the scratch buffer.
    fn process_part(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        if let Some(room) = &mut self.room {
            room.set_amount(self.amounts.room());
        }
        let Some(model) = &mut self.model else {
            return match &mut self.room {
                Some(room) => room.process(input, output),
                None => {
                    output.copy_from_slice(input);
                    Ok(())
                }
            };
        };
        let amount = self.amounts.model();
        let Some(room) = &mut self.room else {
            model.process(input, output, amount);
            return Ok(());
        };
        let between = &mut self.between[..input.len()];
        let room_result = room.process(input, between);
        model.process(between, output, amount);
        room_result
    }
}

impl Denoiser for Remover {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        if input.len() != output.len() {
            return Err(DenoiseFailed);
        }
        let mut result = Ok(());
        let parts = input.chunks(SCRATCH_FRAMES);
        for (input, output) in parts.zip(output.chunks_mut(SCRATCH_FRAMES)) {
            // Every part must run, so that the model keeps its place in time.
            result = self.process_part(input, output).and(result);
        }
        result
    }

    fn latency_frames(&self) -> usize {
        // The profile adds nothing.
        self.model.as_ref().map_or(0, ModelStage::latency_frames)
    }

    fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    fn reset(&mut self) {
        if let Some(room) = &mut self.room {
            room.reset();
        }
        if let Some(model) = &mut self.model {
            model.reset();
        }
    }
}
