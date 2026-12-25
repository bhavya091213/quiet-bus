//! Split-band de-esser: only the sibilant band is turned down.
//!
//! The band it turns down is `input - low-pass`, which sums back perfectly but
//! leaks voice from below the corner. A steep high-pass does the listening, so
//! loud vowels do not count as sibilance.

use crate::biquad::{Biquad, Coefficients};
use crate::envelope::{frame_peaks, Envelope};
use crate::fast_math::{level_db, level_gain};
use crate::ramp::Ramp;
use crate::{time_coefficient, MAX_BLOCK};

const ATTACK_MS: f32 = 0.5;
const RELEASE_MS: f32 = 60.0;
const SLOPE: f32 = 0.8;

#[derive(Clone, Debug)]
pub(crate) struct DeEsser {
    sample_rate: f32,
    low_pass: Biquad,
    detector: [Biquad; 2],
    mix: Ramp<1>,
    threshold_db: f32,
    max_reduction_db: f32,
    envelope: Envelope,
}

impl DeEsser {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            low_pass: Biquad::new(Coefficients::IDENTITY, sample_rate),
            detector: std::array::from_fn(|_| Biquad::new(Coefficients::IDENTITY, sample_rate)),
            mix: Ramp::new([0.0], sample_rate),
            threshold_db: 0.0,
            max_reduction_db: 0.0,
            envelope: Envelope::new(
                time_coefficient(ATTACK_MS, sample_rate),
                time_coefficient(RELEASE_MS, sample_rate),
            ),
        }
    }

    pub(crate) fn configure(
        &mut self,
        on: bool,
        freq: f32,
        threshold_db: f32,
        max_reduction_db: f32,
    ) {
        self.low_pass
            .set(Coefficients::low_pass(freq, self.sample_rate));
        for filter in &mut self.detector {
            filter.set(Coefficients::high_pass(freq, self.sample_rate));
        }
        self.threshold_db = threshold_db;
        self.max_reduction_db = max_reduction_db;
        if self.is_bypassed() {
            // What it heard before it was switched off no longer matters.
            self.low_pass.reset();
            self.detector.iter_mut().for_each(Biquad::reset);
            self.envelope.reset();
        }
        self.mix.set([if on { 1.0 } else { 0.0 }]);
    }

    pub(crate) fn snap(&mut self) {
        self.mix.snap();
    }

    fn is_bypassed(&self) -> bool {
        !self.mix.is_moving() && self.mix.now()[0] == 0.0
    }

    #[cfg(test)]
    fn process_frame<const C: usize>(&mut self, frame: &mut [f32; C]) {
        self.process(std::slice::from_mut(frame));
    }

    /// Handles up to `MAX_BLOCK` frames in place.
    #[inline]
    pub(crate) fn process<const C: usize>(&mut self, block: &mut [[f32; C]]) {
        if self.is_bypassed() {
            return;
        }
        let frames = block.len().min(MAX_BLOCK);
        let mut low = [[0.0; C]; MAX_BLOCK];
        low[..frames].copy_from_slice(&block[..frames]);
        let mut sibilance = low;
        self.low_pass.process(&mut low[..frames]);
        for filter in &mut self.detector {
            filter.process(&mut sibilance[..frames]);
        }
        // Peaks become wanted reductions, then smoothed ones, then gains.
        let mut work = frame_peaks(&sibilance[..frames]);
        for value in &mut work {
            let over = (level_db(*value) - self.threshold_db).max(0.0);
            *value = (over * SLOPE).min(self.max_reduction_db);
        }
        let active = self.envelope.follow(&mut work[..frames]);
        if self.mix.is_moving() {
            for value in &mut work[..frames] {
                self.mix.tick();
                *value = 1.0 + self.mix.now()[0] * (level_gain(-*value) - 1.0);
            }
        } else if active {
            for value in &mut work {
                *value = level_gain(-*value);
            }
        } else {
            // Without reduction the bands sum back to the input.
            return;
        }
        for ((frame, low), gain) in block.iter_mut().zip(&low).zip(work) {
            for (sample, low) in frame.iter_mut().zip(low) {
                *sample = low + (*sample - low) * gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gain_to_db;
    use std::f32::consts::PI;

    fn change_db(freq: f32) -> f32 {
        let mut deesser = DeEsser::new(48_000.0);
        deesser.configure(true, 5_500.0, -30.0, 12.0);
        let mut peak = 0.0_f32;
        for n in 0..48_000 {
            let mut frame = [0.5 * (2.0 * PI * freq * n as f32 / 48_000.0).sin()];
            deesser.process_frame(&mut frame);
            if n > 24_000 {
                peak = peak.max(frame[0].abs());
            }
        }
        gain_to_db(peak) - gain_to_db(0.5)
    }

    #[test]
    fn turns_down_sibilance_only() {
        assert!(change_db(9_000.0) < -6.0);
        assert!(change_db(300.0).abs() < 1.0);
    }
}
