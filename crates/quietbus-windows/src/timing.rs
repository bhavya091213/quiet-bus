//! Buffer sizes, delay and retry decisions. No OS calls, so it is tested anywhere.

use std::time::{Duration, Instant};

use quietbus_core::platform::{PlatformError, MIC_SAMPLE_RATE};
use quietbus_core::processor::BlockProcessor;

/// How late an audio thread may wake before the bridge runs dry. A guess until
/// it is measured on a PC under a game's load.
const WAKE_MARGIN_MS: f32 = 1.5;
/// Up to this capture period, half a period in the bridge is enough.
const SMALL_PERIOD_MS: f32 = 3.0;
/// Delay of Windows' own render engine, from Microsoft's "Low Latency Audio".
const RENDER_ENGINE_MS: f32 = 1.3;
/// Exact zeros for this long mean that nothing is really arriving.
const NO_SIGNAL_SECONDS: usize = 2;
/// A stream that lasted this long worked, so its next failure is a new problem.
const HEALTHY_RUN: Duration = Duration::from_secs(2);
/// Enough for a USB replug, a resume from sleep or a restart of Windows' audio
/// service: about 9 s with [`Retries::pause_ms`], and 6 s with a strip's pause.
const MAX_ATTEMPTS: u32 = 24;
const FIRST_PAUSE_MS: u32 = 100;
const LONGEST_PAUSE_MS: u32 = 400;
/// How long opening the captures of one app may take altogether.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);
/// How long one app's failed attempts may take in total, without the pauses. It
/// is a little less than two attempts that use up [`PATIENCE`].
const MAX_OPENING: Duration = Duration::from_secs(9);
/// Pauses before trying again to watch a device or session that refused. After
/// the last one only a new event helps, so that an idle PC is left alone.
const WATCH_PAUSES: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(32),
];
/// Checks in a row, one per `DEVICE_CHECK_MS`, without a packet before a
/// microphone is opened again. That is about two seconds.
const QUIET_CHECKS: u32 = 10;

/// What `GetSharedModeEnginePeriod` reports, in frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EnginePeriods {
    pub(crate) default: u32,
    pub(crate) fundamental: u32,
    pub(crate) min: u32,
    pub(crate) max: u32,
}

impl EnginePeriods {
    /// The smallest period Windows accepts: in range and a multiple of the
    /// fundamental. `None` when the driver's numbers make no sense.
    pub(crate) fn smallest(self) -> Option<u32> {
        if self.fundamental == 0 || self.min == 0 {
            return None;
        }
        let period = self.min.checked_next_multiple_of(self.fundamental)?;
        (period <= self.max.max(self.default)).then_some(period)
    }
}

/// Converts a Windows duration, in units of 100 ns, to frames.
pub(crate) fn frames_from_hns(hns: i64, sample_rate: u32) -> u32 {
    let frames = (i128::from(hns.max(0)) * i128::from(sample_rate) + 5_000_000) / 10_000_000;
    u32::try_from(frames).unwrap_or(u32::MAX)
}

pub(crate) fn milliseconds(frames: u32, sample_rate: u32) -> f32 {
    frames as f32 * 1_000.0 / sample_rate as f32
}

/// The delay a processor adds. Every processor here runs at [`MIC_SAMPLE_RATE`].
pub(crate) fn processor_ms(processor: &dyn BlockProcessor) -> f32 {
    processor.latency_frames() as f32 * 1_000.0 / MIC_SAMPLE_RATE
}

/// Audio to keep in the bridge, for a device that records in blocks this long.
///
/// The bridge starts right after a block arrived, and then has to last until the
/// next one: a whole period, plus lateness. Half a period is only enough once the
/// bridge has settled, but for small periods the margin covers the difference
/// unless a wake is a millisecond late in the first moments. So they keep the
/// lower delay. The tests below simulate both.
pub(crate) fn bridge_target_ms(capture_period_ms: f32) -> f32 {
    let share = if capture_period_ms <= SMALL_PERIOD_MS {
        0.5
    } else {
        1.0
    };
    capture_period_ms * share + WAKE_MARGIN_MS
}

/// The largest usual block of either device, in frames of the bridge's output.
/// Each side is a period in frames and its sample rate.
pub(crate) fn bridge_block(capture: (u32, u32), render: (u32, u32)) -> usize {
    let recorded = u64::from(capture.0) * u64::from(render.1);
    let recorded = recorded.div_ceil(u64::from(capture.1.max(1)));
    usize::try_from(recorded.max(u64::from(render.0))).unwrap_or(usize::MAX)
}

/// The part of the delay that stays the same while a stream runs. A sample waits
/// half a capture period on average before the bridge gets it.
pub(crate) fn fixed_delay_ms(capture_period_ms: f32, processor_ms: f32) -> f32 {
    capture_period_ms * 0.5 + processor_ms + RENDER_ENGINE_MS
}

/// Notices a source that sends nothing but exact zeros.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZeroWatch {
    zeros: usize,
    limit: usize,
    sample_rate: usize,
}

impl ZeroWatch {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            zeros: 0,
            limit: sample_rate as usize * NO_SIGNAL_SECONDS,
            sample_rate: sample_rate as usize,
        }
    }

    /// Hears a block of `frames` and says whether the signal is missing.
    pub(crate) fn hear(&mut self, block: &[f32], frames: usize) -> bool {
        self.zeros = if block.iter().all(|sample| *sample == 0.0) {
            self.zeros.saturating_add(frames)
        } else {
            0
        };
        self.zeros >= self.limit
    }

    /// No audio came for this long, which counts as zeros.
    pub(crate) fn pass(&mut self, milliseconds: u32) -> bool {
        let frames = self.sample_rate * milliseconds as usize / 1_000;
        self.zeros = self.zeros.saturating_add(frames);
        self.zeros >= self.limit
    }
}

/// Notices a microphone that stopped sending without reporting an error.
///
/// Only one that did send counts, so a slow start is not taken for a failure.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PacketWatch {
    /// Checks since the last packet. `None` before the first one.
    quiet: Option<u32>,
}

impl PacketWatch {
    pub(crate) fn arrived(&mut self) {
        self.quiet = Some(0);
    }

    /// Nothing came for a whole check. True when opening it again may help.
    pub(crate) fn check(&mut self) -> bool {
        self.quiet = self.quiet.map(|checks| checks.saturating_add(1));
        self.quiet.is_some_and(|checks| checks >= QUIET_CHECKS)
    }
}

/// Decides whether to open the devices again after a failure.
///
/// Windows reports a changed format and an unplugged device with the same code,
/// so the only way to tell them apart is to try again for a few seconds.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Retries {
    failures: u32,
    opening: Duration,
}

impl Retries {
    /// Call when a stream that lasted `ran` has failed.
    pub(crate) fn again(&mut self, error: &PlatformError, ran: Duration) -> bool {
        if ran >= HEALTHY_RUN {
            *self = Self::default();
        }
        self.failures += 1;
        let may_pass = matches!(
            error,
            PlatformError::DeviceNotFound(_) | PlatformError::Os(_)
        );
        may_pass && self.failures <= MAX_ATTEMPTS
    }

    /// Like [`Self::again`], but also gives up when the attempts are slow.
    /// `attempt` is how long this one took. One may include hours of sleep, so
    /// it counts for no more than [`PATIENCE`].
    pub(crate) fn again_after(
        &mut self,
        error: &PlatformError,
        ran: Duration,
        attempt: Duration,
    ) -> bool {
        let again = self.again(error, ran);
        self.opening += attempt.min(PATIENCE);
        again && self.opening < MAX_OPENING
    }

    /// How long to wait before the next attempt. Short at first, because a
    /// changed format is ready at once.
    pub(crate) fn pause_ms(&self) -> u32 {
        let doublings = self.failures.saturating_sub(1);
        FIRST_PAUSE_MS
            .saturating_mul(2_u32.saturating_pow(doublings))
            .min(LONGEST_PAUSE_MS)
    }
}

/// Measures how long a stream worked before it failed. Time spent opening
/// devices does not count, because a slow failure is still a failure.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Uptime {
    since: Option<Instant>,
}

impl Uptime {
    /// Everything is open and works.
    pub(crate) fn works(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// Something failed. `attempt` is when the look that found it began.
    pub(crate) fn failed(&mut self, attempt: Instant) -> Duration {
        self.since.take().map_or(Duration::ZERO, |since| {
            attempt.saturating_duration_since(since)
        })
    }
}

/// Decides when to try again to watch what refused to be watched.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WatchRetries {
    tries: usize,
}

impl WatchRetries {
    /// Something happened, so trying has a new chance.
    pub(crate) fn event(&mut self) {
        self.tries = 0;
    }

    /// How long to wait for an event before the next try. `None` means to wait
    /// for an event only.
    pub(crate) fn pause(&mut self, is_all_watched: bool) -> Option<Duration> {
        if is_all_watched {
            return None;
        }
        let pause = WATCH_PAUSES.get(self.tries).copied()?;
        self.tries += 1;
        Some(pause)
    }
}

/// Watches each item. One that refuses stays in `unwatched` for the next try, as
/// long as it is alive.
pub(crate) fn watch_each<T, W>(
    unwatched: &mut Vec<T>,
    is_alive: impl Fn(&T) -> bool,
    watch: impl Fn(&T) -> Option<W>,
) -> Vec<W> {
    let mut watched = Vec::new();
    unwatched.retain(|item| {
        let new = watch(item);
        let has_failed = new.is_none();
        watched.extend(new);
        has_failed && is_alive(item)
    });
    watched
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fill::RenderFill;
    use quietbus_core::bridge::{clock_bridge, BridgeConfig};
    use quietbus_core::platform::DeviceId;

    fn periods(default: u32, fundamental: u32, min: u32, max: u32) -> EnginePeriods {
        EnginePeriods {
            default,
            fundamental,
            min,
            max,
        }
    }

    #[test]
    fn picks_the_smallest_legal_period() {
        assert_eq!(periods(448, 4, 48, 448).smallest(), Some(48));
        assert_eq!(periods(480, 32, 100, 480).smallest(), Some(128));
        assert_eq!(periods(480, 480, 480, 480).smallest(), Some(480));
    }

    #[test]
    fn distrusts_impossible_periods() {
        assert_eq!(EnginePeriods::default().smallest(), None);
        assert_eq!(periods(480, 0, 128, 480).smallest(), None);
        assert_eq!(periods(480, 500, 490, 480).smallest(), None);
        assert_eq!(periods(480, 7, u32::MAX, 480).smallest(), None);
    }

    #[test]
    fn converts_windows_durations() {
        assert_eq!(frames_from_hns(100_000, 48_000), 480);
        assert_eq!(frames_from_hns(101_587, 44_100), 448);
        assert_eq!(frames_from_hns(-1, 48_000), 0);
        assert_eq!(frames_from_hns(i64::MAX, 192_000), u32::MAX);
        assert_eq!(milliseconds(480, 48_000), 10.0);
    }

    #[test]
    fn the_bridge_block_counts_in_output_frames() {
        assert_eq!(bridge_block((256, 96_000), (120, 48_000)), 128);
        assert_eq!(bridge_block((441, 44_100), (128, 48_000)), 480);
        assert_eq!(bridge_block((128, 48_000), (480, 48_000)), 480);
        assert_eq!(bridge_block((1, 0), (1, 48_000)), 48_000);
    }

    #[test]
    fn small_periods_fit_the_delay_goal_on_paper() {
        let period = 128;
        let period_ms = milliseconds(period, 48_000);
        let queued = milliseconds(RenderFill::new(period, 1_056, 48_000).level(), 48_000);
        let total = fixed_delay_ms(period_ms, 0.0) + bridge_target_ms(period_ms) + queued;
        // The bridge's filter adds a little more, which it reports itself.
        assert!(total < 9.0, "{total} ms");
    }

    /// Two devices at 48 kHz, joined as the mic path joins them.
    struct Simulation {
        /// Block sizes in frames.
        capture: u32,
        render: u32,
        /// How much slower the output's clock runs.
        drift_ppm: f64,
        /// Every wake is late by up to this much.
        lateness_ms: f64,
        /// When the output starts, in capture periods.
        phase: f64,
    }

    impl Simulation {
        /// Runs the real bridge for ten seconds and counts its dropouts.
        fn dropouts(&self) -> u64 {
            let (mut writer, mut reader) = clock_bridge(BridgeConfig {
                input_rate: 48_000.0,
                output_rate: 48_000.0,
                channels: 1,
                target_ms: bridge_target_ms(milliseconds(self.capture, 48_000)),
                input_block: self.capture as usize,
                max_block: bridge_block((self.capture, 48_000), (self.render, 48_000)),
            })
            .unwrap();
            let recorded = vec![0.1; self.capture as usize];
            let mut played = vec![0.0; self.render as usize];
            // A fixed sequence, so that a failure can be repeated.
            let mut seed = 1_u32;
            let mut late = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                f64::from(seed >> 16) / 65_536.0 * self.lateness_ms
            };
            let write_every = f64::from(self.capture) / 48.0;
            let read_every = f64::from(self.render) / 48.0 * (1.0 + self.drift_ppm * 1e-6);
            let (mut writes, mut reads) = (0.0, 0.0);
            let mut next_write = late();
            let mut next_read = self.phase * write_every + late();
            while next_write < 10_000.0 {
                if next_write <= next_read {
                    writer.write(&recorded);
                    writes += 1.0;
                    next_write = writes * write_every + late();
                } else {
                    reader.read(&mut played);
                    reads += 1.0;
                    next_read = self.phase * write_every + reads * read_every + late();
                }
            }
            assert!(reader.monitor().delay_ms() > 0.0, "it never started");
            reader.monitor().dropouts()
        }
    }

    fn assert_no_dropouts(capture: u32, lateness_ms: f64) {
        for render in [128, 160, 480] {
            for drift_ppm in [0.0, 50.0, -50.0] {
                for phase in [0.01, 0.6] {
                    let dropouts = Simulation {
                        capture,
                        render,
                        drift_ppm,
                        lateness_ms,
                        phase,
                    }
                    .dropouts();
                    let case = format!("{capture} to {render}, {drift_ppm} ppm, phase {phase}");
                    assert_eq!(dropouts, 0, "{case}");
                }
            }
        }
    }

    #[test]
    fn a_10_ms_capture_never_runs_the_bridge_dry() {
        assert_no_dropouts(480, 1.0);
    }

    #[test]
    fn medium_captures_never_run_the_bridge_dry() {
        assert_no_dropouts(192, 1.0);
    }

    #[test]
    fn small_captures_do_without_the_longer_delay() {
        assert_no_dropouts(128, 0.3);
    }

    #[test]
    fn processor_delay_is_in_milliseconds() {
        struct Delays(usize);
        impl BlockProcessor for Delays {
            fn process(&mut self, _: &mut [f32]) {}
            fn latency_frames(&self) -> usize {
                self.0
            }
        }
        assert_eq!(processor_ms(&Delays(480)), 10.0);
        assert_eq!(processor_ms(&Delays(0)), 0.0);
    }

    #[test]
    fn missing_audio_counts_as_zeros() {
        let mut watch = ZeroWatch::new(48_000);
        assert!(!watch.pass(1_900));
        assert!(watch.pass(100));
        assert!(!watch.hear(&[0.1, 0.0], 1));
    }

    #[test]
    fn two_seconds_of_zeros_is_no_signal_until_sound_returns() {
        let mut watch = ZeroWatch::new(1_000);
        assert!(!watch.hear(&[0.0; 1_999], 1_999));
        assert!(watch.hear(&[0.0], 1));
        assert!(!watch.hear(&[0.0, 1e-9], 2));
        assert!(!watch.hear(&[0.0; 1_999], 1_999));
    }

    #[test]
    fn gives_up_on_an_unplugged_device_but_not_on_a_new_format() {
        let gone = PlatformError::DeviceNotFound(DeviceId("mic".into()));
        let mut retries = Retries::default();
        for _ in 0..MAX_ATTEMPTS {
            assert!(retries.again(&gone, Duration::ZERO));
        }
        assert!(!retries.again(&gone, Duration::ZERO));
        assert!(retries.again(&gone, HEALTHY_RUN));
    }

    #[test]
    fn retries_last_for_seconds_and_start_quickly() {
        let error = PlatformError::Os("the Windows audio service is not running".into());
        let mut retries = Retries::default();
        let mut pauses = Vec::new();
        while retries.again(&error, Duration::ZERO) {
            pauses.push(retries.pause_ms());
        }
        assert_eq!(pauses[..4], [100, 200, 400, 400]);
        let total: u32 = pauses.iter().sum();
        assert!((5_000..=10_000).contains(&total), "{total} ms");
        // A stream that worked again starts from the short pause.
        assert!(retries.again(&error, HEALTHY_RUN));
        assert_eq!(retries.pause_ms(), 100);
    }

    #[test]
    fn a_microphone_must_have_sent_something_to_count_as_stopped() {
        let mut watch = PacketWatch::default();
        assert!((0..100).all(|_| !watch.check()));
        for _ in 0..2 {
            watch.arrived();
            assert!((1..QUIET_CHECKS).all(|_| !watch.check()));
        }
        assert!(watch.check());
    }

    #[test]
    fn a_refusal_is_final() {
        let mut retries = Retries::default();
        assert!(!retries.again(&PlatformError::PermissionDenied, HEALTHY_RUN));
        let unsupported = PlatformError::Unsupported("channel".into());
        assert!(!retries.again(&unsupported, HEALTHY_RUN));
    }

    #[test]
    fn time_spent_opening_is_not_time_that_worked() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut uptime = Uptime::default();
        assert_eq!(uptime.failed(after(5)), Duration::ZERO);
        uptime.works(after(5));
        uptime.works(after(9));
        assert_eq!(uptime.failed(after(10)), Duration::from_secs(5));
        assert_eq!(uptime.failed(after(15)), Duration::ZERO);
    }

    /// Fails until it gives up. Returns the attempts and the time they took with
    /// a strip's pauses.
    fn attempts_of(attempt: Duration) -> (u32, Duration) {
        let error = PlatformError::Os("Windows did not answer".into());
        let mut retries = Retries::default();
        let (mut attempts, mut total) = (1, attempt);
        while retries.again_after(&error, Duration::ZERO, attempt) {
            attempts += 1;
            total += Duration::from_millis(250) + attempt;
        }
        (attempts, total)
    }

    #[test]
    fn captures_that_never_answer_give_up_after_about_10_seconds() {
        // A wait may end a moment early.
        let (attempts, total) = attempts_of(PATIENCE - Duration::from_millis(2));
        assert_eq!(attempts, 2);
        assert!(total < Duration::from_secs(11), "{total:?}");
    }

    #[test]
    fn quick_failures_keep_every_attempt() {
        let (attempts, _) = attempts_of(Duration::from_millis(300));
        assert_eq!(attempts, MAX_ATTEMPTS + 1);
    }

    #[test]
    fn sleep_or_a_healthy_run_does_not_use_up_the_time() {
        let error = PlatformError::Os("Windows did not answer".into());
        let mut retries = Retries::default();
        let hours = Duration::from_secs(8 * 3_600);
        assert!(retries.again_after(&error, Duration::ZERO, hours));
        assert!(retries.again_after(&error, HEALTHY_RUN, PATIENCE));
        assert!(!retries.again_after(&error, Duration::ZERO, PATIENCE));
    }

    #[test]
    fn a_device_that_always_refuses_is_left_alone_until_an_event() {
        let mut retries = WatchRetries::default();
        for _ in 0..2 {
            let pauses: Vec<_> = std::iter::from_fn(|| retries.pause(false)).collect();
            assert_eq!(pauses, WATCH_PAUSES);
            assert_eq!(retries.pause(false), None);
            retries.event();
        }
        assert_eq!(retries.pause(true), None);
        assert_eq!(retries.pause(false), Some(WATCH_PAUSES[0]));
    }

    #[test]
    fn what_refuses_is_tried_again_while_it_is_alive() {
        let mut unwatched = vec!["works", "refuses", "dead"];
        let is_alive = |item: &&str| *item != "dead";
        let first = watch_each(&mut unwatched, is_alive, |item| {
            (*item == "works").then_some(*item)
        });
        assert_eq!((first, &unwatched), (vec!["works"], &vec!["refuses"]));
        let second = watch_each(&mut unwatched, is_alive, |item| Some(*item));
        assert_eq!(second, ["refuses"]);
        assert!(unwatched.is_empty());
    }

    #[test]
    fn slow_failures_to_open_still_run_out_of_attempts() {
        let error = PlatformError::Os("Windows did not answer".into());
        let mut now = Instant::now();
        let (mut uptime, mut retries) = (Uptime::default(), Retries::default());
        uptime.works(now);
        let mut attempts = 0;
        loop {
            now += Duration::from_secs(5);
            if !retries.again(&error, uptime.failed(now)) {
                break;
            }
            attempts += 1;
        }
        assert_eq!(attempts, MAX_ATTEMPTS);
    }
}
