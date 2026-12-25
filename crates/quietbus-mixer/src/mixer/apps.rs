//! The app half of the mixer.

use std::sync::Arc;
use std::time::Instant;

use quietbus_core::platform::{ActiveStream, AppAudioMethod, AppSource, DeviceId, StreamState};

use super::{App, Mixer};
use crate::chain::{master_factory, Recipe};
use crate::config::StripConfig;
use crate::runner::Failure;
use crate::snapshot::Condition;
use crate::strip::{Strip, StripId};
use crate::words::{explain, APPS_REFUSED, APP_SILENT, NO_APP_CABLE, OUTPUT_IS_MIC};

impl Mixer {
    /// Whether apps changed, or `None` when the system could not list them.
    pub(super) fn refresh_apps(&mut self) -> Option<bool> {
        let listed = match self.platform.audio_apps() {
            Ok(listed) => listed,
            Err(error) => {
                self.apps_list_problem = Some(explain(&error, APPS_REFUSED));
                return None;
            }
        };
        self.apps_list_problem = None;
        let mut changed = false;
        for app in &mut self.apps {
            if app.is_present && !listed.iter().any(|found| found.id == app.app.id) {
                app.is_present = false;
                app.strip.runner.stop();
                changed = true;
            }
        }
        for found in listed {
            let known = self.apps.iter_mut().find(|a| a.app.id == found.id);
            if let Some(known) = known {
                if known.app != found || !known.is_present {
                    known.app = found;
                    known.is_present = true;
                    changed = true;
                }
                continue;
            }
            let saved = self.config.apps.get(&found.id.0).copied();
            let plugins = self.board.as_ref().map(|board| {
                let saved = self.config.app_plugins.get(&found.id.0);
                let id = StripId::App(found.id.clone());
                board.add(id, saved.cloned().unwrap_or_default())
            });
            self.apps.push(App {
                app: found,
                strip: Strip::new(saved.unwrap_or_else(StripConfig::for_app), plugins),
                is_present: true,
            });
            changed = true;
        }
        Some(changed)
    }

    /// Turns app mixing on or off. Off gives every app its own sound back.
    /// Turning it on again retries after a problem.
    pub fn set_apps_on(&mut self, on: bool) {
        self.has_unsaved |= self.config.apps_on != on;
        self.config.apps_on = on;
        // Before a driver gets a chance to hang.
        self.save();
        self.stop_apps();
        self.keep_apps_running(Instant::now());
    }

    pub(super) fn stop_app_streams(&mut self) {
        for app in &mut self.apps {
            app.strip.runner.stop();
        }
    }

    pub(super) fn stop_apps(&mut self) {
        self.stop_app_streams();
        self.bus.stop();
    }

    pub(super) fn keep_apps_running(&mut self, now: Instant) {
        if !self.config.apps_on {
            return;
        }
        if !self.apps.iter().any(|a| a.is_present) {
            // An open output costs power even when it plays silence.
            self.stop_apps();
            return;
        }
        let is_due = |a: &App| a.is_present && a.strip.runner.is_due(now);
        let bus_is_ready = self.bus.stream().is_some() || self.bus.is_due(now);
        if !bus_is_ready || !self.apps.iter().any(is_due) {
            return;
        }
        if let Err(failure) = self.add_apps(is_due, now) {
            self.stop_app_streams();
            self.bus.failed(failure, now);
        }
    }

    /// Fails when no app can be mixed. Trouble with one app stays with it.
    fn add_apps(&mut self, is_due: impl Fn(&App) -> bool, now: Instant) -> Result<(), Failure> {
        let refused = |error| Failure::from_platform(&error, APPS_REFUSED);
        let cable = self.app_cable()?;
        if self.bus.stream().is_none() {
            let output = self.config.output.clone();
            // An older settings file or a new driver can still name the cable.
            if self.feeds_virtual_mic(&output) {
                return Err(Failure::lasting(OUTPUT_IS_MIC));
            }
            let bus = self.platform.open_app_bus(output, master_factory());
            self.bus.opened(bus.map_err(refused)?, now);
        }
        let Some(bus) = self.bus.stream_mut() else {
            return Ok(());
        };
        for app in self.apps.iter_mut().filter(|a| is_due(a)) {
            let id = app.app.id.clone();
            let source = match &cable {
                None => AppSource::App(id.clone()),
                Some(cable) => AppSource::AppThroughCable {
                    app: id.clone(),
                    cable: cable.clone(),
                },
            };
            let noise = Arc::clone(&self.noise);
            let recipe = Recipe::new(StripId::App(id), &app.strip, noise, None);
            match bus.add_app(source, recipe.into_factory()) {
                Ok(stream) => app.strip.runner.opened(stream, now),
                Err(error) => app.strip.runner.failed(refused(error), now),
            }
        }
        Ok(())
    }

    /// The cable apps play into, where the system needs one.
    fn app_cable(&self) -> Result<Option<DeviceId>, Failure> {
        if self.platform.app_audio_method() == AppAudioMethod::CaptureAndMute {
            return Ok(None);
        }
        let cables = self.platform.app_cables();
        let cables = cables.map_err(|error| Failure::from_platform(&error, APPS_REFUSED))?;
        let first = cables.into_iter().next();
        let cable = first.ok_or_else(|| Failure::lasting(NO_APP_CABLE))?;
        Ok(Some(cable.playback.id))
    }

    pub(super) fn app_condition(&self, app: &App) -> Condition {
        // Trouble with the output is shown once, not on every strip.
        let is_wanted = self.config.apps_on && self.bus.problem().is_none();
        let runner = &app.strip.runner;
        let state = runner.stream().map(ActiveStream::state);
        // Sound from any app proves that capture is allowed.
        let is_allowed = || self.apps.iter().any(|a| a.strip.line.was_heard());
        if is_wanted && state == Some(StreamState::NoSignal) && is_allowed() {
            return Condition::Silent;
        }
        runner.condition(is_wanted, APPS_REFUSED, APP_SILENT)
    }
}
