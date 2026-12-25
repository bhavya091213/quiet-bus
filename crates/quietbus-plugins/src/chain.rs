//! The audio-thread half: plugins in order, each with a dry copy at the same
//! delay to fall back to.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::Arc;

use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{sanitise, MAX_CHANNELS};

use crate::host::{Activated, PluginProcessor, ProcessError, MAX_BLOCK_FRAMES};

pub(crate) const FADE_MS: f32 = 10.0;
/// A plugin may fail now and then; this many blocks in a row is a fault.
const FAILURES_ALLOWED: u8 = 10;

/// Why a plugin was switched off. It stays off until the chain is prepared
/// again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It produced NaN or infinity.
    BadSamples,
    /// It kept returning errors.
    KeepsFailing,
}

/// Shared by the rack and the audio thread.
#[derive(Debug, Default)]
pub(crate) struct SlotControl {
    pub(crate) bypass: AtomicBool,
    fault: AtomicU8,
}

impl SlotControl {
    pub(crate) fn fault(&self) -> Option<Fault> {
        match self.fault.load(Relaxed) {
            0 => None,
            1 => Some(Fault::BadSamples),
            _ => Some(Fault::KeepsFailing),
        }
    }
}

struct Slot {
    processor: Box<dyn PluginProcessor>,
    control: Arc<SlotControl>,
    /// Interleaved input, held back as long as the plugin holds its output.
    delay: Vec<f32>,
    position: usize,
    dry: Vec<f32>,
    wet: Vec<f32>,
    /// 1.0 is all plugin, 0.0 is all dry.
    mix: f32,
    step: f32,
    failures: u8,
    /// Hides the edge when the plugin drops out without warning.
    last: [f32; MAX_CHANNELS],
    offset: [f32; MAX_CHANNELS],
    was_usable: bool,
}

impl Slot {
    /// Runs the plugin and says whether `wet` can be heard.
    fn run_plugin(&mut self, block: &[f32]) -> bool {
        if self.control.fault().is_some() {
            return false;
        }
        let wet = &mut self.wet[..block.len()];
        let fault = match self.processor.process(block, wet) {
            Ok(()) if wet.iter().all(|s| s.is_finite()) => {
                self.failures = 0;
                return true;
            }
            Ok(()) => Fault::BadSamples,
            Err(ProcessError::Detached) => return false,
            Err(ProcessError::Failed) => {
                self.failures += 1;
                if self.failures < FAILURES_ALLOWED {
                    return false;
                }
                self.failures = 0;
                Fault::KeepsFailing
            }
        };
        let code = if fault == Fault::BadSamples { 1 } else { 2 };
        self.control.fault.store(code, Relaxed);
        false
    }

    fn process(&mut self, block: &mut [f32], channels: usize) {
        for (sample, dry) in block.iter().zip(&mut self.dry) {
            *dry = *sample;
            if let Some(held) = self.delay.get_mut(self.position) {
                std::mem::swap(held, dry);
                self.position = (self.position + 1) % self.delay.len();
            }
        }
        let usable = self.run_plugin(block);
        let target = f32::from(u8::from(!self.control.bypass.load(Relaxed)));
        let jumped = usable != self.was_usable;
        self.was_usable = usable;
        for (index, frame) in block.chunks_mut(channels).enumerate() {
            self.mix += (target - self.mix).clamp(-self.step, self.step);
            for (channel, out) in frame.iter_mut().enumerate() {
                let at = index * channels + channel;
                let dry = self.dry[at];
                let wet = if usable { self.wet[at] } else { dry };
                let clean = dry + (wet - dry) * self.mix;
                if jumped && index == 0 {
                    self.offset[channel] = self.last[channel] - clean;
                }
                let offset = self.offset[channel];
                // Straight to zero at the end, so no denormals linger.
                self.offset[channel] = offset - offset.clamp(-self.step, self.step);
                *out = clean + self.offset[channel];
                self.last[channel] = *out;
            }
        }
    }
}

/// Plugins in order, ready for an audio thread. An empty chain changes nothing.
pub struct PluginChain {
    slots: Vec<Slot>,
    channels: usize,
    sample_rate: f32,
    latency: usize,
}

impl PluginChain {
    pub(crate) fn new(
        plugins: Vec<(Activated, Arc<SlotControl>)>,
        channels: usize,
        sample_rate: f32,
    ) -> Self {
        let build = |(plugin, control): (Activated, Arc<SlotControl>)| Slot {
            processor: plugin.processor,
            delay: vec![0.0; plugin.latency_frames * channels],
            position: 0,
            dry: vec![0.0; MAX_BLOCK_FRAMES * channels],
            wet: vec![0.0; MAX_BLOCK_FRAMES * channels],
            mix: f32::from(u8::from(!control.bypass.load(Relaxed))),
            step: 1.0 / (FADE_MS * 0.001 * sample_rate),
            failures: 0,
            last: [0.0; MAX_CHANNELS],
            offset: [0.0; MAX_CHANNELS],
            was_usable: true,
            control,
        };
        Self {
            latency: plugins.iter().map(|(p, _)| p.latency_frames).sum(),
            slots: plugins.into_iter().map(build).collect(),
            channels,
            sample_rate,
        }
    }

    /// The format it was prepared for.
    #[must_use]
    pub fn format(&self) -> StreamFormat {
        StreamFormat {
            sample_rate: self.sample_rate,
            channels: self.channels as u16,
        }
    }
}

impl BlockProcessor for PluginChain {
    fn process(&mut self, interleaved: &mut [f32]) {
        if self.slots.is_empty() {
            return;
        }
        for block in interleaved.chunks_mut(MAX_BLOCK_FRAMES * self.channels) {
            // A bad sample from elsewhere must not be blamed on a plugin.
            block.iter_mut().for_each(|s| *s = sanitise(*s));
            for slot in &mut self.slots {
                slot.process(block, self.channels);
            }
        }
    }

    fn latency_frames(&self) -> usize {
        self.latency
    }
}
