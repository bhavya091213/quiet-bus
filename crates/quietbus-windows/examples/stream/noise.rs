//! Noise removal for the mic command.

use std::sync::{Arc, Mutex, PoisonError};

use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, NeuralModel};
use quietbus_core::mic_chain::MicChain;
use quietbus_core::platform::{PlatformError, ProcessorFactory};
use quietbus_dsp::{SharedSettings, StripSettings};
use quietbus_rnnoise::DenoiserStatus;
use quietbus_windows::noise_removal;

/// Where the noise removal ran. It follows a stream that opens again.
#[derive(Clone, Default)]
pub struct Report(Arc<Mutex<Option<DenoiserStatus>>>);

impl Report {
    pub fn describe(&self) -> String {
        let status = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(status) = status.as_ref() else {
            return "noise removal: never started".into();
        };
        let reason = match status.fallback() {
            Some(why) => format!(", because {why}"),
            None => String::new(),
        };
        format!(
            "noise removal: {:?}{reason}, {} late hops",
            status.active(),
            status.missed_hops()
        )
    }
}

/// The mic chain with RNNoise and the default voice settings.
pub fn removal(compute: ComputeTarget) -> (ProcessorFactory, Report) {
    let settings = DenoiseSettings {
        model: NeuralModel::RnNoise,
        compute,
        ..DenoiseSettings::default()
    };
    let strip = Arc::new(SharedSettings::new(StripSettings::default()));
    let report = Report::default();
    let latest = report.clone();
    let factory: ProcessorFactory = Box::new(move |format| {
        let selected = noise_removal(&settings).map_err(|e| refused(&e))?;
        let denoiser = selected.map(|selected| {
            *latest.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(selected.status);
            selected.denoiser
        });
        let chain = MicChain::new(format.sample_rate, Arc::clone(&strip), denoiser)
            .map_err(|e| refused(&e))?;
        Ok(Box::new(chain))
    });
    (factory, report)
}

fn refused(error: &dyn std::error::Error) -> PlatformError {
    PlatformError::Os(error.to_string())
}
