//! macOS backend, built on Core Audio. Empty on other systems.
#![cfg(target_os = "macos")]

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppRoute, AudioApp, Device, MicRoute, Platform, PlatformError,
    ProcessorFactory,
};

/// Core Audio implementation of [`Platform`].
#[derive(Debug, Default)]
pub struct MacPlatform;

impl Platform for MacPlatform {
    fn app_audio_method(&self) -> AppAudioMethod {
        AppAudioMethod::CaptureAndMute
    }

    fn devices(&self) -> Result<Vec<Device>, PlatformError> {
        Err(PlatformError::NotImplemented("listing devices"))
    }

    fn audio_apps(&self) -> Result<Vec<AudioApp>, PlatformError> {
        Err(PlatformError::NotImplemented("listing apps"))
    }

    fn virtual_mic(&self) -> Result<Option<Device>, PlatformError> {
        Err(PlatformError::NotImplemented("finding a virtual mic"))
    }

    fn start_mic(
        &self,
        _route: MicRoute,
        _processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        Err(PlatformError::NotImplemented("the mic path"))
    }

    fn start_app(
        &self,
        _route: AppRoute,
        _processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        Err(PlatformError::NotImplemented("app audio"))
    }
}
