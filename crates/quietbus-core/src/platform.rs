//! What an operating system backend must provide.

use std::fmt;

use crate::processor::BlockProcessor;

/// Stable identifier for an audio device, as the OS reports it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(pub String);

/// Process identifier of an app that can play audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AppId(pub u32);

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
}

/// One app that has an audio session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioApp {
    /// Identifier to pass back when opening a stream.
    pub id: AppId,
    /// Name to show the user.
    pub name: String,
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
    /// From the recording side of a virtual cable the app plays into.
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

/// App audio in, processed audio out to the user's headphones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRoute {
    /// Where the audio comes from.
    pub source: AppSource,
    /// Where the user hears it.
    pub output: DeviceId,
}

/// The format a stream was opened with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamFormat {
    /// Frames per second.
    pub sample_rate: f32,
    /// Interleaved channels passed to the processor. Always 1 for a mic route.
    pub channels: u16,
}

/// Live health numbers for a stream.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamStats {
    /// Times audio was late or lost since the stream started.
    pub dropouts: u64,
    /// Input-to-output delay including device buffers, in milliseconds.
    pub latency_ms: f32,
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
/// It runs on the calling thread, before audio starts, so it may allocate.
pub type ProcessorFactory =
    Box<dyn FnOnce(StreamFormat) -> Result<Box<dyn BlockProcessor>, PlatformError> + Send>;

/// A running stream. Dropping it stops the audio.
pub trait ActiveStream: Send {
    /// Current health numbers.
    fn stats(&self) -> StreamStats;
}

/// An operating system backend.
///
/// Rules for both platforms:
/// - Convert to `f32` and resample if the two devices differ. Each device has
///   its own clock, so correct for drift between them.
/// - Never call the processor from more than one thread at a time.
/// - When a device disappears, end the stream cleanly and report it.
pub trait Platform: Send {
    /// How app audio can be processed here.
    fn app_audio_method(&self) -> AppAudioMethod;

    /// Lists devices.
    ///
    /// # Errors
    /// Fails when the OS query fails.
    fn devices(&self) -> Result<Vec<Device>, PlatformError>;

    /// Lists apps that can play audio.
    ///
    /// # Errors
    /// Fails when the OS query fails.
    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError>;

    /// Finds the playback side of an installed virtual mic, if there is one.
    ///
    /// # Errors
    /// Fails when the OS query fails. A missing virtual mic is `Ok(None)`.
    fn virtual_mic(&self) -> Result<Option<Device>, PlatformError>;

    /// Starts the microphone path.
    ///
    /// # Errors
    /// Fails when a device is missing, busy or not permitted.
    fn start_mic(
        &self,
        route: MicRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError>;

    /// Starts processing one app's audio.
    ///
    /// # Errors
    /// Fails like [`Platform::start_mic`], or when the source is unsupported.
    fn start_app(
        &self,
        route: AppRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError>;
}
