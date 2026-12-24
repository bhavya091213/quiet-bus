//! Lets the UI thread take a plugin away from the audio thread, which never
//! waits.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub(crate) struct Gate {
    closed: AtomicBool,
    busy: AtomicBool,
}

impl Gate {
    /// Runs `work` unless the gate is closed. Audio thread only.
    pub(crate) fn enter<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        // Both sides write their own flag and then read the other's. SeqCst
        // makes sure at least one of them sees the other.
        self.busy.store(true, SeqCst);
        let result = (!self.closed.load(SeqCst)).then(work);
        self.busy.store(false, SeqCst);
        result
    }

    /// Keeps the audio thread out from now on. True once it has left; false if
    /// it is stuck inside.
    pub(crate) fn close(&self) -> bool {
        self.closed.store(true, SeqCst);
        let start = Instant::now();
        while self.busy.load(SeqCst) {
            if start.elapsed() > PATIENCE {
                return false;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        true
    }
}
