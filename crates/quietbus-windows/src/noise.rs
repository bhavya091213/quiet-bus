//! Neural noise removal with an AMD GPU as the accelerator.

use std::any::Any;
use std::sync::Arc;

use quietbus_core::denoise::DenoiseSettings;
use quietbus_hip::HipBackend;
use quietbus_rnnoise::{
    rnnoise_denoiser, BackendResult, RnnAccelerator, SelectError, SelectedDenoiser, WorkerStart,
};

use crate::threads::AudioPriority;

/// Builds the neural noise removal that `settings` ask for, for a
/// [`MicChain`](quietbus_core::mic_chain::MicChain). `None` means no model.
///
/// The CPU is the default. `ComputeTarget::Accelerator` uses an AMD GPU through
/// the installed driver. Without one, or when the GPU is too slow, the CPU takes
/// over and the status says why.
///
/// Starting the GPU takes about a second, so call this off the audio thread and
/// off the UI thread. A `ProcessorFactory` is the right place.
///
/// # Errors
/// Fails when the model does not exist yet or the amount is not finite.
pub fn noise_removal(settings: &DenoiseSettings) -> Result<Option<SelectedDenoiser>, SelectError> {
    let build = || -> BackendResult { Ok(Box::new(HipBackend::new()?)) };
    let start: WorkerStart = Arc::new(|| Box::new(AudioPriority::raise()) as Box<dyn Any>);
    let gpu = RnnAccelerator {
        build: &build,
        worker_start: Some(&start),
    };
    rnnoise_denoiser(settings, Some(gpu))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use quietbus_core::denoise::{ComputeTarget, NeuralModel};
    use quietbus_core::mic_chain::MicChain;
    use quietbus_core::processor::BlockProcessor;
    use quietbus_dsp::{SharedSettings, StripSettings};
    use quietbus_rnnoise::{ActiveCompute, HOP};

    use super::*;

    fn settings(compute: ComputeTarget) -> DenoiseSettings {
        DenoiseSettings {
            model: NeuralModel::RnNoise,
            compute,
            ..DenoiseSettings::default()
        }
    }

    #[test]
    fn nothing_is_built_without_a_model() {
        assert!(noise_removal(&DenoiseSettings::default())
            .unwrap()
            .is_none());
    }

    #[test]
    fn the_cpu_is_the_default() {
        let selected = noise_removal(&settings(ComputeTarget::Auto))
            .unwrap()
            .unwrap();
        assert_eq!(selected.status.active(), ActiveCompute::Cpu);
        assert!(selected.status.fallback().is_none());
    }

    /// Plays two seconds of white noise at real speed. The GPU is used if there
    /// is one, and there must be less noise either way.
    #[test]
    fn an_accelerator_or_its_fallback_removes_noise() {
        let selected = noise_removal(&settings(ComputeTarget::Accelerator))
            .unwrap()
            .unwrap();
        let status = selected.status;
        if status.active() == ActiveCompute::Cpu {
            assert!(status.fallback().is_some(), "no reason given");
            eprintln!("no GPU: {:?}", status.fallback());
        }
        let strip = Arc::new(SharedSettings::new(StripSettings::default()));
        let mut chain = MicChain::new(48_000.0, strip, Some(selected.denoiser)).unwrap();
        let mut seed = 1_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.1 * (seed as f32 / u32::MAX as f32 - 0.5)
        };
        let (mut before, mut after) = (0.0, 0.0);
        for hop in 0..200 {
            let mut block: Vec<f32> = (0..HOP).map(|_| noise()).collect();
            let energy = |block: &[f32]| block.iter().map(|x| x * x).sum::<f32>();
            // RNNoise learns steady noise slowly: 4 dB less in the second second,
            // 11 dB in the sixth, the same on the CPU and the GPU.
            if hop >= 100 {
                before += energy(&block);
            }
            chain.process(&mut block);
            if hop >= 100 {
                after += energy(&block);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(status.active(), ActiveCompute::Stopped);
        assert!(after < before / 2.0, "{before} became {after}");
    }
}
