//! Feed-forward soft-knee compressor with linked channels.

use crate::envelope::{frame_peaks, Envelope};
use crate::fast_math::{level_db, level_gain};
use crate::ramp::Ramp;
use crate::{db_to_gain, time_coefficient, MAX_BLOCK};

const KNEE_DB: f32 = 6.0;

#[derive(Clone, Debug)]
pub(crate) struct Compressor {
    sample_rate: f32,
    threshold_db: f32,
    slope: f32,
    /// Make-up gain, then how much of the effect is mixed in.
    makeup_and_mix: Ramp<2>,
    envelope: Envelope,
}

impl Compressor {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            threshold_db: 0.0,
            slope: 0.0,
            makeup_and_mix: Ramp::new([1.0, 0.0], sample_rate),
            envelope: Envelope::new(0.0, 0.0),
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
        self.envelope.attack = time_coefficient(attack_ms, self.sample_rate);
        self.envelope.release = time_coefficient(release_ms, self.sample_rate);
        let was_off = self.is_bypassed();
        self.makeup_and_mix
            .set([db_to_gain(makeup_db), if on { 1.0 } else { 0.0 }]);
        if was_off {
            // What it heard before it was switched off no longer matters.
            self.envelope.reset();
        }
    }

    pub(crate) fn snap(&mut self) {
        self.makeup_and_mix.snap();
    }

    fn is_bypassed(&self) -> bool {
        !self.makeup_and_mix.is_moving() && self.makeup_and_mix.now()[1] == 0.0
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
        // Peaks become wanted reductions, then smoothed ones, then gains.
        let mut work = frame_peaks(block);
        for value in &mut work {
            *value = self.target_reduction(level_db(*value));
        }
        let frames = block.len().min(MAX_BLOCK);
        let active = self.envelope.follow(&mut work[..frames]);
        if self.makeup_and_mix.is_moving() {
            for value in &mut work[..frames] {
                self.makeup_and_mix.tick();
                let [makeup, mix] = *self.makeup_and_mix.now();
                *value = 1.0 + mix * (makeup * level_gain(-*value) - 1.0);
            }
        } else {
            let [makeup, mix] = *self.makeup_and_mix.now();
            if !active && makeup == 1.0 {
                return;
            }
            for value in &mut work {
                *value = 1.0 + mix * (makeup * level_gain(-*value) - 1.0);
            }
        }
        for (frame, gain) in block.iter_mut().zip(work) {
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    /// Positive dB of reduction wanted for an input level. Written without
    /// branches, so several levels can be worked out at once.
    #[inline(always)]
    fn target_reduction(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold_db;
        let in_knee = (over + KNEE_DB / 2.0).clamp(0.0, KNEE_DB);
        let above_knee = (over - KNEE_DB / 2.0).max(0.0);
        self.slope * (in_knee * in_knee / (2.0 * KNEE_DB) + above_knee)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gain_to_db;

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
