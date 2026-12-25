//! macOS backend, built on Core Audio. Empty on other systems.
#![cfg(target_os = "macos")]

mod app_bus;
mod app_io;
mod app_stream;
mod apps;
mod devices;
mod hal;
mod io;
mod mic;
mod mic_io;
mod permission;
mod recovery;
mod session;
mod tap;
mod watch;
mod watchdog;

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AudioApp, Device, MicPermission, MicRoute, OutputTarget,
    Platform, PlatformError, ProcessorFactory, VirtualCable,
};

/// Core Audio implementation of [`Platform`].
#[derive(Debug, Default)]
pub struct MacPlatform;

impl Platform for MacPlatform {
    fn app_audio_method(&self) -> AppAudioMethod {
        AppAudioMethod::CaptureAndMute
    }

    fn changes(&self) -> u64 {
        watch::changes()
    }

    fn devices(&self) -> Result<Vec<Device>, PlatformError> {
        devices::list()
    }

    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError> {
        apps::list()
    }

    fn virtual_mic(&self) -> Result<Option<VirtualCable>, PlatformError> {
        Ok(devices::mic_cable(&devices::list()?))
    }

    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError> {
        // Apps are captured directly here, so they need no cable.
        Ok(Vec::new())
    }

    fn mic_permission(&self) -> MicPermission {
        permission::status()
    }

    fn request_mic_permission(&self) -> Result<(), PlatformError> {
        permission::request()
    }

    fn start_mic(
        &self,
        route: MicRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        mic::start(route, self.virtual_mic()?.as_ref(), processor)
    }

    fn open_app_bus(
        &self,
        output: OutputTarget,
        master: ProcessorFactory,
    ) -> Result<Box<dyn AppBus>, PlatformError> {
        app_bus::open(output, self.virtual_mic()?, master)
    }
}
