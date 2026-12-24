//! The mixer behind the window: strips, streams and what can go wrong.
//!
//! Nothing here knows about drawing, so closing the window changes nothing.

use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

use quietbus_core::denoise::DenoiseSettings;
use quietbus_core::platform::{
    ActiveStream, AppBus, AudioApp, DeviceId, Direction, Platform, PlatformError, StreamState,
    VirtualCable,
};

use crate::noise::NoiseLibrary;
use crate::strip::Strip;

const MIC_REFUSED: &str = "Allow Quietbus to use the microphone in system settings.";
const NO_SIGNAL: &str = "No sound arrives. Allow audio capture in system settings.";

/// One mic input the user can pick: a device and one of its channels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicChoice {
    /// The device.
    pub device: DeviceId,
    /// Zero-based channel.
    pub channel: u16,
    /// What to show.
    pub label: String,
}

/// What a strip is doing, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    /// Not running because the user has not asked for it.
    Off,
    /// Opening.
    Starting,
    /// Audio flows.
    Running,
    /// Not running, and what to do about it.
    Problem(String),
}

mod apps;
mod mic;

type Counter = Arc<Mutex<Option<Arc<AtomicU32>>>>;

/// The microphone strip.
pub struct Mic {
    /// Sound settings.
    pub strip: Strip,
    /// Noise removal settings.
    pub noise: DenoiseSettings,
    choices: Vec<MicChoice>,
    chosen: Option<MicChoice>,
    cable: Option<VirtualCable>,
    wanted: bool,
    stream: Option<Box<dyn ActiveStream>>,
    problem: Option<String>,
    fallbacks: Counter,
    /// A copy of `noise` that a backend reads when it rebuilds the stream.
    shared_noise: Arc<Mutex<DenoiseSettings>>,
}

/// One app's strip.
pub struct App {
    /// The app as last listed.
    pub app: AudioApp,
    /// Sound settings. They stay when the app quits and comes back.
    pub strip: Strip,
    /// False after the app has quit.
    pub is_present: bool,
    /// The cable the user says this app plays into.
    sent_to: Option<DeviceId>,
    stream: Option<Box<dyn ActiveStream>>,
    problem: Option<String>,
}

/// Owns the platform and every stream.
pub struct Mixer {
    platform: Box<dyn Platform>,
    noise: Arc<dyn NoiseLibrary>,
    /// The changes covered by the last complete list of devices, and of apps.
    devices_seen: Option<u64>,
    apps_seen: Option<u64>,
    /// Why the last try to list them failed. The next tick tries again.
    devices_problem: Option<String>,
    app_list_problem: Option<String>,
    /// The microphone strip.
    pub mic: Mic,
    /// Every app seen so far. A place in this list never changes its app.
    pub apps: Vec<App>,
    apps_wanted: bool,
    /// Where apps must play first, on systems that need it.
    app_cable: Option<VirtualCable>,
    // Dropped after the strips that play into it.
    bus: Option<Box<dyn AppBus>>,
    apps_problem: Option<String>,
}

fn explain(error: &PlatformError) -> String {
    match error {
        PlatformError::PermissionDenied => MIC_REFUSED.into(),
        PlatformError::DeviceNotFound(_) => {
            "This device was unplugged. Plug it in or pick another.".into()
        }
        other => {
            let text = other.to_string();
            let mut letters = text.chars();
            letters.next().map_or(String::new(), |first| {
                format!("{}{}.", first.to_uppercase(), letters.as_str())
            })
        }
    }
}

fn condition(
    wanted: bool,
    stream: Option<&dyn ActiveStream>,
    problem: Option<&String>,
) -> Condition {
    if let Some(problem) = problem {
        return Condition::Problem(problem.clone());
    }
    match stream.map(ActiveStream::state) {
        None if wanted => Condition::Starting,
        None => Condition::Off,
        Some(StreamState::Starting) => Condition::Starting,
        Some(StreamState::Running) => Condition::Running,
        Some(StreamState::NoSignal) => Condition::Problem(NO_SIGNAL.into()),
        Some(StreamState::Ended(error)) => Condition::Problem(explain(&error)),
    }
}

/// Moves the reason out of a stream that ended, so the stream can be dropped.
fn collect_ended(stream: &mut Option<Box<dyn ActiveStream>>, problem: &mut Option<String>) {
    if let Some(StreamState::Ended(error)) = stream.as_ref().map(|s| s.state()) {
        *problem = Some(explain(&error));
        *stream = None;
    }
}

impl Mixer {
    /// Lists devices and apps. Starts no audio and asks for no permission.
    #[must_use]
    pub fn new(platform: Box<dyn Platform>, noise: Arc<dyn NoiseLibrary>) -> Self {
        let mut mixer = Self {
            platform,
            noise,
            devices_seen: None,
            apps_seen: None,
            devices_problem: None,
            app_list_problem: None,
            mic: Mic {
                strip: Strip::for_mic(),
                noise: DenoiseSettings::default(),
                choices: Vec::new(),
                chosen: None,
                cable: None,
                wanted: false,
                stream: None,
                problem: None,
                fallbacks: Counter::default(),
                shared_noise: Arc::default(),
            },
            apps: Vec::new(),
            apps_wanted: false,
            app_cable: None,
            bus: None,
            apps_problem: None,
        };
        mixer.tick();
        mixer
    }

    /// The noise removers this mixer uses.
    #[must_use]
    pub fn noise_library(&self) -> &dyn NoiseLibrary {
        self.noise.as_ref()
    }

    /// Keeps up with devices, apps and permissions. Call about once a second,
    /// also while the window is closed. Returns true when the lists changed.
    pub fn tick(&mut self) -> bool {
        collect_ended(&mut self.mic.stream, &mut self.mic.problem);
        for app in &mut self.apps {
            collect_ended(&mut app.stream, &mut app.problem);
        }
        if let Some(StreamState::Ended(error)) = self.bus.as_ref().map(|b| b.state()) {
            self.close_bus();
            self.apps_problem = Some(explain(&error));
        }
        let changes = self.platform.changes();
        let mut changed = false;
        // A complete list means something was plugged in or started, so what
        // failed before is worth another try. An incomplete one is read again
        // on the next tick, and what was known stays.
        if self.devices_seen != Some(changes) {
            self.devices_problem = self.list_devices().err().map(|e| explain(&e));
            if self.devices_problem.is_none() {
                self.devices_seen = Some(changes);
                self.mic.problem = None;
                changed = true;
            }
        }
        if self.apps_seen != Some(changes) {
            self.app_list_problem = self.list_apps().err().map(|e| explain(&e));
            if self.app_list_problem.is_none() {
                self.apps_seen = Some(changes);
                self.apps_problem = None;
                self.apps.iter_mut().for_each(|app| app.problem = None);
                changed = true;
            }
        }
        self.keep_mic_running();
        self.keep_apps_running();
        changed
    }

    fn list_devices(&mut self) -> Result<(), PlatformError> {
        let cable = self.platform.virtual_mic()?;
        let devices = self.platform.devices()?;
        self.mic.cable = cable;
        self.mic.choices = mic::mic_choices(&devices, self.mic.cable.as_ref());
        if self.mic.chosen.is_none() {
            let default = devices
                .iter()
                .find(|d| d.is_default && d.direction == Direction::Input);
            let is_default = |c: &&MicChoice| default.is_some_and(|d| d.id == c.device);
            let choices = &self.mic.choices;
            self.mic.chosen = choices.iter().find(is_default).or(choices.first()).cloned();
        }
        Ok(())
    }
}
