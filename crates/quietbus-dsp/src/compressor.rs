//! Feed-forward soft-knee compressor with linked channels.

use crate::ramp::Ramp;
use crate::{approach, db_to_gain, gain_to_db, time_coefficient};

const KNEE_DB: f32 = 6.0;

#[derive(Clone, Debug)]
pub(crate) struct Compressor {
    sample_rate: f32,
    threshold_db: f32,
    slope: f32,
    attack: f32,
    release: f32,
    /// Make-up gain, then how much of the effect is mixed in.
    makeup_and_mix: Ramp<2>,
    reduction_db: f32,
}

impl Compressor {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            threshold_db: 0.0,
            slope: 0.0,
            attack: 0.0,
            release: 0.0,
            makeup_and_mix: Ramp::new([1.0, 0.0], sample_rate),
            reduction_db: 0.0,
        }
    }

    pub(crate) fn configure(
        &mut self,
        on: bool,
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    ) {
        self.threshold_db = threshold_db;
        self.slope = 1.0 - 1.0 / ratio.max(1.0);
        self.attack = time_coefficient(attack_ms, self.sample_rate);
        self.release = time_coefficient(release_ms, self.sample_rate);
        let was_off = self.is_bypassed();
        self.makeup_and_mix
            .set([db_to_gain(makeup_db), if on { 1.0 } else { 0.0 }]);
        if was_off {
            // What it heard before it was switched off no longer matters.
            self.reduction_db = 0.0;
        }
    }

    pub(crate) fn snap(&mut self) {
        self.makeup_and_mix.snap();
    }

    fn is_bypassed(&self) -> bool {
        !self.makeup_and_mix.is_moving() && self.makeup_and_mix.now()[1] == 0.0
    }

    #[inline]
    pub(crate) fn process_frame(&mut self, frame: &mut [f32]) {
        if self.is_bypassed() {
            return;
        }
        let peak = frame.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        let target = self.target_reduction(gain_to_db(peak));
        let coefficient = if target > self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db = approach(self.reduction_db, target, coefficient);
        self.makeup_and_mix.tick();
        let [makeup, mix] = *self.makeup_and_mix.now();
        let gain = 1.0 + mix * (makeup * db_to_gain(-self.reduction_db) - 1.0);
        for sample in frame {
            *sample *= gain;
        }
    }

    /// Positive dB of reduction wanted for an input level.
    fn target_reduction(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold_db;
        if over <= -KNEE_DB / 2.0 {
            0.0
        } else if over < KNEE_DB / 2.0 {
            self.slope * (over + KNEE_DB / 2.0).powi(2) / (2.0 * KNEE_DB)
        } else {
            self.slope * over
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled_gain_db(input_db: f32) -> f32 {
        let mut compressor = Compressor::new(48_000.0);
        compressor.configure(true, -20.0, 4.0, 1.0, 50.0, 0.0);
        let input = db_to_gain(input_db);
        let mut out = 0.0;
        for _ in 0..48_000 {
            let mut frame = [input];
            compressor.process_frame(&mut frame);
            out = frame[0];
        }
        gain_to_db(out) - input_db
    }

    #[test]
    fn follows_the_ratio_above_threshold() {
        // 12 dB over at 4:1 leaves 3 dB over, so 9 dB of reduction.
        assert!((settled_gain_db(-8.0) + 9.0).abs() < 0.1);
    }

    #[test]
    fn leaves_quiet_audio_alone() {
        assert!(settled_gain_db(-40.0).abs() < 0.01);
    }
}
