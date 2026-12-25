//! One mixer channel: every effect in a fixed order.

use std::fmt;
use std::sync::Arc;

use crate::biquad::{Biquad, Coefficients};
use crate::compressor::Compressor;
use crate::deesser::DeEsser;
use crate::limiter::Limiter;
use crate::ramp::Ramp;
use crate::{db_to_gain, sanitise, SharedSettings, StripSettings, MAX_BLOCK, MAX_CHANNELS};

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
    /// Nothing has been heard yet, so there is nothing to glide from.
    is_fresh: bool,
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
            is_fresh: true,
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
        strip.snap();
        Ok(strip)
    }

    /// Takes over the settings without a glide.
    fn snap(&mut self) {
        self.gains.snap();
        self.filters.iter_mut().for_each(Biquad::reset);
        self.deesser.snap();
        self.compressor.snap();
        self.limiter.snap();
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
                if self.is_fresh {
                    // Muted while the device was opening: not a sound gets out.
                    self.snap();
                }
            }
        }
        self.is_fresh = false;
        // A fixed channel count lets the compiler put both in one vector.
        if self.channels == 1 {
            self.process_channels::<1>(interleaved);
        } else {
            self.process_channels::<2>(interleaved);
        }
    }

    fn process_channels<const C: usize>(&mut self, interleaved: &mut [f32]) {
        let whole = interleaved.len() - interleaved.len() % C;
        let (audio, partial) = interleaved.split_at_mut(whole);
        for samples in audio.chunks_mut(MAX_BLOCK * C) {
            let mut scratch = [[0.0; C]; MAX_BLOCK];
            let block = &mut scratch[..samples.len() / C];
            block.as_flattened_mut().copy_from_slice(samples);
            self.process_block(block);
            samples.copy_from_slice(block.as_flattened());
        }
        partial.fill(0.0);
    }

    #[inline]
    fn process_block<const C: usize>(&mut self, block: &mut [[f32; C]]) {
        // One bad sample would otherwise stay in the filters for good.
        for sample in block.as_flattened_mut() {
            *sample = sanitise(*sample);
        }
        let mut faders = [0.0; MAX_BLOCK];
        let fading = self.gains.is_moving();
        if fading {
            for (frame, fader) in block.iter_mut().zip(&mut faders) {
                self.gains.tick();
                let [input_gain, output_gain] = *self.gains.now();
                *fader = output_gain;
                frame.iter_mut().for_each(|s| *s *= input_gain);
            }
        } else {
            scale(block, self.gains.now()[0]);
        }
        for filter in &mut self.filters {
            filter.process(block);
        }
        self.deesser.process(block);
        self.compressor.process(block);
        if fading {
            for (frame, fader) in block.iter_mut().zip(faders) {
                frame.iter_mut().for_each(|s| *s *= fader);
            }
        } else {
            scale(block, self.gains.now()[1]);
        }
        self.limiter.process(block);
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

#[inline]
fn scale<const C: usize>(block: &mut [[f32; C]], gain: f32) {
    if gain != 1.0 {
        for sample in block.as_flattened_mut() {
            *sample *= gain;
        }
    }
}

fn is_on(switch: f32) -> bool {
    switch >= 0.5
}
