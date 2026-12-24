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
mod capture;
#[cfg(windows)]
mod consent;
#[cfg(any(windows, test))]
mod denormals;
#[cfg(windows)]
mod devices;
#[cfg(any(windows, test))]
mod health;
#[cfg(windows)]
mod mic;
#[cfg(windows)]
mod render;
#[cfg(windows)]
mod threads;
#[cfg(any(windows, test))]
mod timing;
#[cfg(windows)]
mod wasapi;
#[cfg(windows)]
mod watch;
#[cfg(any(windows, test))]
mod wire;

#[cfg(windows)]
pub use backend::WindowsPlatform;
