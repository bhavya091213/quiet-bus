//! The control thread's loop that the mic and the app bus share: open the
//! devices, run, and open them again after a failure.

use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use quietbus_core::platform::PlatformError;

use crate::com::Com;
use crate::health::Health;
use crate::threads::{stopped_unexpectedly, Event, OnDrop, Outcome};
use crate::timing::Retries;

const RETRY_PAUSE_MS: u32 = 100;

/// Why a run ended without a failure.
pub(crate) enum End {
    Quit,
    /// Another device is wanted now, so open it at once.
    Moved,
}

/// Tells the loop that the devices are open.
pub(crate) struct Opening {
    /// Waits for the first outcome. `None` once it was told.
    caller: Option<SyncSender<Outcome>>,
    opened: Option<Instant>,
}

impl Opening {
    pub(crate) fn done(&mut self) {
        self.opened = Some(Instant::now());
        self.tell(Ok(()));
    }

    /// True when the caller was still waiting for the first outcome.
    fn tell(&mut self, outcome: Outcome) -> bool {
        let Some(caller) = self.caller.take() else {
            return false;
        };
        // It is waiting, unless its thread is gone.
        let _ = caller.send(outcome);
        true
    }
}

/// Calls `run` until `quit`, or until opening the devices again is hopeless.
/// `caller` gets the first outcome; a first failure is final.
pub(crate) fn keep_open(
    health: &Health,
    quit: &Event,
    caller: SyncSender<Outcome>,
    mut run: impl FnMut(&mut Opening) -> Result<End, PlatformError>,
) {
    // Reports an end even if this thread panics, for example in the processor
    // factory. An earlier reason is kept.
    let _end = OnDrop(|| health.end(stopped_unexpectedly()));
    let mut opening = Opening {
        caller: Some(caller),
        opened: None,
    };
    let mut retries = Retries::default();
    let com = Com::multithreaded();
    loop {
        opening.opened = None;
        let outcome = match &com {
            Ok(_) => run(&mut opening),
            Err(error) => Err(error.clone()),
        };
        health.pause();
        let error = match outcome {
            Ok(End::Quit) => return,
            Ok(End::Moved) => {
                health.interrupted(opening.opened.is_some());
                continue;
            }
            Err(error) => error,
        };
        if opening.tell(Err(error.clone())) {
            return;
        }
        let ran = opening
            .opened
            .map_or(Duration::ZERO, |opened| opened.elapsed());
        if !retries.again(&error, ran) {
            health.end(error);
            return;
        }
        health.interrupted(opening.opened.is_some());
        if quit.wait(RETRY_PAUSE_MS) {
            return;
        }
    }
}
