//! How much audio waits in an output, and whether it still plays. No OS calls, so
//! it is tested anywhere.

/// How long the output must do well before less audio waits in it.
const CALM_SECONDS: u32 = 30;
/// Wakes that play silence first. A Focusrite USB interface takes two blocks at
/// once when it starts, wakes up to 24 ms later, and is regular from the third
/// wake on.
const WARM_UP_WAKES: u32 = 5;
/// Checks in a row, one per `DEVICE_CHECK_MS`, that find an output stuck before
/// it is opened again. That is about one second.
const STUCK_CHECKS: u32 = 5;

/// What to do at one wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refill {
    /// Frames to write now.
    pub(crate) frames: u32,
    /// Write silence, and leave the source alone.
    pub(crate) is_warm_up: bool,
    /// The buffer had run empty, so the listener heard a gap.
    pub(crate) ran_empty: bool,
}

/// Decides how much audio waits in the render buffer.
///
/// The first wakes keep the buffer full of silence, because a device may start
/// unevenly. After that, one period plus a small guard waits. The engine takes one
/// period per wake, so the guard is still there each time. An empty buffer means a
/// wake was missed and the listener heard a gap, so the guard grows. It shrinks
/// again, one small step at a time, once it was larger than needed for a while. So
/// one stall does not raise the delay for good, and a device that needs the guard
/// keeps it.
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
    /// Wakes left that play silence.
    warm_up: u32,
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
            warm_up: WARM_UP_WAKES,
        }
    }

    /// Frames of silence to write before the device starts.
    pub(crate) fn before_start(&self) -> u32 {
        self.capacity
    }

    /// Frames that wait after each write, once warmed up.
    pub(crate) fn level(&self) -> u32 {
        self.level
    }

    /// Only silence waits, so a stall cannot be heard yet.
    pub(crate) fn is_warming_up(&self) -> bool {
        self.warm_up > 0
    }

    pub(crate) fn on_wake(&mut self, waiting: u32) -> Refill {
        if self.warm_up > 0 {
            // A device that has taken nothing has not really started.
            self.warm_up -= u32::from(waiting < self.capacity);
            return Refill {
                frames: self.capacity.saturating_sub(waiting),
                is_warm_up: true,
                ran_empty: false,
            };
        }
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
        Refill {
            frames,
            is_warm_up: false,
            ran_empty,
        }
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

    /// An output that has started, and so plays the source.
    fn warmed_up(period: u32, capacity: u32) -> RenderFill {
        let mut fill = RenderFill::new(period, capacity, 48_000);
        for _ in 0..WARM_UP_WAKES {
            assert!(fill.on_wake(capacity - period).is_warm_up);
        }
        fill
    }

    #[test]
    fn a_device_that_starts_late_still_gets_a_whole_warm_up() {
        let mut fill = RenderFill::new(480, 1_056, 48_000);
        for _ in 0..20 {
            let refill = fill.on_wake(1_056);
            assert!(refill.is_warm_up && refill.frames == 0);
        }
        for _ in 0..WARM_UP_WAKES {
            assert!(fill.is_warming_up());
            assert_eq!(fill.on_wake(96).frames, 960);
        }
        assert!(!fill.is_warming_up());
        assert!(!fill.on_wake(576).is_warm_up);
    }

    const fn plays(frames: u32, ran_empty: bool) -> Refill {
        Refill {
            frames,
            is_warm_up: false,
            ran_empty,
        }
    }

    /// Measured on a Focusrite USB interface: two blocks at once, twice.
    #[test]
    fn an_uneven_start_leaves_no_gap_and_no_lasting_delay() {
        let mut fill = RenderFill::new(480, 1_056, 48_000);
        let mut queued = fill.before_start();
        for taken in [960, 960, 480, 480, 480, 480, 480, 480] {
            assert!(queued >= taken, "{queued} frames wait, {taken} are taken");
            queued -= taken;
            let refill = fill.on_wake(queued);
            assert!(!refill.ran_empty);
            queued += refill.frames;
        }
        assert_eq!(queued, 600);
        assert_eq!(fill.level(), 600);
    }

    #[test]
    fn steady_wakes_write_one_period_and_keep_the_guard() {
        let mut fill = warmed_up(128, 1_056);
        assert_eq!(fill.level(), 160);
        for _ in 0..100 {
            assert_eq!(fill.on_wake(32), plays(128, false));
        }
        assert_eq!(fill.on_wake(160), plays(0, false));
        assert_eq!(fill.on_wake(400), plays(0, false));
    }

    #[test]
    fn missed_wakes_grow_the_guard_up_to_the_buffer() {
        let mut fill = warmed_up(128, 256);
        assert_eq!(fill.on_wake(0), plays(224, true));
        assert_eq!(fill.on_wake(0), plays(256, true));
        assert_eq!(fill.on_wake(0), plays(256, true));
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
        let mut fill = warmed_up(128, 1_056);
        assert_eq!(fill.on_wake(0), plays(224, true));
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
        let mut fill = warmed_up(128, 1_056);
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
