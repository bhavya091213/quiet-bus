//! One mixer channel: every effect in a fixed order.

use std::fmt;
use std::sync::Arc;

use crate::biquad::{Biquad, Coefficients};
use crate::compressor::Compressor;
use crate::deesser::DeEsser;
use crate::limiter::Limiter;
use crate::{db_to_gain, SharedSettings, StripSettings, MAX_CHANNELS};

const FILTER_COUNT: usize = 4;
const MIN_SAMPLE_RATE: f32 = 16_000.0;
const MAX_SAMPLE_RATE: f32 = 192_000.0;
/// Far above any real signal, but low enough that no later stage can overflow.
const MAX_INPUT: f32 = 64.0;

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

/// Order: input gain, high-pass, EQ, de-esser, compressor, limiter.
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
    input_gain: f32,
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
        let mut strip = Self {
            seen_version: shared.version(),
            settings: shared.load(),
            shared,
            sample_rate,
            channels,
            input_gain: 1.0,
            filters: std::array::from_fn(|_| Biquad::new(Coefficients::IDENTITY)),
            deesser: DeEsser::new(sample_rate),
            compressor: Compressor::new(sample_rate),
            limiter: Limiter::new(sample_rate),
        };
        strip.apply_settings();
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
        let version = self.shared.version();
        if version != self.seen_version {
            self.seen_version = version;
            self.settings = self.shared.load();
            self.apply_settings();
        }
        let (deesser_on, compressor_on) = (
            is_on(self.settings.deesser_on),
            is_on(self.settings.compressor_on),
        );
        let mut frames = interleaved.chunks_exact_mut(self.channels);
        for frame in &mut frames {
            for (channel, sample) in frame.iter_mut().enumerate() {
                // One bad sample would otherwise stay in the filters for good.
                let clean = if sample.is_finite() {
                    sample.clamp(-MAX_INPUT, MAX_INPUT)
                } else {
                    0.0
                };
                *sample = self
                    .filters
                    .iter_mut()
                    .fold(clean * self.input_gain, |s, filter| filter.tick(channel, s));
            }
            if deesser_on {
                self.deesser.process_frame(frame);
            }
            if compressor_on {
                self.compressor.process_frame(frame);
            }
            self.limiter.process_frame(frame);
        }
        frames.into_remainder().fill(0.0);
    }

    fn apply_settings(&mut self) {
        let (s, rate) = (self.settings, self.sample_rate);
        self.input_gain = db_to_gain(s.input_gain_db);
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
        self.deesser
            .configure(s.deesser_hz, s.deesser_threshold_db, s.deesser_max_db);
        self.compressor.configure(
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
