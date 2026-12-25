//! Pretend noise removal, for the pretend platform.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use quietbus_core::denoise::{DenoiseFailed, DenoiseSettings, Denoiser, NeuralModel};
use quietbus_core::platform::MIC_SAMPLE_RATE;

use crate::noise::{NoiseLibrary, RoomSample};

/// Pretend noise removal: it only delays the audio, as a real model would.
#[derive(Debug, Default)]
pub struct FakeNoise {
    sampling: AtomicBool,
    /// Progress in percent. Grows each time the window asks.
    heard: AtomicU32,
    built_with: Mutex<Option<DenoiseSettings>>,
}

impl FakeNoise {
    /// The settings the last remover was built with.
    #[must_use]
    pub fn built_with(&self) -> Option<DenoiseSettings> {
        *self
            .built_with
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl NoiseLibrary for FakeNoise {
    fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        match model {
            NeuralModel::None => Some(0),
            NeuralModel::RnNoise => Some(960),
            NeuralModel::DeepFilterNet3 | NeuralModel::DpdfNet2 => Some(1_920),
            _ => None,
        }
    }

    fn has_accelerator(&self) -> bool {
        true
    }

    fn build(&self, settings: &DenoiseSettings) -> Result<Option<Box<dyn Denoiser>>, String> {
        *self
            .built_with
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(*settings);
        let delay = self
            .latency_frames(settings.model)
            .ok_or("This model is not in this build")?;
        Ok((delay > 0).then(|| Box::new(Delay(vec![0.0; delay].into())) as Box<dyn Denoiser>))
    }

    fn set_amounts(&self, _room: f32, _model: f32) {}

    fn sample_room(&self) {
        self.heard.store(0, Ordering::Relaxed);
        self.sampling.store(true, Ordering::Relaxed);
    }

    fn room_sample(&self) -> RoomSample {
        if !self.sampling.load(Ordering::Relaxed) {
            return RoomSample::Missing;
        }
        match self.heard.load(Ordering::Relaxed) {
            100.. => RoomSample::Ready,
            percent => {
                self.heard.fetch_add(4, Ordering::Relaxed);
                RoomSample::Listening(percent as f32 / 100.0)
            }
        }
    }
}

struct Delay(VecDeque<f32>);

impl Denoiser for Delay {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        for (x, y) in input.iter().zip(output) {
            self.0.push_back(*x);
            *y = self.0.pop_front().unwrap_or(0.0);
        }
        Ok(())
    }

    fn latency_frames(&self) -> usize {
        self.0.len()
    }

    fn sample_rate(&self) -> f32 {
        MIC_SAMPLE_RATE
    }

    fn reset(&mut self) {
        self.0.iter_mut().for_each(|s| *s = 0.0);
    }
}
