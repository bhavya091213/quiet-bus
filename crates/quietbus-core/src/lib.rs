//! What every Quietbus platform backend must provide, and the shared mic chain.
//!
//! This crate is the contract between the macOS and Windows work. Change it in
//! its own pull request, so both sides see the change before building on it.

pub mod bridge;
mod declick;
pub mod denoise;
pub mod mic_chain;
pub mod platform;
pub mod processor;
mod sinc;
