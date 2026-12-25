//! Starts the program: the window, the tray icon and the event loop.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use quietbus_mixer::{Mixer, PluginBoard};
use slint::winit_030::winit::event_loop::ActiveEventLoop;
use slint::winit_030::{CustomApplicationHandler, EventResult};
use slint::{PlatformError, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::engine::Engine;
use crate::generated::Tray;
use crate::instance::{self, Claim, OnlyCopy};
use crate::plugins::Plugins;
use crate::window::DeskWindow;

/// How often to look whether a second copy asked for the window.
const REQUEST_PERIOD: Duration = Duration::from_secs(1);
/// How long a second copy waits for the first. Longer than a slow quit.
const ANSWER_PATIENCE: Duration = Duration::from_secs(5);

/// Three faders at different heights. The grey can be seen on the light and the
/// dark taskbar of Windows; a Mac uses only the shape, see
/// `macos::use_menu_bar_ink`.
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// Only one copy runs per folder. A second one makes the first show its
    /// window and ends. `None` lets any number run.
    pub folder: Option<PathBuf>,
    /// Turn on the mic and app mixing at once, whatever was saved.
    pub mixing: bool,
    /// Show only the tray icon, as when starting with the computer.
    pub hidden: bool,
}

/// The window with its mixer, until the program quits.
#[derive(Clone, Default)]
struct DeskSlot(Rc<RefCell<Option<Rc<DeskWindow>>>>);

impl DeskSlot {
    fn get(&self) -> Option<Rc<DeskWindow>> {
        self.0.borrow().clone()
    }

    fn show(&self) {
        if let Some(Err(error)) = self.get().map(|desk| desk.show()) {
            eprintln!("quietbus: could not open the window: {error}");
        }
    }

    /// Stops all audio in order and saves the settings.
    fn close(&self) {
        let desk = self.0.borrow_mut().take();
        drop(desk);
    }
}

/// Hears from the system what Slint does not pass on.
struct Shell {
    desk: DeskSlot,
    #[cfg(target_os = "macos")]
    reopening: Option<crate::macos::Reopening>,
    #[cfg(target_os = "macos")]
    is_tray_inked: bool,
}

impl Shell {
    fn new(desk: DeskSlot) -> Self {
        Self {
            desk,
            #[cfg(target_os = "macos")]
            reopening: None,
            #[cfg(target_os = "macos")]
            is_tray_inked: false,
        }
    }
}

impl CustomApplicationHandler for Shell {
    #[cfg(target_os = "macos")]
    fn resumed(&mut self, _: &ActiveEventLoop) -> EventResult {
        let desk = self.desk.clone();
        self.reopening = crate::macos::on_reopen(move || desk.show());
        EventResult::Propagate
    }

    #[cfg(target_os = "macos")]
    fn about_to_wait(&mut self, _: &ActiveEventLoop) -> EventResult {
        // Slint makes the window and the icon some time after the loop started.
        if let Some(desk) = self.desk.get() {
            crate::macos::remember_window(desk.window());
        }
        self.is_tray_inked = self.is_tray_inked || crate::macos::use_menu_bar_ink();
        EventResult::Propagate
    }

    /// On a Mac, Cmd+Q ends the program right after this: `run` never returns.
    fn exiting(&mut self, _: &ActiveEventLoop) -> EventResult {
        self.desk.close();
        EventResult::Propagate
    }
}

/// Starts the mixer on its own thread, opens the window and runs until the user
/// quits. On a Mac it then usually ends the program instead of returning.
///
/// Returns at once when another copy runs, which then shows its window.
///
/// # Errors
/// Fails when no window can be created, or when another copy runs but does not
/// react.
pub fn run(
    make_mixer: impl FnOnce(Arc<PluginBoard>) -> Mixer + Send + 'static,
    plugins: Plugins,
    options: StartOptions,
) -> Result<(), PlatformError> {
    // Held until all audio has stopped and the settings are saved.
    let mut only_copy = None;
    if let Some(folder) = &options.folder {
        match instance::claim(folder, !options.hidden, ANSWER_PATIENCE) {
            Ok(Claim::Only(copy)) => only_copy = Some(Rc::new(copy)),
            Ok(Claim::Running) => {
                eprintln!("Quietbus is already running.");
                return Ok(());
            }
            Ok(Claim::NoAnswer) => {
                let problem = "Quietbus is already running but does not react. Quit it first.";
                return Err(problem.into());
            }
            // Better two copies than none.
            Err(error) => eprintln!("quietbus: could not look for another copy: {error}"),
        }
    }
    let desk = DeskSlot::default();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_custom_application_handler(Shell::new(desk.clone()))
        .select()?;
    let ended = run_desk(make_mixer, plugins, &options, &desk, only_copy.clone());
    // Slint keeps the handler, and with it the window, when the loop never ran.
    desk.close();
    ended
}

fn run_desk(
    make_mixer: impl FnOnce(Arc<PluginBoard>) -> Mixer + Send + 'static,
    plugins: Plugins,
    options: &StartOptions,
    slot: &DeskSlot,
    only_copy: Option<Rc<OnlyCopy>>,
) -> Result<(), PlatformError> {
    let board = plugins.board();
    let mixing = options.mixing;
    let make_mixer = move || {
        let mut mixer = make_mixer(board);
        if mixing {
            mixer.turn_all_on_at_first_tick();
        }
        mixer
    };
    let engine = Engine::start(make_mixer).map_err(|e| PlatformError::Other(e.to_string()))?;
    let desk = DeskWindow::new(engine, plugins)?;
    slot.0.replace(Some(Rc::new(desk)));
    let tray = Tray::new()?;
    tray.set_picture(tray_icon());
    let desk = slot.clone();
    tray.on_open(move || desk.show());
    let desk = slot.clone();
    tray.on_about(move || {
        if let Some(desk) = desk.get() {
            desk.show_about();
        }
        desk.show();
    });
    tray.on_quit(|| {
        // Fails only when the loop has already ended.
        let _ = slint::quit_event_loop();
    });
    tray.show()?;
    if !options.hidden {
        if let Some(desk) = slot.get() {
            desk.show()?;
        }
    }
    let requests = Timer::default();
    if let Some(copy) = only_copy {
        let desk = slot.clone();
        requests.start(TimerMode::Repeated, REQUEST_PERIOD, move || {
            if copy.take_request() {
                desk.show();
            }
        });
    }
    slint::run_event_loop_until_quit()
}
