//! A pretend computer. It opens no device and plays nothing.
#![allow(dead_code)] // Each test file uses a part of it.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod noise;
pub mod plugins;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AppId, AppSource, AudioApp, Device, DeviceId, Direction,
    MicPermission, MicRoute, OutputTarget, Platform, PlatformError, ProcessorFactory, StreamFormat,
    StreamState, StreamStats, VirtualCable, MIC_SAMPLE_RATE,
};
use quietbus_core::processor::BlockProcessor;
use quietbus_mixer::{AppSnapshot, Condition, Mixer, Store, StripId};

pub use noise::FakeNoise;

/// What a pretend stream is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Mic(MicRoute),
    Bus(OutputTarget),
    App(AppSource),
}

struct Open {
    id: usize,
    kind: Kind,
    state: StreamState,
    processor: Box<dyn BlockProcessor>,
}

pub struct World {
    changes: u64,
    pub devices: Vec<Device>,
    pub apps: Vec<AudioApp>,
    pub cable: Option<VirtualCable>,
    pub method: AppAudioMethod,
    pub permission: MicPermission,
    pub times_asked: usize,
    pub app_rate: f32,
    /// What the next attempts to open something answer.
    pub mic_error: Option<PlatformError>,
    pub bus_error: Option<PlatformError>,
    pub app_error: Option<(AppId, PlatformError)>,
    pub listing_error: Option<PlatformError>,
    /// Every attempt so far, also failed ones.
    pub attempts: Vec<Kind>,
    /// Names of dropped streams, in order.
    pub dropped: Vec<&'static str>,
    open: Vec<Open>,
    next_id: usize,
    /// Stopping the mic hangs, as a broken driver does.
    pub mic_never_stops: bool,
    /// A stop hangs now.
    pub is_stuck: bool,
}

/// Clones share one computer.
#[derive(Clone)]
pub struct Computer(Arc<Mutex<World>>);

pub fn device(id: &str, direction: Direction, channels: u16) -> Device {
    Device {
        id: DeviceId(id.into()),
        name: id.into(),
        direction,
        channels,
        is_virtual: id.starts_with("Virtual"),
        is_default: id == "Built-in",
    }
}

pub fn app(name: &str) -> AudioApp {
    AudioApp {
        id: AppId(format!("app.{name}")),
        name: name.into(),
        is_playing: true,
    }
}

pub fn strip_of(name: &str) -> StripId {
    StripId::App(app(name).id)
}

impl Computer {
    /// A built-in mic, a two-input interface, speakers, the virtual mic and
    /// two apps.
    pub fn new() -> Self {
        let cable = VirtualCable {
            playback: device("Virtual in", Direction::Output, 1),
            recording: device("Virtual out", Direction::Input, 1),
        };
        Self(Arc::new(Mutex::new(World {
            changes: 1,
            devices: vec![
                device("Built-in", Direction::Input, 1),
                device("Interface", Direction::Input, 2),
                device("Speakers", Direction::Output, 2),
                cable.playback.clone(),
                cable.recording.clone(),
            ],
            apps: vec![app("Discord"), app("Spotify")],
            cable: Some(cable),
            method: AppAudioMethod::CaptureAndMute,
            permission: MicPermission::Granted,
            times_asked: 0,
            app_rate: MIC_SAMPLE_RATE,
            mic_error: None,
            bus_error: None,
            app_error: None,
            listing_error: None,
            attempts: Vec::new(),
            dropped: Vec::new(),
            open: Vec::new(),
            next_id: 0,
            mic_never_stops: false,
            is_stuck: false,
        })))
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    /// Changes devices or apps the way the system would report it.
    pub fn change(&self, edit: impl FnOnce(&mut World)) {
        let mut world = self.world();
        edit(&mut world);
        world.changes += 1;
    }

    /// Makes this input the system's default.
    pub fn set_default_input(&self, name: &str) {
        self.change(|w| {
            let inputs = w.devices.iter_mut();
            for d in inputs.filter(|d| d.direction == Direction::Input) {
                d.is_default = d.id.0 == name;
            }
        });
    }

    /// Removes a device and ends its mic stream.
    pub fn unplug(&self, name: &str) {
        let id = DeviceId(name.into());
        self.end(
            PlatformError::DeviceNotFound(id.clone()),
            |kind| matches!(kind, Kind::Mic(route) if route.input == id),
        );
        self.change(|w| w.devices.retain(|d| d.id != id));
    }

    /// Ends the streams that match, as the system would.
    pub fn end(&self, error: PlatformError, matches: impl Fn(&Kind) -> bool) {
        self.set_state(StreamState::Ended(error), matches);
    }

    pub fn set_state(&self, state: StreamState, matches: impl Fn(&Kind) -> bool) {
        let mut world = self.world();
        for open in world.open.iter_mut().filter(|o| matches(&o.kind)) {
            open.state = state.clone();
        }
    }

    /// Everything that is open now.
    pub fn open(&self) -> Vec<Kind> {
        self.world().open.iter().map(|o| o.kind.clone()).collect()
    }

    pub fn mic_route(&self) -> Option<MicRoute> {
        self.open().into_iter().find_map(|kind| match kind {
            Kind::Mic(route) => Some(route),
            _ => None,
        })
    }

    pub fn mic_attempts(&self) -> usize {
        let world = self.world();
        let mics = world.attempts.iter().filter(|k| matches!(k, Kind::Mic(_)));
        mics.count()
    }

    pub fn is_open(&self, kind: &Kind) -> bool {
        self.open().contains(kind)
    }

    /// Runs audio through a stream, as its audio thread would.
    pub fn process(&self, matches: impl Fn(&Kind) -> bool, audio: &mut [f32]) {
        let mut world = self.world();
        let open = world.open.iter_mut().find(|o| matches(&o.kind)).unwrap();
        open.processor.process(audio);
    }

    /// Runs a constant level through a stream and returns the last sample.
    pub fn hear(&self, matches: impl Fn(&Kind) -> bool, level: f32) -> f32 {
        let mut audio = vec![level; 9_600];
        self.process(matches, &mut audio);
        audio.last().copied().unwrap()
    }

    fn start(
        &self,
        kind: Kind,
        error: Option<PlatformError>,
        mut factory: ProcessorFactory,
    ) -> Result<Stream, PlatformError> {
        self.world().attempts.push(kind.clone());
        if let Some(error) = error {
            return Err(error);
        }
        let format = match kind {
            Kind::Mic(_) => StreamFormat {
                sample_rate: MIC_SAMPLE_RATE,
                channels: 1,
            },
            _ => StreamFormat {
                sample_rate: self.world().app_rate,
                channels: 2,
            },
        };
        let processor = factory(format)?;
        let mut world = self.world();
        world.next_id += 1;
        let id = world.next_id;
        world.open.push(Open {
            id,
            kind,
            state: StreamState::Running,
            processor,
        });
        Ok(Stream(self.clone(), id))
    }
}

struct Stream(Computer, usize);

impl ActiveStream for Stream {
    fn stats(&self) -> StreamStats {
        let world = self.0.world();
        let open = world.open.iter().find(|o| o.id == self.1).unwrap();
        StreamStats {
            dropouts: 2,
            latency_ms: 5.0 + open.processor.latency_frames() as f32 / 48.0,
        }
    }

    fn state(&self) -> StreamState {
        let world = self.0.world();
        let open = world.open.iter().find(|o| o.id == self.1).unwrap();
        open.state.clone()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let is_mic = |o: &Open| o.id == self.1 && matches!(o.kind, Kind::Mic(_));
        let hangs = {
            let mut world = self.0.world();
            let hangs = world.mic_never_stops && world.open.iter().any(is_mic);
            world.is_stuck |= hangs;
            hangs
        };
        if hangs {
            loop {
                std::thread::park();
            }
        }
        let mut world = self.0.world();
        let place = world.open.iter().position(|o| o.id == self.1).unwrap();
        let name = match world.open.remove(place).kind {
            Kind::Mic(_) => "mic",
            Kind::Bus(_) => "bus",
            Kind::App(_) => "app",
        };
        world.dropped.push(name);
    }
}

impl AppBus for Stream {
    fn add_app(
        &mut self,
        source: AppSource,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        let id = match &source {
            AppSource::App(id) | AppSource::AppThroughCable { app: id, .. } => Some(id.clone()),
            AppSource::Cable(_) => None,
        };
        let error = self.0.world().app_error.clone();
        let error = error.filter(|(app, _)| Some(app) == id.as_ref());
        let error = error.map(|(_, error)| error);
        Ok(Box::new(self.0.start(
            Kind::App(source),
            error,
            processor,
        )?))
    }
}

impl Platform for Computer {
    fn app_audio_method(&self) -> AppAudioMethod {
        self.world().method
    }

    fn changes(&self) -> u64 {
        self.world().changes
    }

    fn devices(&self) -> Result<Vec<Device>, PlatformError> {
        let world = self.world();
        let error = world.listing_error.clone();
        error.map_or_else(|| Ok(world.devices.clone()), Err)
    }

    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError> {
        Ok(self.world().apps.clone())
    }

    fn virtual_mic(&self) -> Result<Option<VirtualCable>, PlatformError> {
        Ok(self.world().cable.clone())
    }

    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError> {
        let world = self.world();
        let is_cable = |d: &&Device| d.id.0 == "Virtual apps";
        let cables = world.devices.iter().filter(is_cable);
        Ok(cables
            .map(|d| VirtualCable {
                playback: d.clone(),
                recording: d.clone(),
            })
            .collect())
    }

    fn mic_permission(&self) -> MicPermission {
        self.world().permission
    }

    fn request_mic_permission(&self) -> Result<(), PlatformError> {
        self.world().times_asked += 1;
        Ok(())
    }

    fn start_mic(
        &self,
        route: MicRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        let error = self.world().mic_error.clone();
        Ok(Box::new(self.start(Kind::Mic(route), error, processor)?))
    }

    fn open_app_bus(
        &self,
        output: OutputTarget,
        master: ProcessorFactory,
    ) -> Result<Box<dyn AppBus>, PlatformError> {
        let error = self.world().bus_error.clone();
        Ok(Box::new(self.start(Kind::Bus(output), error, master)?))
    }
}

/// A mixer that remembers nothing.
pub fn mixer(computer: &Computer) -> (Mixer, Arc<FakeNoise>) {
    let noise = Arc::new(FakeNoise::default());
    let mixer = Mixer::new(Box::new(computer.clone()), noise.clone(), None);
    (mixer, noise)
}

/// A mixer that saves in this folder.
pub fn saving_mixer(computer: &Computer, folder: &Path) -> (Mixer, Arc<FakeNoise>) {
    let noise = Arc::new(FakeNoise::default());
    let store = Some(Store::in_folder(folder));
    let mut mixer = Mixer::new(Box::new(computer.clone()), noise.clone(), store);
    mixer.tick();
    (mixer, noise)
}

/// A folder no other test uses, inside Cargo's own build folder.
pub fn new_folder() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let since = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mixer-{since}-{number}"));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

pub fn app_strip(mixer: &Mixer, name: &str) -> Option<AppSnapshot> {
    mixer.snapshot().apps.into_iter().find(|a| a.name == name)
}

pub fn mic_problem(mixer: &Mixer) -> String {
    match mixer.snapshot().mic.strip.condition {
        Condition::Problem(text) => text,
        other => format!("no problem: {other:?}"),
    }
}
