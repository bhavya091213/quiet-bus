//! The real window on a pretend computer: no microphone, no sound.
//!
//! `cargo run --release -p quietbus-ui --example fake [-- still] [hidden]`
//!
//! `still` sends no audio, which shows what the window alone costs. `hidden`
//! starts with only the tray icon.

use std::sync::Arc;

use quietbus_mixer::Mixer;
use quietbus_ui::fake::{FakeNoise, FakePlatform, FakePlugins};
use quietbus_ui::{Plugins, StartOptions};

fn main() -> Result<(), slint::PlatformError> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let has = |word: &str| words.iter().any(|w| w == word);
    let platform = FakePlatform::default();
    if !has("still") {
        platform.run_in_background();
    }
    let options = StartOptions {
        mixing: true,
        hidden: has("hidden"),
        ..StartOptions::default()
    };
    let make = |board| {
        let noise = Arc::new(FakeNoise::default());
        Mixer::with_plugins(Box::new(platform), noise, None, board)
    };
    let plugins = Plugins::new(Arc::new(FakePlugins), None);
    quietbus_ui::run(make, plugins, options)
}
