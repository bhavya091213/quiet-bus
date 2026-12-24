//! Lists audio devices and virtual cables.

use quietbus_core::platform::{Device, PlatformError, VirtualCable};

pub(crate) fn list() -> Result<Vec<Device>, PlatformError> {
    Err(PlatformError::NotImplemented("listing devices"))
}

pub(crate) fn virtual_mic() -> Result<Option<VirtualCable>, PlatformError> {
    Err(PlatformError::NotImplemented("finding a virtual mic"))
}

pub(crate) fn app_cables() -> Result<Vec<VirtualCable>, PlatformError> {
    Err(PlatformError::NotImplemented("listing cables"))
}
