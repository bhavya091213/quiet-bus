//! Decides when a tap that delivers only zeros counts as broken.
//!
//! macOS reports no error when app capture is not allowed: the tap just stays
//! silent. A tap can also go silent later on.

use std::time::{Duration, Instant};

/// For a tap that never delivered sound, most likely because of permission.
const UNPROVEN_LIMIT: Duration = Duration::from_secs(2);
/// For one that did. Apps such as Discord play plain zeros while nobody talks,
/// and giving up too early would let the next sound through unprocessed.
const PROVEN_LIMIT: Duration = Duration::from_secs(30);
/// Time between new attempts while there is no signal.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Sound arrives, or none is expected.
    Fine,
    /// Let the original be heard.
    NoSignal,
    /// Build the tap again; the last verdict still holds.
    Rebuild,
}

pub struct Watchdog {
    loud_blocks: u64,
    quiet_since: Instant,
    last_attempt: Instant,
    /// Sound arrived at least once, so permission was given.
    proven: bool,
    /// Already rebuilt during this silence.
    rebuilt: bool,
    no_signal: bool,
}

impl Watchdog {
    pub fn new(now: Instant) -> Self {
        Self {
            loud_blocks: 0,
            quiet_since: now,
            last_attempt: now,
            proven: false,
            rebuilt: false,
            no_signal: false,
        }
    }

    pub fn no_signal(&self) -> bool {
        self.no_signal
    }

    /// `playing` is what the system says about the app, `loud_blocks` the
    /// growing count of captured blocks that were not all zeros.
    pub fn check(&mut self, now: Instant, playing: bool, loud_blocks: u64) -> Verdict {
        if loud_blocks != self.loud_blocks {
            self.loud_blocks = loud_blocks;
            self.proven = true;
            self.rebuilt = false;
            self.no_signal = false;
            self.quiet_since = now;
        }
        if !playing && !self.no_signal {
            self.quiet_since = now;
        }
        if self.no_signal {
            if playing && now.duration_since(self.last_attempt) >= RETRY_INTERVAL {
                self.last_attempt = now;
                return Verdict::Rebuild;
            }
            return Verdict::NoSignal;
        }
        let limit = if self.proven {
            PROVEN_LIMIT
        } else {
            UNPROVEN_LIMIT
        };
        if now.duration_since(self.quiet_since) < limit {
            return Verdict::Fine;
        }
        self.last_attempt = now;
        if self.proven && !self.rebuilt {
            self.rebuilt = true;
            self.quiet_since = now;
            return Verdict::Rebuild;
        }
        self.no_signal = true;
        Verdict::NoSignal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_tap_that_never_works_is_reported_and_retried() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.check(start + SECOND, true, 0), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 2, true, 0), Verdict::NoSignal);
        assert_eq!(dog.check(start + SECOND * 11, true, 0), Verdict::NoSignal);
        assert_eq!(dog.check(start + SECOND * 12, true, 0), Verdict::Rebuild);
        assert!(dog.no_signal());
        assert_eq!(dog.check(start + SECOND * 13, true, 1), Verdict::Fine);
        assert!(!dog.no_signal());
    }

    #[test]
    fn an_app_that_is_not_playing_may_be_silent() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.check(start + SECOND * 60, false, 0), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 61, true, 0), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 62, true, 0), Verdict::NoSignal);
    }

    #[test]
    fn a_tap_that_worked_gets_time_and_one_rebuild_first() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.check(start, true, 1), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 29, true, 1), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 30, true, 1), Verdict::Rebuild);
        assert_eq!(dog.check(start + SECOND * 59, true, 1), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 60, true, 1), Verdict::NoSignal);
    }
}
