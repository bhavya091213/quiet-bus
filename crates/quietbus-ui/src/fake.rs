//! A pretend platform for development and tests. It opens no device, asks for
//! no permission and plays nothing.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quietbus_core::denoise::{DenoiseFailed, DenoiseSettings, Denoiser, NeuralModel};
use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AppId, AppSource, AudioApp, Device, DeviceId, Direction,
    MicPermission, MicRoute, OutputTarget, Platform, PlatformError, ProcessorFactory, StreamFormat,
    StreamState, StreamStats, VirtualCable, MIC_SAMPLE_RATE,
};
use quietbus_core::processor::BlockProcessor;

use crate::noise::{NoiseLibrary, RoomSample};

/// Frames in one pretend audio block: 10 ms.
pub const BLOCK: usize = 480;
/// Pretend delay of the devices, without the processor.
const DEVICE_MS: f32 = 6.4;

struct Slot {
    id: u64,
    /// The app, or `None` for the mic.
    app: Option<AppId>,
    channels: usize,
    loudness: f32,
    processor: Box<dyn BlockProcessor>,
    ended: Option<PlatformError>,
}

struct World {
    changes: u64,
    devices: Vec<Device>,
    apps: Vec<AudioApp>,
    cable: Option<VirtualCable>,
    permission: MicPermission,
    method: AppAudioMethod,
    slots: Vec<Slot>,
    next_id: u64,
    mic_starts: usize,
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
            permission: MicPermission::Granted,
            method: AppAudioMethod::CaptureAndMute,
            slots: Vec::new(),
            next_id: 0,
            mic_starts: 0,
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

    /// Sets what the system says about microphone access.
    pub fn set_permission(&self, permission: MicPermission) {
        self.world().permission = permission;
    }

    /// Acts like Windows without a cable for apps.
    pub fn need_app_cable(&self) {
        self.world().method = AppAudioMethod::ThroughVirtualCable;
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
        }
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
            dropouts: 0,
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
        StreamStats::default()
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
        Ok(self.world().devices.clone())
    }

    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError> {
        Ok(self.world().apps.clone())
    }

    fn virtual_mic(&self) -> Result<Option<VirtualCable>, PlatformError> {
        Ok(self.world().cable.clone())
    }

    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError> {
        Ok(Vec::new())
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
        Ok(Box::new(FakeBus(self.clone())))
    }
}

/// Pretend noise removal: it only delays the audio, as a real model would.
#[derive(Debug, Default)]
pub struct FakeNoise {
    sampling: AtomicBool,
    /// Progress in percent. Grows each time the window asks.
    heard: AtomicU32,
}

impl NoiseLibrary for FakeNoise {
    fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        match model {
            NeuralModel::None => Some(0),
            NeuralModel::RnNoise => Some(960),
            NeuralModel::DeepFilterNet3 | NeuralModel::DpdfNet2 => Some(1_920),
            _ => None,
        }
    }

    fn has_accelerator(&self) -> bool {
        true
    }

    fn build(&self, settings: &DenoiseSettings) -> Result<Option<Box<dyn Denoiser>>, String> {
        let delay = self
            .latency_frames(settings.model)
            .ok_or("This model is not in this build")?;
        Ok((delay > 0).then(|| Box::new(Delay(vec![0.0; delay].into())) as Box<dyn Denoiser>))
    }

    fn set_amounts(&self, _room: f32, _model: f32) {}

    fn sample_room(&self) {
        self.heard.store(0, Ordering::Relaxed);
        self.sampling.store(true, Ordering::Relaxed);
    }

    fn room_sample(&self) -> RoomSample {
        if !self.sampling.load(Ordering::Relaxed) {
            return RoomSample::Missing;
        }
        match self.heard.load(Ordering::Relaxed) {
            100.. => RoomSample::Ready,
            percent => {
                self.heard.fetch_add(4, Ordering::Relaxed);
                RoomSample::Listening(percent as f32 / 100.0)
            }
        }
    }
}

struct Delay(VecDeque<f32>);

impl Denoiser for Delay {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        for (x, y) in input.iter().zip(output) {
            self.0.push_back(*x);
            *y = self.0.pop_front().unwrap_or(0.0);
        }
        Ok(())
    }

    fn latency_frames(&self) -> usize {
        self.0.len()
    }

    fn sample_rate(&self) -> f32 {
        MIC_SAMPLE_RATE
    }

    fn reset(&mut self) {
        self.0.iter_mut().for_each(|s| *s = 0.0);
    }
}
