//! One mixer channel: every effect in a fixed order.

use super::biquad::{Biquad, Coefficients};
use super::compressor::Compressor;
use super::deesser::DeEsser;
use super::limiter::Limiter;
use super::ramp::Ramp;
use super::{db_to_gain, sanitise, StripSettings};

const FILTER_COUNT: usize = 4;

/// Order: input gain, high-pass, EQ, de-esser, compressor, fader, limiter.
/// Changed settings glide in over 10 ms, so they never click.
///
/// Noise removal runs before the strip, because it works best on audio that
/// has not been compressed yet.
#[derive(Debug)]
pub(crate) struct ReferenceStrip {
    settings: StripSettings,
    sample_rate: f32,
    channels: usize,
    /// Input gain, then the output fader including mute.
    gains: Ramp<2>,
    filters: [Biquad; FILTER_COUNT],
    deesser: DeEsser,
    compressor: Compressor,
    limiter: Limiter,
}

impl ReferenceStrip {
    pub(crate) fn new(sample_rate: f32, channels: usize, settings: StripSettings) -> Self {
        let mut strip = Self {
            settings,
            sample_rate,
            channels,
            gains: Ramp::new([1.0, 1.0], sample_rate),
            filters: std::array::from_fn(|_| Biquad::new(Coefficients::IDENTITY, sample_rate)),
            deesser: DeEsser::new(sample_rate),
            compressor: Compressor::new(sample_rate),
            limiter: Limiter::new(sample_rate),
        };
        strip.apply_settings();
        strip.gains.snap();
        strip.filters.iter_mut().for_each(Biquad::reset);
        strip.deesser.snap();
        strip.compressor.snap();
        strip.limiter.snap();
        strip
    }

    pub(crate) fn set(&mut self, settings: StripSettings) {
        self.settings = settings;
        self.apply_settings();
    }

    pub(crate) fn process(&mut self, interleaved: &mut [f32]) {
        let mut frames = interleaved.chunks_exact_mut(self.channels);
        for frame in &mut frames {
            self.gains.tick();
            let [input_gain, output_gain] = *self.gains.now();
            self.filters.iter_mut().for_each(Biquad::advance);
            for (channel, sample) in frame.iter_mut().enumerate() {
                // One bad sample would otherwise stay in the filters for good.
                let clean = sanitise(*sample) * input_gain;
                *sample = self
                    .filters
                    .iter_mut()
                    .fold(clean, |s, filter| filter.tick(channel, s));
            }
            self.deesser.process_frame(frame);
            self.compressor.process_frame(frame);
            for sample in frame.iter_mut() {
                *sample *= output_gain;
            }
            self.limiter.process_frame(frame);
        }
        frames.into_remainder().fill(0.0);
    }

    fn apply_settings(&mut self) {
        let (s, rate) = (self.settings, self.sample_rate);
        let fader = if is_on(s.mute) {
            0.0
        } else {
            db_to_gain(s.output_gain_db)
        };
        self.gains.set([db_to_gain(s.input_gain_db), fader]);
        let high_pass = if is_on(s.high_pass_on) {
            Coefficients::high_pass(s.high_pass_hz, rate)
        } else {
            Coefficients::IDENTITY
        };
        let next = [
            high_pass,
            Coefficients::low_shelf(s.low_hz, s.low_gain_db, rate),
            Coefficients::peak(s.mid_hz, s.mid_q, s.mid_gain_db, rate),
            Coefficients::high_shelf(s.high_hz, s.high_gain_db, rate),
        ];
        for (filter, coefficients) in self.filters.iter_mut().zip(next) {
            filter.set(coefficients);
        }
        self.deesser.configure(
            is_on(s.deesser_on),
            s.deesser_hz,
            s.deesser_threshold_db,
            s.deesser_max_db,
        );
        self.compressor.configure(
            is_on(s.compressor_on),
            s.compressor_threshold_db,
            s.compressor_ratio,
            s.compressor_attack_ms,
            s.compressor_release_ms,
            s.compressor_makeup_db,
        );
        self.limiter
            .configure(is_on(s.limiter_on), s.limiter_ceiling_db);
    }
}

fn is_on(switch: f32) -> bool {
    switch >= 0.5
}
