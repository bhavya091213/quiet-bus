//! Opens one plugin file and prints what is inside. If the plugin crashes, only
//! this program goes down.

fn main() -> std::process::ExitCode {
    quiet_crashes();
    let Some(file) = std::env::args_os().nth(1) else {
        eprintln!("usage: quietbus-plugin-scan <file.vst3>");
        return std::process::ExitCode::FAILURE;
    };
    let answered = quietbus_plugins::scan::run_worker(file.as_ref());
    // Skips the plugin's own exit code, which has nothing left to do.
    std::process::exit(i32::from(answered.is_err()))
}

/// Stops Windows from showing an error window for a crashing plugin.
#[cfg(windows)]
#[allow(unsafe_code)] // One system call without pointers.
fn quiet_crashes() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetErrorMode(mode: u32) -> u32;
    }
    // SAFETY: takes a plain number: SEM_FAILCRITICALERRORS and
    // SEM_NOGPFAULTERRORBOX.
    unsafe {
        SetErrorMode(3);
    }
}

#[cfg(not(windows))]
fn quiet_crashes() {}
