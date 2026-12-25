//! Errors as the user reads them: what is wrong and what to do.

use quietbus_core::platform::PlatformError;

pub(crate) const NO_VIRTUAL_MIC: &str = if cfg!(windows) {
    "The Quietbus mic is not installed. Install VB-CABLE to send your mic."
} else {
    "The Quietbus mic is not installed. Install the Quietbus Mic driver to send your mic."
};
pub(crate) const NO_MIC: &str = "No microphone found. Plug one in.";
pub(crate) const MIC_REFUSED: &str = "Allow Quietbus to use the microphone in system settings.";
pub(crate) const APPS_REFUSED: &str = "Allow Quietbus to capture audio in system settings.";
pub(crate) const MIC_SILENT: &str = "No sound arrives from this mic. Check its mute switch.";
pub(crate) const APP_SILENT: &str = if cfg!(target_os = "macos") {
    "No sound arrives. If it should be playing, allow Quietbus in System Settings, \
     Privacy & Security, Screen & System Audio Recording."
} else {
    "No sound arrives. Allow audio capture in system settings."
};
pub(crate) const NO_APP_CABLE: &str = "Install a second virtual cable to mix apps.";
pub(crate) const OUTPUT_IS_MIC: &str =
    "This output is the virtual mic, so a call would hear your apps. Pick another.";
pub(crate) const MIC_IS_OFF: &str = "Turn on Send my mic first.";
pub(crate) const MIC_CHANGED: &str = "The mic changed while listening. Sample the room again.";
pub(crate) const ROOM_IS_OFF: &str = "Turn on Fan and hum first.";

/// `refused` is what to say when the user has not allowed access.
pub(crate) fn explain(error: &PlatformError, refused: &str) -> String {
    match error {
        PlatformError::PermissionDenied => refused.into(),
        PlatformError::DeviceNotFound(_) => {
            "This device was unplugged. Plug it in or pick another.".into()
        }
        other => sentence(&other.to_string()),
    }
}

pub(crate) fn not_connected(name: &str) -> String {
    format!("{name} is not connected. Plug it in or pick another.")
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or(String::new(), |first| {
        let first = first.to_uppercase();
        format!("{first}{}.", letters.as_str().trim_end_matches('.'))
    })
}
