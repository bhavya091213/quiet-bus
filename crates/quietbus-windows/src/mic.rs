//! The microphone path and its permission.

use quietbus_core::platform::{
    ActiveStream, MicPermission, MicRoute, PlatformError, ProcessorFactory,
};

pub(crate) fn permission() -> MicPermission {
    MicPermission::Unknown
}

pub(crate) fn request_permission() -> Result<(), PlatformError> {
    Err(PlatformError::NotImplemented("asking for the microphone"))
}

pub(crate) fn start(
    _route: MicRoute,
    _processor: ProcessorFactory,
) -> Result<Box<dyn ActiveStream>, PlatformError> {
    Err(PlatformError::NotImplemented("the mic path"))
}
