//! The audio-thread half of a VST3 plugin.

use std::ptr::null_mut;
use std::sync::Arc;

use vst3::Steinberg::kResultOk;
use vst3::Steinberg::Vst::*;
use vst3::{ComRef, ComWrapper};

use super::com::Changes;
use crate::gate::Gate;
use crate::host::{AudioConfig, PluginProcessor, ProcessError, MAX_BLOCK_FRAMES};
use crate::params::ParamTable;

/// Buffers for every bus in one direction. The first bus carries the strip;
/// side chains get silence and extra outputs are ignored.
struct Side {
    samples: Vec<f32>,
    pointers: Vec<*mut f32>,
    buses: Vec<AudioBusBuffers>,
}

impl Side {
    fn new(channels: &[usize]) -> Self {
        let total: usize = channels.iter().sum();
        let bus = |count: &usize| {
            // SAFETY: plain data for which all zeros is a valid value.
            let mut bus: AudioBusBuffers = unsafe { std::mem::zeroed() };
            bus.numChannels = *count as i32;
            bus
        };
        Self {
            samples: vec![0.0; total * MAX_BLOCK_FRAMES],
            pointers: vec![null_mut(); total],
            buses: channels.iter().map(bus).collect(),
        }
    }

    /// Plugins may overwrite these pointers, so they are set for every block.
    fn aim(&mut self) {
        let each = self.samples.chunks_exact_mut(MAX_BLOCK_FRAMES);
        for (pointer, channel) in self.pointers.iter_mut().zip(each) {
            *pointer = channel.as_mut_ptr();
        }
        let mut rest = self.pointers.as_mut_slice();
        for bus in &mut self.buses {
            let (mine, others) = rest.split_at_mut(bus.numChannels as usize);
            bus.__field0.channelBuffers32 = mine.as_mut_ptr();
            bus.silenceFlags = 0;
            rest = others;
        }
    }
}

pub(super) struct Vst3Processor {
    /// Not counted. Valid while the gate is open; see the `Send` note.
    processor: *mut IAudioProcessor,
    gate: Arc<Gate>,
    params: Arc<ParamTable>,
    changes: ComWrapper<Changes>,
    input: Side,
    output: Side,
    context: ProcessContext,
    channels: usize,
}

// SAFETY: VST3 allows `process` on a thread other than the UI thread. The
// plugin pointer is only used inside the gate, which the owner closes before it
// stops or frees the plugin. Everything else is owned by this struct alone.
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    /// `processor` must stay valid until `gate` was closed.
    pub(super) fn new(
        processor: *mut IAudioProcessor,
        gate: Arc<Gate>,
        params: Arc<ParamTable>,
        config: AudioConfig,
        inputs: &[usize],
        outputs: &[usize],
    ) -> Self {
        // SAFETY: plain data for which all zeros is a valid value.
        let mut context: ProcessContext = unsafe { std::mem::zeroed() };
        let state = (ProcessContext_::StatesAndFlags_::kPlaying
            | ProcessContext_::StatesAndFlags_::kTempoValid
            | ProcessContext_::StatesAndFlags_::kContTimeValid) as u32;
        context.state = state;
        context.sampleRate = f64::from(config.sample_rate);
        context.tempo = 120.0;
        Self {
            processor,
            gate,
            params,
            changes: Changes::new(),
            input: Side::new(inputs),
            output: Side::new(outputs),
            context,
            channels: config.channels,
        }
    }

    fn call(&mut self, frames: usize) -> bool {
        self.changes.collect(&self.params);
        let changes = self.changes.as_com_ref::<IParameterChanges>();
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: frames as i32,
            numInputs: self.input.buses.len() as i32,
            numOutputs: self.output.buses.len() as i32,
            inputs: self.input.buses.as_mut_ptr(),
            outputs: self.output.buses.as_mut_ptr(),
            inputParameterChanges: changes.map_or(null_mut(), |c| c.as_ptr()),
            outputParameterChanges: null_mut(),
            inputEvents: null_mut(),
            outputEvents: null_mut(),
            processContext: &mut self.context,
        };
        // SAFETY: called inside the gate, so the plugin is alive and active.
        // Every pointer in `data` is valid for `frames` during the call.
        let done = unsafe {
            ComRef::from_raw(self.processor).is_some_and(|p| p.process(&mut data) == kResultOk)
        };
        self.changes.settle(&self.params, done);
        done
    }
}

impl PluginProcessor for Vst3Processor {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), ProcessError> {
        let frames = input.len() / self.channels;
        self.input.aim();
        self.output.aim();
        // The plugin may be wider than a mono strip: copy in, average out.
        let wide_in = self.input.buses[0].numChannels as usize;
        let wide_out = self.output.buses[0].numChannels as usize;
        self.input.samples.fill(0.0);
        for (at, channel) in (0..wide_in).zip(self.input.samples.chunks_exact_mut(MAX_BLOCK_FRAMES))
        {
            let from = input.iter().skip(at % self.channels).step_by(self.channels);
            channel.iter_mut().zip(from).for_each(|(to, s)| *to = *s);
        }
        let gate = Arc::clone(&self.gate);
        match gate.enter(|| self.call(frames)) {
            None => return Err(ProcessError::Detached),
            Some(false) => return Err(ProcessError::Failed),
            Some(true) => {}
        }
        self.context.projectTimeSamples += frames as i64;
        self.context.continousTimeSamples += frames as i64;
        let shared = (wide_out / self.channels).max(1);
        for (index, frame) in output.chunks_exact_mut(self.channels).enumerate() {
            for (channel, out) in frame.iter_mut().enumerate() {
                let sum: f32 = (0..shared)
                    .map(|n| {
                        let plane = channel + n * self.channels;
                        self.output.samples[plane * MAX_BLOCK_FRAMES + index]
                    })
                    .sum();
                *out = sum / shared as f32;
            }
        }
        Ok(())
    }
}
