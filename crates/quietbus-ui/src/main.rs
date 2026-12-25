//! Quietbus: the mixer window on this computer's real audio.
//!
//! Only one copy runs per user: starting it again shows the window of the first.
//! `--hidden` starts with only the tray icon. Nothing is mixed on a first run
//! until the user asks for it; later runs continue as they were left.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use quietbus_ui::StartOptions;

#[cfg(any(target_os = "macos", windows))]
fn make_mixer() -> quietbus_mixer::Mixer {
    #[cfg(target_os = "macos")]
    let platform = quietbus_macos::MacPlatform;
    #[cfg(windows)]
    let platform = quietbus_windows::WindowsPlatform;
    let noise = std::sync::Arc::new(quietbus_noise::NoiseRemoval::default());
    let store = quietbus_mixer::Store::in_config_folder();
    quietbus_mixer::Mixer::new(Box::new(platform), noise, store)
}

#[cfg(any(target_os = "macos", windows))]
fn main() -> ExitCode {
    let store = quietbus_mixer::Store::in_config_folder();
    let folder = store.and_then(|store| store.path().parent().map(Into::into));
    let options = StartOptions {
        folder,
        hidden: std::env::args().any(|word| word == "--hidden"),
        ..StartOptions::default()
    };
    match quietbus_ui::run(make_mixer, options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("quietbus: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() -> ExitCode {
    let _ = StartOptions::default();
    eprintln!("quietbus: this system is not supported");
    ExitCode::FAILURE
}
