//! What the window needs from AppKit beyond winit.

use std::cell::RefCell;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject};
use objc2::{class, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSColorSpace, NSStatusBarButton, NSView, NSWindow, NSWindowOcclusionState,
};
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor;

/// `kCoreEventClass` and `kAEReopenApplication`: the user opened a program that
/// already runs.
const REOPEN: (u32, u32) = (u32::from_be_bytes(*b"aevt"), u32::from_be_bytes(*b"rapp"));

thread_local! {
    static MIXER_WINDOW: RefCell<Weak<NSWindow>> = RefCell::default();
}

/// The mixer window, once [`remember_window`] has seen it.
fn mixer_window() -> Option<Retained<NSWindow>> {
    MIXER_WINDOW.with_borrow(Weak::load)
}

/// Finds out which of our windows on the screen is the mixer's. Slint also
/// makes an empty one for the tray icon, which must never show.
///
/// Does nothing when it is known already or not made yet.
pub fn remember_window(mixer: &slint::Window) {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    if mixer_window().is_some() {
        return;
    }
    let view = mixer.with_winit_window(|window| match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::AppKit(handle)) => Some(handle.ns_view.as_ptr().cast_const()),
        _ => None,
    });
    let Some(view) = view.flatten() else {
        return;
    };
    let windows = NSApplication::sharedApplication(main_thread).windows();
    let found = windows.into_iter().find(|window| {
        let content = window.contentView();
        content.is_some_and(|content| Retained::as_ptr(&content).cast() == view)
    });
    if let Some(window) = found {
        MIXER_WINDOW.set(Weak::from_retained(&window));
    }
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

/// The status bar button in `view`, or `view` itself.
fn status_button(view: Retained<NSView>) -> Option<Retained<NSStatusBarButton>> {
    match view.downcast::<NSStatusBarButton>() {
        Ok(button) => Some(button),
        Err(view) => view.subviews().into_iter().find_map(status_button),
    }
}

/// Draws our menu bar icon in the menu bar's own colour, also while its menu is
/// open. Only the shape of the picture then counts. False while there is no
/// icon yet. A new picture needs this again.
pub fn use_menu_bar_ink() -> bool {
    let Some(main_thread) = MainThreadMarker::new() else {
        return false;
    };
    let windows = NSApplication::sharedApplication(main_thread).windows();
    let mut views = windows.into_iter().filter_map(|w| w.contentView());
    let Some(button) = views.find_map(status_button) else {
        return false;
    };
    let Some(image) = button.image() else {
        return false;
    };
    image.setTemplate(true);
    button.setImage(Some(&image));
    true
}

struct ReopenIvars {
    show: Box<dyn Fn()>,
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ReopenIvars]
    struct ReopenTarget;

    impl ReopenTarget {
        // SAFETY: these are the arguments NSAppleEventManager calls it with.
        #[allow(unsafe_code)]
        #[unsafe(method(reopen:reply:))]
        fn reopen(&self, _event: *const AnyObject, _reply: *const AnyObject) {
            (self.ivars().show)();
        }
    }
);

/// Listens for the Dock while it lives.
pub struct Reopening(#[allow(dead_code)] Retained<ReopenTarget>);

fn event_manager() -> Option<Retained<AnyObject>> {
    // SAFETY: the message matches Foundation's declaration.
    #[allow(unsafe_code)]
    unsafe {
        msg_send![class!(NSAppleEventManager), sharedAppleEventManager]
    }
}

/// Calls `show` when the user clicks our Dock icon or opens the program again
/// from Finder, Spotlight or Launchpad.
///
/// winit's delegate does not pass this on, so it takes the place of AppKit's
/// own answer. AppKit sets that while it launches: call this afterwards.
#[allow(unsafe_code)]
pub fn on_reopen(show: impl Fn() + 'static) -> Option<Reopening> {
    let show = Box::new(show);
    let target = ReopenTarget::alloc(MainThreadMarker::new()?).set_ivars(ReopenIvars { show });
    // SAFETY: NSObject's `init` takes no arguments.
    let target: Retained<ReopenTarget> = unsafe { msg_send![super(target), init] };
    let manager = event_manager()?;
    // SAFETY: the message matches Foundation's declaration. The manager does
    // not retain the target, which `Reopening` keeps and signs off first.
    unsafe {
        let _: () = msg_send![&manager, setEventHandler: &*target, andSelector: sel!(reopen:reply:),
            forEventClass: REOPEN.0, andEventID: REOPEN.1];
    }
    Some(Reopening(target))
}

impl Drop for Reopening {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let Some(manager) = event_manager() else {
            return;
        };
        // SAFETY: the message matches Foundation's declaration.
        unsafe {
            let _: () = msg_send![&manager, removeEventHandlerForEventClass: REOPEN.0,
                andEventID: REOPEN.1];
        }
    }
}
