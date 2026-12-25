//! Level metering: measured on the audio thread, read by the window.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use quietbus_core::processor::BlockProcessor;

/// How long a peak takes to fade, so a slow reader still sees it.
const FALL_SECONDS: f32 = 0.2;

/// A recent peak as a linear sample value. Any number of readers may look.
#[derive(Debug, Default)]
pub(crate) struct Level(AtomicU32);

impl Level {
    pub(crate) fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Only for the one audio thread, or after its stream was dropped.
    pub(crate) fn set(&self, peak: f32) {
        self.0.store(peak.to_bits(), Ordering::Relaxed);
    }
}

/// Measures what a processor lets out.
pub(crate) struct Metered<P> {
    inner: P,
    level: Arc<Level>,
    fall_per_sample: f32,
}

impl<P: BlockProcessor> Metered<P> {
    pub(crate) fn new(inner: P, level: Arc<Level>, sample_rate: f32, channels: u16) -> Self {
        let samples = FALL_SECONDS * sample_rate * f32::from(channels.max(1));
        Self {
            inner,
            level,
            fall_per_sample: 1.0 / samples,
        }
    }
}

impl<P: BlockProcessor> BlockProcessor for Metered<P> {
    fn process(&mut self, interleaved: &mut [f32]) {
        self.inner.process(interleaved);
        // `max` drops NaN, so a bad sample can never stick in the meter.
        let peak = interleaved.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        let fall = 1.0 - interleaved.len() as f32 * self.fall_per_sample;
        let faded = self.level.get() * fall.max(0.0);
        // Below -100 dB counts as silence, which also avoids subnormals.
        let shown = peak.max(faded);
        self.level.set(if shown < 1.0e-5 { 0.0 } else { shown });
    }

    fn latency_frames(&self) -> usize {
        self.inner.latency_frames()
    }
}

impl<P> Drop for Metered<P> {
    fn drop(&mut self) {
        // Nobody else lets the needle fall once the stream is gone.
        self.level.set(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Half;
    impl BlockProcessor for Half {
        fn process(&mut self, audio: &mut [f32]) {
            audio.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn latency_frames(&self) -> usize {
            7
        }
    }

    #[test]
    fn holds_a_peak_long_enough_to_see_and_then_lets_go() {
        let level = Arc::new(Level::default());
        let mut metered = Metered::new(Half, Arc::clone(&level), 48_000.0, 1);
        metered.process(&mut [0.2, -0.8]);
        assert_eq!(level.get(), 0.4);
        // A window that draws 30 times a second must not miss it.
        (0..12).for_each(|_| metered.process(&mut [0.0; 128]));
        assert!(level.get() > 0.3, "{}", level.get());
        metered.process(&mut [f32::NAN; 2]);
        assert!(level.get() > 0.3);
        (0..1_000).for_each(|_| metered.process(&mut [0.0; 128]));
        assert_eq!(level.get(), 0.0);
        assert_eq!(metered.latency_frames(), 7);
    }
}
