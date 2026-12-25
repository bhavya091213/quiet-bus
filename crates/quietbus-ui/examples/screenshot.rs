//! Draws the window with made-up audio into a PNG file, without a screen.
//!
//! `cargo run -p quietbus-ui --example screenshot -- target/mixer.png [scene]`
//!
//! Scenes: `first`, `about`, `off`, `busy` (Mute and mic off were pressed while
//! a driver hangs) and `starting`.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};
use quietbus_mixer::{Mixer, StripId};
use quietbus_ui::engine::Engine;
use quietbus_ui::fake::{FakeNoise, FakePlatform};
use quietbus_ui::meter::ruler_position;
use quietbus_ui::strip::{Controls, Effect};
use quietbus_ui::DeskWindow;
use slint::platform::{PointerEventButton, WindowEvent};

#[path = "../tests/headless/mod.rs"]
mod headless;

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().unwrap_or("target/mixer.png".into());
    let screen = headless::Screen::install(slint::PhysicalSize::new(1_960, 1_480), 2.0);
    let platform = FakePlatform::default();
    let fake = platform.clone();
    let noise = Arc::new(FakeNoise::default());
    let scene = arguments.next();
    let is_starting = scene.as_deref() == Some("starting");
    let desk = DeskWindow::new(Engine::start(move || {
        if is_starting {
            std::thread::sleep(Duration::from_secs(4));
        }
        let mut mixer = Mixer::new(Box::new(fake), noise, None);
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
    })?)?;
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
    if !is_starting && !desk.settle() {
        return Err("the mixer is stuck".into());
    }
    if scene.as_deref() == Some("busy") {
        desk.with_mixer(|_| std::thread::sleep(Duration::from_secs(4)));
        // "Send my mic", then the mute buttons of the mic and the first app.
        for (x, y) in [(316.0, 27.0), (332.0, 118.0), (944.0, 68.0)] {
            let position = slint::LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            let window = desk.window();
            window.dispatch_event_with_result(WindowEvent::PointerPressed { position, button })?;
            window.dispatch_event_with_result(WindowEvent::PointerReleased { position, button })?;
        }
    }
    for _ in 0..110 {
        platform.step();
        std::thread::sleep(Duration::from_millis(10));
        screen.wait(Duration::from_millis(10));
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
