//! Stops a plugin or a device from restarting a strip for ever.

use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(500);
const CALM: Duration = Duration::from_secs(60);
const MOST_RESTARTS: u32 = 6;

/// Follows a request once no other came for half a second. That wait doubles
/// after every restart, and after the sixth no request is followed. A calm
/// minute before the next request, or the user, starts afresh.
#[derive(Debug, Default)]
pub(super) struct Guard {
    /// The first and the newest request that is not answered yet.
    pending: Option<(Instant, Instant)>,
    last: Option<Instant>,
    restarts: u32,
    has_given_up: bool,
}

impl Guard {
    pub(super) fn ask(&mut self, now: Instant) {
        let since = |then: Instant| now.saturating_duration_since(then);
        if self.last.is_some_and(|last| since(last) >= CALM) {
            *self = Self::default();
        }
        self.last = Some(now);
        let first = self.pending.map_or(now, |(first, _)| first);
        // Asking without a pause for a minute never becomes quiet either.
        self.has_given_up |= self.restarts >= MOST_RESTARTS || since(first) >= CALM;
        self.pending = (!self.has_given_up).then_some((first, now));
    }

    /// True once when it is time to follow the request.
    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        let wait = QUIET * 2_u32.pow(self.restarts);
        let is_due = |(_, newest)| now.saturating_duration_since(newest) >= wait;
        if !self.pending.is_some_and(is_due) {
            return false;
        }
        self.pending = None;
        self.last = Some(now);
        self.restarts += 1;
        true
    }

    /// The request was answered on the way.
    pub(super) fn settle(&mut self) {
        self.pending = None;
    }

    pub(super) fn forgive(&mut self) {
        *self = Self {
            pending: self.pending,
            ..Self::default()
        };
    }

    pub(super) fn has_given_up(&self) -> bool {
        self.has_given_up
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks again right after every restart and returns when they happened.
    fn insist(guard: &mut Guard, start: Instant, seconds: u32) -> Vec<Duration> {
        guard.ask(start);
        let mut restarts = Vec::new();
        for step in 0..seconds * 10 {
            let after = Duration::from_millis(100) * step;
            if guard.take_due(start + after) {
                restarts.push(after);
                guard.ask(start + after);
            }
        }
        restarts
    }

    #[test]
    fn waits_grow_until_it_gives_up() {
        let mut guard = Guard::default();
        let start = Instant::now();
        let expected = [500, 1_500, 3_500, 7_500, 15_500, 31_500];
        assert_eq!(
            insist(&mut guard, start, 600),
            expected.map(Duration::from_millis)
        );
        assert!(guard.has_given_up());
        let calm = start + Duration::from_secs(100);
        guard.ask(calm);
        assert!(!guard.has_given_up());
        assert!(guard.take_due(calm + QUIET));
    }

    #[test]
    fn the_user_starts_it_afresh() {
        let mut guard = Guard::default();
        let start = Instant::now();
        insist(&mut guard, start, 60);
        guard.forgive();
        assert_eq!(insist(&mut guard, start, 60).len(), 6);
    }

    #[test]
    fn requests_without_a_pause_are_not_followed() {
        let mut guard = Guard::default();
        let start = Instant::now();
        for step in 0..700 {
            let now = start + Duration::from_millis(100) * step;
            guard.ask(now);
            assert!(!guard.take_due(now));
        }
        assert!(guard.has_given_up());
    }
}
