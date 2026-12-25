//! What the window needs from AppKit beyond winit.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSColorSpace, NSWindow, NSWindowOcclusionState};

/// The mixer window, once it exists. The tray icon is a window too, but can
/// never be the main one.
fn mixer_window() -> Option<Retained<NSWindow>> {
    let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
    let mut windows = app.windows().into_iter();
    windows.find(|window| window.canBecomeMainWindow())
}

/// True when no part of the window can be seen.
///
/// winit only reports changes, so a window that opens behind others or under
/// the lock screen would count as seen.
pub fn is_covered() -> bool {
    mixer_window().is_some_and(|window| {
        !window
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible)
    })
}

/// Gives our windows the colour space that software frames are drawn in.
///
/// Otherwise Core Animation converts each frame to the display's colours on
/// the CPU, which costs more than drawing it. The window server converts the
/// finished window instead.
pub fn match_frame_colours() {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let space = NSColorSpace::sRGBColorSpace();
    for window in NSApplication::sharedApplication(main_thread).windows() {
        window.setColorSpace(Some(&space));
    }
}

/// Puts the mixer window above those of every app.
///
/// macOS may refuse to activate an app that asks from the background, and an
/// inactive app's window then stays where it was.
pub fn raise_window() {
    if let Some(window) = mixer_window() {
        window.orderFrontRegardless();
    }
}
