//! Windows backend, built on WASAPI.
//!
//! Only modules that call Windows are limited to it. Logic that needs no OS
//! call belongs in a module without that limit, so its tests run everywhere.

#[cfg(windows)]
mod apps;
#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod bus;
#[cfg(windows)]
mod devices;
#[cfg(windows)]
mod mic;
#[cfg(windows)]
mod watch;

#[cfg(windows)]
pub use backend::WindowsPlatform;
