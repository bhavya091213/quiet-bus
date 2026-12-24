//! One mixer channel: every effect in a fixed order.

use std::fmt;
use std::sync::Arc;

use crate::biquad::{Biquad, Coefficients};
use crate::compressor::Compressor;
use crate::deesser::DeEsser;
use crate::limiter::Limiter;
use crate::ramp::Ramp;
use crate::{db_to_gain, sanitise, SharedSettings, StripSettings, MAX_CHANNELS};

const FILTER_COUNT: usize = 4;
const MIN_SAMPLE_RATE: f32 = 16_000.0;
const MAX_SAMPLE_RATE: f32 = 192_000.0;

/// Why a strip could not be built.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StripError {
    /// Only mono and stereo are supported.
    UnsupportedChannels(usize),
    /// The sample rate is outside 16-192 kHz.
    UnsupportedSampleRate(f32),
}

impl fmt::Display for StripError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedChannels(n) => write!(f, "{n} channels; expected 1 or 2"),
            Self::UnsupportedSampleRate(rate) => {
                write!(f, "sample rate {rate} Hz; expected 16-192 kHz")
            }
        }
    }
}

impl std::error::Error for StripError {}

/// Order: input gain, high-pass, EQ, de-esser, compressor, fader, limiter.
/// Changed settings glide in over 10 ms, so they never click.
///
/// Noise removal runs before the strip, because it works best on audio that
/// has not been compressed yet.
#[derive(Debug)]
pub struct ChannelStrip {
    shared: Arc<SharedSettings>,
    seen_version: u32,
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

impl ChannelStrip {
    /// Builds a strip. This is the only call that allocates.
    ///
    /// # Errors
    /// Returns an error for more than two channels or an unusual sample rate.
    pub fn new(
        sample_rate: f32,
        channels: usize,
        shared: Arc<SharedSettings>,
    ) -> Result<Self, StripError> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(StripError::UnsupportedChannels(channels));
        }
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(StripError::UnsupportedSampleRate(sample_rate));
        }
        let (seen_version, settings) = shared.load_versioned();
        let mut strip = Self {
            seen_version,
            settings,
            shared,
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
        Ok(strip)
    }

    /// Delay added by the strip, in frames. It never changes while running.
    #[must_use]
    pub fn latency_frames(&self) -> usize {
        self.limiter.latency_frames()
    }

    /// Processes interleaved audio in place. Safe to call from an audio callback.
    ///
    /// Any block length works. A trailing partial frame is silenced.
    pub fn process(&mut self, interleaved: &mut [f32]) {
        if self.shared.version() != self.seen_version {
            if let Some((version, settings)) = self.shared.try_load() {
                self.seen_version = version;
                self.settings = settings;
                self.apply_settings();
            }
        }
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
