//! Lists apps that have an audio session.

use quietbus_core::platform::{AudioApp, PlatformError};

pub(crate) fn list() -> Result<Vec<AudioApp>, PlatformError> {
    Err(PlatformError::NotImplemented("listing apps"))
}
