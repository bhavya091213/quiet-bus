//! Buffer sizes, delay and retry decisions. No OS calls, so it is tested anywhere.

use std::time::Duration;

use quietbus_core::platform::{PlatformError, MIC_SAMPLE_RATE};
use quietbus_core::processor::BlockProcessor;

/// How late an audio thread may wake before the bridge runs dry. A guess until
/// it is measured on a PC under a game's load.
const WAKE_MARGIN_MS: f32 = 1.5;
/// Delay of Windows' own render engine, from Microsoft's "Low Latency Audio".
const RENDER_ENGINE_MS: f32 = 1.3;
/// Exact zeros for this long mean that nothing is really arriving.
const NO_SIGNAL_SECONDS: usize = 2;
/// A stream that lasted this long worked, so its next failure is a new problem.
const HEALTHY_RUN: Duration = Duration::from_secs(2);
const MAX_ATTEMPTS: u32 = 10;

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

/// Audio to keep in the bridge: half of the writer's block, plus lateness.
pub(crate) fn bridge_target_ms(capture_period_ms: f32) -> f32 {
    capture_period_ms * 0.5 + WAKE_MARGIN_MS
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

/// Decides how much audio waits in the render buffer.
///
/// It starts with one period plus a small guard. The engine takes one period per
/// wake, so the guard is still there each time. An empty buffer means a wake was
/// missed and the listener heard a gap; the guard then grows for good.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderFill {
    level: u32,
    step: u32,
    capacity: u32,
}

impl RenderFill {
    pub(crate) fn new(period: u32, capacity: u32) -> Self {
        Self {
            level: (period + (period / 4).max(1)).min(capacity),
            step: (period / 2).max(1),
            capacity,
        }
    }

    /// Frames that wait after each write.
    pub(crate) fn level(&self) -> u32 {
        self.level
    }

    /// Frames to write now, and whether the buffer had run empty.
    pub(crate) fn on_wake(&mut self, waiting: u32) -> (u32, bool) {
        let ran_empty = waiting == 0;
        if ran_empty {
            self.level = self.level.saturating_add(self.step).min(self.capacity);
        }
        (self.level.saturating_sub(waiting), ran_empty)
    }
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

/// Decides whether to open the devices again after a failure.
///
/// Windows reports a changed format and an unplugged device with the same code,
/// so the only way to tell them apart is to try again for a moment.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Retries {
    failures: u32,
}

impl Retries {
    /// Call when a stream that lasted `ran` has failed.
    pub(crate) fn again(&mut self, error: &PlatformError, ran: Duration) -> bool {
        if ran >= HEALTHY_RUN {
            self.failures = 0;
        }
        self.failures += 1;
        let may_pass = matches!(
            error,
            PlatformError::DeviceNotFound(_) | PlatformError::Os(_)
        );
        may_pass && self.failures <= MAX_ATTEMPTS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let queued = milliseconds(RenderFill::new(period, 1_056).level(), 48_000);
        let total = fixed_delay_ms(period_ms, 0.0) + bridge_target_ms(period_ms) + queued;
        // The bridge's filter adds a little more, which it reports itself.
        assert!(total < 9.0, "{total} ms");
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
    fn steady_wakes_write_one_period_and_keep_the_guard() {
        let mut fill = RenderFill::new(128, 1_056);
        assert_eq!(fill.level(), 160);
        for _ in 0..100 {
            assert_eq!(fill.on_wake(32), (128, false));
        }
        assert_eq!(fill.on_wake(160), (0, false));
        assert_eq!(fill.on_wake(400), (0, false));
    }

    #[test]
    fn missed_wakes_grow_the_guard_up_to_the_buffer() {
        let mut fill = RenderFill::new(128, 256);
        assert_eq!(fill.on_wake(0), (224, true));
        assert_eq!(fill.on_wake(0), (256, true));
        assert_eq!(fill.on_wake(0), (256, true));
        assert_eq!(RenderFill::new(480, 480).level(), 480);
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
    fn a_refusal_is_final() {
        let mut retries = Retries::default();
        assert!(!retries.again(&PlatformError::PermissionDenied, HEALTHY_RUN));
        let unsupported = PlatformError::Unsupported("channel".into());
        assert!(!retries.again(&unsupported, HEALTHY_RUN));
    }
}
