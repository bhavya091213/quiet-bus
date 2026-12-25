//! Keeps the wanted streams running and the settings saved.

use std::sync::Arc;
use std::time::Instant;

use quietbus_core::platform::{
    AppBus, AppId, AudioApp, Device, Direction, MicRoute, OutputTarget, Platform, VirtualCable,
};

use crate::chain::SharedRoom;
use crate::config::{Config, MicInput, StripConfig};
use crate::noise::{NoiseFactory, Preset};
use crate::plugins::PluginBoard;
use crate::runner::{Failure, Runner};
use crate::snapshot::{AppSnapshot, MicSnapshot, Snapshot};
use crate::store::Store;
use crate::strip::{Strip, StripId};
use crate::words::{APPS_REFUSED, MIC_REFUSED};

mod apps;
mod mic;
mod room;

/// The microphone and what it can be connected to.
struct Mic {
    strip: Strip,
    inputs: Vec<MicInput>,
    default_input: Option<MicInput>,
    cable: Option<VirtualCable>,
    /// Where the open stream goes.
    route: Option<MicRoute>,
    /// The room its stream uses. Every stream gets its own, because the next one
    /// may be for another input.
    room: SharedRoom,
    /// The input whose room is being sampled.
    sampling: Option<MicInput>,
    room_problem: Option<String>,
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
    /// `None` when the host has no plugins.
    board: Option<Arc<PluginBoard>>,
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
}

impl Mixer {
    /// Loads the settings and lists devices and apps, but opens nothing. The
    /// first [`Mixer::tick`] starts whatever was on when they were saved, so a
    /// host can show the mixer, and let the user mute it, before any sound
    /// flows. A first run starts nothing and asks for nothing.
    ///
    /// Pass `None` as `store` to remember nothing.
    #[must_use]
    pub fn new(
        platform: Box<dyn Platform>,
        noise: Arc<dyn NoiseFactory>,
        store: Option<Store>,
    ) -> Self {
        Self::build(platform, noise, store, None)
    }

    /// [`Mixer::new`] with plugins on every strip. The mixer never touches a
    /// plugin itself: it plays the chains it finds on the board, and saves the
    /// lists that are edited there.
    #[must_use]
    pub fn with_plugins(
        platform: Box<dyn Platform>,
        noise: Arc<dyn NoiseFactory>,
        store: Option<Store>,
        board: Arc<PluginBoard>,
    ) -> Self {
        Self::build(platform, noise, store, Some(board))
    }

    fn build(
        platform: Box<dyn Platform>,
        noise: Arc<dyn NoiseFactory>,
        store: Option<Store>,
        board: Option<Arc<PluginBoard>>,
    ) -> Self {
        let loaded = store.as_ref().map(Store::load);
        let can_save = loaded.as_ref().is_some_and(|l| l.can_save);
        let (config, load_problem) = loaded.map(|l| (l.config, l.problem)).unwrap_or_default();
        let mic_plugins = board
            .as_ref()
            .map(|board| board.add(StripId::Mic, config.mic_plugins.clone()));
        let mut mixer = Self {
            board,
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
                strip: Strip::new(config.mic, mic_plugins),
                inputs: Vec::new(),
                default_input: None,
                cable: None,
                route: None,
                room: SharedRoom::default(),
                sampling: None,
                room_problem: None,
                has_asked: false,
                is_refused: false,
            },
            apps: Vec::new(),
            bus: Runner::default(),
            config,
        };
        mixer.refresh_lists(Instant::now());
        mixer
    }

    /// Turns on the mic and app mixing, whatever was saved. Like everything that
    /// was on, they open with the first [`Mixer::tick`].
    pub fn turn_all_on_at_first_tick(&mut self) {
        self.has_unsaved |= !(self.config.mic_on && self.config.apps_on);
        self.config.mic_on = true;
        self.config.apps_on = true;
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
        self.restart_for_plugins();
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

    /// Drops the streams whose plugins have a new delay.
    fn restart_for_plugins(&mut self) {
        let apps = self.apps.iter_mut().map(|app| &mut app.strip);
        for strip in apps.chain([&mut self.mic.strip]) {
            if strip.plugins.as_ref().is_some_and(|p| p.take_restart()) {
                strip.runner.restart();
            }
        }
    }

    fn refresh_lists(&mut self, now: Instant) -> bool {
        let changes = self.platform.changes();
        if self.seen_changes == Some(changes) {
            return false;
        }
        let devices = self.refresh_devices(now);
        let apps = self.refresh_apps();
        let changed = devices == Some(true) || apps == Some(true);
        if changed {
            // One app leaving can be all another was waiting for.
            for app in &mut self.apps {
                app.strip.runner.retry_now(now);
            }
        }
        // The number is read before the lists, so a change in between is seen
        // on the next tick.
        self.seen_changes = (devices.is_some() && apps.is_some()).then_some(changes);
        changed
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
        let last_default = self.config.last_default_input.as_ref();
        let default = self.mic.list_inputs(&devices, cable, last_default);
        if default.is_some() && default != self.config.last_default_input {
            self.config.last_default_input = default;
            self.has_unsaved = true;
        }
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

    fn strip_mut(&mut self, id: &StripId) -> Option<&mut Strip> {
        match id {
            StripId::Mic => Some(&mut self.mic.strip),
            StripId::App(id) => {
                let app = self.apps.iter_mut().find(|a| a.app.id == *id);
                app.map(|a| &mut a.strip)
            }
        }
    }

    /// The settings of a strip, or `None` for an app that never ran.
    #[must_use]
    pub fn strip_config(&self, id: &StripId) -> Option<StripConfig> {
        self.strip(id).map(|strip| *strip.config())
    }

    /// Replaces the settings of a strip. Illegal numbers are corrected. Audio
    /// keeps running unless the noise model or its compute target changes. The
    /// room profile stays off for apps: only the mic's room can be learned.
    ///
    /// Returns false for an app that never ran.
    pub fn change_strip(&mut self, id: &StripId, config: StripConfig) -> bool {
        let config = config.sanitised(id);
        let Some(strip) = self.strip_mut(id) else {
            return false;
        };
        if config == *strip.config() {
            return true;
        }
        let changes_mute = config.sound.mute != strip.config().sound.mute;
        let must_restart = strip.change(config);
        self.remember(id, config);
        if changes_mute || must_restart {
            // Now, because a driver can hang and never let the next tick come.
            self.save();
        }
        if must_restart {
            if let Some(strip) = self.strip_mut(id) {
                strip.runner.stop();
            }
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

    /// The noise removers this mixer uses, for listing models and delays.
    #[must_use]
    pub fn noise(&self) -> &dyn NoiseFactory {
        self.noise.as_ref()
    }

    /// Saves changed settings now. [`Mixer::tick`] does it too, so a moving
    /// fader writes the file once a second at most. What must not be lost, such
    /// as mute, is saved before any stream is touched.
    pub fn save(&mut self) {
        self.collect_plugin_edits();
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

    fn collect_plugin_edits(&mut self) {
        if let Some(list) = self.mic.strip.plugins.as_ref().and_then(|p| p.take_edit()) {
            self.config.mic_plugins = list;
            self.has_unsaved = true;
        }
        for app in &self.apps {
            let Some(list) = app.strip.plugins.as_ref().and_then(|p| p.take_edit()) else {
                continue;
            };
            let id = &app.app.id.0;
            if list.is_empty() {
                self.config.app_plugins.remove(id);
            } else {
                self.config.app_plugins.insert(id.clone(), list);
            }
            self.has_unsaved = true;
        }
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

    /// The [`Mixer::level`] of every app that runs, with its
    /// [`AppSnapshot::number`].
    pub fn app_levels(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        let apps = self.apps.iter().enumerate();
        apps.filter(|(_, app)| app.is_present)
            .map(|(number, app)| (number, app.strip.peak()))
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
            output_stats: self.bus.stream().map(|bus| bus.stats()),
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
            strip: app.strip.snapshot(
                &StripId::App(app.app.id.clone()),
                self.app_condition(app),
                self.noise.as_ref(),
            ),
        }
    }

    fn mic_snapshot(&self) -> MicSnapshot {
        let noise = self.mic.strip.config().noise;
        let matches = |p: &Preset| p.apply(noise, self.noise.as_ref()) == Some(noise);
        MicSnapshot {
            strip: self.mic.strip.snapshot(
                &StripId::Mic,
                self.mic_condition(),
                self.noise.as_ref(),
            ),
            is_on: self.config.mic_on,
            inputs: self.mic.inputs.clone(),
            input: self.mic_input().cloned(),
            follows_default: self.config.mic_input.is_none(),
            virtual_mic: self.mic.cable.as_ref().map(|c| c.recording.name.clone()),
            preset: Preset::ALL.into_iter().find(matches),
            room: self.room(),
            room_problem: self.mic.room_problem.clone(),
        }
    }

    /// Plays apps on another output. Returns false for the virtual mic's own
    /// cable, which would send every app to the call.
    pub fn set_output(&mut self, output: OutputTarget) -> bool {
        if self.is_virtual_mic(&output) {
            return false;
        }
        if output == self.config.output {
            return true;
        }
        self.config.output = output;
        self.has_unsaved = true;
        self.save();
        self.stop_apps();
        self.keep_running(Instant::now());
        true
    }

    /// True when sound for this output would reach the call, also because the
    /// virtual mic is the system's default output.
    fn feeds_virtual_mic(&self, output: &OutputTarget) -> bool {
        let is_default = |d: &&Device| d.direction == Direction::Output && d.is_default;
        match output {
            OutputTarget::SystemDefault => {
                let default = self.devices.iter().find(is_default);
                let cable = self.mic.cable.as_ref();
                default.is_some_and(|d| cable.is_some_and(|c| c.playback.id == d.id))
            }
            OutputTarget::Device { .. } => self.is_virtual_mic(output),
        }
    }

    /// True when the user picked an end of the virtual mic's cable by hand.
    fn is_virtual_mic(&self, output: &OutputTarget) -> bool {
        let OutputTarget::Device { id, .. } = output else {
            return false;
        };
        let cable = self.mic.cable.as_ref();
        cable.is_some_and(|c| c.playback.id == *id || c.recording.id == *id)
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        // A driver can hang while it stops a stream. Then nothing below runs, so
        // the settings are saved and the mic is silent before that.
        let _hold = self.mic.strip.line.hold();
        self.save();
        // App streams play into the bus, so they go first.
        self.stop_apps();
        self.mic.strip.runner.stop();
    }
}
