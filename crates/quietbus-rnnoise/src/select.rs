//! Picks the model and where it runs, from the user's settings.
//!
//! The caller supplies the constructors, so this file knows no model and no
//! GPU library.

use std::error::Error;
use std::fmt;

use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, Denoiser, NeuralModel};

use crate::hop::HopModel;
use crate::status::{DenoiserStatus, Fallback};
use crate::worker::{WorkerDenoiser, WorkerStart};

/// What a model's constructor returns.
pub type ModelResult = Result<Box<dyn HopModel>, Box<dyn Error + Send + Sync>>;

/// How to build the one model that exists today, RNNoise.
#[derive(Clone, Copy)]
pub struct ModelConstructors<'a> {
    /// The CPU model. It is called twice when the worker cannot start.
    pub cpu: &'a dyn Fn() -> ModelResult,
    /// Makes a CPU model run on the audio thread.
    pub inline: &'a dyn Fn(Box<dyn HopModel>) -> Box<dyn Denoiser>,
    /// The accelerator model, or `None` when this build has no support for one.
    pub accelerator: Option<&'a dyn Fn() -> ModelResult>,
    /// Prepares the thread that the accelerator model runs on, if it needs that.
    pub worker_start: Option<&'a WorkerStart>,
}

/// A denoiser for a mic chain, and a handle for the UI.
pub struct SelectedDenoiser {
    /// Goes to the audio thread.
    pub denoiser: Box<dyn Denoiser>,
    /// Stays with the UI.
    pub status: DenoiserStatus,
}

/// Why there is no denoiser although the user asked for one.
#[derive(Debug)]
pub enum SelectError {
    /// Quietbus cannot run this model yet.
    NotAvailable(NeuralModel),
    /// The model amount is not a number. Holds the value.
    BadAmount(f32),
    /// Even the CPU model could not be built.
    Cpu(Box<dyn Error + Send + Sync>),
}

impl fmt::Display for SelectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAvailable(model) => {
                write!(f, "the noise model {model:?} is not available yet")
            }
            Self::BadAmount(amount) => write!(f, "the noise model amount cannot be {amount}"),
            Self::Cpu(error) => write!(f, "the noise model did not start: {error}"),
        }
    }
}

impl Error for SelectError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NotAvailable(_) | Self::BadAmount(_) => None,
            Self::Cpu(error) => Some(&**error),
        }
    }
}

/// Builds the denoiser that `settings` ask for. `None` means no neural model.
///
/// An accelerator that does not start is not an error: the CPU takes over and
/// the status says why. This allocates and may start a thread, so keep it off
/// the audio thread.
///
/// # Errors
/// Fails when the model does not exist yet or cannot run on the CPU either.
pub fn select_denoiser(
    settings: &DenoiseSettings,
    models: ModelConstructors<'_>,
) -> Result<Option<SelectedDenoiser>, SelectError> {
    match settings.model {
        NeuralModel::None => return Ok(None),
        NeuralModel::RnNoise => {}
        other => return Err(SelectError::NotAvailable(other)),
    }
    let fallback = match settings.compute {
        ComputeTarget::Auto | ComputeTarget::Cpu => None,
        ComputeTarget::Accelerator => match on_accelerator(models)? {
            Ok(selected) => return Ok(Some(selected)),
            Err(reason) => Some(Fallback::NotStarted(reason.into())),
        },
    };
    let model = (models.cpu)().map_err(SelectError::Cpu)?;
    Ok(Some(SelectedDenoiser {
        denoiser: (models.inline)(model),
        status: DenoiserStatus::inline(fallback),
    }))
}

/// The inner error says why the accelerator cannot be used.
fn on_accelerator(
    models: ModelConstructors<'_>,
) -> Result<Result<SelectedDenoiser, String>, SelectError> {
    let Some(build) = models.accelerator else {
        return Ok(Err("this version of Quietbus does not support one".into()));
    };
    let accelerator = match build() {
        Ok(model) => model,
        Err(error) => return Ok(Err(error.to_string())),
    };
    let cpu = (models.cpu)().map_err(SelectError::Cpu)?;
    let start = models.worker_start.cloned();
    Ok(WorkerDenoiser::with_start(accelerator, cpu, start)
        .map(|worker| SelectedDenoiser {
            status: worker.status(),
            denoiser: Box::new(worker),
        })
        .map_err(|error| error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendError;
    use crate::hop::HOP;
    use crate::status::ActiveCompute;
    use quietbus_core::denoise::DenoiseFailed;
    use std::cell::Cell;

    /// Holds the delay it claims to have.
    struct Model(usize);

    impl HopModel for Model {
        fn process_hop(
            &mut self,
            input: &[f32; HOP],
            output: &mut [f32; HOP],
        ) -> Result<(), BackendError> {
            *output = *input;
            Ok(())
        }
        fn skip_hop(&mut self, _: &[f32; HOP]) {}
        fn delay_frames(&self) -> usize {
            self.0
        }
        fn reset(&mut self) {}
    }

    struct Inline(usize);

    impl Denoiser for Inline {
        fn process(&mut self, _: &[f32], _: &mut [f32]) -> Result<(), DenoiseFailed> {
            Ok(())
        }
        fn latency_frames(&self) -> usize {
            HOP + self.0
        }
        fn sample_rate(&self) -> f32 {
            48_000.0
        }
        fn reset(&mut self) {}
    }

    fn settings(model: NeuralModel, compute: ComputeTarget) -> DenoiseSettings {
        DenoiseSettings {
            model,
            compute,
            ..DenoiseSettings::default()
        }
    }

    fn cpu() -> ModelResult {
        Ok(Box::new(Model(0)))
    }

    fn inline(model: Box<dyn HopModel>) -> Box<dyn Denoiser> {
        Box::new(Inline(model.delay_frames()))
    }

    fn select(
        settings: DenoiseSettings,
        accelerator: Option<&dyn Fn() -> ModelResult>,
    ) -> Result<Option<SelectedDenoiser>, SelectError> {
        let models = ModelConstructors {
            cpu: &cpu,
            inline: &inline,
            accelerator,
            worker_start: None,
        };
        select_denoiser(&settings, models)
    }

    fn ask_for_accelerator(accelerator: Option<&dyn Fn() -> ModelResult>) -> SelectedDenoiser {
        let wanted = settings(NeuralModel::RnNoise, ComputeTarget::Accelerator);
        select(wanted, accelerator).unwrap().unwrap()
    }

    fn assert_fell_back(selected: &SelectedDenoiser, reason: &str) {
        assert_eq!(selected.denoiser.latency_frames(), HOP, "must run inline");
        assert_eq!(selected.status.active(), ActiveCompute::Cpu);
        let said = selected.status.fallback().unwrap().to_string();
        assert!(said.contains(reason), "{said}");
    }

    #[test]
    fn no_model_means_no_denoiser() {
        let wanted = settings(NeuralModel::None, ComputeTarget::Accelerator);
        assert!(select(wanted, None).unwrap().is_none());
    }

    #[test]
    fn auto_and_cpu_stay_on_the_audio_thread() {
        let built = Cell::new(false);
        let accelerator = || {
            built.set(true);
            cpu()
        };
        for compute in [ComputeTarget::Auto, ComputeTarget::Cpu] {
            let wanted = settings(NeuralModel::RnNoise, compute);
            let selected = select(wanted, Some(&accelerator)).unwrap().unwrap();
            assert_eq!(selected.denoiser.latency_frames(), HOP);
            assert_eq!(selected.status.active(), ActiveCompute::Cpu);
            assert_eq!(selected.status.fallback(), None);
        }
        assert!(!built.get(), "nobody asked for the accelerator");
    }

    #[test]
    fn the_accelerator_runs_on_a_worker() {
        let selected = ask_for_accelerator(Some(&cpu));
        assert_eq!(selected.denoiser.latency_frames(), 2 * HOP);
        assert_eq!(selected.status.active(), ActiveCompute::Accelerator);
        assert_eq!(selected.status.fallback(), None);
    }

    #[test]
    fn the_worker_thread_is_prepared() {
        let (ran, wait) = std::sync::mpsc::channel();
        let start: WorkerStart = std::sync::Arc::new(move || {
            let _ = ran.send(());
            Box::new(())
        });
        let models = ModelConstructors {
            cpu: &cpu,
            inline: &inline,
            accelerator: Some(&cpu),
            worker_start: Some(&start),
        };
        let wanted = settings(NeuralModel::RnNoise, ComputeTarget::Accelerator);
        let _running = select_denoiser(&wanted, models).unwrap();
        wait.recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
    }

    #[test]
    fn an_accelerator_that_does_not_start_gives_way_to_the_cpu() {
        let broken = || -> ModelResult { Err("no GPU".into()) };
        let slower = || -> ModelResult { Ok(Box::new(Model(HOP))) };
        assert_fell_back(&ask_for_accelerator(None), "does not support");
        assert_fell_back(&ask_for_accelerator(Some(&broken)), "no GPU");
        assert_fell_back(&ask_for_accelerator(Some(&slower)), "480 frames");
    }

    #[test]
    fn a_model_that_does_not_exist_yet_is_an_error() {
        for model in [
            NeuralModel::DeepFilterNet3,
            NeuralModel::DpdfNet2,
            NeuralModel::DpdfNet8,
        ] {
            let error = select(settings(model, ComputeTarget::Cpu), None).err();
            let said = error.unwrap().to_string();
            assert!(said.contains(&format!("{model:?}")), "{said}");
        }
    }

    #[test]
    fn a_broken_cpu_model_is_an_error() {
        let broken = || -> ModelResult { Err("bad weights".into()) };
        let models = ModelConstructors {
            cpu: &broken,
            inline: &inline,
            accelerator: Some(&cpu),
            worker_start: None,
        };
        for compute in [ComputeTarget::Cpu, ComputeTarget::Accelerator] {
            let wanted = settings(NeuralModel::RnNoise, compute);
            let error = select_denoiser(&wanted, models).err();
            assert!(matches!(error, Some(SelectError::Cpu(_))));
        }
    }
}
