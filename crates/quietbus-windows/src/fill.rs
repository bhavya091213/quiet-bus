//! How much audio waits in an output, and whether it still plays. No OS calls, so
//! it is tested anywhere.

/// How long the output must do well before less audio waits in it.
const CALM_SECONDS: u32 = 30;
/// Checks in a row, one per `DEVICE_CHECK_MS`, that find an output stuck before
/// it is opened again. That is about one second.
const STUCK_CHECKS: u32 = 5;

/// Decides how much audio waits in the render buffer.
///
/// It starts with one period plus a small guard. The engine takes one period per
/// wake, so the guard is still there each time. An empty buffer means a wake was
/// missed and the listener heard a gap, so the guard grows. It shrinks again, one
/// small step at a time, once it was larger than needed for a while. So one stall
/// does not raise the delay for good, and a device that needs the guard keeps it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderFill {
    level: u32,
    start: u32,
    /// The starting guard, and how much the level shrinks at a time.
    guard: u32,
    step: u32,
    capacity: u32,
    /// Frames to play without a gap before the guard is judged.
    calm: u32,
    played: u32,
    /// The least audio that any wake found since the last judgement.
    lowest: u32,
}

impl RenderFill {
    pub(crate) fn new(period: u32, capacity: u32, sample_rate: u32) -> Self {
        let guard = (period / 4).max(1);
        let start = period.saturating_add(guard).min(capacity);
        Self {
            level: start,
            start,
            guard,
            step: (period / 2).max(1),
            capacity,
            calm: sample_rate.saturating_mul(CALM_SECONDS),
            played: 0,
            lowest: u32::MAX,
        }
    }

    /// Frames that wait after each write.
    pub(crate) fn level(&self) -> u32 {
        self.level
    }

    /// Frames to write now, and whether the buffer had run empty.
    pub(crate) fn on_wake(&mut self, waiting: u32) -> (u32, bool) {
        let ran_empty = waiting == 0;
        self.lowest = self.lowest.min(waiting);
        if ran_empty {
            self.level = self.level.saturating_add(self.step).min(self.capacity);
            self.judge_again();
        } else if self.played >= self.calm {
            // Only give up what no wake needed, or the next late one is a gap.
            if self.lowest > self.guard {
                self.level = self.level.saturating_sub(self.guard).max(self.start);
            }
            self.judge_again();
        }
        let frames = self.level.saturating_sub(waiting);
        self.played = self.played.saturating_add(frames);
        (frames, ran_empty)
    }

    fn judge_again(&mut self) {
        self.played = 0;
        self.lowest = u32::MAX;
    }
}

/// What a check without a device event found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Moving,
    /// Nothing was played since the last look. Said once per stall.
    Stalled,
    /// It has been stalled for so long that only opening it again may help.
    Stuck,
}

/// Notices an output that stopped playing without reporting an error.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StallWatch {
    queued: u32,
    checks: u32,
}

impl StallWatch {
    /// Call after every write, with the audio that waits now.
    pub(crate) fn wrote(&mut self, queued: u32) {
        self.queued = queued;
    }

    /// The device asked for audio, so it is alive.
    pub(crate) fn woken(&mut self) {
        self.checks = 0;
    }

    /// The device was quiet for a whole check, and this much audio waits.
    pub(crate) fn check(&mut self, waiting: u32) -> Progress {
        if waiting == 0 || waiting < self.queued {
            self.checks = 0;
            return Progress::Moving;
        }
        self.checks = self.checks.saturating_add(1);
        match self.checks {
            1 => Progress::Stalled,
            STUCK_CHECKS.. => Progress::Stuck,
            _ => Progress::Moving,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_wakes_write_one_period_and_keep_the_guard() {
        let mut fill = RenderFill::new(128, 1_056, 48_000);
        assert_eq!(fill.level(), 160);
        for _ in 0..100 {
            assert_eq!(fill.on_wake(32), (128, false));
        }
        assert_eq!(fill.on_wake(160), (0, false));
        assert_eq!(fill.on_wake(400), (0, false));
    }

    #[test]
    fn missed_wakes_grow_the_guard_up_to_the_buffer() {
        let mut fill = RenderFill::new(128, 256, 48_000);
        assert_eq!(fill.on_wake(0), (224, true));
        assert_eq!(fill.on_wake(0), (256, true));
        assert_eq!(fill.on_wake(0), (256, true));
        assert_eq!(RenderFill::new(480, 480, 48_000).level(), 480);
    }

    /// Plays for `seconds` at 48 kHz, waking `late` frames late every time.
    fn play(fill: &mut RenderFill, seconds: u32, late: u32) {
        for _ in 0..seconds * 48_000 / 128 {
            fill.on_wake(fill.level().saturating_sub(128 + late));
        }
    }

    #[test]
    fn one_long_stall_raises_the_delay_only_for_a_while() {
        let mut fill = RenderFill::new(128, 1_056, 48_000);
        assert_eq!(fill.on_wake(0), (224, true));
        play(&mut fill, 29, 0);
        assert_eq!(fill.level(), 224);
        play(&mut fill, 2, 0);
        assert_eq!(fill.level(), 192);
        play(&mut fill, 31, 0);
        assert_eq!(fill.level(), 160);
        play(&mut fill, 120, 0);
        assert_eq!(fill.level(), 160);
    }

    #[test]
    fn a_guard_that_late_wakes_use_is_kept() {
        let mut fill = RenderFill::new(128, 1_056, 48_000);
        fill.on_wake(0);
        play(&mut fill, 300, 70);
        assert_eq!(fill.level(), 224);
    }

    #[test]
    fn a_stuck_output_is_counted_once_and_then_given_up() {
        let mut watch = StallWatch::default();
        watch.wrote(160);
        assert_eq!(watch.check(160), Progress::Stalled);
        for _ in 2..STUCK_CHECKS {
            assert_eq!(watch.check(160), Progress::Moving);
        }
        assert_eq!(watch.check(160), Progress::Stuck);
    }

    #[test]
    fn an_output_that_plays_or_wakes_is_not_stuck() {
        let mut watch = StallWatch::default();
        watch.wrote(160);
        for _ in 0..20 {
            // Events are missing, but the audio is being played.
            assert_eq!(watch.check(32), Progress::Moving);
            assert_eq!(watch.check(0), Progress::Moving);
        }
        for _ in 0..20 {
            assert_eq!(watch.check(160), Progress::Stalled);
            watch.woken();
        }
    }
}
