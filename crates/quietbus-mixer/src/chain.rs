//! Builds what runs on the audio threads.

use std::sync::{Arc, Mutex, PoisonError};

use quietbus_core::denoise::{DenoiseSettings, Denoiser, NeuralModel};
use quietbus_core::mic_chain::MicChain;
use quietbus_core::platform::{PlatformError, ProcessorFactory, StreamFormat};
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};
use quietbus_plugins::LiveChain;

use crate::line::{Gate, StripLine};
use crate::meter::Metered;
use crate::noise::{NoiseAmounts, NoiseFactory, NoiseRequest, RoomProfile};
use crate::plugins::StripPlugins;
use crate::strip::{NoiseHealth, Strip, StripId};

const SCRATCH_FRAMES: usize = 1_024;

/// The learned room, shared because a backend may rebuild a stream long after
/// it was started.
pub(crate) type SharedRoom = Arc<Mutex<Option<RoomProfile>>>;

/// Everything needed to build a strip's processor, now or after a format change.
pub(crate) struct Recipe {
    id: StripId,
    settings: DenoiseSettings,
    noise: Arc<dyn NoiseFactory>,
    room: Option<SharedRoom>,
    shared: Arc<SharedSettings>,
    amounts: Arc<NoiseAmounts>,
    line: StripLine,
    health: NoiseHealth,
    plugins: Option<StripPlugins>,
}

impl Recipe {
    /// Call it while the strip has no stream. `room` is for the mic only: no
    /// room is learned from an app.
    pub(crate) fn new(
        id: StripId,
        strip: &Strip,
        noise: Arc<dyn NoiseFactory>,
        room: Option<SharedRoom>,
    ) -> Self {
        // The meter must not show what the last stream left behind.
        strip.line.meter.set(0.0);
        Self {
            id,
            settings: strip.config().noise,
            noise,
            room,
            shared: Arc::clone(&strip.shared),
            amounts: Arc::clone(&strip.amounts),
            line: strip.line.clone(),
            health: strip.health.clone(),
            plugins: strip.plugins.clone(),
        }
    }

    /// Turns the recipe into what a [`Platform`](quietbus_core::platform::Platform) wants.
    pub(crate) fn into_factory(self) -> ProcessorFactory {
        Box::new(move |format| {
            if self.id == StripId::Mic {
                self.mic(format)
            } else {
                self.app(format)
            }
        })
    }

    fn mic(&self, format: StreamFormat) -> Result<Box<dyn BlockProcessor>, PlatformError> {
        let (denoiser, problem) = split(self.denoiser(format, 0));
        let chain = MicChain::new(format.sample_rate, Arc::clone(&self.shared), denoiser)
            .map_err(os_error)?;
        let chain = match self.live_chain(format)? {
            Some(plugins) => chain.with_insert(Box::new(plugins)),
            None => chain,
        };
        self.health.report(problem, vec![chain.failure_counter()]);
        Ok(self.metered(chain, format))
    }

    fn app(&self, format: StreamFormat) -> Result<Box<dyn BlockProcessor>, PlatformError> {
        let channels = usize::from(format.channels);
        let strip = ChannelStrip::new(format.sample_rate, channels, Arc::clone(&self.shared))
            .map_err(os_error)?;
        let strip = PluggedStrip {
            plugins: self.live_chain(format)?,
            strip,
        };
        // One channel with noise removal and one without would sound broken.
        let denoisers: Result<Option<Vec<_>>, String> =
            (0..channels).map(|c| self.denoiser(format, c)).collect();
        let (denoisers, problem) = split(denoisers);
        let Some(denoisers) = denoisers else {
            self.health.report(problem, Vec::new());
            return Ok(self.metered(strip, format));
        };
        let chains = denoisers
            .into_iter()
            .map(|denoiser| only_denoise(format.sample_rate, denoiser))
            .collect::<Result<Vec<_>, _>>()?;
        let counters = chains.iter().map(MicChain::failure_counter).collect();
        self.health.report(problem, counters);
        Ok(self.metered(CleanedApp::new(chains, strip), format))
    }

    /// The strip's plugins, or `None` when the host has none at all.
    fn live_chain(&self, format: StreamFormat) -> Result<Option<LiveChain>, PlatformError> {
        let plugins = self.plugins.as_ref();
        let live = plugins.map(|plugins| plugins.start(format));
        live.transpose().map_err(os_error)
    }

    fn metered<P: BlockProcessor + 'static>(
        &self,
        processor: P,
        format: StreamFormat,
    ) -> Box<dyn BlockProcessor> {
        let (rate, channels) = (format.sample_rate, format.channels);
        // Inside the meter, which then shows that a held strip is silent.
        let gate = Gate::new(processor, self.line.clone(), rate, channels);
        let level = Arc::clone(&self.line.meter);
        Box::new(Metered::new(gate, level, rate, channels))
    }

    fn denoiser(
        &self,
        format: StreamFormat,
        channel: usize,
    ) -> Result<Option<Box<dyn Denoiser>>, String> {
        if !self.settings.room_profile && self.settings.model == NeuralModel::None {
            return Ok(None);
        }
        let room_profile = self.room.as_ref().and_then(|room| {
            let room = room.lock().unwrap_or_else(PoisonError::into_inner);
            room.clone()
        });
        let built = self.noise.build(NoiseRequest {
            strip: self.id.clone(),
            channel,
            sample_rate: format.sample_rate,
            settings: self.settings,
            amounts: Arc::clone(&self.amounts),
            room_profile,
        })?;
        match built.as_ref().map(|d| d.sample_rate()) {
            Some(rate) if rate != format.sample_rate => Err(format!(
                "Noise removal needs {rate} Hz, but this sound arrives at {} Hz.",
                format.sample_rate
            )),
            _ => Ok(built),
        }
    }
}

/// Catches peaks that only appear when apps are added together.
pub(crate) fn master_factory() -> ProcessorFactory {
    let settings = StripSettings {
        high_pass_on: 0.0,
        ..StripSettings::default()
    };
    let shared = Arc::new(SharedSettings::new(settings));
    Box::new(move |format| {
        let channels = usize::from(format.channels);
        let strip = ChannelStrip::new(format.sample_rate, channels, Arc::clone(&shared));
        Ok(Box::new(strip.map_err(os_error)?))
    })
}

/// A strip without noise removal is better than no sound, so a failure becomes
/// a message next to the audio.
fn split<T>(built: Result<Option<T>, String>) -> (Option<T>, Option<String>) {
    match built {
        Ok(denoiser) => (denoiser, None),
        Err(problem) => (None, Some(problem)),
    }
}

fn os_error(error: impl std::fmt::Display) -> PlatformError {
    PlatformError::Os(error.to_string())
}

/// A mic chain with every effect off. It is used for how it survives a failing
/// denoiser; its idle limiter adds under 1 ms to a path that already waits for
/// a model.
fn only_denoise(sample_rate: f32, denoiser: Box<dyn Denoiser>) -> Result<MicChain, PlatformError> {
    let flat = StripSettings {
        high_pass_on: 0.0,
        limiter_on: 0.0,
        ..StripSettings::default()
    };
    let shared = Arc::new(SharedSettings::new(flat));
    MicChain::new(sample_rate, shared, Some(denoiser)).map_err(os_error)
}

/// The end of an app's path. The strip holds the limiter, so it comes last and
/// a plugin cannot get past it.
struct PluggedStrip {
    plugins: Option<LiveChain>,
    strip: ChannelStrip,
}

impl BlockProcessor for PluggedStrip {
    fn process(&mut self, interleaved: &mut [f32]) {
        if let Some(plugins) = &mut self.plugins {
            plugins.process(interleaved);
        }
        self.strip.process(interleaved);
    }

    fn latency_frames(&self) -> usize {
        let plugins = self.plugins.as_ref().map_or(0, LiveChain::latency_frames);
        plugins + self.strip.latency_frames()
    }
}

/// Removes noise from each channel on its own, then runs the strip on all.
struct CleanedApp {
    chains: Vec<MicChain>,
    strip: PluggedStrip,
    mono: Vec<f32>,
}

impl CleanedApp {
    /// `chains` holds one chain for every channel, never none.
    fn new(chains: Vec<MicChain>, strip: PluggedStrip) -> Self {
        Self {
            chains,
            strip,
            mono: vec![0.0; SCRATCH_FRAMES],
        }
    }
}

impl BlockProcessor for CleanedApp {
    fn process(&mut self, interleaved: &mut [f32]) {
        let channels = self.chains.len();
        for block in interleaved.chunks_mut(SCRATCH_FRAMES * channels) {
            for (channel, chain) in self.chains.iter_mut().enumerate() {
                let mono = &mut self.mono[..block.len() / channels];
                for (sample, frame) in mono.iter_mut().zip(block.chunks_exact(channels)) {
                    *sample = frame[channel];
                }
                chain.process(mono);
                for (sample, frame) in mono.iter().zip(block.chunks_exact_mut(channels)) {
                    frame[channel] = *sample;
                }
            }
        }
        self.strip.process(interleaved);
    }

    fn latency_frames(&self) -> usize {
        let denoise = self.chains.first().map_or(0, MicChain::latency_frames);
        denoise + self.strip.latency_frames()
    }
}
