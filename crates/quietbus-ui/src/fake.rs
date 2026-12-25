//! A pretend platform for development and tests. It opens no device, asks for
//! no permission and plays nothing.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AppId, AppSource, AudioApp, Device, DeviceId, Direction,
    MicPermission, MicRoute, OutputTarget, Platform, PlatformError, ProcessorFactory, StreamFormat,
    StreamState, StreamStats, VirtualCable, MIC_SAMPLE_RATE,
};
use quietbus_core::processor::BlockProcessor;

mod noise;
mod plugins;
pub use noise::FakeNoise;
pub use plugins::FakePlugins;

/// Frames in one pretend audio block: 10 ms.
pub const BLOCK: usize = 480;
/// Pretend delay of the devices, without the processor.
const DEVICE_MS: f32 = 6.4;
/// Pretend delay of the output that app strips are mixed into.
const BUS_MS: f32 = 3.0;

struct Slot {
    id: u64,
    /// The app, or `None` for the mic.
    app: Option<AppId>,
    channels: usize,
    loudness: f32,
    processor: Box<dyn BlockProcessor>,
    factory: ProcessorFactory,
    dropouts: u64,
    /// Loudest sample of the newest block that came out.
    peak: f32,
    ended: Option<PlatformError>,
}

struct World {
    changes: u64,
    devices: Vec<Device>,
    apps: Vec<AudioApp>,
    cable: Option<VirtualCable>,
    app_cables: Vec<VirtualCable>,
    devices_fail: bool,
    apps_fail: bool,
    bus_dropouts: u64,
    permission: MicPermission,
    method: AppAudioMethod,
    slots: Vec<Slot>,
    next_id: u64,
    mic_starts: usize,
    /// How long the pretend driver takes to open the mic.
    opening_time: Duration,
    /// How long it takes to open the output for apps.
    bus_opening_time: Duration,
    last_route: Option<MicRoute>,
    frame: u64,
}

/// A pretend computer. Clones share the same one.
#[derive(Clone)]
pub struct FakePlatform(Arc<Mutex<World>>);

fn device(id: &str, name: &str, direction: Direction, channels: u16) -> Device {
    Device {
        id: DeviceId(id.into()),
        name: name.into(),
        direction,
        channels,
        is_virtual: id.starts_with("cable"),
        is_default: id == "interface",
    }
}

fn app(name: &str, is_playing: bool) -> AudioApp {
    AudioApp {
        id: AppId(format!("app.{}", name.to_lowercase())),
        name: name.into(),
        is_playing,
    }
}

impl Default for FakePlatform {
    fn default() -> Self {
        let cable = VirtualCable {
            playback: device("cable-in", "Quietbus Mic", Direction::Output, 1),
            recording: device("cable-out", "Quietbus Mic", Direction::Input, 1),
        };
        Self(Arc::new(Mutex::new(World {
            changes: 1,
            devices: vec![
                device("interface", "Scarlett 2i2", Direction::Input, 2),
                device("built-in", "Built-in microphone", Direction::Input, 1),
                device("interface", "Scarlett 2i2", Direction::Output, 2),
                cable.playback.clone(),
                cable.recording.clone(),
            ],
            apps: vec![
                app("Discord", true),
                app("Counter-Strike 2", true),
                app("Spotify", true),
                app("Firefox", false),
            ],
            cable: Some(cable),
            app_cables: Vec::new(),
            devices_fail: false,
            apps_fail: false,
            bus_dropouts: 0,
            permission: MicPermission::Granted,
            method: AppAudioMethod::CaptureAndMute,
            slots: Vec::new(),
            next_id: 0,
            mic_starts: 0,
            opening_time: Duration::ZERO,
            bus_opening_time: Duration::ZERO,
            last_route: None,
            frame: 0,
        })))
    }
}

impl FakePlatform {
    fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, edit: impl FnOnce(&mut World)) {
        let mut world = self.world();
        edit(&mut world);
        world.changes += 1;
    }

    /// Replaces the running apps.
    pub fn set_apps(&self, names: &[&str]) {
        self.change(|w| w.apps = names.iter().map(|name| app(name, true)).collect());
    }

    /// Removes the virtual mic, as on a computer without the driver.
    pub fn remove_virtual_mic(&self) {
        self.change(|w| w.cable = None);
    }

    /// Makes the mic slow to open, as some drivers are.
    pub fn open_slowly(&self, time: Duration) {
        self.world().opening_time = time;
    }

    /// Makes the output for apps slow to open, as Bluetooth can be.
    pub fn open_output_slowly(&self, time: Duration) {
        self.world().bus_opening_time = time;
    }

    /// Sets what the system says about microphone access.
    pub fn set_permission(&self, permission: MicPermission) {
        self.world().permission = permission;
    }

    /// Acts like Windows without a cable for apps.
    pub fn need_app_cable(&self) {
        self.world().method = AppAudioMethod::ThroughVirtualCable;
    }

    /// Installs a cable for apps, as the second one on Windows.
    pub fn add_app_cable(&self, name: &str) {
        let id = format!("cable-{name}");
        self.change(|w| {
            w.app_cables.push(VirtualCable {
                playback: device(&id, name, Direction::Output, 2),
                recording: device(&format!("{id}-out"), name, Direction::Input, 2),
            });
        });
    }

    /// Plugs in another input.
    pub fn add_input(&self, name: &str, channels: u16) {
        let added = device(name, name, Direction::Input, channels);
        self.change(|w| w.devices.push(added));
    }

    /// Makes the system refuse to list devices, apps, both or neither.
    pub fn fail_lists(&self, devices: bool, apps: bool) {
        let mut world = self.world();
        world.devices_fail = devices;
        world.apps_fail = apps;
    }

    /// Loses sound `on_bus` times in the mix and `on_app` times in one app.
    pub fn drop_app_audio(&self, on_bus: u64, on_app: u64) {
        let mut world = self.world();
        world.bus_dropouts += on_bus;
        if let Some(slot) = world.slots.iter_mut().find(|s| s.app.is_some()) {
            slot.dropouts += on_app;
        }
    }

    /// Builds the mic's processor again, as when a headset changes format.
    ///
    /// # Errors
    /// Fails when the factory does.
    pub fn rebuild_mic(&self) -> Result<(), PlatformError> {
        for slot in self.world().slots.iter_mut().filter(|s| s.app.is_none()) {
            slot.processor = (slot.factory)(StreamFormat {
                sample_rate: MIC_SAMPLE_RATE,
                channels: 1,
            })?;
        }
        Ok(())
    }

    /// Ends the mic stream, as when a device is unplugged.
    pub fn unplug_mic(&self) {
        for slot in self.world().slots.iter_mut().filter(|s| s.app.is_none()) {
            slot.ended = Some(PlatformError::DeviceNotFound(DeviceId("interface".into())));
        }
    }

    /// Reports a change, as when a device is plugged in.
    pub fn plug_in(&self) {
        self.change(|_| {});
    }

    /// How often the mic path was opened.
    #[must_use]
    pub fn mic_starts(&self) -> usize {
        self.world().mic_starts
    }

    /// The last route the mic was opened with.
    #[must_use]
    pub fn last_route(&self) -> Option<MicRoute> {
        self.world().last_route.clone()
    }

    /// Apps being processed now.
    #[must_use]
    pub fn captured_apps(&self) -> Vec<String> {
        let world = self.world();
        world
            .slots
            .iter()
            .filter_map(|s| s.app.as_ref().map(|a| a.0.clone()))
            .collect()
    }

    /// Runs one block of made-up audio through every stream.
    pub fn step(&self) {
        let mut world = self.world();
        let start = world.frame;
        world.frame += BLOCK as u64;
        for slot in world.slots.iter_mut().filter(|s| s.ended.is_none()) {
            let mut audio = vec![0.0; BLOCK * slot.channels];
            for (n, frame) in audio.chunks_mut(slot.channels).enumerate() {
                let t = (start + n as u64) as f32 / MIC_SAMPLE_RATE + slot.id as f32;
                // Syllables a few times a second, with pauses now and then.
                let syllables = (t * 9.0).sin().abs() * (0.55 + 0.45 * (t * 0.8).sin());
                let sample = (t * 1_382.0).sin() * syllables * slot.loudness;
                frame.fill(sample);
            }
            slot.processor.process(&mut audio);
            slot.peak = audio.iter().fold(0.0, |peak, s| peak.max(s.abs()));
        }
    }

    /// Loudest sample any open mic stream let out in the newest block.
    #[must_use]
    pub fn mic_output(&self) -> f32 {
        let world = self.world();
        let mics = world.slots.iter().filter(|s| s.app.is_none());
        mics.fold(0.0, |peak, s| peak.max(s.peak))
    }

    /// Keeps stepping in real time until the process ends.
    pub fn run_in_background(&self) {
        let platform = self.clone();
        std::thread::spawn(move || loop {
            platform.step();
            std::thread::sleep(Duration::from_millis(10));
        });
    }

    fn open(
        &self,
        app: Option<AppId>,
        mut factory: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        let channels = if app.is_some() { 2 } else { 1 };
        // Built before locking, like a backend that never blocks its audio.
        let processor = factory(StreamFormat {
            sample_rate: MIC_SAMPLE_RATE,
            channels,
        })?;
        let mut world = self.world();
        world.next_id += 1;
        let id = world.next_id;
        let playing = |app: &AppId| world.apps.iter().any(|a| a.id == *app && a.is_playing);
        let loudness = match &app {
            Some(app) if !playing(app) => 0.0,
            Some(_) => 0.25 + 0.2 * (id % 3) as f32,
            None => 0.5,
        };
        world.slots.push(Slot {
            id,
            app,
            channels: usize::from(channels),
            loudness,
            processor,
            factory,
            dropouts: 0,
            peak: 0.0,
            ended: None,
        });
        Ok(Box::new(FakeStream {
            platform: self.clone(),
            id,
        }))
    }
}

struct FakeStream {
    platform: FakePlatform,
    id: u64,
}

impl ActiveStream for FakeStream {
    fn stats(&self) -> StreamStats {
        let world = self.platform.world();
        let slot = world.slots.iter().find(|s| s.id == self.id);
        let frames = slot.map_or(0, |s| s.processor.latency_frames());
        StreamStats {
            dropouts: slot.map_or(0, |s| s.dropouts),
            latency_ms: DEVICE_MS + frames as f32 / MIC_SAMPLE_RATE * 1_000.0,
        }
    }

    fn state(&self) -> StreamState {
        let world = self.platform.world();
        let slot = world.slots.iter().find(|s| s.id == self.id);
        match slot.and_then(|s| s.ended.clone()) {
            Some(error) => StreamState::Ended(error),
            None => StreamState::Running,
        }
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        self.platform.world().slots.retain(|s| s.id != self.id);
    }
}

struct FakeBus(FakePlatform);

impl ActiveStream for FakeBus {
    fn stats(&self) -> StreamStats {
        StreamStats {
            dropouts: self.0.world().bus_dropouts,
            latency_ms: BUS_MS,
        }
    }

    fn state(&self) -> StreamState {
        StreamState::Running
    }
}

impl AppBus for FakeBus {
    fn add_app(
        &mut self,
        source: AppSource,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        match source {
            AppSource::App(app) | AppSource::AppThroughCable { app, .. } => {
                self.0.open(Some(app), processor)
            }
            AppSource::Cable(cable) => Err(PlatformError::DeviceNotFound(cable)),
        }
    }
}

impl Platform for FakePlatform {
    fn app_audio_method(&self) -> AppAudioMethod {
        self.world().method
    }

    fn changes(&self) -> u64 {
        self.world().changes
    }

    fn devices(&self) -> Result<Vec<Device>, PlatformError> {
        let world = self.world();
        if world.devices_fail {
            return Err(PlatformError::Os("devices are busy".into()));
        }
        Ok(world.devices.clone())
    }

    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError> {
        let world = self.world();
        if world.apps_fail {
            return Err(PlatformError::Os("apps are busy".into()));
        }
        Ok(world.apps.clone())
    }

    fn virtual_mic(&self) -> Result<Option<VirtualCable>, PlatformError> {
        Ok(self.world().cable.clone())
    }

    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError> {
        Ok(self.world().app_cables.clone())
    }

    fn mic_permission(&self) -> MicPermission {
        self.world().permission
    }

    fn request_mic_permission(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn start_mic(
        &self,
        route: MicRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        let opening_time = self.world().opening_time;
        std::thread::sleep(opening_time);
        let stream = self.open(None, processor)?;
        let mut world = self.world();
        world.mic_starts += 1;
        world.last_route = Some(route);
        Ok(stream)
    }

    fn open_app_bus(
        &self,
        _output: OutputTarget,
        _master: ProcessorFactory,
    ) -> Result<Box<dyn AppBus>, PlatformError> {
        let opening_time = self.world().bus_opening_time;
        std::thread::sleep(opening_time);
        Ok(Box::new(FakeBus(self.clone())))
    }
}
