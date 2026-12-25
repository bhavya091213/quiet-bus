//! Second-order filters using the Audio EQ Cookbook formulas.

use std::f32::consts::PI;

use super::ramp::Ramp;
use super::MAX_CHANNELS;

const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Filter state below this is inaudible and is flushed to avoid slow denormals.
const DENORMAL_FLOOR: f32 = 1.0e-20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Coefficients {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefficients {
    pub(super) const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn to_array(self) -> [f32; 5] {
        [self.b0, self.b1, self.b2, self.a1, self.a2]
    }

    fn normalised(b: [f32; 3], a: [f32; 3]) -> Self {
        Self {
            b0: b[0] / a[0],
            b1: b[1] / a[0],
            b2: b[2] / a[0],
            a1: a[1] / a[0],
            a2: a[2] / a[0],
        }
    }

    /// Returns `(cos w0, alpha)` with the frequency kept below Nyquist.
    fn angle(freq: f32, q: f32, sample_rate: f32) -> (f32, f32) {
        let w0 = 2.0 * PI * freq.clamp(10.0, sample_rate * 0.45) / sample_rate;
        (w0.cos(), w0.sin() / (2.0 * q))
    }

    pub(super) fn high_pass(freq: f32, sample_rate: f32) -> Self {
        let (cos, alpha) = Self::angle(freq, BUTTERWORTH_Q, sample_rate);
        let edge = (1.0 + cos) / 2.0;
        Self::normalised(
            [edge, -(1.0 + cos), edge],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub(super) fn low_pass(freq: f32, sample_rate: f32) -> Self {
        let (cos, alpha) = Self::angle(freq, BUTTERWORTH_Q, sample_rate);
        let edge = (1.0 - cos) / 2.0;
        Self::normalised(
            [edge, 1.0 - cos, edge],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub(super) fn peak(freq: f32, q: f32, gain_db: f32, sample_rate: f32) -> Self {
        let amp = 10.0_f32.powf(gain_db / 40.0);
        let (cos, alpha) = Self::angle(freq, q, sample_rate);
        Self::normalised(
            [1.0 + alpha * amp, -2.0 * cos, 1.0 - alpha * amp],
            [1.0 + alpha / amp, -2.0 * cos, 1.0 - alpha / amp],
        )
    }

    pub(super) fn low_shelf(freq: f32, gain_db: f32, sample_rate: f32) -> Self {
        Self::shelf(freq, gain_db, sample_rate, 1.0)
    }

    pub(super) fn high_shelf(freq: f32, gain_db: f32, sample_rate: f32) -> Self {
        Self::shelf(freq, gain_db, sample_rate, -1.0)
    }

    /// `side` is 1.0 for a low shelf and -1.0 for a high shelf.
    fn shelf(freq: f32, gain_db: f32, sample_rate: f32, side: f32) -> Self {
        let amp = 10.0_f32.powf(gain_db / 40.0);
        let (cos, alpha) = Self::angle(freq, BUTTERWORTH_Q, sample_rate);
        let cos = side * cos;
        let root = 2.0 * amp.sqrt() * alpha;
        let (up, down) = (amp + 1.0, amp - 1.0);
        Self::normalised(
            [
                amp * (up - down * cos + root),
                side * 2.0 * amp * (down - up * cos),
                amp * (up - down * cos - root),
            ],
            [
                up + down * cos + root,
                side * -2.0 * (down + up * cos),
                up + down * cos - root,
            ],
        )
    }
}

/// A filter with independent state per channel (transposed direct form II).
#[derive(Clone, Debug)]
pub(super) struct Biquad {
    /// Every point on a line between two stable filters is stable too.
    coefficients: Ramp<5>,
    state: [[f32; 2]; MAX_CHANNELS],
}

impl Biquad {
    pub(super) fn new(coefficients: Coefficients, sample_rate: f32) -> Self {
        Self {
            coefficients: Ramp::new(coefficients.to_array(), sample_rate),
            state: [[0.0; 2]; MAX_CHANNELS],
        }
    }

    /// Glides to a new response. The state stays, so live edits do not reset it.
    pub(super) fn set(&mut self, coefficients: Coefficients) {
        self.coefficients.set(coefficients.to_array());
    }

    /// Goes to the newest response at once and forgets past audio.
    pub(super) fn reset(&mut self) {
        self.coefficients.snap();
        self.state = [[0.0; 2]; MAX_CHANNELS];
    }

    /// Moves a changing response one frame on. Call once per frame.
    #[inline]
    pub(super) fn advance(&mut self) {
        self.coefficients.tick();
    }

    #[inline]
    pub(super) fn tick(&mut self, channel: usize, input: f32) -> f32 {
        let [b0, b1, b2, a1, a2] = *self.coefficients.now();
        let state = &mut self.state[channel];
        let output = b0 * input + state[0];
        state[0] = flush(b1 * input - a1 * output + state[1]);
        state[1] = flush(b2 * input - a2 * output);
        output
    }
}

#[inline]
fn flush(value: f32) -> f32 {
    if value.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        value
    }
}
