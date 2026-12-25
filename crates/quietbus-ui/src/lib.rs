//! The Quietbus mixer window.
//!
//! It draws with Slint's software renderer, so it needs no GPU. The mixer
//! behind it ([`engine::Engine`]) keeps running while the window is closed.

mod app;
pub mod cpu;
mod editor;
pub mod engine;
pub mod fake;
mod instance;
#[cfg(target_os = "macos")]
mod macos;
pub mod meter;
pub mod noise;
mod plugins;
pub mod strip;
mod view;
mod window;
#[cfg(windows)]
mod windows;

pub use app::{run, StartOptions};
pub use plugins::Plugins;
pub use window::DeskWindow;

/// Code generated from `ui/app.slint`.
#[allow(
    missing_docs,
    unsafe_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]
mod generated {
    slint::include_modules!();
}
