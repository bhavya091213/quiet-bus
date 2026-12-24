//! Split-band de-esser: only the sibilant band is turned down.

use crate::biquad::{Biquad, Coefficients};
use crate::{db_to_gain, gain_to_db, time_coefficient, MAX_CHANNELS};

const ATTACK_MS: f32 = 0.5;
const RELEASE_MS: f32 = 60.0;
const SLOPE: f32 = 0.8;

#[derive(Clone, Debug)]
pub(crate) struct DeEsser {
    sample_rate: f32,
    low_pass: Biquad,
    threshold_db: f32,
    max_reduction_db: f32,
    attack: f32,
    release: f32,
    reduction_db: f32,
}

impl DeEsser {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            low_pass: Biquad::new(Coefficients::IDENTITY),
            threshold_db: 0.0,
            max_reduction_db: 0.0,
            attack: time_coefficient(ATTACK_MS, sample_rate),
            release: time_coefficient(RELEASE_MS, sample_rate),
            reduction_db: 0.0,
        }
    }

    pub(crate) fn configure(&mut self, freq: f32, threshold_db: f32, max_reduction_db: f32) {
        self.low_pass
            .set(Coefficients::low_pass(freq, self.sample_rate));
        self.threshold_db = threshold_db;
        self.max_reduction_db = max_reduction_db;
    }

    #[inline]
    pub(crate) fn process_frame(&mut self, frame: &mut [f32]) {
        let mut low = [0.0_f32; MAX_CHANNELS];
        let mut peak = 0.0_f32;
        for (channel, sample) in frame.iter().enumerate() {
            low[channel] = self.low_pass.tick(channel, *sample);
            peak = peak.max((*sample - low[channel]).abs());
        }
        let over = (gain_to_db(peak) - self.threshold_db).max(0.0);
        let target = (over * SLOPE).min(self.max_reduction_db);
        let coefficient = if target > self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db = target + coefficient * (self.reduction_db - target);
        let gain = db_to_gain(-self.reduction_db);
        for (channel, sample) in frame.iter_mut().enumerate() {
            // The bands sum back to the input exactly when there is no reduction.
            *sample = low[channel] + (*sample - low[channel]) * gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn change_db(freq: f32) -> f32 {
        let mut deesser = DeEsser::new(48_000.0);
        deesser.configure(5_500.0, -30.0, 12.0);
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
