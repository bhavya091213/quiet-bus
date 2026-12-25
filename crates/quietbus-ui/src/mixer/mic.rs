//! The microphone half of the mixer.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use quietbus_core::denoise::DenoiseSettings;
use quietbus_core::mic_chain::MicChain;
use quietbus_core::platform::{
    ActiveStream, Device, Direction, MicPermission, MicRoute, PlatformError, ProcessorFactory,
    StreamStats, VirtualCable,
};

use super::{condition, explain, Condition, MicChoice, Mixer, MIC_REFUSED};
use crate::meter::Metered;
use crate::noise::needs_restart;

const NO_VIRTUAL_MIC: &str = "No virtual mic found. Install one, then turn this on again.";
const NO_MIC: &str = "No microphone found. Plug one in.";

pub(super) fn mic_choices(devices: &[Device], cable: Option<&VirtualCable>) -> Vec<MicChoice> {
    devices
        .iter()
        .filter(|d| d.direction == Direction::Input)
        .filter(|d| cable.is_none_or(|c| c.reject_as_source(&d.id).is_ok()))
        .flat_map(|d| {
            (0..d.channels.max(1)).map(|channel| MicChoice {
                device: d.id.clone(),
                channel,
                label: if d.channels > 1 {
                    format!("{}, input {}", d.name, channel + 1)
                } else {
                    d.name.clone()
                },
            })
        })
        .collect()
}

impl Mixer {
    /// Turns the mic path on or off. Asks for permission the first time.
    pub fn set_mic_on(&mut self, on: bool) {
        self.mic.wanted = on;
        self.mic.stream = None;
        self.mic.problem = None;
        if on && self.platform.mic_permission() == MicPermission::NotDetermined {
            if let Err(error) = self.platform.request_mic_permission() {
                self.mic.problem = Some(explain(&error));
            }
        }
        self.keep_mic_running();
    }

    pub(super) fn keep_mic_running(&mut self) {
        if !self.mic.wanted || self.mic.stream.is_some() || self.mic.problem.is_some() {
            return;
        }
        match self.platform.mic_permission() {
            MicPermission::NotDetermined => return,
            MicPermission::Denied => {
                self.mic.problem = Some(MIC_REFUSED.into());
                return;
            }
            MicPermission::Granted | MicPermission::Unknown => {}
        }
        match self.open_mic() {
            Ok(stream) => self.mic.stream = Some(stream),
            Err(problem) => self.mic.problem = Some(problem),
        }
    }

    fn open_mic(&self) -> Result<Box<dyn ActiveStream>, String> {
        // A list that could not be read says nothing about what is missing.
        let missing = |what: &str| self.devices_problem.clone().unwrap_or(what.into());
        let chosen = self.mic.chosen.as_ref().ok_or_else(|| missing(NO_MIC))?;
        let cable = self.mic.cable.as_ref();
        let cable = cable.ok_or_else(|| missing(NO_VIRTUAL_MIC))?;
        let route = MicRoute {
            input: chosen.device.clone(),
            input_channel: chosen.channel,
            virtual_mic: cable.playback.id.clone(),
        };
        self.platform
            .start_mic(route, self.mic_factory())
            .map_err(|error| explain(&error))
    }

    fn mic_factory(&self) -> ProcessorFactory {
        let library = Arc::clone(&self.noise);
        let noise = Arc::clone(&self.mic.shared_noise);
        let shared = self.mic.strip.shared();
        let level = self.mic.strip.level();
        let fallbacks = Arc::clone(&self.mic.fallbacks);
        Box::new(move |format| {
            // Read now: the amounts may have moved since the mic started.
            let settings = *noise.lock().unwrap_or_else(PoisonError::into_inner);
            let denoiser = library.build(&settings).map_err(PlatformError::Os)?;
            let chain = MicChain::new(format.sample_rate, Arc::clone(&shared), denoiser)
                .map_err(|error| PlatformError::Os(error.to_string()))?;
            if let Ok(mut counter) = fallbacks.lock() {
                *counter = Some(chain.failure_counter());
            }
            Ok(Box::new(Metered::new(chain, Arc::clone(&level))))
        })
    }

    /// Mic inputs to choose from.
    #[must_use]
    pub fn mic_choices(&self) -> &[MicChoice] {
        &self.mic.choices
    }

    /// The input in use.
    #[must_use]
    pub fn chosen_mic(&self) -> Option<&MicChoice> {
        self.mic.chosen.as_ref()
    }

    /// Switches to another input from [`Mixer::mic_choices`].
    pub fn choose_mic(&mut self, index: usize) {
        if let Some(choice) = self.mic.choices.get(index).cloned() {
            self.mic.chosen = Some(choice);
            self.set_mic_on(self.mic.wanted);
        }
    }

    /// Name other apps see for the virtual mic.
    #[must_use]
    pub fn virtual_mic_name(&self) -> Option<&str> {
        self.mic.cable.as_ref().map(|c| c.recording.name.as_str())
    }

    /// Changes noise removal. Restarts the mic only when the model must change.
    pub fn set_noise(&mut self, settings: DenoiseSettings) {
        let restart = needs_restart(&self.mic.noise, &settings);
        self.mic.noise = settings;
        let shared = &self.mic.shared_noise;
        *shared.lock().unwrap_or_else(PoisonError::into_inner) = settings;
        self.noise
            .set_amounts(settings.room_amount, settings.model_amount);
        if restart {
            self.set_mic_on(self.mic.wanted);
        }
    }

    /// Whether the user wants the mic on.
    #[must_use]
    pub fn is_mic_on(&self) -> bool {
        self.mic.wanted
    }

    /// What the mic is doing.
    #[must_use]
    pub fn mic_condition(&self) -> Condition {
        condition(
            self.mic.wanted,
            self.mic.stream.as_deref(),
            // A running mic does not care that the device list is out of date.
            self.mic.problem.as_ref().or(self
                .devices_problem
                .as_ref()
                .filter(|_| self.mic.stream.is_none())),
        )
    }

    /// Delay and dropouts of the mic path, while it runs.
    #[must_use]
    pub fn mic_stats(&self) -> Option<StreamStats> {
        self.mic.stream.as_ref().map(|s| s.stats())
    }

    /// Blocks in which noise removal failed and the raw voice was sent.
    #[must_use]
    pub fn noise_fallbacks(&self) -> u32 {
        let counter = self.mic.fallbacks.lock().ok();
        counter
            .and_then(|c| c.as_ref().map(|n| n.load(Ordering::Relaxed)))
            .unwrap_or(0)
    }
}
