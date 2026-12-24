//! Keeps macOS from converting every frame on the CPU.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSColorSpace};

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
