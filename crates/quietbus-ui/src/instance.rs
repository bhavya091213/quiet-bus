//! Keeps a second copy of the program from running beside the first.
//!
//! Two copies would open the same microphone and overwrite each other's
//! settings. The first holds a lock on a file, which the system releases when
//! the program ends, also after a crash. A second one leaves a note next to it,
//! and the first then shows its window.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK_NAME: &str = "running.lock";
const NOTE_NAME: &str = "show-window";
/// How often a second copy looks whether its note was taken.
const LOOK_PERIOD: Duration = Duration::from_millis(50);

/// Held by the one copy that runs. Dropping it lets another one start.
#[derive(Debug)]
pub struct OnlyCopy {
    _lock: File,
    note: PathBuf,
}

impl OnlyCopy {
    /// True once after another copy asked for the window.
    #[must_use]
    pub fn take_request(&self) -> bool {
        fs::remove_file(&self.note).is_ok()
    }
}

/// What a starting copy found.
#[derive(Debug)]
pub enum Claim {
    /// No other copy runs.
    Only(OnlyCopy),
    /// Another copy runs, and shows its window if that was asked for.
    Running,
    /// Another copy runs but did not react in time.
    NoAnswer,
}

/// Tries to become the only copy that uses this folder, which is made when
/// needed. Waits up to `patience` for a running copy to show its window or to
/// finish quitting.
///
/// # Errors
/// Fails when the folder cannot hold a lock.
pub fn claim(folder: &Path, wants_window: bool, patience: Duration) -> io::Result<Claim> {
    fs::create_dir_all(folder)?;
    let note = folder.join(NOTE_NAME);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(LOCK_NAME))?;
    let deadline = Instant::now() + patience;
    let mut has_asked = false;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                let copy = OnlyCopy { _lock: lock, note };
                // Meant for a copy that has ended.
                let _ = copy.take_request();
                return Ok(Claim::Only(copy));
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error),
        }
        if !wants_window {
            return Ok(Claim::Running);
        }
        if !has_asked {
            File::create(&note)?;
            has_asked = true;
        } else if !note.try_exists()? {
            return Ok(Claim::Running);
        }
        if Instant::now() >= deadline {
            return Ok(Claim::NoAnswer);
        }
        std::thread::sleep(LOOK_PERIOD);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(20);

    fn folder(name: &str) -> PathBuf {
        let unique = format!("quietbus-instance-{}-{name}", std::process::id());
        std::env::temp_dir().join(unique).join("not made yet")
    }

    fn first(folder: &Path) -> OnlyCopy {
        match claim(folder, true, SOON).unwrap() {
            Claim::Only(copy) => copy,
            other => panic!("expected to be the only copy, got {other:?}"),
        }
    }

    #[test]
    fn second_copy_makes_the_first_show_its_window_once() {
        let folder = folder("asks");
        let running = first(&folder);
        assert!(!running.take_request());
        let second = std::thread::spawn(move || claim(&folder, true, LONG).unwrap());
        let start = Instant::now();
        while !running.take_request() {
            assert!(start.elapsed() < LONG, "never asked");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(second.join().unwrap(), Claim::Running));
        assert!(!running.take_request());
    }

    #[test]
    fn a_hidden_second_copy_leaves_the_window_alone() {
        let folder = folder("hidden");
        let running = first(&folder);
        assert!(matches!(
            claim(&folder, false, LONG).unwrap(),
            Claim::Running
        ));
        assert!(!running.take_request());
    }

    #[test]
    fn says_when_the_running_copy_does_not_react() {
        let folder = folder("stuck");
        let _running = first(&folder);
        let second = claim(&folder, true, SOON).unwrap();
        assert!(matches!(second, Claim::NoAnswer));
    }

    #[test]
    fn takes_over_from_a_copy_that_is_quitting() {
        let folder = folder("quits");
        let running = first(&folder);
        let quitting = std::thread::spawn(move || {
            std::thread::sleep(SOON);
            drop(running);
        });
        let Claim::Only(next) = claim(&folder, true, LONG).unwrap() else {
            panic!("the first copy has quit");
        };
        quitting.join().unwrap();
        assert!(!next.take_request(), "its own note is left over");
    }
}
