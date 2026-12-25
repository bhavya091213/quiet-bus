//! What an operating system backend must provide.

use std::fmt;

use crate::processor::BlockProcessor;

/// The rate every mic processor runs at. Neural models are trained for it, and
/// the backend resamples for clock drift anyway.
pub const MIC_SAMPLE_RATE: f32 = 48_000.0;

/// Stable identifier for an audio device, as the OS reports it.
///
/// One device that records and plays appears twice in [`Platform::devices`]
/// with the same id, so key any map by id and [`Direction`] together.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(pub String);

/// Stable identity of an app: its bundle id on macOS, its executable path or
/// app user model id on Windows. Saved settings are matched by it.
///
/// It covers every process of the app, including helpers that start later. The
/// backend finds the processes and follows them as they come and go.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AppId(pub String);

/// Whether a device records or plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// A microphone or line input.
    Input,
    /// Speakers, headphones or a virtual cable's playback side.
    Output,
}

/// One audio device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Identifier to pass back when opening a stream.
    pub id: DeviceId,
    /// Name to show the user.
    pub name: String,
    /// Records or plays.
    pub direction: Direction,
    /// Number of channels the device offers.
    pub channels: u16,
    /// True for software devices such as virtual cables.
    pub is_virtual: bool,
    /// True when the system uses it by default for its direction.
    pub is_default: bool,
}

/// Both ends of one virtual cable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualCable {
    /// The end that is played into.
    pub playback: Device,
    /// The end other apps record from. Its name is the one to show the user.
    pub recording: Device,
}

impl VirtualCable {
    /// Refuses to read from this cable. Backends call it on the mic cable for
    /// every mic input and app cable, or the call would hear its own output.
    ///
    /// # Errors
    /// [`PlatformError::Unsupported`] when `source` is either end.
    pub fn reject_as_source(&self, source: &DeviceId) -> Result<(), PlatformError> {
        if *source == self.playback.id || *source == self.recording.id {
            return Err(PlatformError::Unsupported(
                "the virtual mic cannot also be a source".into(),
            ));
        }
        Ok(())
    }
}

/// One app that has an audio session. Quietbus itself is never listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioApp {
    /// Identifier to pass back when opening a stream.
    pub id: AppId,
    /// Name to show the user.
    pub name: String,
    /// True while any of its processes is playing.
    pub is_playing: bool,
}

/// How this OS can replace an app's audio with a processed version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppAudioMethod {
    /// The OS can capture an app and mute the original (macOS process taps).
    CaptureAndMute,
    /// The app must play into a virtual cable first (Windows).
    ThroughVirtualCable,
}

/// Where app audio is taken from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppSource {
    /// Directly from the app. Needs [`AppAudioMethod::CaptureAndMute`].
    App(AppId),
    /// One app that plays into a virtual cable nobody listens to, captured on
    /// its own. One cable can serve many apps. Windows only.
    AppThroughCable {
        /// The app to capture.
        app: AppId,
        /// Playback side of the cable that keeps the original silent.
        cable: DeviceId,
    },
    /// Everything played into a virtual cable, by its recording side. The
    /// fallback when an app cannot be captured on its own.
    Cable(DeviceId),
}

/// Mic in, processed mic out to the device other apps select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicRoute {
    /// The real microphone or audio interface.
    pub input: DeviceId,
    /// Zero-based input channel. An interface's second jack is usually 1.
    pub input_channel: u16,
    /// Playback side of the virtual microphone.
    pub virtual_mic: DeviceId,
}

/// Where the user hears app audio.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OutputTarget {
    /// The system's default output. The bus moves when the default changes.
    #[default]
    SystemDefault,
    /// One device, whatever the default is.
    Device {
        /// The device to play on.
        id: DeviceId,
        /// Zero-based first channel of the stereo pair. `None` uses the pair
        /// the system prefers for this device.
        first_channel: Option<u16>,
    },
}

/// The format a stream was opened with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamFormat {
    /// Frames per second. Always [`MIC_SAMPLE_RATE`] for a mic route.
    pub sample_rate: f32,
    /// Interleaved channels: always 1 for a mic route and 2 for app audio. The
    /// backend mixes surround down and places stereo on the output's channels.
    pub channels: u16,
}

/// Live health numbers for a stream.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamStats {
    /// Times audio was late or lost since the stream started.
    pub dropouts: u64,
    /// Input-to-output delay including device buffers, in milliseconds. An app
    /// strip leaves out the shared output, whose delay its [`AppBus`] reports:
    /// add the two for what the user hears.
    pub latency_ms: f32,
}

/// What a stream is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamState {
    /// Opening devices, or waiting for the user to answer a permission prompt.
    Starting,
    /// Audio is flowing.
    Running,
    /// Only exact zeros arrive although the source says it is playing. On macOS
    /// this usually means app capture was not allowed; no call reports that.
    /// The backend must unmute the original while in this state.
    NoSignal,
    /// Over for good, and why. Drop the stream and start a new one.
    Ended(PlatformError),
}

/// Whether the user allows microphone access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicPermission {
    /// Allowed.
    Granted,
    /// Refused, or blocked by policy. Only system settings can change it.
    Denied,
    /// The user has not been asked.
    NotDetermined,
    /// This system cannot say.
    Unknown,
}

/// Why a platform call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlatformError {
    /// This backend has not built the feature yet.
    NotImplemented(&'static str),
    /// The device was unplugged or never existed.
    DeviceNotFound(DeviceId),
    /// The user has not allowed microphone or audio capture access.
    PermissionDenied,
    /// The route needs something this OS cannot do.
    Unsupported(String),
    /// Anything else the OS reported.
    Os(String),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented(what) => write!(f, "{what} is not built yet"),
            Self::DeviceNotFound(id) => write!(f, "audio device {} was not found", id.0),
            Self::PermissionDenied => write!(f, "audio access was not allowed"),
            Self::Unsupported(why) => write!(f, "not supported on this system: {why}"),
            Self::Os(why) => write!(f, "the system reported an audio error: {why}"),
        }
    }
}

impl std::error::Error for PlatformError {}

/// Builds the processor once the real stream format is known.
///
/// It may allocate, so backends never call it on an audio thread. They call it
/// again when the format changes while running, such as a headset switching to
/// its call mode, and replace the old processor with the new one.
pub type ProcessorFactory =
    Box<dyn FnMut(StreamFormat) -> Result<Box<dyn BlockProcessor>, PlatformError> + Send>;

/// A running stream. Dropping it stops the audio.
///
/// To change the noise model or compute target, drop the stream and start it
/// again. Everything in `StripSettings` changes live.
pub trait ActiveStream: Send {
    /// Current health numbers.
    fn stats(&self) -> StreamStats;

    /// Whether audio is flowing. Cheap enough to poll from the UI.
    fn state(&self) -> StreamState;
}

/// One output that app strips are mixed into. Dropping it stops every strip.
///
/// The master processor hears the sum, so a limiter there catches peaks that
/// only appear when apps are added together.
///
/// Its own [`StreamStats::latency_ms`] is the delay all strips share: the master
/// processor, the output's buffers and the output device.
pub trait AppBus: ActiveStream {
    /// Adds an app. Dropping the returned stream removes it from the mix and,
    /// on macOS, lets the original be heard again.
    ///
    /// # Errors
    /// Fails when the source is missing, not permitted or unsupported.
    fn add_app(
        &mut self,
        source: AppSource,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError>;
}

/// An operating system backend.
///
/// Rules for both platforms:
/// - Convert to `f32` and resample if the two devices differ. Each device has
///   its own clock, so join them with [`clock_bridge`](crate::bridge::clock_bridge).
/// - Never call the processor from more than one thread at a time.
/// - When a device disappears, end the stream cleanly and report it through
///   [`ActiveStream::state`]. Rebuild for a new format without ending it.
/// - Turn on flush-to-zero in the audio thread, so silence costs no more than
///   sound.
pub trait Platform: Send {
    /// How app audio can be processed here.
    fn app_audio_method(&self) -> AppAudioMethod;

    /// A number that grows whenever the devices or apps change. The UI polls
    /// it and lists them again only when it moved.
    fn changes(&self) -> u64;

    /// Lists devices.
    ///
    /// # Errors
    /// Fails when the OS query fails.
    fn devices(&self) -> Result<Vec<Device>, PlatformError>;

    /// Lists apps that can play audio, one entry per app.
    ///
    /// # Errors
    /// Fails when the OS query fails.
    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError>;

    /// Finds the cable reserved for the mic, if one is installed.
    ///
    /// # Errors
    /// Fails when the OS query fails. A missing virtual mic is `Ok(None)`.
    fn virtual_mic(&self) -> Result<Option<VirtualCable>, PlatformError>;

    /// Lists cables apps can play into, never the one from
    /// [`Platform::virtual_mic`]. Empty where apps are captured directly.
    ///
    /// # Errors
    /// Fails when the OS query fails.
    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError>;

    /// Whether the microphone may be used, without asking the user.
    fn mic_permission(&self) -> MicPermission;

    /// Asks the user for microphone access. Returns at once; poll
    /// [`Platform::mic_permission`] for the answer.
    ///
    /// # Errors
    /// Fails when the system cannot show the question.
    fn request_mic_permission(&self) -> Result<(), PlatformError>;

    /// Starts the microphone path.
    ///
    /// # Errors
    /// Fails when a device is missing, busy or not permitted, or when the input
    /// is the virtual mic ([`VirtualCable::reject_as_source`]).
    fn start_mic(
        &self,
        route: MicRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError>;

    /// Opens an output for app audio. `master` processes the finished mix.
    ///
    /// # Errors
    /// Fails like [`Platform::start_mic`].
    fn open_app_bus(
        &self,
        output: OutputTarget,
        master: ProcessorFactory,
    ) -> Result<Box<dyn AppBus>, PlatformError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_virtual_mic_cannot_feed_itself() {
        let end = |id: &str, direction| Device {
            id: DeviceId(id.into()),
            name: id.into(),
            direction,
            channels: 2,
            is_virtual: true,
            is_default: false,
        };
        let cable = VirtualCable {
            playback: end("cable-in", Direction::Output),
            recording: end("cable-out", Direction::Input),
        };
        for id in ["cable-in", "cable-out"] {
            assert!(cable.reject_as_source(&DeviceId(id.into())).is_err());
        }
        assert!(cable.reject_as_source(&DeviceId("usb-mic".into())).is_ok());
    }
}
