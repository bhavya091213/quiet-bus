//! `quietbus`: lists this computer's audio devices, runs the mic path
//! and limits an app.

use std::process::ExitCode;

#[cfg(any(target_os = "macos", windows))]
mod app;
#[cfg(any(target_os = "macos", windows, test))]
mod args;
#[cfg(any(target_os = "macos", windows))]
mod mic;

#[cfg(any(target_os = "macos", windows))]
use quietbus_core::platform::{Platform, PlatformError};

#[cfg(target_os = "macos")]
use quietbus_macos::MacPlatform as CurrentPlatform;
#[cfg(windows)]
use quietbus_windows::WindowsPlatform as CurrentPlatform;

#[cfg(any(target_os = "macos", windows))]
fn main() -> ExitCode {
    let result = match args::parse(std::env::args().skip(1)) {
        Ok(args::Command::Report) => report(&CurrentPlatform).map_err(|e| e.to_string()),
        Ok(args::Command::Mic(choice)) => mic::run(&CurrentPlatform, &choice),
        Ok(args::Command::App(app)) => app::run(&CurrentPlatform, &app),
        Ok(args::Command::Help) => {
            println!("{}", args::USAGE);
            Ok(())
        }
        Err(error) => Err(format!("{error}\n{}", args::USAGE)),
    };
    match result {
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
    println!("mic permission: {:?}", platform.mic_permission());
    for device in platform.devices()? {
        println!(
            "{:?}: {} ({} channels{}) id={}",
            device.direction,
            device.name,
            device.channels,
            if device.is_default { ", default" } else { "" },
            device.id.0
        );
    }
    match platform.virtual_mic()? {
        Some(cable) => println!("virtual mic: {}", cable.recording.name),
        None => println!("virtual mic: not installed"),
    }
    match platform.audio_apps() {
        Ok(apps) => {
            for app in apps {
                let playing = if app.is_playing { " (playing)" } else { "" };
                println!("App: {}{playing} id={}", app.name, app.id.0);
            }
        }
        Err(error) => println!("apps: {error}"),
    }
    Ok(())
}
