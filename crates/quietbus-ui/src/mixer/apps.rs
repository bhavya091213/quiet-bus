//! The app half of the mixer.

use std::sync::Arc;

use quietbus_core::platform::{
    AppAudioMethod, AppSource, OutputTarget, PlatformError, ProcessorFactory,
};
use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};

use super::{condition, explain, App, Condition, Mixer};
use crate::meter::{Level, Metered};
use crate::strip::Strip;

const NO_CABLE: &str = "Install a second virtual cable to mix apps.";

fn strip_factory(shared: Arc<SharedSettings>, level: Arc<Level>) -> ProcessorFactory {
    Box::new(move |format| {
        let channels = usize::from(format.channels);
        let strip = ChannelStrip::new(format.sample_rate, channels, Arc::clone(&shared))
            .map_err(|error| PlatformError::Os(error.to_string()))?;
        Ok(Box::new(Metered::new(strip, Arc::clone(&level))))
    })
}

impl Mixer {
    pub(super) fn list_apps(&mut self) {
        let listed = match self.platform.audio_apps() {
            Ok(listed) => listed,
            Err(error) => {
                self.apps_problem = Some(explain(&error));
                return;
            }
        };
        for app in &mut self.apps {
            app.is_present = false;
        }
        for found in listed {
            match self.apps.iter_mut().find(|a| a.app.id == found.id) {
                Some(known) => {
                    known.app = found;
                    known.is_present = true;
                }
                None => self.apps.push(App {
                    app: found,
                    strip: Strip::for_app(),
                    is_present: true,
                    stream: None,
                    problem: None,
                }),
            }
        }
        for app in self.apps.iter_mut().filter(|a| !a.is_present) {
            app.stream = None;
        }
    }

    /// Turns app mixing on or off. Off gives every app its own sound back.
    pub fn set_apps_on(&mut self, on: bool) {
        self.close_bus();
        self.apps_wanted = on;
        self.apps_problem = None;
        self.keep_apps_running();
    }

    pub(super) fn close_bus(&mut self) {
        for app in &mut self.apps {
            app.stream = None;
            app.problem = None;
        }
        self.bus = None;
    }

    pub(super) fn keep_apps_running(&mut self) {
        if !self.apps_wanted || self.apps_problem.is_some() {
            return;
        }
        if let Err(problem) = self.add_missing_apps() {
            self.apps_problem = Some(problem);
        }
    }

    fn add_missing_apps(&mut self) -> Result<(), String> {
        let cable = match self.platform.app_audio_method() {
            AppAudioMethod::CaptureAndMute => None,
            AppAudioMethod::ThroughVirtualCable => {
                let cables = self.platform.app_cables().map_err(|e| explain(&e))?;
                Some(cables.first().ok_or(NO_CABLE)?.playback.id.clone())
            }
        };
        let waiting = |a: &App| a.is_present && a.stream.is_none() && a.problem.is_none();
        if !self.apps.iter().any(waiting) {
            return Ok(());
        }
        if self.bus.is_none() {
            // Catches peaks that only appear when apps are added together.
            let master = Arc::new(SharedSettings::new(StripSettings {
                high_pass_on: 0.0,
                ..StripSettings::default()
            }));
            let factory = strip_factory(master, Arc::default());
            let bus = self
                .platform
                .open_app_bus(OutputTarget::SystemDefault, factory);
            self.bus = Some(bus.map_err(|error| explain(&error))?);
        }
        let Some(bus) = self.bus.as_mut() else {
            return Ok(());
        };
        for app in self.apps.iter_mut().filter(|a| waiting(a)) {
            let id = app.app.id.clone();
            let source = match &cable {
                None => AppSource::App(id),
                Some(cable) => AppSource::AppThroughCable {
                    app: id,
                    cable: cable.clone(),
                },
            };
            match bus.add_app(source, strip_factory(app.strip.shared(), app.strip.level())) {
                Ok(stream) => app.stream = Some(stream),
                Err(error) => app.problem = Some(explain(&error)),
            }
        }
        Ok(())
    }

    /// Whether the user wants apps mixed.
    #[must_use]
    pub fn are_apps_on(&self) -> bool {
        self.apps_wanted
    }

    /// Why app mixing as a whole does not work.
    #[must_use]
    pub fn apps_problem(&self) -> Option<&str> {
        self.apps_problem.as_deref()
    }

    /// What one app's strip is doing.
    #[must_use]
    pub fn app_condition(&self, app: &App) -> Condition {
        condition(false, app.stream.as_deref(), app.problem.as_ref())
    }
}
