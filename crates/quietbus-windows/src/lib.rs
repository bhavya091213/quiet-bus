//! Windows backend, built on WASAPI. Empty on other systems.
#![cfg(windows)]

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppRoute, AudioApp, Device, MicRoute, Platform, PlatformError,
    ProcessorFactory,
};

/// WASAPI implementation of [`Platform`].
#[derive(Debug, Default)]
pub struct WindowsPlatform;

impl Platform for WindowsPlatform {
    fn app_audio_method(&self) -> AppAudioMethod {
        AppAudioMethod::ThroughVirtualCable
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
