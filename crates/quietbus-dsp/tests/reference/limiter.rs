//! Look-ahead peak limiter. This is what stops loud pops.
//!
//! The gain needed for each frame is held at its lowest over the look-ahead
//! window, then averaged over the same window. Every average that reaches a
//! peak contains only gains low enough for it, so the ceiling holds without a
//! hard clip. "Off" is a ceiling no signal reaches, so switching is a glide.

use super::peak_window::PeakWindow;
use super::ramp::Ramp;
use super::{db_to_gain, time_coefficient, MAX_CHANNELS};

/// Short on purpose: the whole mic path aims for under 10 ms.
const LOOKAHEAD_MS: f32 = 1.0;
const RELEASE_MS: f32 = 80.0;
const OFF_CEILING_DB: f32 = 120.0;

#[derive(Clone, Debug)]
pub(super) struct Limiter {
    ceiling_db: Ramp<1>,
    ceiling: f32,
    release: f32,
    held: f32,
    position: usize,
    delay: Vec<[f32; MAX_CHANNELS]>,
    ceilings: Vec<f32>,
    peaks: PeakWindow,
    smoothed: Vec<f32>,
    /// `f64` holds this sum of `f32` gains without building up rounding error.
    smoothed_sum: f64,
}

impl Limiter {
    pub(super) fn new(sample_rate: f32) -> Self {
        let window = ((LOOKAHEAD_MS * 0.001 * sample_rate) as usize).max(2);
        Self {
            ceiling_db: Ramp::new([OFF_CEILING_DB], sample_rate),
            ceiling: db_to_gain(OFF_CEILING_DB),
            release: time_coefficient(RELEASE_MS, sample_rate),
            held: 1.0,
            position: 0,
            delay: vec![[0.0; MAX_CHANNELS]; window],
            ceilings: vec![db_to_gain(OFF_CEILING_DB); window],
            peaks: PeakWindow::new(window),
            smoothed: vec![1.0; window],
            smoothed_sum: window as f64,
        }
    }

    /// Glides to a new ceiling. It holds once the glide and one look-ahead
    /// window have passed.
    pub(super) fn configure(&mut self, enabled: bool, ceiling_db: f32) {
        self.ceiling_db
            .set([if enabled { ceiling_db } else { OFF_CEILING_DB }]);
    }

    pub(super) fn snap(&mut self) {
        self.ceiling_db.snap();
        self.ceiling = db_to_gain(self.ceiling_db.now()[0]);
        self.ceilings.fill(self.ceiling);
    }

    /// Delays by `latency_frames` even when off, so toggling never shifts time.
    #[inline]
    pub(super) fn process_frame(&mut self, frame: &mut [f32]) {
        if self.ceiling_db.is_moving() {
            self.ceiling_db.tick();
            self.ceiling = db_to_gain(self.ceiling_db.now()[0]);
        }
        let peak = frame.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        let highest = self.peaks.push(peak);
        let lowest = if highest > self.ceiling {
            self.ceiling / highest
        } else {
            1.0
        };
        let recovering = 1.0 + self.release * (self.held - 1.0);
        self.held = lowest.min(recovering);
        let oldest_gain = std::mem::replace(&mut self.smoothed[self.position], self.held);
        self.smoothed_sum += f64::from(self.held) - f64::from(oldest_gain);
        let gain = (self.smoothed_sum / self.smoothed.len() as f64) as f32;

        self.ceilings[self.position] = self.ceiling;
        for (stored, sample) in self.delay[self.position].iter_mut().zip(frame.iter()) {
            *stored = *sample;
        }
        self.position = (self.position + 1) % self.delay.len();
        // Guards against rounding in the average, not a sound-shaping clip.
        let guard = self.ceilings[self.position].max(self.ceiling);
        for (sample, stored) in frame.iter_mut().zip(&self.delay[self.position]) {
            *sample = (stored * gain).clamp(-guard, guard);
        }
    }
}
