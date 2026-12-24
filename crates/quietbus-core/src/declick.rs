//! Hides the edge when a signal is switched to another one.

use quietbus_dsp::MAX_CHANNELS;

const FADE_MS: f32 = 1.5;
const INAUDIBLE: f32 = 1.0e-6;

/// After a jump, starts from the last sample that was heard and lets the
/// difference fade away. It adds no delay.
#[derive(Debug)]
pub(crate) struct Declick {
    last: [f32; MAX_CHANNELS],
    offset: [f32; MAX_CHANNELS],
    jumped: [bool; MAX_CHANNELS],
    decay: f32,
}

impl Declick {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            last: [0.0; MAX_CHANNELS],
            offset: [0.0; MAX_CHANNELS],
            jumped: [false; MAX_CHANNELS],
            decay: (-1.0 / (FADE_MS * 0.001 * sample_rate)).exp(),
        }
    }

    /// The next sample does not continue the previous one.
    pub(crate) fn jump(&mut self) {
        self.jumped = [true; MAX_CHANNELS];
    }

    #[inline]
    pub(crate) fn tick(&mut self, channel: usize, sample: f32) -> f32 {
        if std::mem::take(&mut self.jumped[channel]) {
            self.offset[channel] = self.last[channel] - sample;
        }
        let offset = self.offset[channel] * self.decay;
        self.offset[channel] = if offset.abs() < INAUDIBLE {
            0.0
        } else {
            offset
        };
        self.last[channel] = sample + self.offset[channel];
        self.last[channel]
    }
}
