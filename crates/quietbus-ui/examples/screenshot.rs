//! Draws the window with made-up audio into a PNG file, without a screen.
//!
//! `cargo run -p quietbus-ui --example screenshot -- target/mixer.png [about]`

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};
use quietbus_ui::fake::{FakeNoise, FakePlatform};
use quietbus_ui::meter::ruler_position;
use quietbus_ui::mixer::Mixer;
use quietbus_ui::strip::Effect;
use quietbus_ui::DeskWindow;

#[path = "../tests/headless/mod.rs"]
mod headless;

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().unwrap_or("target/mixer.png".into());
    let screen = headless::Screen::install(slint::PhysicalSize::new(1_960, 1_480), 2.0);
    let platform = FakePlatform::default();
    let mixer = Mixer::new(Box::new(platform.clone()), Arc::new(FakeNoise::default()));
    let desk = DeskWindow::new(mixer)?;
    desk.with_mixer(|mixer| {
        mixer.set_noise(DenoiseSettings {
            model: NeuralModel::DeepFilterNet3,
            ..mixer.mic.noise
        });
        mixer.set_mic_on(true);
        mixer.set_apps_on(true);
        mixer.mic.strip.set_on(Effect::Compressor, true);
        mixer.apps[1].strip.set_volume(ruler_position(-9.0));
        mixer.apps[2].strip.set_muted(true);
    });
    match arguments.next().as_deref() {
        Some("about") => desk.show_about(),
        Some("off") => desk.with_mixer(|mixer| {
            platform.remove_virtual_mic();
            mixer.tick();
            mixer.set_mic_on(true);
            mixer.set_apps_on(false);
        }),
        _ => {}
    }
    desk.show()?;
    for _ in 0..110 {
        platform.step();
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
