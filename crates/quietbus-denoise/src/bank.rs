//! Splits sound into bands that add up to exactly the original.
//!
//! Thirty second-order band-pass filters sit a quarter octave apart. In a long
//! row of such filters the phase shifts cancel, because each one leads on one side
//! of its centre as much as its neighbour lags, so their sum is close to the
//! input. What they miss is the input minus that sum: the two ends of the
//! spectrum, plus a weaker trace of the bands near each end, where the row stops
//! and the phases no longer cancel. This remainder is split into a low and a high
//! band. So the bands add up to the input by construction, and turning them all
//! down equally only changes the volume.

use std::f32::consts::PI;

use crate::BANDS;

/// Band-pass filters. The last two bands are the remainder.
pub(crate) const FILTERS: usize = BANDS - 2;
const LOW_REST: usize = FILTERS;
const HIGH_REST: usize = FILTERS + 1;

const FIRST_HZ: f32 = 60.0;
const BANDS_PER_OCTAVE: f32 = 4.0;
/// Sharper filters leave dips between them; broader ones tell sounds apart less.
const Q: f32 = 4.53;
/// The overlap makes the plain sum twice as loud as the input.
const WEIGHT: f32 = 0.5;
/// Where the remainder is split. Any point far from both ends works.
const REST_SPLIT_HZ: f32 = 700.0;
/// Filter memory below this is inaudible. Its square is still an ordinary number;
/// subnormal ones are slow to compute with.
const DENORMAL_FLOOR: f32 = 1.0e-15;

/// One number per band.
pub(crate) type Bands = [f32; BANDS];

/// Centre of a band. The remainder bands use the frequency they start from.
pub(crate) fn centre_hz(band: usize) -> f32 {
    let filter = |index: f32| FIRST_HZ * 2.0_f32.powf(index / BANDS_PER_OCTAVE);
    match band {
        LOW_REST => filter(-1.0),
        HIGH_REST => filter(FILTERS as f32),
        _ => filter(band as f32),
    }
}

/// Width of a band, which decides how quickly its level can be known.
pub(crate) fn width_hz(band: usize) -> f32 {
    match band {
        LOW_REST | HIGH_REST => centre_hz(band),
        _ => centre_hz(band) / Q,
    }
}

/// Trapezoidal state-variable filters, laid out so the compiler can run several
/// at once. They stay accurate in `f32` at low frequencies.
#[derive(Clone, Debug)]
pub(crate) struct Bank {
    a1: Bands,
    a2: Bands,
    a3: Bands,
    state1: Bands,
    state2: Bands,
    rest: f32,
    rest_step: f32,
}

impl Bank {
    pub(crate) fn new(sample_rate: f32) -> Self {
        // The remainder bands keep zero coefficients, so their slots stay silent.
        let mut bank = Self {
            a1: [0.0; BANDS],
            a2: [0.0; BANDS],
            a3: [0.0; BANDS],
            state1: [0.0; BANDS],
            state2: [0.0; BANDS],
            rest: 0.0,
            rest_step: 1.0 - (-2.0 * PI * REST_SPLIT_HZ / sample_rate).exp(),
        };
        for band in 0..FILTERS {
            let g = (PI * centre_hz(band) / sample_rate).tan();
            bank.a1[band] = 1.0 / (1.0 + g * (g + 1.0 / Q));
            bank.a2[band] = g * bank.a1[band];
            bank.a3[band] = g * bank.a2[band];
        }
        bank
    }

    pub(crate) fn reset(&mut self) {
        self.state1 = [0.0; BANDS];
        self.state2 = [0.0; BANDS];
        self.rest = 0.0;
    }

    /// Splits one sample.
    #[inline]
    #[allow(clippy::needless_range_loop)] // Six arrays move in step.
    pub(crate) fn split(&mut self, input: f32, bands: &mut Bands) {
        for k in 0..BANDS {
            let v3 = input - self.state2[k];
            let v1 = self.a1[k] * self.state1[k] + self.a2[k] * v3;
            let v2 = self.state2[k] + self.a2[k] * self.state1[k] + self.a3[k] * v3;
            self.state1[k] = 2.0 * v1 - self.state1[k];
            self.state2[k] = 2.0 * v2 - self.state2[k];
            bands[k] = (WEIGHT / Q) * v1;
        }
        bands[LOW_REST] = 0.0;
        bands[HIGH_REST] = 0.0;
        let rest = input - sum(bands);
        self.rest += self.rest_step * (rest - self.rest);
        bands[LOW_REST] = self.rest;
        bands[HIGH_REST] = rest - self.rest;
    }

    /// Call now and then, so a fading sound never gets slow to compute.
    pub(crate) fn flush(&mut self) {
        for state in self.state1.iter_mut().chain(&mut self.state2) {
            if state.abs() < DENORMAL_FLOOR {
                *state = 0.0;
            }
        }
        if self.rest.abs() < DENORMAL_FLOOR {
            self.rest = 0.0;
        }
    }
}

/// Adds in eight lanes. A plain sum has a fixed order, which the compiler may
/// not turn into vector code.
#[inline]
pub(crate) fn sum(values: &Bands) -> f32 {
    let mut lanes = [0.0; 8];
    for chunk in values.chunks_exact(8) {
        for (lane, value) in lanes.iter_mut().zip(chunk) {
            *lane += value;
        }
    }
    let [a, b, c, d, e, f, g, h] = lanes;
    ((a + b) + (c + d)) + ((e + f) + (g + h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    /// Loudest output of each band for a steady tone.
    fn response(freq: f32) -> Bands {
        let mut bank = Bank::new(SR);
        let (mut bands, mut peaks) = ([0.0; BANDS], [0.0_f32; BANDS]);
        for n in 0..48_000 {
            bank.split((2.0 * PI * freq * n as f32 / SR).sin(), &mut bands);
            if n > 24_000 {
                for (peak, value) in peaks.iter_mut().zip(bands) {
                    *peak = peak.max(value.abs());
                }
            }
        }
        peaks
    }

    #[test]
    fn each_filter_picks_out_its_own_tones() {
        for band in 0..FILTERS {
            let peaks = response(centre_hz(band));
            let (own, octave) = (peaks[band], BANDS_PER_OCTAVE as usize);
            assert!((own - WEIGHT).abs() < 0.01, "band {band}: {own}");
            // An octave away, a tone is at least 14 dB quieter.
            for far in (0..FILTERS).filter(|k| k.abs_diff(band) >= octave) {
                assert!(peaks[far] < 0.2 * own, "band {band} leaks into {far}");
            }
        }
    }

    #[test]
    fn little_of_the_voice_ends_up_in_the_remainder() {
        for (freq, limit) in [(150.0, 0.3), (300.0, 0.2), (740.0, 0.12), (3_000.0, 0.25)] {
            let peaks = response(freq);
            let missed = peaks[LOW_REST].hypot(peaks[HIGH_REST]);
            assert!(missed < limit, "{freq} Hz leaves {missed}");
        }
    }

    #[test]
    fn the_bands_add_up_to_the_input() {
        let mut bank = Bank::new(SR);
        let mut bands = [0.0; BANDS];
        for n in 0..48_000 {
            let input = (n as f32 * n as f32 * 1.0e-5).sin();
            bank.split(input, &mut bands);
            assert!((sum(&bands) - input).abs() < 1.0e-6);
        }
    }

    #[test]
    fn the_ends_of_the_spectrum_have_their_own_bands() {
        assert!(response(15.0)[LOW_REST] > 0.9);
        assert!(response(18_000.0)[HIGH_REST] > 0.8);
    }
}
