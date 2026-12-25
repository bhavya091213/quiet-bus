//! A direct line to a strip's audio thread, for what cannot wait until a busy
//! mixer is free: silence, and the meter that shows it.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use quietbus_core::processor::BlockProcessor;

use crate::meter::Level;

/// Fast enough to feel instant, slow enough not to click.
const FADE_SECONDS: f32 = 0.005;
/// How long the gate stays shut after the last hold. The strip's own mute needs
/// 10 ms to fade, plus 1 ms in its limiter.
const HANDOVER_SECONDS: f32 = 0.1;

/// Reaches the audio of one strip from any thread, without the mixer. Clones
/// reach the same strip, also after its stream was replaced.
#[derive(Clone, Debug, Default)]
pub struct StripLine {
    holds: Arc<AtomicU32>,
    was_heard: Arc<AtomicBool>,
    pub(crate) meter: Arc<Level>,
}

impl StripLine {
    /// Silences the strip from its next block on, until the returned hold is
    /// dropped. Drop it only once the mixer has muted or stopped the strip:
    /// after that the strip's settings decide again.
    #[must_use = "the strip is only silent while the hold exists"]
    pub fn hold(&self) -> Hold {
        self.holds.fetch_add(1, Ordering::Relaxed);
        Hold(Arc::clone(&self.holds))
    }

    /// Recent peak as a linear sample value.
    #[must_use]
    pub fn level(&self) -> f32 {
        self.meter.get()
    }

    /// True once anything but plain silence has come in.
    pub(crate) fn was_heard(&self) -> bool {
        self.was_heard.load(Ordering::Relaxed)
    }
}

impl PartialEq for StripLine {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.holds, &other.holds)
    }
}

/// Keeps a strip silent for as long as it exists.
#[derive(Debug)]
pub struct Hold(Arc<AtomicU32>);

impl Drop for Hold {
    fn drop(&mut self) {
        // Release: an audio thread that sees the hold gone also sees the
        // settings that were stored before.
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// Runs a processor and shuts its output while anyone holds the line.
pub(crate) struct Gate<P> {
    inner: P,
    line: StripLine,
    channels: usize,
    gain: f32,
    step: f32,
    handover_frames: usize,
    /// Frames to stay shut after the last hold.
    wait: usize,
    has_started: bool,
    has_heard: bool,
}

impl<P: BlockProcessor> Gate<P> {
    pub(crate) fn new(inner: P, line: StripLine, sample_rate: f32, channels: u16) -> Self {
        Self {
            inner,
            line,
            channels: usize::from(channels.max(1)),
            gain: 1.0,
            step: 1.0 / (FADE_SECONDS * sample_rate),
            handover_frames: (HANDOVER_SECONDS * sample_rate) as usize,
            wait: 0,
            has_started: false,
            has_heard: false,
        }
    }
}

impl<P: BlockProcessor> BlockProcessor for Gate<P> {
    fn process(&mut self, interleaved: &mut [f32]) {
        // Read before the strip reads its settings, see `Hold::drop`.
        let is_held = self.line.holds.load(Ordering::Acquire) > 0;
        if !self.has_heard && interleaved.iter().any(|s| *s != 0.0) {
            self.has_heard = true;
            self.line.was_heard.store(true, Ordering::Relaxed);
        }
        self.inner.process(interleaved);
        let is_first = !std::mem::replace(&mut self.has_started, true);
        if is_held {
            self.wait = self.handover_frames;
            if is_first {
                self.gain = 0.0;
            }
        } else if self.wait == 0 && self.gain >= 1.0 {
            return;
        }
        for frame in interleaved.chunks_mut(self.channels) {
            if self.wait > 0 {
                self.gain = (self.gain - self.step).max(0.0);
                if !is_held {
                    self.wait -= 1;
                }
            } else {
                self.gain = (self.gain + self.step).min(1.0);
            }
            if self.gain == 0.0 {
                // Not a product, so that a bad sample cannot get through.
                frame.fill(0.0);
            } else {
                frame.iter_mut().for_each(|s| *s *= self.gain);
            }
        }
    }

    fn latency_frames(&self) -> usize {
        self.inner.latency_frames()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Same;
    impl BlockProcessor for Same {
        fn process(&mut self, _: &mut [f32]) {}
        fn latency_frames(&self) -> usize {
            3
        }
    }

    fn last(gate: &mut Gate<Same>, frames: usize) -> f32 {
        let mut audio = vec![0.5; frames * 2];
        gate.process(&mut audio);
        audio[frames * 2 - 1]
    }

    #[test]
    fn stays_shut_until_the_last_hold_is_gone_and_the_strip_took_over() {
        let line = StripLine::default();
        let mut gate = Gate::new(Same, line.clone(), 48_000.0, 2);
        assert_eq!(gate.latency_frames(), 3);
        assert_eq!(last(&mut gate, 64), 0.5);
        let (first, second) = (line.hold(), line.hold());
        // Fades instead of clicking, and is silent within 10 ms.
        let mut audio = [0.5; 960];
        gate.process(&mut audio);
        assert!(audio[0] > 0.49 && audio[959] == 0.0);
        assert!(audio.windows(3).all(|w| (w[0] - w[2]).abs() < 0.01));
        drop(first);
        assert_eq!(last(&mut gate, 48_000), 0.0);
        drop(second);
        assert_eq!(last(&mut gate, 4_000), 0.0, "the strip's mute is fading");
        assert_eq!(last(&mut gate, 4_000), 0.5);
    }

    #[test]
    fn a_stream_that_opens_while_held_lets_nothing_out() {
        let line = StripLine::default();
        let mut gate = Gate::new(Same, line.clone(), 48_000.0, 2);
        let _hold = line.hold();
        let mut audio = [0.5, f32::NAN, 0.5, 0.5];
        gate.process(&mut audio);
        assert_eq!(audio, [0.0; 4]);
    }

    #[test]
    fn plain_silence_does_not_count_as_heard() {
        let line = StripLine::default();
        let mut gate = Gate::new(Same, line.clone(), 48_000.0, 2);
        gate.process(&mut [0.0; 8]);
        assert!(!line.was_heard());
        gate.process(&mut [0.0, 0.1]);
        assert!(line.was_heard());
    }
}
