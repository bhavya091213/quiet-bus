//! Feed-forward soft-knee compressor with linked channels.

use super::ramp::Ramp;
use super::{approach, db_to_gain, gain_to_db, time_coefficient};

const KNEE_DB: f32 = 6.0;

#[derive(Clone, Debug)]
pub(super) struct Compressor {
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
    pub(super) fn new(sample_rate: f32) -> Self {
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

    pub(super) fn configure(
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

    pub(super) fn snap(&mut self) {
        self.makeup_and_mix.snap();
    }

    fn is_bypassed(&self) -> bool {
        !self.makeup_and_mix.is_moving() && self.makeup_and_mix.now()[1] == 0.0
    }

    #[inline]
    pub(super) fn process_frame(&mut self, frame: &mut [f32]) {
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
