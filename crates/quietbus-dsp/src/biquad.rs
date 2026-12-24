//! Second-order filters using the Audio EQ Cookbook formulas.

use std::f32::consts::PI;

use crate::ramp::Ramp;
use crate::MAX_CHANNELS;

const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Filter state below this is inaudible and is flushed to avoid slow denormals.
const DENORMAL_FLOOR: f32 = 1.0e-20;
/// What still rings in a filter that has gone flat is dropped below -240 dB.
const RING_FLOOR: f32 = 1.0e-12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Coefficients {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefficients {
    pub(crate) const IDENTITY: Self = Self {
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

    pub(crate) fn high_pass(freq: f32, sample_rate: f32) -> Self {
        let (cos, alpha) = Self::angle(freq, BUTTERWORTH_Q, sample_rate);
        let edge = (1.0 + cos) / 2.0;
        Self::normalised(
            [edge, -(1.0 + cos), edge],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub(crate) fn low_pass(freq: f32, sample_rate: f32) -> Self {
        let (cos, alpha) = Self::angle(freq, BUTTERWORTH_Q, sample_rate);
        let edge = (1.0 - cos) / 2.0;
        Self::normalised(
            [edge, 1.0 - cos, edge],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub(crate) fn peak(freq: f32, q: f32, gain_db: f32, sample_rate: f32) -> Self {
        let amp = 10.0_f32.powf(gain_db / 40.0);
        let (cos, alpha) = Self::angle(freq, q, sample_rate);
        Self::normalised(
            [1.0 + alpha * amp, -2.0 * cos, 1.0 - alpha * amp],
            [1.0 + alpha / amp, -2.0 * cos, 1.0 - alpha / amp],
        )
    }

    pub(crate) fn low_shelf(freq: f32, gain_db: f32, sample_rate: f32) -> Self {
        Self::shelf(freq, gain_db, sample_rate, 1.0)
    }

    pub(crate) fn high_shelf(freq: f32, gain_db: f32, sample_rate: f32) -> Self {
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
pub(crate) struct Biquad {
    /// Every point on a line between two stable filters is stable too.
    coefficients: Ramp<5>,
    state: [[f32; 2]; MAX_CHANNELS],
}

impl Biquad {
    pub(crate) fn new(coefficients: Coefficients, sample_rate: f32) -> Self {
        Self {
            coefficients: Ramp::new(coefficients.to_array(), sample_rate),
            state: [[0.0; 2]; MAX_CHANNELS],
        }
    }

    /// Glides to a new response. The state stays, so live edits do not reset it.
    pub(crate) fn set(&mut self, coefficients: Coefficients) {
        self.coefficients.set(coefficients.to_array());
    }

    /// Goes to the newest response at once and forgets past audio.
    pub(crate) fn reset(&mut self) {
        self.coefficients.snap();
        self.state = [[0.0; 2]; MAX_CHANNELS];
    }

    /// Moves a changing response one frame on. Call once per frame.
    #[inline]
    fn advance(&mut self) {
        self.coefficients.tick();
    }

    /// Filters a block of frames in place.
    #[inline]
    pub(crate) fn process<const C: usize>(&mut self, block: &mut [[f32; C]]) {
        if self.coefficients.is_moving() {
            for frame in block {
                self.advance();
                for (channel, sample) in frame.iter_mut().enumerate() {
                    *sample = self.tick(channel, *sample);
                }
            }
        } else if self.is_flat() {
            if self.state != [[0.0; 2]; MAX_CHANNELS] {
                self.ring_out(block);
            }
        } else {
            self.process_steady(block);
        }
    }

    /// Whether the settled response passes audio through unchanged.
    fn is_flat(&self) -> bool {
        let [b0, b1, b2, a1, a2] = *self.coefficients.now();
        b0 == 1.0 && b1 == a1 && b2 == a2
    }

    /// The same sums as `tick`, one frame at a time so channels share a vector.
    #[inline]
    fn process_steady<const C: usize>(&mut self, block: &mut [[f32; C]]) {
        let [b0, b1, b2, a1, a2] = *self.coefficients.now();
        let mut first: [f32; C] = std::array::from_fn(|c| self.state[c][0]);
        let mut second: [f32; C] = std::array::from_fn(|c| self.state[c][1]);
        for frame in block {
            let input = *frame;
            let output: [f32; C] = std::array::from_fn(|c| b0 * input[c] + first[c]);
            first = std::array::from_fn(|c| b1 * input[c] - a1 * output[c] + second[c]);
            second = std::array::from_fn(|c| b2 * input[c] - a2 * output[c]);
            *frame = output;
        }
        for (state, (first, second)) in self.state.iter_mut().zip(first.into_iter().zip(second)) {
            *state = [flush(first), flush(second)];
        }
    }

    /// A flat filter adds only what is left from before it went flat. Working
    /// that out without the input lets it reach zero, and then cost nothing.
    fn ring_out<const C: usize>(&mut self, block: &mut [[f32; C]]) {
        let [.., a1, a2] = *self.coefficients.now();
        for frame in block {
            for (sample, state) in frame.iter_mut().zip(&mut self.state) {
                let [first, second] = *state;
                *sample += first;
                *state = [second - a1 * first, -a2 * first];
            }
        }
        if self.state.iter().flatten().all(|s| s.abs() < RING_FLOOR) {
            self.state = [[0.0; 2]; MAX_CHANNELS];
        }
    }

    #[inline]
    pub(crate) fn tick(&mut self, channel: usize, input: f32) -> f32 {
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

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    /// Steady-state gain in dB of a sine through the filter.
    fn response_db(coefficients: Coefficients, freq: f32) -> f32 {
        let mut filter = Biquad::new(coefficients, SR);
        let (mut peak, total) = (0.0_f32, 48_000);
        for n in 0..total {
            let x = (2.0 * PI * freq * n as f32 / SR).sin();
            let y = filter.tick(0, x);
            if n > total / 2 {
                peak = peak.max(y.abs());
            }
        }
        crate::gain_to_db(peak)
    }

    #[test]
    fn high_pass_removes_rumble_and_keeps_voice() {
        let c = Coefficients::high_pass(80.0, SR);
        assert!(response_db(c, 20.0) < -20.0);
        assert!(response_db(c, 1_000.0).abs() < 0.2);
    }

    #[test]
    fn peak_reaches_its_gain_at_centre() {
        let c = Coefficients::peak(1_000.0, 1.0, 6.0, SR);
        assert!((response_db(c, 1_000.0) - 6.0).abs() < 0.2);
        assert!(response_db(c, 50.0).abs() < 0.2);
    }

    #[test]
    fn shelves_act_on_their_own_side_only() {
        let low = Coefficients::low_shelf(200.0, 6.0, SR);
        assert!((response_db(low, 30.0) - 6.0).abs() < 0.3);
        assert!(response_db(low, 5_000.0).abs() < 0.2);
        let high = Coefficients::high_shelf(4_000.0, -6.0, SR);
        assert!((response_db(high, 15_000.0) + 6.0).abs() < 0.3);
        assert!(response_db(high, 200.0).abs() < 0.2);
    }

    #[test]
    fn bands_at_zero_gain_are_skipped_once_silent() {
        let flat = [
            Coefficients::IDENTITY,
            Coefficients::low_shelf(150.0, 0.0, SR),
            Coefficients::peak(1_500.0, 1.0, 0.0, SR),
            Coefficients::high_shelf(8_000.0, 0.0, SR),
        ];
        for coefficients in flat {
            let mut filter = Biquad::new(Coefficients::low_shelf(40.0, 12.0, SR), SR);
            filter.process(&mut [[0.5, -0.5]; 1_000]);
            filter.set(coefficients);
            // One second is far longer than the glide and the ringing.
            for _ in 0..48 {
                filter.process(&mut [[0.5, -0.5]; 1_000]);
            }
            assert!(filter.is_flat());
            assert_eq!(filter.state, [[0.0; 2]; MAX_CHANNELS]);
        }
    }

    #[test]
    fn channels_do_not_leak() {
        let mut filter = Biquad::new(Coefficients::low_pass(1_000.0, SR), SR);
        for _ in 0..100 {
            filter.tick(0, 1.0);
        }
        assert_eq!(filter.tick(1, 0.0), 0.0);
    }
}
