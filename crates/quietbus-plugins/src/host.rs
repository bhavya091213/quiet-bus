//! What every plugin format must provide. VST3 is the first; CLAP, Audio Units
//! or a separate plugin process can be added behind the same two traits.

use std::ffi::c_void;
use std::fmt;

/// Longest block a plugin is ever given. Longer ones are split.
pub const MAX_BLOCK_FRAMES: usize = 1_024;
/// A plugin that reports more delay than this is refused (10 s at 48 kHz).
pub const MAX_LATENCY_FRAMES: usize = 480_000;

/// The stream a plugin is prepared for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioConfig {
    /// Frames per second.
    pub sample_rate: f32,
    /// 1 for a mic strip, 2 for an app strip.
    pub channels: usize,
}

/// One setting of a plugin. Values run from 0.0 to 1.0.
#[derive(Clone, Debug, PartialEq)]
pub struct ParameterInfo {
    /// Stable number of the parameter.
    pub id: u32,
    /// Name to show.
    pub name: String,
    /// Unit to show, often empty.
    pub unit: String,
    /// Value a fresh plugin starts with.
    pub default: f64,
}

/// What a plugin asked for since the last check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    /// Its delay or channel layout changed: prepare the chain again.
    pub restart: bool,
    /// It must be removed and loaded again.
    pub reload: bool,
    /// Its editor wants this size, in pixels.
    pub editor_size: Option<(u32, u32)>,
}

/// Why the plugin did not process a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessError {
    /// The UI thread has taken the plugin back.
    Detached,
    /// The plugin returned an error.
    Failed,
}

/// The audio-thread half of a plugin. Our side of `process` must follow the
/// audio thread rules; the plugin's own code is outside our control.
pub trait PluginProcessor: Send {
    /// Processes `frames` (at most [`MAX_BLOCK_FRAMES`]) of interleaved audio
    /// from `input` into `output`.
    ///
    /// # Errors
    /// On an error the content of `output` is meaningless.
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), ProcessError>;
}

/// A plugin that is ready to play.
pub struct Activated {
    /// Goes to the audio thread.
    pub processor: Box<dyn PluginProcessor>,
    /// Delay the plugin reports, in frames.
    pub latency_frames: usize,
}

/// The UI-thread half of a plugin. Implementations must stay safe when the
/// processor is still in use on the audio thread during any of these calls.
pub trait PluginInstance {
    /// Name to show.
    fn name(&self) -> &str;

    /// Prepares the plugin, replacing any earlier processor. This also answers
    /// a waiting [`Requests::restart`], but no other request.
    ///
    /// # Errors
    /// Fails when the plugin refuses the format or reports an absurd delay.
    fn activate(&mut self, config: AudioConfig) -> Result<Activated, PluginError>;

    /// Takes the plugin back from the audio thread and stops it.
    ///
    /// # Errors
    /// Fails when the plugin is stuck inside its own processing.
    fn deactivate(&mut self) -> Result<(), PluginError>;

    /// Lists the settings.
    fn parameters(&self) -> Vec<ParameterInfo>;

    /// Current value of a setting.
    fn parameter(&self, id: u32) -> f64;

    /// Changes a setting. Never makes the audio thread wait.
    ///
    /// # Errors
    /// Fails for an unknown setting or a value outside 0.0 to 1.0.
    fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), PluginError>;

    /// Everything needed to restore the plugin later, as opaque bytes.
    ///
    /// # Errors
    /// Fails when the plugin cannot save.
    fn save_state(&self) -> Result<Vec<u8>, PluginError>;

    /// Restores bytes from [`PluginInstance::save_state`].
    ///
    /// # Errors
    /// Fails when the bytes are damaged or belong to another plugin.
    fn restore_state(&mut self, state: &[u8]) -> Result<(), PluginError>;

    /// Returns and clears what the plugin asked for.
    fn take_requests(&mut self) -> Requests;

    /// Shows the plugin's editor inside a view and returns its size in pixels.
    ///
    /// # Safety
    /// `parent` must be a live `NSView` (macOS) or `HWND` (Windows) of the UI
    /// thread, and outlive the editor.
    ///
    /// # Errors
    /// Fails when the plugin has no editor.
    #[allow(unsafe_code)] // The caller must vouch for a raw window handle.
    unsafe fn open_editor(&mut self, parent: *mut c_void) -> Result<(u32, u32), PluginError>;

    /// Closes the editor. Call it before destroying the parent view.
    fn close_editor(&mut self);
}

/// Why a plugin call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PluginError {
    /// The file could not be loaded as a plugin.
    Load(String),
    /// The plugin cannot run with this format or feature.
    Unsupported(String),
    /// A call into the plugin failed; names the call.
    Call(&'static str),
    /// The plugin reported an impossible delay, in frames.
    Latency(usize),
    /// There is no such setting, or the value is out of range.
    Parameter(u32),
    /// The saved state is damaged or belongs to another plugin.
    State,
    /// The plugin never returned from processing.
    Stuck,
    /// The rack has no such slot.
    NoSuchSlot,
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(why) => write!(f, "the plugin could not be loaded: {why}"),
            Self::Unsupported(why) => write!(f, "the plugin cannot be used here: {why}"),
            Self::Call(call) => write!(f, "the plugin failed in {call}"),
            Self::Latency(frames) => {
                write!(f, "the plugin reports a delay of {frames} frames")
            }
            Self::Parameter(id) => write!(f, "setting {id} does not accept that value"),
            Self::State => write!(f, "the saved plugin settings do not fit this plugin"),
            Self::Stuck => write!(f, "the plugin is stuck and was left behind"),
            Self::NoSuchSlot => write!(f, "that plugin is no longer in the list"),
        }
    }
}

impl std::error::Error for PluginError {}
