//! A native window around the view that a plugin draws itself in.

#[cfg(target_os = "macos")]
pub(crate) use mac::EditorWindow;
#[cfg(not(target_os = "macos"))]
pub(crate) use none::EditorWindow;

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSPanel, NSView, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    /// A panel, because a panel can never be the app's main window, which is
    /// how `macos.rs` finds the mixer.
    pub(crate) struct EditorWindow {
        panel: Retained<NSPanel>,
        view: Retained<NSView>,
    }

    impl EditorWindow {
        /// Makes the window but does not show it yet.
        pub fn new(title: &str) -> Result<Self, String> {
            let main_thread = MainThreadMarker::new()
                .ok_or("Plugin windows can only be opened from the main thread.")?;
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(main_thread),
                frame,
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: `panel` is retained here, so closing must not release it.
            #[allow(unsafe_code)]
            unsafe {
                panel.setReleasedWhenClosed(false);
            }
            panel.setTitle(&NSString::from_str(title));
            panel.setHidesOnDeactivate(false);
            let view = NSView::initWithFrame(NSView::alloc(main_thread), frame);
            panel.setContentView(Some(&view));
            panel.center();
            Ok(Self { panel, view })
        }

        /// The `NSView` for the plugin. It lives as long as this window.
        pub fn view(&self) -> *mut c_void {
            Retained::as_ptr(&self.view).cast_mut().cast()
        }

        /// Fits the window around the plugin. VST3 counts in points here.
        pub fn resize(&self, width: u32, height: u32) {
            let size = NSSize::new(f64::from(width), f64::from(height));
            self.panel.setContentSize(size);
        }

        pub fn raise(&self) {
            self.panel.makeKeyAndOrderFront(None);
        }

        /// True once the user closed it. Hiding the whole app does not count.
        pub fn is_closed(&self) -> bool {
            let app = NSApplication::sharedApplication(self.panel.mtm());
            !self.panel.isVisible() && !app.isHidden()
        }
    }

    impl Drop for EditorWindow {
        fn drop(&mut self) {
            self.panel.close();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod none {
    use std::ffi::c_void;

    /// Not built yet for this system: `new` always fails.
    pub(crate) enum EditorWindow {}

    impl EditorWindow {
        pub fn new(_title: &str) -> Result<Self, String> {
            Err("Quietbus cannot open plugin windows on this system yet.".into())
        }

        pub fn view(&self) -> *mut c_void {
            match *self {}
        }

        pub fn resize(&self, _width: u32, _height: u32) {}

        pub fn raise(&self) {}

        pub fn is_closed(&self) -> bool {
            match *self {}
        }
    }
}
