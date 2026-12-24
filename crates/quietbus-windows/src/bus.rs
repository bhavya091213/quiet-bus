//! The output that app strips are mixed into.

use quietbus_core::platform::{AppBus, OutputTarget, PlatformError, ProcessorFactory};

pub(crate) fn open(
    _output: OutputTarget,
    _master: ProcessorFactory,
) -> Result<Box<dyn AppBus>, PlatformError> {
    Err(PlatformError::NotImplemented("app audio"))
}
