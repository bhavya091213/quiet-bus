//! Draws the window into memory, so tests need no screen and take no focus.
#![allow(dead_code, missing_docs, clippy::expect_used)]

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{LogicalPosition, PhysicalSize, PlatformError};

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

/// A screen in memory with a clock that only moves when told to.
pub struct Screen {
    pub window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Screen {
    /// Makes this thread's Slint draw into memory.
    pub fn install(size: PhysicalSize, scale: f32) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(Headless {
            window: window.clone(),
            clock: clock.clone(),
        }))
        .expect("only one platform per process");
        window
            .dispatch_event_with_result(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            })
            .expect("the window accepts a scale");
        window.set_size(size);
        Self { window, clock }
    }

    /// Moves time on and runs the timers that are due.
    pub fn wait(&self, time: Duration) {
        self.clock.set(self.clock.get() + time);
        slint::platform::update_timers_and_animations();
    }
}

/// One click with the left button.
pub fn press(window: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        window
            .dispatch_event_with_result(event)
            .expect("the window accepts a click");
    }
}
