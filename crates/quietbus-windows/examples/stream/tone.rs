//! A quiet test tone, written over the finished mix.

use std::f32::consts::PI;
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;

const FREQUENCY_HZ: f64 = 440.0;
/// The peak, -40 dBFS. Fixed on purpose: nobody should be startled by a test.
const AMPLITUDE: f32 = 0.01;
/// Long enough that neither end clicks.
const FADE_SECONDS: f32 = 0.05;

/// Plays one tone, then silence for as long as it is asked to.
pub struct Tone {
    channels: usize,
    amplitude: f32,
    /// Turns of the sine per frame.
    step: f64,
    length: u64,
    fade: f32,
    position: u64,
    /// Every frame made so far, for the thread that watches.
    frames: Arc<AtomicU64>,
}

impl Tone {
    /// `silent` does the same work and writes zeros.
    pub fn new(format: StreamFormat, seconds: u64, silent: bool, frames: Arc<AtomicU64>) -> Self {
        Self {
            channels: usize::from(format.channels).max(1),
            amplitude: if silent { 0.0 } else { AMPLITUDE },
            step: FREQUENCY_HZ / f64::from(format.sample_rate),
            length: (seconds as f64 * f64::from(format.sample_rate)) as u64,
            fade: format.sample_rate * FADE_SECONDS,
            position: 0,
            frames,
        }
    }

    fn sample(&self) -> f32 {
        // From the position, so blocks join exactly and no error adds up.
        let turns = self.position as f64 * self.step;
        (turns.fract() * TAU).sin() as f32 * self.amplitude * self.gain()
    }

    /// Rises from 0 to 1, and falls back to 0 at the end of the tone.
    fn gain(&self) -> f32 {
        let left = self.length.saturating_sub(self.position);
        let edge = (self.position.min(left) as f32 / self.fade).min(1.0);
        0.5 - 0.5 * (edge * PI).cos()
    }
}

impl BlockProcessor for Tone {
    fn process(&mut self, interleaved: &mut [f32]) {
        let mut made = 0;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            frame.fill(self.sample());
            self.position += 1;
            made += 1;
        }
        self.frames.fetch_add(made, Ordering::Relaxed);
    }

    fn latency_frames(&self) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;

    fn tone(channels: u16, silent: bool) -> (Tone, Arc<AtomicU64>) {
        let format = StreamFormat {
            sample_rate: RATE as f32,
            channels,
        };
        let frames = Arc::default();
        (Tone::new(format, 1, silent, Arc::clone(&frames)), frames)
    }

    /// One second of tone and a little more, over a mix that is not silent.
    fn play(channels: u16, silent: bool) -> Vec<f32> {
        let mut sound = vec![0.5; (RATE + 1_000) * usize::from(channels)];
        tone(channels, silent).0.process(&mut sound);
        sound
    }

    fn peak(sound: &[f32]) -> f32 {
        sound
            .iter()
            .fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn it_peaks_at_minus_40_dbfs() {
        let level = 20.0 * peak(&play(1, false)).log10();
        assert!((level + 40.0).abs() < 0.1, "{level} dBFS");
    }

    #[test]
    fn it_is_440_hz() {
        let sound = play(1, false);
        let rises = sound[..RATE]
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count();
        assert!((438..=440).contains(&rises), "{rises}");
    }

    #[test]
    fn it_fades_in_and_out_and_then_stays_silent() {
        let sound = play(1, false);
        let ms = RATE / 1_000;
        for edge in [&sound[..ms], &sound[RATE - ms..RATE]] {
            assert!(peak(edge) < AMPLITUDE / 100.0);
        }
        // Still well below full level 20 ms from either end.
        for early in [&sound[..20 * ms], &sound[RATE - 20 * ms..RATE]] {
            assert!(peak(early) < AMPLITUDE / 2.0);
        }
        assert!(peak(&sound[50 * ms..60 * ms]) > AMPLITUDE * 0.99);
        assert_eq!(peak(&sound[RATE..]), 0.0);
        // A click is a jump. The steepest step of the plain sine is the limit.
        let steepest = AMPLITUDE * (TAU * FREQUENCY_HZ / RATE as f64) as f32;
        for pair in sound.windows(2) {
            assert!((pair[1] - pair[0]).abs() < steepest * 1.05);
        }
    }

    #[test]
    fn the_block_size_does_not_change_the_sound() {
        let whole = play(2, false);
        for frames in [1, 7, 480, 1_024] {
            let (mut tone, _) = tone(2, false);
            let mut sound = vec![0.5; whole.len()];
            for block in sound.chunks_mut(frames * 2) {
                tone.process(block);
            }
            assert!(sound == whole, "blocks of {frames}");
        }
    }

    #[test]
    fn both_sides_are_the_same() {
        let mono = play(1, false);
        let stereo = play(2, false);
        for (frame, sample) in stereo.chunks_exact(2).zip(&mono) {
            assert_eq!(frame, [*sample; 2]);
        }
    }

    #[test]
    fn silent_writes_only_zeros() {
        assert_eq!(peak(&play(2, true)), 0.0);
    }

    #[test]
    fn it_counts_frames_not_samples() {
        let (mut tone, frames) = tone(2, true);
        tone.process(&mut [0.0; 960]);
        tone.process(&mut []);
        tone.process(&mut [0.0; 20]);
        assert_eq!(frames.load(Ordering::Relaxed), 490);
    }
}
