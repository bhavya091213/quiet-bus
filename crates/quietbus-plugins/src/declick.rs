//! Hides the edge where the sound suddenly comes from somewhere else.

use quietbus_dsp::{sanitise, MAX_CHANNELS};

pub(crate) const FADE_MS: f32 = 10.0;
/// From one end of full scale to the other. A bigger jump comes from a plugin
/// that went wrong, and holding on to it would be worse than a click.
const MAX_JUMP: f32 = 2.0;

/// Adds the jump to the new sound and fades it out. The fade takes [`FADE_MS`]
/// whatever the size of the jump, so nothing can stay behind.
pub(crate) struct Declick {
    last: [f32; MAX_CHANNELS],
    jump: [f32; MAX_CHANNELS],
    gain: f32,
    step: f32,
}

impl Declick {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            last: [0.0; MAX_CHANNELS],
            jump: [0.0; MAX_CHANNELS],
            gain: 0.0,
            step: 1.0 / (FADE_MS * 0.001 * sample_rate),
        }
    }

    /// `first` is the first frame of the new sound.
    pub(crate) fn start(&mut self, first: &[f32]) {
        for ((jump, last), new) in self.jump.iter_mut().zip(&self.last).zip(first) {
            *jump = sanitise(last - new).clamp(-MAX_JUMP, MAX_JUMP);
        }
        self.gain = 1.0;
    }

    /// Call it for every frame that is heard.
    pub(crate) fn frame(&mut self, frame: &mut [f32]) {
        for ((sample, jump), last) in frame.iter_mut().zip(&self.jump).zip(&mut self.last) {
            if self.gain > 0.0 {
                *sample += jump * self.gain;
            }
            *last = *sample;
        }
        self.gain = (self.gain - self.step).max(0.0);
    }
}
