//! Connects the [`Platform`] interface to the modules that do the work.

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AudioApp, Device, MicPermission, MicRoute, OutputTarget,
    Platform, PlatformError, ProcessorFactory, VirtualCable,
};

use crate::{apps, bus, devices, mic, watch};

/// WASAPI implementation of [`Platform`].
#[derive(Debug, Default)]
pub struct WindowsPlatform;

impl Platform for WindowsPlatform {
    fn app_audio_method(&self) -> AppAudioMethod {
        AppAudioMethod::ThroughVirtualCable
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
        devices::virtual_mic()
    }

    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError> {
        devices::app_cables()
    }

    fn mic_permission(&self) -> MicPermission {
        mic::permission()
    }

    fn request_mic_permission(&self) -> Result<(), PlatformError> {
        mic::request_permission()
    }

    fn start_mic(
        &self,
        route: MicRoute,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        mic::start(route, processor)
    }

    fn open_app_bus(
        &self,
        output: OutputTarget,
        master: ProcessorFactory,
    ) -> Result<Box<dyn AppBus>, PlatformError> {
        bus::open(output, master)
    }
}
