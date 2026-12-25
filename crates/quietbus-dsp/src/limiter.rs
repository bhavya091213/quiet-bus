//! Look-ahead peak limiter. This is what stops loud pops.
//!
//! The gain needed for each frame is held at its lowest over the look-ahead
//! window, then averaged over the same window. Every average that reaches a
//! peak contains only gains low enough for it, so the ceiling holds without a
//! hard clip. "Off" is a ceiling no signal reaches, so switching is a glide.

use crate::envelope::frame_peaks;
use crate::peak_window::PeakWindow;
use crate::ramp::Ramp;
use crate::{db_to_gain, time_coefficient, MAX_BLOCK, MAX_CHANNELS};

/// Short on purpose: the whole mic path aims for under 10 ms.
const LOOKAHEAD_MS: f32 = 1.0;
const RELEASE_MS: f32 = 80.0;
const OFF_CEILING_DB: f32 = 120.0;

#[derive(Clone, Debug)]
pub(crate) struct Limiter {
    ceiling_db: Ramp<1>,
    ceiling: f32,
    release: f32,
    held: f32,
    /// Frames since the ceiling or the held gain last changed, up to one window.
    /// Rounding stops the recovery about 0.001 dB short of full level, so this
    /// waits for a gain that stays the same, not for exactly 1.
    settled_frames: usize,
    position: usize,
    window: usize,
    /// The last `window` frames, interleaved.
    delay: Vec<f32>,
    ceilings: Vec<f32>,
    peaks: PeakWindow,
    smoothed: Vec<f32>,
    /// `f64` holds this sum of `f32` gains without building up rounding error.
    smoothed_sum: f64,
}

impl Limiter {
    pub(crate) fn new(sample_rate: f32) -> Self {
        let window = ((LOOKAHEAD_MS * 0.001 * sample_rate) as usize).max(2);
        Self {
            ceiling_db: Ramp::new([OFF_CEILING_DB], sample_rate),
            ceiling: db_to_gain(OFF_CEILING_DB),
            release: time_coefficient(RELEASE_MS, sample_rate),
            held: 1.0,
            settled_frames: window,
            position: 0,
            window,
            delay: vec![0.0; window * MAX_CHANNELS],
            ceilings: vec![db_to_gain(OFF_CEILING_DB); window],
            peaks: PeakWindow::new(window),
            smoothed: vec![1.0; window],
            smoothed_sum: window as f64,
        }
    }

    /// Glides to a new ceiling. It holds once the glide and one look-ahead
    /// window have passed.
    pub(crate) fn configure(&mut self, enabled: bool, ceiling_db: f32) {
        self.ceiling_db
            .set([if enabled { ceiling_db } else { OFF_CEILING_DB }]);
    }

    pub(crate) fn snap(&mut self) {
        self.ceiling_db.snap();
        self.ceiling = db_to_gain(self.ceiling_db.now()[0]);
        self.ceilings.fill(self.ceiling);
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.window - 1
    }

    #[cfg(test)]
    fn process_frame<const C: usize>(&mut self, frame: &mut [f32; C]) {
        self.process(std::slice::from_mut(frame));
    }

    /// Delays by `latency_frames` even when off, so toggling never shifts time.
    #[inline]
    pub(crate) fn process<const C: usize>(&mut self, block: &mut [[f32; C]]) {
        // Shorter than the delay, so a part never needs its own output.
        for part in block.chunks_mut(MAX_BLOCK.min(self.window - 1)) {
            let peaks = frame_peaks(part);
            let was_settled = self.settled_frames == self.window;
            let can_idle = was_settled && !self.ceiling_db.is_moving();
            if can_idle && peaks.iter().all(|peak| *peak <= self.ceiling) {
                // Nothing in the window needs limiting: only delay it.
                self.delay_part(part);
                if self.held != 1.0 {
                    for sample in part.as_flattened_mut() {
                        *sample *= self.held;
                    }
                }
            } else {
                // Also when only the ceiling moves: the stored peaks are old.
                if was_settled {
                    self.wake::<C>();
                }
                self.limit_part(part, &peaks);
            }
            self.position = (self.position + part.len()) % self.window;
        }
    }

    fn delay_part<const C: usize>(&mut self, part: &mut [[f32; C]]) {
        let read = (self.position + 1) % self.window;
        let ring = &mut self.delay[..self.window * C];
        exchange(ring, read * C, self.position * C, part.as_flattened_mut());
    }

    /// Rebuilds from the delayed audio what is not kept up while settled.
    fn wake<const C: usize>(&mut self) {
        // The frame at `position` is the oldest and leaves with the next one.
        let (newest, oldest) = self.delay[..self.window * C].split_at(self.position * C);
        let recent = oldest[C..].chunks_exact(C).chain(newest.chunks_exact(C));
        self.peaks
            .refill(recent.map(|frame| frame.iter().fold(0.0, |max, s| s.abs().max(max))));
        self.ceilings.fill(self.ceiling);
        self.smoothed.fill(self.held);
        self.smoothed_sum = self.window as f64 * f64::from(self.held);
    }

    fn limit_part<const C: usize>(&mut self, part: &mut [[f32; C]], peaks: &[f32; MAX_BLOCK]) {
        let frames = part.len().min(MAX_BLOCK);
        let ceilings = self.next_ceilings(frames);
        let mut highest = *peaks;
        self.peaks.process(&mut highest[..frames]);
        let gains = self.next_gains(frames, &highest, &ceilings);

        let mut guards = ceilings;
        let read = (self.position + 1) % self.window;
        exchange(
            &mut self.ceilings,
            read,
            self.position,
            &mut guards[..frames],
        );
        self.delay_part(part);
        for (i, frame) in part.iter_mut().enumerate().take(MAX_BLOCK) {
            // Guards against rounding in the average, not a sound-shaping clip.
            let guard = guards[i].max(ceilings[i]);
            for sample in frame {
                *sample = (*sample * gains[i]).max(-guard).min(guard);
            }
        }
    }

    fn next_ceilings(&mut self, frames: usize) -> [f32; MAX_BLOCK] {
        let mut ceilings = [self.ceiling; MAX_BLOCK];
        if self.ceiling_db.is_moving() {
            self.settled_frames = 0;
            for ceiling in &mut ceilings[..frames] {
                self.ceiling_db.tick();
                *ceiling = db_to_gain(self.ceiling_db.now()[0]);
            }
            self.ceiling = ceilings[frames - 1];
        }
        ceilings
    }

    /// Holds and averages the gain each frame needs.
    fn next_gains(
        &mut self,
        frames: usize,
        highest: &[f32; MAX_BLOCK],
        ceilings: &[f32; MAX_BLOCK],
    ) -> [f32; MAX_BLOCK] {
        let mut lowest = [1.0; MAX_BLOCK];
        for ((lowest, highest), ceiling) in lowest.iter_mut().zip(highest).zip(ceilings) {
            // Never above 1, and exactly 1 for everything under the ceiling.
            *lowest = ceiling / highest.max(*ceiling);
        }
        let (release, mut held, mut settled) = (self.release, self.held, self.settled_frames);
        let mut held_gains = [0.0; MAX_BLOCK];
        for (gain, lowest) in held_gains[..frames].iter_mut().zip(lowest) {
            let next = lowest.min(1.0 + release * (held - 1.0));
            settled = if next == held && lowest == 1.0 {
                settled + 1
            } else {
                0
            };
            held = next;
            *gain = held;
        }
        self.held = held;
        self.settled_frames = settled.min(self.window);

        let mut gains = held_gains;
        exchange(
            &mut self.smoothed,
            self.position,
            self.position,
            &mut gains[..frames],
        );
        let (mut sum, window) = (self.smoothed_sum, self.window as f64);
        for (gain, held) in gains[..frames].iter_mut().zip(held_gains) {
            sum += f64::from(held) - f64::from(*gain);
            *gain = (sum / window) as f32;
        }
        self.smoothed_sum = sum;
        gains
    }
}

/// Stores `values` in a ring at `write` and replaces them with what was at
/// `read`. Both go round the end once at most.
#[inline]
fn exchange(ring: &mut [f32], read: usize, write: usize, values: &mut [f32]) {
    let mut old = [0.0; MAX_BLOCK * MAX_CHANNELS];
    let old = &mut old[..values.len()];
    let (head, tail) = old.split_at_mut(values.len().min(ring.len() - read));
    head.copy_from_slice(&ring[read..read + head.len()]);
    tail.copy_from_slice(&ring[..tail.len()]);
    let (head, tail) = values.split_at(values.len().min(ring.len() - write));
    ring[write..write + head.len()].copy_from_slice(head);
    ring[..tail.len()].copy_from_slice(tail);
    values.copy_from_slice(old);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_holds_on_a_sudden_pop() {
        let mut limiter = Limiter::new(48_000.0);
        limiter.configure(true, -6.0);
        limiter.snap();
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
        limiter.snap();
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
