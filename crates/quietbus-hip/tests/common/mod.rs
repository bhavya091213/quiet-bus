//! Shared by the GPU tests.

use quietbus_hip::{detect, Error};

/// Whether this machine has a GPU to test. Without one the caller skips its
/// test, unless `QUIETBUS_REQUIRE_GPU=1` turns that into a failure.
pub fn gpu_present() -> bool {
    let Err(error) = detect() else { return true };
    assert!(
        matches!(
            error,
            Error::Unsupported | Error::DriverMissing { .. } | Error::NoDevice
        ),
        "the driver is there but broken: {error}"
    );
    let required = std::env::var_os("QUIETBUS_REQUIRE_GPU").is_some_and(|value| value == "1");
    assert!(!required, "QUIETBUS_REQUIRE_GPU is set, but: {error}");
    eprintln!("skipped: {error}");
    false
}
