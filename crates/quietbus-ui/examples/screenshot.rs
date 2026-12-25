//! Draws the window with made-up audio into a PNG file, without a screen.
//!
//! `cargo run -p quietbus-ui --example screenshot -- target/mixer.png [about|plugins|adding]`

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};
use quietbus_mixer::{Mixer, StripId};
use quietbus_ui::engine::Engine;
use quietbus_ui::fake::{FakeNoise, FakePlatform, FakePlugins};
use quietbus_ui::meter::ruler_position;
use quietbus_ui::strip::{Controls, Effect};
use quietbus_ui::{DeskWindow, Plugins};

#[path = "../tests/headless/mod.rs"]
mod headless;

/// Where things are in the window of 980 x 740.
const ADD: (f32, f32) = (920.0, 539.0);
const FIRST_FOUND: (f32, f32) = (665.0, 261.0);
const FOUND_HEIGHT: f32 = 41.0;
const FIRST_APP: (f32, f32) = (440.0, 75.0);

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().unwrap_or("target/mixer.png".into());
    let screen = headless::Screen::install(slint::PhysicalSize::new(1_960, 1_480), 2.0);
    let platform = FakePlatform::default();
    let fake = platform.clone();
    let noise = Arc::new(FakeNoise::default());
    let plugins = Plugins::new(Arc::new(FakePlugins), None);
    let board = plugins.board();
    let desk = DeskWindow::new(
        Engine::start(move || {
            let mut mixer = Mixer::with_plugins(Box::new(fake), noise, None, board);
            let mut mic = mixer.snapshot().mic.strip.config;
            mic.noise = DenoiseSettings {
                model: NeuralModel::DeepFilterNet3,
                ..mic.noise
            };
            mixer.change_strip(&StripId::Mic, mic.with(Effect::Compressor, true));
            let apps = mixer.snapshot().apps;
            let quieter = apps[1].strip.config.with_volume(ruler_position(-9.0));
            mixer.change_strip(&StripId::App(apps[1].id.clone()), quieter);
            let muted = apps[2].strip.config.with_mute(true);
            mixer.change_strip(&StripId::App(apps[2].id.clone()), muted);
            mixer
        })?,
        plugins,
    )?;
    let scene = arguments.next();
    if scene.as_deref() != Some("first") {
        desk.with_mixer(|mixer| {
            mixer.set_mic_on(true);
            mixer.set_apps_on(true);
        });
    }
    match scene.as_deref() {
        Some("about") => desk.show_about(),
        Some("off") => {
            platform.remove_virtual_mic();
            desk.with_mixer(|mixer| {
                mixer.tick();
                mixer.set_mic_on(true);
                mixer.set_apps_on(false);
            });
        }
        _ => {}
    }
    desk.show()?;
    if !desk.settle() {
        return Err("the mixer is stuck".into());
    }
    for _ in 0..110 {
        platform.step();
        std::thread::sleep(Duration::from_millis(10));
        screen.wait(Duration::from_millis(10));
    }
    if matches!(scene.as_deref(), Some("plugins" | "adding")) {
        add_plugins(
            &desk,
            &screen,
            &platform,
            scene.as_deref() == Some("adding"),
        );
    }
    let picture = desk.window().take_snapshot()?;
    let file = std::io::BufWriter::new(std::fs::File::create(&path)?);
    let mut encoder = png::Encoder::new(file, picture.width(), picture.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder
        .write_header()?
        .write_image_data(picture.as_bytes())?;
    println!("wrote {path}");
    Ok(())
}

/// Presses the real buttons: every pretend plugin on the mic, one on an app.
fn add_plugins(desk: &DeskWindow, screen: &headless::Screen, platform: &FakePlatform, stay: bool) {
    let step = || {
        for _ in 0..20 {
            platform.step();
            std::thread::sleep(Duration::from_millis(5));
            screen.wait(Duration::from_millis(50));
        }
    };
    let press = |(x, y)| {
        headless::press(desk.window(), x, y);
        step();
    };
    press(ADD);
    if stay {
        return;
    }
    press(FIRST_FOUND);
    for down in [1.0, 2.0] {
        press(ADD);
        press((FIRST_FOUND.0, FIRST_FOUND.1 + down * FOUND_HEIGHT));
    }
    press(FIRST_APP);
    press(ADD);
    press((FIRST_FOUND.0, FIRST_FOUND.1 + FOUND_HEIGHT));
}
