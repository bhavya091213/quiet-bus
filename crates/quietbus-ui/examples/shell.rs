//! Checks what surrounds the window on a Mac: the Dock, a second copy, the menu
//! bar icon and Cmd+Q. It needs a real screen, so `cargo test` cannot do it.
//!
//! `cargo run -p quietbus-ui --example shell`
//!
//! The computer is pretended: no microphone, no sound. The window opens shortly.

#[cfg(target_os = "macos")]
#[allow(unsafe_code, clippy::expect_used)]
mod check {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{class, msg_send, MainThreadMarker};
    use objc2_app_kit::NSApplication;
    use quietbus_mixer::{Mixer, Store};
    use quietbus_ui::fake::{FakeNoise, FakePlatform, FakePlugins};
    use quietbus_ui::{Plugins, StartOptions};

    const PATIENCE: Duration = Duration::from_secs(8);

    #[repr(C)]
    struct Queue([u8; 0]);

    extern "C" {
        static _dispatch_main_q: Queue;
        fn dispatch_async_f(
            queue: *const Queue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    type Job = Box<dyn FnOnce(&NSApplication) + Send>;

    extern "C" fn work(job: *mut c_void) {
        // SAFETY: `on_main` made this pointer, for one call.
        let job = unsafe { Box::from_raw(job.cast::<Job>()) };
        let main_thread = MainThreadMarker::new().expect("the main queue runs on this thread");
        job(&NSApplication::sharedApplication(main_thread));
    }

    /// Runs `ask` like AppKit runs a click: on the main thread, but not inside
    /// an event of winit, as Slint's `invoke_from_event_loop` would.
    fn on_main<T: Send + 'static>(ask: impl FnOnce(&NSApplication) -> T + Send + 'static) -> T {
        let (answer, answered) = std::sync::mpsc::channel();
        // The other end is gone only when this program is ending.
        let job: Job = Box::new(move |app| drop(answer.send(ask(app))));
        while slint::invoke_from_event_loop(|| {}).is_err() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let job = Box::into_raw(Box::new(job)).cast();
        // SAFETY: the main queue always exists, and `work` frees the job.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, job, work) };
        answered.recv().expect("the main thread answers")
    }

    fn eventually(what: &str, is_so: fn(&NSApplication) -> bool) -> bool {
        let deadline = Instant::now() + PATIENCE;
        let mut found = false;
        while !found && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            found = on_main(is_so);
        }
        report(what, found)
    }

    fn report(what: &str, is_so: bool) -> bool {
        println!("{} {what}", if is_so { "ok    " } else { "FAILED" });
        is_so
    }

    /// Slint has an empty window for the menu bar icon, which must stay hidden.
    fn shown_windows(app: &NSApplication) -> usize {
        let windows = app.windows().into_iter();
        windows
            .filter(|w| w.canBecomeMainWindow() && w.isVisible())
            .count()
    }

    fn close_window(app: &NSApplication) {
        for window in app.windows() {
            if window.canBecomeMainWindow() {
                window.performClose(None);
            }
        }
    }

    /// What the Dock, Finder and Spotlight send to a program that runs.
    fn send_reopen(_: &NSApplication) {
        let class = class!(NSAppleEventDescriptor);
        let code = u32::from_be_bytes;
        // SAFETY: the messages match AppKit's declarations. -1 and 0 are the
        // automatic return number and no transaction; 1 asks for no reply.
        unsafe {
            let me: *mut AnyObject = msg_send![class, currentProcessDescriptor];
            let event: *mut AnyObject = msg_send![class, appleEventWithEventClass: code(*b"aevt"),
                eventID: code(*b"rapp"), targetDescriptor: me, returnID: -1_i16, transactionID: 0_i32];
            let _: *mut AnyObject = msg_send![event, sendEventWithOptions: 1_usize,
                timeout: 5.0_f64, error: std::ptr::null_mut::<*mut AnyObject>()];
        }
    }

    fn is_tray_icon_template(app: &NSApplication) -> bool {
        let button = AnyClass::get(c"NSStatusBarButton").expect("AppKit has it");
        let mut views: Vec<_> = app
            .windows()
            .iter()
            .filter_map(|w| w.contentView())
            .collect();
        while let Some(view) = views.pop() {
            // SAFETY: a status bar button is an NSButton, which has an image.
            let is_template = unsafe {
                let is_button: bool = msg_send![&view, isKindOfClass: button];
                is_button && {
                    let image: *mut AnyObject = msg_send![&view, image];
                    msg_send![image, isTemplate]
                }
            };
            if is_template {
                return true;
            }
            views.extend(view.subviews());
        }
        false
    }

    /// Cmd+Q, the app menu, the Dock and logging out all end in `terminate:`.
    fn quit(app: &NSApplication) {
        app.terminate(None);
    }

    /// What the Quit entry of the tray icon does.
    fn quit_from_tray(_: &NSApplication) {
        slint::quit_event_loop().expect("the event loop runs");
    }

    fn another(folder: &Path, job: &str) -> std::process::Child {
        let program = std::env::current_exe().expect("this program has a path");
        let mut command = Command::new(program);
        command.arg(job).arg(folder).spawn().expect("it starts")
    }

    fn run(folder: PathBuf, hidden: bool) -> ExitCode {
        let store = Store::in_folder(&folder);
        let options = StartOptions {
            folder: Some(folder),
            mixing: true,
            hidden,
        };
        let make = move |board| {
            let noise = Arc::new(FakeNoise::default());
            Mixer::with_plugins(Box::new(FakePlatform::default()), noise, Some(store), board)
        };
        let plugins = Plugins::new(Arc::new(FakePlugins), None);
        match quietbus_ui::run(make, plugins, options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        }
    }

    /// The first copy looks at itself from a second thread.
    fn watch(folder: &Path) {
        let mut is_good = eventually("the menu bar icon is a template", is_tray_icon_template);
        on_main(send_reopen);
        is_good &= eventually("the Dock opens one window", |app| shown_windows(app) == 1);
        on_main(close_window);
        is_good &= eventually("the window closes", |app| shown_windows(app) == 0);
        let mut second = another(folder, "second");
        is_good &= eventually("a second copy opens one window", |app| {
            shown_windows(app) == 1
        });
        std::thread::sleep(Duration::from_secs(1));
        let has_ended = second
            .try_wait()
            .is_ok_and(|s| s.is_some_and(|s| s.success()));
        is_good &= report("the second copy has ended", has_ended);
        if !has_ended {
            // Our own child, which only pretends to mix.
            let _ = second.kill();
        }
        std::process::exit(i32::from(!is_good));
    }

    pub fn main() -> ExitCode {
        let mut words = std::env::args().skip(1);
        if let (Some(job), Some(folder)) = (words.next(), words.next()) {
            let folder = PathBuf::from(folder);
            let to_watch = folder.clone();
            match job.as_str() {
                "watch" => drop(std::thread::spawn(move || watch(&to_watch))),
                "quit" => drop(std::thread::spawn(|| on_main(quit))),
                "tray" => drop(std::thread::spawn(|| on_main(quit_from_tray))),
                _ => {}
            }
            return run(folder, job != "second");
        }
        let base = std::env::temp_dir().join(format!("quietbus-shell-{}", std::process::id()));
        let does_work = |job: &str| {
            let status = another(&base.join(job), job).wait();
            status.is_ok_and(|status| status.success())
        };
        let mut is_good = does_work("watch");
        // They quit before the first save, which comes after a second.
        for (what, job) in [("Cmd+Q", "quit"), ("The tray icon", "tray")] {
            is_good &= report(&format!("{what} ends the program"), does_work(job));
            let saved = Store::in_folder(&base.join(job)).load().config;
            is_good &= report(&format!("{what} saves the newest changes"), saved.mic_on);
        }
        ExitCode::from(u8::from(!is_good))
    }
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    check::main()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This check is for macOS.");
}
