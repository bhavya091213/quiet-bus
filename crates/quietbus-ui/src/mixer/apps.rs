//! The app half of the mixer.

use std::sync::Arc;

use quietbus_core::platform::{
    AppAudioMethod, AppSource, OutputTarget, PlatformError, ProcessorFactory, StreamStats,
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
    pub(super) fn list_apps(&mut self) -> Result<(), PlatformError> {
        let listed = self.platform.audio_apps()?;
        let cables = self.platform.app_cables()?;
        let cable = cables.into_iter().next();
        if cable != self.app_cable {
            // Strips fed by the old cable hear nothing useful any more.
            self.apps.iter_mut().for_each(|app| app.stream = None);
            self.app_cable = cable;
        }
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
                    sent_to: None,
                    stream: None,
                    problem: None,
                }),
            }
        }
        for app in self.apps.iter_mut().filter(|a| !a.is_present) {
            app.stream = None;
        }
        Ok(())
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
                Some(self.app_cable.as_ref().ok_or(NO_CABLE)?.playback.id.clone())
            }
        };
        // An app that does not play into the cable yet would be heard twice.
        let waiting = |a: &App| {
            let is_routed = cable.is_none() || a.sent_to == cable;
            a.is_present && is_routed && a.stream.is_none() && a.problem.is_none()
        };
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

    /// Why app mixing as a whole does not work, or why its list is out of date.
    #[must_use]
    pub fn apps_problem(&self) -> Option<&str> {
        let problem = self.apps_problem.as_ref();
        problem.or(self.app_list_problem.as_ref()).map(|p| &**p)
    }

    /// True when mixing gave up. An unreadable app list alone does not stop it.
    #[must_use]
    pub fn is_app_mixing_stopped(&self) -> bool {
        self.apps_problem.is_some()
    }

    /// Name of the cable the user must send `app` to before it can be mixed.
    ///
    /// Only the user can do that, in the system's sound settings, and no
    /// platform call tells us whether they did.
    #[must_use]
    pub fn cable_needed(&self, app: &App) -> Option<&str> {
        if self.platform.app_audio_method() == AppAudioMethod::CaptureAndMute {
            return None;
        }
        let cable = &self.app_cable.as_ref()?.playback;
        (self.apps_wanted && app.sent_to.as_ref() != Some(&cable.id)).then_some(&*cable.name)
    }

    /// The user says the app at `index` now plays into the cable.
    pub fn confirm_app_cable(&mut self, index: usize) {
        if let (Some(app), Some(cable)) = (self.apps.get_mut(index), &self.app_cable) {
            app.sent_to = Some(cable.playback.id.clone());
            self.keep_apps_running();
        }
    }

    /// Delay and dropouts of what the user hears, while apps are mixed: the
    /// slowest strip and the worst dropouts, plus those of the shared output.
    #[must_use]
    pub fn app_stats(&self) -> Option<StreamStats> {
        let bus = self.bus.as_ref()?.stats();
        let strips = self.apps.iter().filter_map(|a| a.stream.as_ref());
        let worst = strips.map(|s| s.stats()).reduce(|a, b| StreamStats {
            dropouts: a.dropouts.max(b.dropouts),
            latency_ms: a.latency_ms.max(b.latency_ms),
        })?;
        Some(StreamStats {
            dropouts: bus.dropouts + worst.dropouts,
            latency_ms: bus.latency_ms + worst.latency_ms,
        })
    }

    /// What one app's strip is doing.
    #[must_use]
    pub fn app_condition(&self, app: &App) -> Condition {
        condition(false, app.stream.as_deref(), app.problem.as_ref())
    }
}
