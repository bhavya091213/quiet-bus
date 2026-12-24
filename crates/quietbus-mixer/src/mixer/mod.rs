//! Keeps the wanted streams running and the settings saved.

use std::sync::{Arc, PoisonError};
use std::time::Instant;

use quietbus_core::platform::{
    AppBus, AppId, AudioApp, Device, Direction, MicRoute, OutputTarget, Platform, VirtualCable,
};

use crate::chain::SharedRoom;
use crate::config::{Config, MicInput, StripConfig};
use crate::noise::{NoiseFactory, Preset};
use crate::runner::{Failure, Runner};
use crate::snapshot::{AppSnapshot, MicSnapshot, Room, Snapshot};
use crate::store::Store;
use crate::strip::{Strip, StripId};
use crate::words::{APPS_REFUSED, MIC_IS_OFF, MIC_REFUSED, ROOM_IS_OFF};

mod apps;
mod mic;

/// The microphone and what it can be connected to.
struct Mic {
    strip: Strip,
    inputs: Vec<MicInput>,
    default_input: Option<MicInput>,
    cable: Option<VirtualCable>,
    /// Where the open stream goes.
    route: Option<MicRoute>,
    /// The user has been asked for permission since turning the mic on.
    has_asked: bool,
    is_refused: bool,
}

struct App {
    app: AudioApp,
    strip: Strip,
    is_present: bool,
}

/// Owns the platform and every stream. Dropping it stops all audio and saves.
pub struct Mixer {
    platform: Box<dyn Platform>,
    noise: Arc<dyn NoiseFactory>,
    store: Option<Store>,
    config: Config,
    has_unsaved: bool,
    load_problem: Option<String>,
    save_problem: Option<String>,

    /// Unknown until a listing succeeds, so a failed one is tried again.
    seen_changes: Option<u64>,
    devices: Vec<Device>,
    devices_problem: Option<Failure>,
    apps_list_problem: Option<String>,

    mic: Mic,
    /// Every app seen since the start. A place never changes its app.
    apps: Vec<App>,
    bus: Runner<dyn AppBus>,
    room: SharedRoom,
    room_problem: Option<String>,
}

impl Mixer {
    /// Loads the settings and starts whatever was on when they were saved.
    /// A first run starts nothing and asks for nothing.
    ///
    /// Pass `None` as `store` to remember nothing.
    #[must_use]
    pub fn new(
        platform: Box<dyn Platform>,
        noise: Arc<dyn NoiseFactory>,
        store: Option<Store>,
    ) -> Self {
        let loaded = store.as_ref().map(Store::load);
        let can_save = loaded.as_ref().is_some_and(|l| l.can_save);
        let (config, load_problem) = loaded.map(|l| (l.config, l.problem)).unwrap_or_default();
        let room = SharedRoom::default();
        *room.lock().unwrap_or_else(PoisonError::into_inner) = config.room_profile.clone();
        let mut mixer = Self {
            platform,
            noise,
            store: store.filter(|_| can_save),
            has_unsaved: false,
            load_problem,
            save_problem: None,
            seen_changes: None,
            devices: Vec::new(),
            devices_problem: None,
            apps_list_problem: None,
            mic: Mic {
                strip: Strip::new(config.mic),
                inputs: Vec::new(),
                default_input: None,
                cable: None,
                route: None,
                has_asked: false,
                is_refused: false,
            },
            apps: Vec::new(),
            bus: Runner::default(),
            room,
            room_problem: None,
            config,
        };
        mixer.tick();
        mixer
    }

    /// Keeps up with devices, apps, permissions and failed streams, and saves
    /// changed settings. Call it about once a second. Returns true when the
    /// lists of devices or apps changed.
    pub fn tick(&mut self) -> bool {
        self.tick_at(Instant::now())
    }

    /// [`Mixer::tick`] at a given moment. Failed streams are tried again after
    /// a few seconds, and a test should not have to wait for that.
    pub fn tick_at(&mut self, now: Instant) -> bool {
        self.collect_ended(now);
        let changed = self.refresh_lists(now);
        self.collect_learned();
        self.keep_running(now);
        self.save();
        changed
    }

    fn collect_ended(&mut self, now: Instant) {
        self.mic.strip.runner.collect(MIC_REFUSED, now);
        for app in &mut self.apps {
            app.strip.runner.collect(APPS_REFUSED, now);
        }
        if self.bus.collect(APPS_REFUSED, now) {
            self.stop_app_streams();
        }
    }

    fn refresh_lists(&mut self, now: Instant) -> bool {
        let changes = self.platform.changes();
        if self.seen_changes == Some(changes) {
            return false;
        }
        let devices = self.refresh_devices(now);
        let apps = self.refresh_apps(now);
        // The number is read before the lists, so a change in between is seen
        // on the next tick.
        self.seen_changes = (devices.is_some() && apps.is_some()).then_some(changes);
        devices == Some(true) || apps == Some(true)
    }

    /// Whether devices changed, or `None` when the system could not list them.
    fn refresh_devices(&mut self, now: Instant) -> Option<bool> {
        let listed = self
            .platform
            .virtual_mic()
            .and_then(|cable| Ok((cable, self.platform.devices()?)));
        let (cable, devices) = match listed {
            Ok(listed) => listed,
            Err(error) => {
                self.devices_problem = Some(Failure::from_platform(&error, MIC_REFUSED));
                return None;
            }
        };
        let recovered = self.devices_problem.take().is_some();
        if !recovered && devices == self.devices && cable == self.mic.cable {
            return Some(false);
        }
        self.mic.list_inputs(&devices, cable);
        self.devices = devices;
        self.mic.strip.runner.retry_now(now);
        self.bus.retry_now(now);
        Some(true)
    }

    fn keep_running(&mut self, now: Instant) {
        self.keep_mic_running(now);
        self.keep_apps_running(now);
    }

    fn strip(&self, id: &StripId) -> Option<&Strip> {
        match id {
            StripId::Mic => Some(&self.mic.strip),
            StripId::App(id) => Some(&self.apps.iter().find(|a| a.app.id == *id)?.strip),
        }
    }

    /// The settings of a strip, or `None` for an app that never ran.
    #[must_use]
    pub fn strip_config(&self, id: &StripId) -> Option<StripConfig> {
        self.strip(id).map(|strip| *strip.config())
    }

    /// Replaces the settings of a strip. Illegal numbers are corrected. Audio
    /// keeps running unless the noise model or its compute target changes.
    ///
    /// Returns false for an app that never ran.
    pub fn change_strip(&mut self, id: &StripId, config: StripConfig) -> bool {
        let config = config.sanitised();
        let strip = match id {
            StripId::Mic => Some(&mut self.mic.strip),
            StripId::App(id) => {
                let app = self.apps.iter_mut().find(|a| a.app.id == *id);
                app.map(|a| &mut a.strip)
            }
        };
        let Some(strip) = strip else {
            return false;
        };
        if config == *strip.config() {
            return true;
        }
        let must_restart = strip.change(config);
        self.remember(id, config);
        if must_restart {
            self.keep_running(Instant::now());
        }
        true
    }

    fn remember(&mut self, id: &StripId, config: StripConfig) {
        match id {
            StripId::Mic => self.config.mic = config,
            // Untouched strips stay out of the file, so it does not grow with
            // every app that ever made a sound.
            StripId::App(AppId(id)) if config == StripConfig::for_app() => {
                self.config.apps.remove(id);
            }
            StripId::App(AppId(id)) => {
                self.config.apps.insert(id.clone(), config);
            }
        }
        self.has_unsaved = true;
    }

    /// Sets the mic's noise removal to a preset. Returns false when no
    /// suitable model runs here.
    pub fn apply_preset(&mut self, preset: Preset) -> bool {
        let config = *self.mic.strip.config();
        match preset.apply(config.noise, self.noise.as_ref()) {
            Some(noise) => self.change_strip(&StripId::Mic, StripConfig { noise, ..config }),
            None => false,
        }
    }

    /// Learns what the room sounds like. The user should stay quiet until
    /// [`MicSnapshot::room`] is ready.
    ///
    /// # Errors
    /// Says in plain words why it cannot listen now.
    pub fn sample_room(&mut self) -> Result<(), String> {
        if self.mic.strip.runner.stream().is_none() {
            return Err(MIC_IS_OFF.into());
        }
        if !self.mic.strip.config().noise.room_profile {
            return Err(ROOM_IS_OFF.into());
        }
        self.room_problem = None;
        self.noise.start_learning()
    }

    fn collect_learned(&mut self) {
        match self.noise.take_learned() {
            Some(Ok(profile)) => {
                // A stream rebuilt from now on starts with the new room.
                *self.room.lock().unwrap_or_else(PoisonError::into_inner) = Some(profile.clone());
                self.config.room_profile = Some(profile);
                self.room_problem = None;
                self.has_unsaved = true;
            }
            Some(Err(problem)) => self.room_problem = Some(problem),
            None => {}
        }
    }

    /// The noise removers this mixer uses, for listing models and delays.
    #[must_use]
    pub fn noise(&self) -> &dyn NoiseFactory {
        self.noise.as_ref()
    }

    /// Saves changed settings now. [`Mixer::tick`] does it too, so a moving
    /// fader writes the file once a second at most.
    pub fn save(&mut self) {
        let Some(store) = self.store.as_ref().filter(|_| self.has_unsaved) else {
            return;
        };
        self.save_problem = match store.save(&self.config) {
            Ok(()) => {
                self.has_unsaved = false;
                None
            }
            Err(error) => Some(format!("Your settings could not be saved: {error}.")),
        };
    }

    /// Hides the message about settings that could not be loaded.
    pub fn dismiss_settings_problem(&mut self) {
        self.load_problem = None;
    }

    /// Recent peak of a strip as a linear sample value. Much cheaper than a
    /// snapshot, for meters that move many times a second.
    #[must_use]
    pub fn level(&self, id: &StripId) -> f32 {
        self.strip(id).map_or(0.0, Strip::peak)
    }

    /// Everything a window shows.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let can_play = |d: &&Device| d.direction == Direction::Output && !d.is_virtual;
        let apps = self.apps.iter().enumerate();
        let bus_problem = self.bus.problem().map(String::from);
        Snapshot {
            mic: self.mic_snapshot(),
            apps_on: self.config.apps_on,
            apps_problem: bus_problem.or_else(|| self.apps_list_problem.clone()),
            apps: apps
                .filter(|(_, app)| app.is_present)
                .map(|(number, app)| self.app_snapshot(number, app))
                .collect(),
            output: self.config.output.clone(),
            outputs: self.devices.iter().filter(can_play).cloned().collect(),
            settings_problem: self
                .save_problem
                .as_ref()
                .or(self.load_problem.as_ref())
                .cloned(),
        }
    }

    fn app_snapshot(&self, number: usize, app: &App) -> AppSnapshot {
        AppSnapshot {
            id: app.app.id.clone(),
            number,
            name: app.app.name.clone(),
            is_playing: app.app.is_playing,
            strip: app
                .strip
                .snapshot(self.app_condition(app), self.noise.as_ref()),
        }
    }

    fn mic_snapshot(&self) -> MicSnapshot {
        let noise = self.mic.strip.config().noise;
        let is_open = self.mic.strip.runner.stream().is_some();
        let progress = self.noise.learning_progress().filter(|_| is_open);
        let matches = |p: &Preset| p.apply(noise, self.noise.as_ref()) == Some(noise);
        MicSnapshot {
            strip: self
                .mic
                .strip
                .snapshot(self.mic_condition(), self.noise.as_ref()),
            is_on: self.config.mic_on,
            inputs: self.mic.inputs.clone(),
            input: self.mic_input().cloned(),
            follows_default: self.config.mic_input.is_none(),
            virtual_mic: self.mic.cable.as_ref().map(|c| c.recording.name.clone()),
            preset: Preset::ALL.into_iter().find(matches),
            room: match (progress, &self.config.room_profile) {
                (Some(progress), _) => Room::Listening(progress),
                (None, Some(_)) => Room::Ready,
                (None, None) => Room::Missing,
            },
            room_problem: self.room_problem.clone(),
        }
    }

    /// Plays apps on another output.
    pub fn set_output(&mut self, output: OutputTarget) {
        if output == self.config.output {
            return;
        }
        self.config.output = output;
        self.has_unsaved = true;
        self.stop_apps();
        self.keep_running(Instant::now());
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        // App streams play into the bus, so they go first.
        self.stop_apps();
        self.mic.strip.runner.stop();
        self.save();
    }
}
