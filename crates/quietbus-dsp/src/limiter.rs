//! Look-ahead peak limiter. This is what stops loud pops.
//!
//! The gain needed for each frame is held at its lowest over the look-ahead
//! window, then averaged over the same window. Every average that reaches a
//! peak contains only gains low enough for it, so the ceiling holds without a
//! hard clip.

use crate::{db_to_gain, time_coefficient, MAX_CHANNELS};

/// Short on purpose: the whole mic path aims for under 10 ms.
const LOOKAHEAD_MS: f32 = 1.0;
const RELEASE_MS: f32 = 80.0;

#[derive(Clone, Debug)]
pub(crate) struct Limiter {
    ceiling: f32,
    enabled: bool,
    release: f32,
    held: f32,
    window: usize,
    position: usize,
    delay: Vec<[f32; MAX_CHANNELS]>,
    needed: Vec<f32>,
    smoothed: Vec<f32>,
}

impl Limiter {
    pub(crate) fn new(sample_rate: f32) -> Self {
        let window = ((LOOKAHEAD_MS * 0.001 * sample_rate) as usize).max(2);
        Self {
            ceiling: 1.0,
            enabled: true,
            release: time_coefficient(RELEASE_MS, sample_rate),
            held: 1.0,
            window,
            position: 0,
            delay: vec![[0.0; MAX_CHANNELS]; window],
            needed: vec![1.0; window],
            smoothed: vec![1.0; window],
        }
    }

    pub(crate) fn configure(&mut self, enabled: bool, ceiling_db: f32) {
        self.enabled = enabled;
        self.ceiling = db_to_gain(ceiling_db);
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.window - 1
    }

    /// Delays by `latency_frames` even when disabled, so toggling never shifts time.
    #[inline]
    pub(crate) fn process_frame(&mut self, frame: &mut [f32]) {
        let peak = frame.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
        self.needed[self.position] = if self.enabled && peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        let lowest = self.needed.iter().fold(1.0_f32, |min, g| min.min(*g));
        let recovering = 1.0 + self.release * (self.held - 1.0);
        self.held = lowest.min(recovering);
        self.smoothed[self.position] = self.held;
        let gain = self.smoothed.iter().sum::<f32>() / self.window as f32;

        let slot = &mut self.delay[self.position];
        for (stored, sample) in slot.iter_mut().zip(frame.iter()) {
            *stored = *sample;
        }
        self.position = (self.position + 1) % self.window;
        let oldest = &self.delay[self.position];
        for (sample, stored) in frame.iter_mut().zip(oldest) {
            let limited = stored * gain;
            // Guards against rounding in the average, not a sound-shaping clip.
            *sample = if self.enabled {
                limited.clamp(-self.ceiling, self.ceiling)
            } else {
                limited
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_holds_on_a_sudden_pop() {
        let mut limiter = Limiter::new(48_000.0);
        limiter.configure(true, -6.0);
        let ceiling = db_to_gain(-6.0);
        for n in 0..10_000 {
            let input = if (4_000..4_050).contains(&n) {
                8.0
            } else {
                0.1
            };
            let mut frame = [input, -input];
            limiter.process_frame(&mut frame);
            assert!(frame.iter().all(|s| s.abs() <= ceiling + 1.0e-6));
        }
    }

    #[test]
    fn quiet_audio_is_only_delayed() {
        let mut limiter = Limiter::new(48_000.0);
        limiter.configure(true, -1.0);
        let delay = limiter.latency_frames();
        let input: Vec<f32> = (0..1_000).map(|n| (n as f32 * 0.05).sin() * 0.5).collect();
        let output: Vec<f32> = input
            .iter()
            .map(|s| {
                let mut frame = [*s];
                limiter.process_frame(&mut frame);
                frame[0]
            })
            .collect();
        for n in delay..1_000 {
            assert!((output[n] - input[n - delay]).abs() < 1.0e-5);
        }
    }
}
