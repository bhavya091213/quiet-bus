//! Windows backend, built on WASAPI. Empty on other systems.
#![cfg(windows)]

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AudioApp, Device, MicPermission, MicRoute, OutputTarget,
    Platform, PlatformError, ProcessorFactory, VirtualCable,
};

/// WASAPI implementation of [`Platform`].
#[derive(Debug, Default)]
pub struct WindowsPlatform;

impl Platform for WindowsPlatform {
    fn app_audio_method(&self) -> AppAudioMethod {
        AppAudioMethod::ThroughVirtualCable
    }

    fn changes(&self) -> u64 {
        0
    }

    fn devices(&self) -> Result<Vec<Device>, PlatformError> {
        Err(PlatformError::NotImplemented("listing devices"))
    }

    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError> {
        Err(PlatformError::NotImplemented("listing apps"))
    }

    fn virtual_mic(&self) -> Result<Option<VirtualCable>, PlatformError> {
        Err(PlatformError::NotImplemented("finding a virtual mic"))
    }

    fn app_cables(&self) -> Result<Vec<VirtualCable>, PlatformError> {
        Err(PlatformError::NotImplemented("listing cables"))
    }

    fn mic_permission(&self) -> MicPermission {
        MicPermission::Unknown
    }

    fn request_mic_permission(&self) -> Result<(), PlatformError> {
        Err(PlatformError::NotImplemented("asking for the microphone"))
    }

    fn start_mic(
        &self,
        _route: MicRoute,
        _processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        Err(PlatformError::NotImplemented("the mic path"))
    }

    fn open_app_bus(
        &self,
        _output: OutputTarget,
        _master: ProcessorFactory,
    ) -> Result<Box<dyn AppBus>, PlatformError> {
        Err(PlatformError::NotImplemented("app audio"))
    }
}
