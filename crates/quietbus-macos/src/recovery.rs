//! Rules for noticing trouble and opening devices again, shared by all streams.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use quietbus_core::platform::PlatformError;

pub const REOPEN_ATTEMPTS: usize = 5;
pub const REOPEN_INTERVAL: Duration = Duration::from_millis(200);
/// A device calls hundreds of times a second, so this is a clear stop.
pub const STALL_LIMIT: Duration = Duration::from_secs(1);
/// The first call may take longer, for example while a headset connects.
const START_LIMIT: Duration = Duration::from_secs(5);
/// More restarts than this within the window means another app fights us.
const MAX_RESTARTS: usize = 8;
const RESTART_WINDOW: Duration = Duration::from_secs(10);

/// Whether an error may go away by itself while a device changes its format,
/// wakes up or hands over to another one.
pub fn may_pass(error: &PlatformError) -> bool {
    matches!(
        error,
        PlatformError::Os(_) | PlatformError::DeviceNotFound(_)
    )
}

/// Notices when a device stops calling us without reporting anything.
pub struct Pulse {
    calls: u64,
    since: Instant,
    limit: Duration,
}

impl Pulse {
    /// For a device that was just started and whose calls count from zero.
    pub fn new(now: Instant) -> Self {
        Self {
            calls: 0,
            since: now,
            limit: START_LIMIT,
        }
    }

    pub fn stopped(&mut self, now: Instant, calls: u64) -> bool {
        if calls != self.calls {
            *self = Self {
                calls,
                since: now,
                limit: STALL_LIMIT,
            };
        }
        now.duration_since(self.since) >= self.limit
    }
}

/// Gives up when another app keeps changing the device back.
#[derive(Default)]
pub struct RestartLimit(VecDeque<Instant>);

impl RestartLimit {
    pub fn record(&mut self, now: Instant) -> Result<(), PlatformError> {
        self.0
            .retain(|then| now.duration_since(*then) < RESTART_WINDOW);
        self.0.push_back(now);
        if self.0.len() > MAX_RESTARTS {
            return Err(PlatformError::Os(
                "another app keeps changing the device's format".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_stops_calling_is_noticed() {
        let start = Instant::now();
        let mut pulse = Pulse::new(start);
        assert!(!pulse.stopped(start + STALL_LIMIT, 0), "still starting");
        assert!(!pulse.stopped(start + STALL_LIMIT * 2, 700));
        assert!(!pulse.stopped(start + STALL_LIMIT * 9, 701), "it moved");
        assert!(pulse.stopped(start + STALL_LIMIT * 10, 701));
        assert!(!pulse.stopped(start + STALL_LIMIT * 11, 702), "it is back");
    }

    #[test]
    fn a_device_that_never_calls_is_noticed() {
        let start = Instant::now();
        let mut pulse = Pulse::new(start);
        assert!(pulse.stopped(start + START_LIMIT, 0));
    }

    #[test]
    fn gives_up_only_when_restarts_come_quickly() {
        let start = Instant::now();
        let mut slow = RestartLimit::default();
        for n in 0..50 {
            assert!(slow.record(start + RESTART_WINDOW * n).is_ok());
        }
        let mut quick = RestartLimit::default();
        for _ in 0..MAX_RESTARTS {
            assert!(quick.record(start).is_ok());
        }
        assert!(quick.record(start).is_err());
    }
}
