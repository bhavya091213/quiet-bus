//! Pretend noise removers.

use std::sync::{Arc, Mutex};

use quietbus_core::denoise::{DenoiseFailed, Denoiser, NeuralModel};
use quietbus_mixer::{NoiseAmounts, NoiseFactory, NoiseRequest, RoomProfile, StripId};

const DELAY: usize = 960;

/// Knows the two lightest models. A remover here just turns the sound down.
#[derive(Default)]
pub struct FakeNoise {
    pub requests: Mutex<Vec<NoiseRequest>>,
    /// Makes every build fail with this reason.
    pub broken: Mutex<Option<String>>,
    /// Reported for every strip, as if a model failed after its stream opened.
    pub late_problem: Mutex<Option<String>>,
    pub progress: Mutex<Option<f32>>,
    pub learned: Mutex<Option<Result<RoomProfile, String>>>,
}

impl FakeNoise {
    pub fn last_request(&self) -> NoiseRequest {
        self.requests.lock().unwrap().last().unwrap().clone()
    }
}

impl NoiseFactory for FakeNoise {
    fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        match model {
            NeuralModel::None => Some(0),
            NeuralModel::RnNoise | NeuralModel::DeepFilterNet3 => Some(DELAY),
            _ => None,
        }
    }

    fn has_accelerator(&self) -> bool {
        true
    }

    fn build(&self, request: NoiseRequest) -> Result<Option<Box<dyn Denoiser>>, String> {
        self.requests.lock().unwrap().push(request.clone());
        if let Some(reason) = self.broken.lock().unwrap().clone() {
            return Err(reason);
        }
        Ok(Some(Box::new(Quieter {
            amounts: request.amounts,
            delay: self.latency_frames(request.settings.model).unwrap_or(0),
        })))
    }

    fn problem(&self, _strip: &StripId) -> Option<String> {
        self.late_problem.lock().unwrap().clone()
    }

    fn start_learning(&self) -> Result<(), String> {
        *self.progress.lock().unwrap() = Some(0.25);
        Ok(())
    }

    fn learning_progress(&self) -> Option<f32> {
        *self.progress.lock().unwrap()
    }

    fn take_learned(&self) -> Option<Result<RoomProfile, String>> {
        let learned = self.learned.lock().unwrap().take();
        if learned.is_some() {
            *self.progress.lock().unwrap() = None;
        }
        learned
    }
}

struct Quieter {
    amounts: Arc<NoiseAmounts>,
    delay: usize,
}

impl Denoiser for Quieter {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        let kept = 1.0 - self.amounts.room();
        for (sample, clean) in input.iter().zip(output) {
            *clean = sample * kept;
        }
        Ok(())
    }

    fn latency_frames(&self) -> usize {
        self.delay
    }

    fn sample_rate(&self) -> f32 {
        48_000.0
    }

    fn reset(&mut self) {}
}
