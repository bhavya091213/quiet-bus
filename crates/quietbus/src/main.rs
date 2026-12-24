//! `quietbus`: prints what this computer's audio backend can do.

use std::process::ExitCode;

#[cfg(any(target_os = "macos", windows))]
use quietbus_core::platform::{Platform, PlatformError};

#[cfg(target_os = "macos")]
use quietbus_macos::MacPlatform as CurrentPlatform;
#[cfg(windows)]
use quietbus_windows::WindowsPlatform as CurrentPlatform;

#[cfg(any(target_os = "macos", windows))]
fn main() -> ExitCode {
    match report(&CurrentPlatform) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("quietbus: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() -> ExitCode {
    eprintln!("quietbus: only macOS and Windows are supported");
    ExitCode::FAILURE
}

#[cfg(any(target_os = "macos", windows))]
fn report(platform: &impl Platform) -> Result<(), PlatformError> {
    println!("app audio method: {:?}", platform.app_audio_method());
    for device in platform.devices()? {
        println!("{:?}: {}", device.direction, device.name);
    }
    match platform.virtual_mic()? {
        Some(cable) => println!("virtual mic: {}", cable.recording.name),
        None => println!("virtual mic: not installed"),
    }
    Ok(())
}
