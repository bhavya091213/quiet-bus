//! What the mic path does inside the two audio callbacks.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use quietbus_core::bridge::{BridgeReader, BridgeWriter};
use quietbus_core::processor::BlockProcessor;

use crate::io::{Buffers, IoCallback};

/// Written by the audio callbacks, read by everyone else.
#[derive(Debug, Default)]
pub struct Health {
    /// Callbacks in the current session. They stand still when a device stalls.
    pub input_calls: AtomicU64,
    pub output_calls: AtomicU64,
    /// Blocks the devices skipped.
    pub skips: AtomicU64,
    /// Input frames since the last one that was not exactly zero.
    pub silent_frames: AtomicU64,
}

impl Health {
    /// Called before a session starts. Skips add up over all sessions.
    pub fn begin(&self) {
        self.input_calls.store(0, Ordering::Relaxed);
        self.output_calls.store(0, Ordering::Relaxed);
        self.silent_frames.store(0, Ordering::Relaxed);
    }
}

/// Notices blocks the system never delivered, such as after an overload.
#[derive(Debug, Default)]
pub struct SkipDetector {
    expected: Option<f64>,
}

impl SkipDetector {
    pub fn check(&mut self, time: Option<f64>, frames: usize, skips: &AtomicU64) {
        let skipped = matches!((time, self.expected), (Some(t), Some(e)) if (t - e).abs() >= 1.0);
        if skipped {
            skips.fetch_add(1, Ordering::Relaxed);
        }
        self.expected = time.map(|t| t + frames as f64);
    }
}

/// Recording side: picks one channel and queues it.
pub struct MicInput {
    channel: usize,
    writer: BridgeWriter,
    mono: Vec<f32>,
    skips: SkipDetector,
    health: Arc<Health>,
}

impl MicInput {
    pub fn new(channel: u16, writer: BridgeWriter, max_block: usize, health: Arc<Health>) -> Self {
        Self {
            channel: usize::from(channel),
            writer,
            mono: vec![0.0; max_block.max(1)],
            skips: SkipDetector::default(),
            health,
        }
    }
}

impl IoCallback for MicInput {
    fn call(&mut self, buffers: Buffers<'_>, time: Option<f64>) {
        let mut channel = self.channel;
        for (channels, samples) in buffers.iter() {
            if channel >= channels {
                channel -= channels;
                continue;
            }
            let frames = samples.len() / channels;
            self.skips.check(time, frames, &self.health.skips);
            let mut silent = true;
            for block in samples.chunks(self.mono.len() * channels) {
                let mut filled = 0;
                for (mono, frame) in self.mono.iter_mut().zip(block.chunks_exact(channels)) {
                    *mono = frame[channel];
                    silent &= frame[channel] == 0.0;
                    filled += 1;
                }
                self.writer.write(&self.mono[..filled]);
            }
            if silent {
                self.health
                    .silent_frames
                    .fetch_add(frames as u64, Ordering::Relaxed);
            } else {
                self.health.silent_frames.store(0, Ordering::Relaxed);
            }
            self.health.input_calls.fetch_add(1, Ordering::Relaxed);
            return;
        }
    }
}

/// Playing side: processes the queued voice and plays it on the first two
/// channels of the virtual mic.
pub struct MicOutput {
    reader: BridgeReader,
    processor: Box<dyn BlockProcessor>,
    mono: Vec<f32>,
    skips: SkipDetector,
    health: Arc<Health>,
}

impl MicOutput {
    pub fn new(
        reader: BridgeReader,
        processor: Box<dyn BlockProcessor>,
        max_block: usize,
        health: Arc<Health>,
    ) -> Self {
        Self {
            reader,
            processor,
            mono: vec![0.0; max_block.max(1)],
            skips: SkipDetector::default(),
            health,
        }
    }
}

impl IoCallback for MicOutput {
    fn call(&mut self, mut buffers: Buffers<'_>, time: Option<f64>) {
        let frames = buffers
            .iter()
            .filter(|(channels, _)| *channels > 0)
            .map(|(channels, samples)| samples.len() / channels)
            .max()
            .unwrap_or(0);
        self.skips.check(time, frames, &self.health.skips);
        let mut done = 0;
        while done < frames {
            let count = (frames - done).min(self.mono.len());
            let mono = &mut self.mono[..count];
            self.reader.read(mono);
            self.processor.process(mono);
            let mut first_channel = 0;
            for (channels, samples) in buffers.iter_mut() {
                if channels == 0 {
                    continue;
                }
                let block = samples.chunks_exact_mut(channels).skip(done);
                for (frame, voice) in block.zip(mono.iter()) {
                    for (channel, sample) in frame.iter_mut().enumerate() {
                        *sample = if first_channel + channel < 2 {
                            *voice
                        } else {
                            0.0
                        };
                    }
                }
                first_channel += channels;
            }
            done += count;
        }
        self.health.output_calls.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "mic_io_tests.rs"]
pub mod tests;
