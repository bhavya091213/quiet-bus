//! Windows backend, built on WASAPI.
//!
//! Only modules that call Windows are limited to it. Logic that needs no OS
//! call belongs in a module without that limit, so its tests run everywhere.

#[cfg_attr(not(windows), allow(dead_code))]
mod app_identity;
#[cfg(windows)]
mod apps;
#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod bus;
#[cfg_attr(not(windows), allow(dead_code))]
mod cables;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod com;
#[cfg(windows)]
mod consent;
#[cfg(windows)]
mod control;
#[cfg(any(windows, test))]
mod denormals;
#[cfg(windows)]
mod devices;
#[cfg(any(windows, test))]
mod fill;
#[cfg(any(windows, test))]
mod health;
#[cfg(windows)]
mod loopback;
#[cfg(windows)]
mod mic;
#[cfg(any(windows, test))]
mod mixer;
#[cfg(windows)]
mod noise;
#[cfg(windows)]
mod processes;
#[cfg(windows)]
mod render;
#[cfg(any(windows, test))]
mod routing;
#[cfg(windows)]
mod sessions;
#[cfg(windows)]
mod strip;
#[cfg(any(windows, test))]
mod strip_health;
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
#[cfg(windows)]
pub use noise::noise_removal;
