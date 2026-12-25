//! Decides when a tap that delivers only zeros counts as broken.
//!
//! macOS reports no error when app capture is not allowed: the tap just stays
//! silent. A tap can also go silent later on, or stop delivering anything.

use std::time::{Duration, Instant};

use crate::recovery::STALL_LIMIT;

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

/// What the capture callback has counted so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    pub calls: u64,
    /// Blocks that were not all zeros.
    pub loud_blocks: u64,
}

pub struct Watchdog {
    heard: Heard,
    /// The last time a callback was seen or none was expected.
    called_at: Instant,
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
            heard: Heard::default(),
            called_at: now,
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

    /// `after_gap` says that there was nothing to capture before, so the time
    /// without a session does not count as silence. Rebuilding a silent tap is
    /// no gap: that must not put off the verdict.
    pub fn session_opened(&mut self, now: Instant, after_gap: bool) {
        self.called_at = now;
        self.last_attempt = now;
        if after_gap {
            self.quiet_since = now;
        }
    }

    /// `playing` is what the system says about the app.
    pub fn check(&mut self, now: Instant, playing: bool, heard: Heard) -> Verdict {
        let last = std::mem::replace(&mut self.heard, heard);
        if heard.calls != last.calls || !playing {
            self.called_at = now;
        }
        if heard.loud_blocks != last.loud_blocks {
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
        let stalled = now.duration_since(self.called_at) >= STALL_LIMIT;
        if now.duration_since(self.quiet_since) < limit && !stalled {
            return Verdict::Fine;
        }
        self.last_attempt = now;
        if (self.proven || stalled) && !self.rebuilt {
            self.rebuilt = true;
            self.called_at = now;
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

    impl Watchdog {
        /// A check while the callback keeps running.
        fn hear(&mut self, now: Instant, playing: bool, loud_blocks: u64) -> Verdict {
            let calls = self.heard.calls + 1;
            self.check(now, playing, Heard { calls, loud_blocks })
        }
    }

    #[test]
    fn a_tap_that_never_works_is_reported_and_retried() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.hear(start + SECOND, true, 0), Verdict::Fine);
        assert_eq!(dog.hear(start + SECOND * 2, true, 0), Verdict::NoSignal);
        assert_eq!(dog.hear(start + SECOND * 11, true, 0), Verdict::NoSignal);
        assert_eq!(dog.hear(start + SECOND * 12, true, 0), Verdict::Rebuild);
        assert!(dog.no_signal());
        assert_eq!(dog.hear(start + SECOND * 13, true, 1), Verdict::Fine);
        assert!(!dog.no_signal());
    }

    #[test]
    fn an_app_that_is_not_playing_may_be_silent() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.hear(start + SECOND * 60, false, 0), Verdict::Fine);
        assert_eq!(dog.hear(start + SECOND * 61, true, 0), Verdict::Fine);
        assert_eq!(dog.hear(start + SECOND * 62, true, 0), Verdict::NoSignal);
    }

    #[test]
    fn a_tap_that_worked_gets_time_and_one_rebuild_first() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.hear(start, true, 1), Verdict::Fine);
        assert_eq!(dog.hear(start + SECOND * 29, true, 1), Verdict::Fine);
        assert_eq!(dog.hear(start + SECOND * 30, true, 1), Verdict::Rebuild);
        assert_eq!(dog.hear(start + SECOND * 59, true, 1), Verdict::Fine);
        assert_eq!(dog.hear(start + SECOND * 60, true, 1), Verdict::NoSignal);
    }

    #[test]
    fn time_without_a_session_is_not_silence() {
        let start = Instant::now();
        let mut worked = Watchdog::new(start);
        assert_eq!(worked.hear(start, true, 1), Verdict::Fine);
        let mut unproven = Watchdog::new(start);
        assert_eq!(unproven.hear(start, false, 0), Verdict::Fine);
        // Both apps quit and come back a minute later.
        let back = start + SECOND * 60;
        worked.session_opened(back, true);
        unproven.session_opened(back, true);
        assert_eq!(worked.hear(back, true, 1), Verdict::Fine);
        assert_eq!(unproven.hear(back, true, 0), Verdict::Fine);
        assert_eq!(unproven.hear(back + SECOND, true, 0), Verdict::Fine);
        assert_eq!(unproven.hear(back + SECOND * 2, true, 0), Verdict::NoSignal);
        assert_eq!(worked.hear(back + SECOND * 30, true, 1), Verdict::Rebuild);
    }

    #[test]
    fn opening_again_without_a_gap_does_not_hide_silence() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.hear(start + SECOND, true, 0), Verdict::Fine);
        dog.session_opened(start + SECOND, false);
        assert_eq!(dog.hear(start + SECOND * 2, true, 0), Verdict::NoSignal);
    }

    #[test]
    fn a_stalled_tap_is_rebuilt_once_and_then_unmuted() {
        let start = Instant::now();
        let heard = Heard {
            calls: 700,
            loud_blocks: 600,
        };
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.check(start, true, heard), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND, true, heard), Verdict::Rebuild);
        dog.session_opened(start + SECOND, false);
        assert_eq!(dog.check(start + SECOND, true, heard), Verdict::Fine);
        assert_eq!(
            dog.check(start + SECOND * 2, true, heard),
            Verdict::NoSignal
        );
        assert_eq!(dog.hear(start + SECOND * 3, true, 601), Verdict::Fine);
    }

    #[test]
    fn a_tap_may_rest_while_the_app_is_not_playing() {
        let start = Instant::now();
        let heard = Heard {
            calls: 700,
            loud_blocks: 600,
        };
        let mut dog = Watchdog::new(start);
        assert_eq!(dog.check(start, true, heard), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 60, false, heard), Verdict::Fine);
        assert_eq!(dog.check(start + SECOND * 60, true, heard), Verdict::Fine);
    }
}
