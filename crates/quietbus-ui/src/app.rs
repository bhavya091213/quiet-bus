//! Starts the program: the window, the tray icon and the event loop.

use std::rc::Rc;
use std::sync::Arc;

use quietbus_mixer::{Mixer, PluginBoard};
use slint::{PlatformError, Rgba8Pixel, SharedPixelBuffer};

use crate::engine::Engine;
use crate::generated::Tray;
use crate::plugins::Plugins;
use crate::window::DeskWindow;

/// Three faders at different heights, in the menu bar's own ink.
fn tray_icon() -> slint::Image {
    const SIZE: usize = 36;
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIZE as u32, SIZE as u32);
    for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i % SIZE, i / SIZE);
        let inked = [(7, 21), (18, 10), (29, 16)].iter().any(|&(centre, cap)| {
            let on_track = x.abs_diff(centre) <= 1 && (4..32).contains(&y);
            let on_cap = x.abs_diff(centre) <= 4 && y.abs_diff(cap) <= 3;
            on_track || on_cap
        });
        *pixel = Rgba8Pixel::new(128, 128, 128, if inked { 255 } else { 0 });
    }
    slint::Image::from_rgba8(pixels)
}

/// How the program starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// Turn on the mic and app mixing at once, whatever was saved.
    pub mixing: bool,
    /// Show only the tray icon, as when starting with the computer.
    pub hidden: bool,
}

/// Starts the mixer on its own thread, opens the window and runs until the user quits from the tray icon.
///
/// # Errors
/// Fails when no window can be created.
pub fn run(
    make_mixer: impl FnOnce(Arc<PluginBoard>) -> Mixer + Send + 'static,
    plugins: Plugins,
    options: StartOptions,
) -> Result<(), PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
    let board = plugins.board();
    let engine = Engine::start(move || make_mixer(board))
        .map_err(|e| PlatformError::Other(e.to_string()))?;
    let desk = Rc::new(DeskWindow::new(engine, plugins)?);
    if options.mixing {
        desk.with_mixer(|mixer| {
            mixer.set_mic_on(true);
            mixer.set_apps_on(true);
        });
    }
    let tray = Tray::new()?;
    tray.set_picture(tray_icon());
    let open = |about: bool| {
        let desk = Rc::downgrade(&desk);
        move || {
            let Some(desk) = desk.upgrade() else { return };
            if about {
                desk.show_about();
            }
            if let Err(error) = desk.show() {
                eprintln!("quietbus: could not open the window: {error}");
            }
        }
    };
    tray.on_open(open(false));
    tray.on_about(open(true));
    tray.on_quit(|| {
        // Fails only when the loop has already ended.
        let _ = slint::quit_event_loop();
    });
    tray.show()?;
    if !options.hidden {
        desk.show()?;
    }
    slint::run_event_loop_until_quit()
}
