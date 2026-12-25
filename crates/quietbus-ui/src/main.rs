//! Quietbus: the mixer window on this computer's real audio.
//!
//! Only one copy runs per user: starting it again shows the window of the first.
//! `--hidden` starts with only the tray icon. Nothing is mixed on a first run
//! until the user asks for it; later runs continue as they were left.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use quietbus_ui::StartOptions;

#[cfg(any(target_os = "macos", windows))]
fn make_mixer(board: std::sync::Arc<quietbus_mixer::PluginBoard>) -> quietbus_mixer::Mixer {
    #[cfg(target_os = "macos")]
    let platform = quietbus_macos::MacPlatform;
    #[cfg(windows)]
    let platform = quietbus_windows::WindowsPlatform;
    let noise = std::sync::Arc::new(quietbus_noise::NoiseRemoval::default());
    let store = quietbus_mixer::Store::in_config_folder();
    quietbus_mixer::Mixer::with_plugins(Box::new(platform), noise, store, board)
}

/// The installed plugins. The scanner sits in `Contents/Helpers` of the Mac
/// app, and beside this program everywhere else.
#[cfg(any(target_os = "macos", windows))]
fn plugins() -> quietbus_ui::Plugins {
    /// How long one file may take to open.
    const SCAN_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
    let name = format!("quietbus-plugin-scan{}", std::env::consts::EXE_SUFFIX);
    let program = std::env::current_exe().unwrap_or_default();
    let beside = program.with_file_name(&name);
    let bundled = program.parent().and_then(|folder| folder.parent());
    let bundled = bundled.map(|contents| contents.join("Helpers").join(&name));
    let scanner = bundled.filter(|file| file.is_file()).unwrap_or(beside);
    let library = quietbus_mixer::InstalledPlugins::new(scanner, SCAN_LIMIT);
    let store = quietbus_mixer::Store::in_config_folder();
    let marker = store.map(|store| store.path().with_file_name("starting-plugins.json"));
    quietbus_ui::Plugins::new(std::sync::Arc::new(library), marker)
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
    match quietbus_ui::run(make_mixer, plugins(), options) {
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
