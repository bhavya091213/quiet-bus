//! Level metering: a tap on the audio thread and a needle on the UI side.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use quietbus_core::processor::BlockProcessor;

/// Lowest level the ruler shows, in dB.
pub const RULER_MIN_DB: f32 = -60.0;
/// Highest level the ruler shows, in dB.
pub const RULER_MAX_DB: f32 = 12.0;
/// Gives the range people use more room than the quiet end.
const RULER_CURVE: f32 = 1.5;

/// Loudest sample since the UI last looked. Written by one audio thread.
#[derive(Debug, Default)]
pub struct Level(AtomicU32);

impl Level {
    /// Remembers `peak` if it is the loudest so far. Safe on the audio thread.
    fn raise(&self, peak: f32) {
        // Bits of non-negative floats sort like the floats themselves.
        self.0.fetch_max(peak.to_bits(), Ordering::Relaxed);
    }

    /// Returns the loudest sample and starts again from silence.
    #[must_use]
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }
}

/// Measures what a processor lets out.
pub struct Metered<P> {
    inner: P,
    level: Arc<Level>,
}

impl<P: BlockProcessor> Metered<P> {
    /// Wraps `inner`; the UI reads `level`.
    #[must_use]
    pub fn new(inner: P, level: Arc<Level>) -> Self {
        Self { inner, level }
    }
}

impl<P: BlockProcessor> BlockProcessor for Metered<P> {
    fn process(&mut self, interleaved: &mut [f32]) {
        self.inner.process(interleaved);
        // `max` drops NaN, so a bad sample can never stick in the meter.
        let peak = interleaved.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        self.level.raise(peak);
    }

    fn latency_frames(&self) -> usize {
        self.inner.latency_frames()
    }
}

/// Where a level sits on the ruler, from 0.0 to 1.0. The fader and the meter
/// share it, so 0 dB is the same place for both.
#[must_use]
pub fn ruler_position(db: f32) -> f32 {
    let linear = (db - RULER_MIN_DB) / (RULER_MAX_DB - RULER_MIN_DB);
    linear.clamp(0.0, 1.0).powf(RULER_CURVE)
}

/// The level at a place on the ruler: the reverse of [`ruler_position`].
#[must_use]
pub fn ruler_db(position: f32) -> f32 {
    let linear = position.clamp(0.0, 1.0).powf(1.0 / RULER_CURVE);
    RULER_MIN_DB + linear * (RULER_MAX_DB - RULER_MIN_DB)
}

/// A meter that jumps up at once and falls slowly enough to read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Needle(f32);

impl Needle {
    /// Ruler steps. Finer changes are invisible and would only cost a redraw.
    const STEPS: f32 = 240.0;
    /// How far the needle falls per update.
    const FALL: f32 = 0.05;

    /// The needle after hearing `peak`, a linear sample value.
    #[must_use]
    pub fn moved(self, peak: f32) -> Self {
        let target = ruler_position(20.0 * peak.max(1.0e-6).log10());
        let next = target.max(self.0 - Self::FALL).max(0.0);
        Self((next * Self::STEPS).round() / Self::STEPS)
    }

    /// Place on the ruler, from 0.0 to 1.0.
    #[must_use]
    pub fn position(self) -> f32 {
        self.0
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
    fn meters_the_processed_audio_and_keeps_the_loudest_block() {
        let level = Arc::new(Level::default());
        let mut metered = Metered::new(Half, Arc::clone(&level));
        metered.process(&mut [0.2, -0.8]);
        metered.process(&mut [0.1, f32::NAN]);
        assert_eq!(level.take(), 0.4);
        assert_eq!(level.take(), 0.0);
        assert_eq!(metered.latency_frames(), 7);
    }

    #[test]
    fn the_ruler_reads_back_what_was_set() {
        for db in [-60.0, -24.0, -6.0, 0.0, 12.0] {
            assert!((ruler_db(ruler_position(db)) - db).abs() < 0.01, "{db}");
        }
    }

    #[test]
    fn the_needle_jumps_up_and_comes_to_rest_at_zero() {
        let loud = Needle::default().moved(1.0);
        assert!((loud.position() - ruler_position(0.0)).abs() < 0.01);
        let falling = loud.moved(0.0);
        assert!(falling.position() < loud.position() && falling.position() > 0.5);
        let rested = (0..40).fold(falling, |needle, _| needle.moved(0.0));
        assert_eq!(rested, Needle::default());
    }
}
