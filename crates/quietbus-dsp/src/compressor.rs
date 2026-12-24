//! Feed-forward soft-knee compressor with linked channels.

use crate::{db_to_gain, gain_to_db, time_coefficient};

const KNEE_DB: f32 = 6.0;

#[derive(Clone, Debug)]
pub(crate) struct Compressor {
    sample_rate: f32,
    threshold_db: f32,
    slope: f32,
    attack: f32,
    release: f32,
    makeup_db: f32,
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
            makeup_db: 0.0,
            reduction_db: 0.0,
        }
    }

    pub(crate) fn configure(
        &mut self,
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
        self.makeup_db = makeup_db;
    }

    #[inline]
    pub(crate) fn process_frame(&mut self, frame: &mut [f32]) {
        let peak = frame.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        let target = self.target_reduction(gain_to_db(peak));
        let coefficient = if target > self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db = target + coefficient * (self.reduction_db - target);
        let gain = db_to_gain(self.makeup_db - self.reduction_db);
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
        compressor.configure(-20.0, 4.0, 1.0, 50.0, 0.0);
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
