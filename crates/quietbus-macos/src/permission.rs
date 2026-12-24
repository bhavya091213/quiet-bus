//! Microphone permission.
#![allow(unsafe_code)] // AVFoundation is an Objective-C framework.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use quietbus_core::platform::{MicPermission, PlatformError};

/// Never shows a prompt.
pub fn status() -> MicPermission {
    // SAFETY: a constant exported by the framework, set before main runs.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return MicPermission::Unknown;
    };
    // SAFETY: a thread-safe class method with a valid media type.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => MicPermission::Granted,
        AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted => MicPermission::Denied,
        AVAuthorizationStatus::NotDetermined => MicPermission::NotDetermined,
        _ => MicPermission::Unknown,
    }
}

/// Shows the system's question and returns at once.
///
/// macOS stops an app bundle that asks without `NSMicrophoneUsageDescription`
/// in its Info.plist. A command-line run asks in the terminal's name.
pub fn request() -> Result<(), PlatformError> {
    // SAFETY: as in `status`.
    let audio = unsafe { AVMediaTypeAudio }
        .ok_or_else(|| PlatformError::Os("asking for the microphone is not possible".into()))?;
    // Callers poll `status`, so the answer itself is not needed.
    let answered = RcBlock::new(|_granted: Bool| {});
    // SAFETY: the framework copies the block, which captures nothing.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &answered) };
    Ok(())
}
