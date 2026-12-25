//! Joins two devices whose clocks drift apart.
//!
//! The writer lives in one device's callback and the reader in the other's.
//! The reader resamples, and nudges its speed until the queue holds the target
//! amount. If audio runs out or piles up, it counts a dropout and goes straight
//! back to the target, so the delay never stays high.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use quietbus_dsp::{sanitise, MAX_CHANNELS};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::declick::Declick;
use crate::sinc::Sinc;

/// Largest speed change used for drift. Real devices differ far less.
const MAX_CORRECTION: f64 = 0.005;
/// Loop gains. Slow enough that uneven callbacks do not bend the pitch.
const PROPORTIONAL: f64 = 0.4;
const INTEGRAL: f64 = 0.04;
const SMOOTHING_SECONDS: f64 = 0.1;
const MAX_TARGET_MS: f32 = 500.0;
const MAX_BLOCK: usize = 16_384;

type Frame = [f32; MAX_CHANNELS];

/// How to build a bridge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BridgeConfig {
    /// Frames per second the writer's device claims to run at.
    pub input_rate: f32,
    /// Frames per second the reader's device claims to run at.
    pub output_rate: f32,
    /// Interleaved channels on both sides, 1 or 2.
    pub channels: usize,
    /// Average audio left waiting after each read, in milliseconds. It must
    /// cover the writer's whole block, plus how late callbacks can be, plus
    /// 0.25 ms of slack. This is the whole figure: the block is part of it, and
    /// `input_block` below is not added to it.
    ///
    /// Half a block is not enough. The bridge starts right after a write with
    /// only this much waiting, and the next write is a whole block away. Later,
    /// drift can move a read from just after a write to just before it, which
    /// takes away a whole block at once.
    ///
    /// A target below one `input_block` is raised to it. That leaves no room
    /// for late callbacks, so include your own.
    pub target_ms: f32,
    /// Frames the writer's device delivers at once, at `input_rate`.
    pub input_block: usize,
    /// Largest callback of either device, in frames.
    pub max_block: usize,
}

/// A bridge setting is out of range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidBridge(&'static str);

impl fmt::Display for InvalidBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot join these devices: {}", self.0)
    }
}

impl std::error::Error for InvalidBridge {}

/// Builds both ends. This is the only call that allocates.
///
/// # Errors
/// Returns an error when a setting is out of range.
pub fn clock_bridge(config: BridgeConfig) -> Result<(BridgeWriter, BridgeReader), InvalidBridge> {
    let rates = 8_000.0..=384_000.0;
    if !rates.contains(&config.input_rate) || !rates.contains(&config.output_rate) {
        return Err(InvalidBridge("sample rate outside 8-384 kHz"));
    }
    if !(1..=MAX_CHANNELS).contains(&config.channels) {
        return Err(InvalidBridge("only mono and stereo are supported"));
    }
    if !(0.0..=MAX_TARGET_MS).contains(&config.target_ms) {
        return Err(InvalidBridge("target outside 0-500 ms"));
    }
    let blocks = 1..=MAX_BLOCK;
    if !blocks.contains(&config.max_block) || !blocks.contains(&config.input_block) {
        return Err(InvalidBridge("block outside 1-16384 frames"));
    }
    let input_rate = f64::from(config.input_rate);
    let step = input_rate / f64::from(config.output_rate);
    let sinc = Sinc::new(step);
    let wanted = (f64::from(config.target_ms) * 0.001 * input_rate).ceil() as usize;
    let target = wanted.max(config.input_block);
    let largest = (config.max_block as f64 * step.max(1.0)).ceil() as usize;
    let block = largest.max(config.input_block) + 1;
    let limit = target + (2 * block).max(sinc.taps());
    let capacity = sinc.taps() + limit + 4 * block;
    let (producer, consumer) = RingBuffer::new(capacity);
    let monitor = BridgeMonitor(Arc::new(Shared::default()));
    let writer = BridgeWriter {
        queue: producer,
        channels: config.channels,
        monitor: monitor.clone(),
    };
    let reader = BridgeReader {
        queue: consumer,
        channels: config.channels,
        input_rate,
        output_rate: f64::from(config.output_rate),
        nominal_step: step,
        target,
        limit,
        sinc,
        fraction: 0.0,
        running: false,
        error: 0.0,
        drift: 0.0,
        declick: Declick::new(config.output_rate),
        monitor,
    };
    Ok((writer, reader))
}

#[derive(Debug, Default)]
struct Shared {
    dropouts: AtomicU64,
    /// Set by the writer when frames were lost, cleared by the reader.
    overflowed: AtomicBool,
    delay_ms: AtomicU32,
}

/// Reads a bridge's health from any thread.
#[derive(Clone, Debug)]
pub struct BridgeMonitor(Arc<Shared>);

impl BridgeMonitor {
    /// Times audio ran out or had to be skipped since the start.
    #[must_use]
    pub fn dropouts(&self) -> u64 {
        self.0.dropouts.load(Ordering::Relaxed)
    }

    /// Delay the bridge adds now, in milliseconds, without device buffers.
    #[must_use]
    pub fn delay_ms(&self) -> f32 {
        f32::from_bits(self.0.delay_ms.load(Ordering::Relaxed))
    }
}

/// The recording device's end.
#[derive(Debug)]
pub struct BridgeWriter {
    queue: Producer<Frame>,
    channels: usize,
    monitor: BridgeMonitor,
}

impl BridgeWriter {
    /// Queues interleaved audio. Safe to call from an audio callback.
    ///
    /// When the reader has stalled and the queue is full, the rest is dropped.
    /// The reader then throws the old audio away and starts afresh.
    pub fn write(&mut self, interleaved: &[f32]) {
        for samples in interleaved.chunks_exact(self.channels) {
            let mut frame = [0.0; MAX_CHANNELS];
            for (stored, sample) in frame.iter_mut().zip(samples) {
                *stored = sanitise(*sample);
            }
            if self.queue.push(frame).is_err() {
                self.monitor.0.overflowed.store(true, Ordering::Release);
                return;
            }
        }
    }
}

/// The playing device's end.
#[derive(Debug)]
pub struct BridgeReader {
    queue: Consumer<Frame>,
    channels: usize,
    input_rate: f64,
    output_rate: f64,
    nominal_step: f64,
    /// Frames that should be left waiting after a read.
    target: usize,
    /// More than this left waiting means audio piled up.
    limit: usize,
    sinc: Sinc,
    fraction: f64,
    running: bool,
    /// Smoothed distance from the target, in seconds.
    error: f64,
    /// Learned speed difference between the clocks.
    drift: f64,
    declick: Declick,
    monitor: BridgeMonitor,
}

impl BridgeReader {
    /// A handle for the UI.
    #[must_use]
    pub fn monitor(&self) -> BridgeMonitor {
        self.monitor.clone()
    }

    /// Fills `interleaved`. Safe to call from an audio callback.
    ///
    /// Plays silence until the target amount is waiting, and after running out.
    pub fn read(&mut self, interleaved: &mut [f32]) {
        if self.monitor.0.overflowed.swap(false, Ordering::Acquire) {
            self.discard_everything();
        }
        let frames = interleaved.len() / self.channels;
        let needed = (frames as f64 * self.nominal_step * (1.0 + MAX_CORRECTION)).ceil() as usize;
        let waiting = self.queue.slots();
        let start_level = self.sinc.taps() + needed + self.target;
        let piled_up = self.running && waiting > needed + self.limit;
        if piled_up {
            self.count_dropout();
        }
        if piled_up || (!self.running && waiting >= start_level) {
            self.restart(waiting.saturating_sub(start_level));
        }
        if self.running {
            let left = self.queue.slots() as f64 - frames as f64 * self.nominal_step;
            self.follow_clock(left, frames);
        }
        let step = self.nominal_step * (1.0 + self.correction());
        for output in interleaved.chunks_exact_mut(self.channels) {
            self.advance();
            for (channel, sample) in output.iter_mut().enumerate() {
                let raw = if self.running {
                    self.sinc.read(channel, self.fraction)
                } else {
                    0.0
                };
                *sample = self.declick.tick(channel, raw);
            }
            self.fraction += step;
        }
    }

    /// Takes in the frames the next output needs, or stops if there are none.
    #[inline]
    fn advance(&mut self) {
        while self.running && self.fraction >= 1.0 {
            if let Ok(frame) = self.queue.pop() {
                self.sinc.push(frame);
                self.fraction -= 1.0;
            } else {
                self.running = false;
                self.declick.jump();
                self.count_dropout();
            }
        }
    }

    /// After an overflow the queue holds stale audio with a gap behind it.
    fn discard_everything(&mut self) {
        for _ in 0..self.queue.slots() {
            let _ = self.queue.pop();
        }
        if self.running {
            self.running = false;
            self.declick.jump();
            self.count_dropout();
        }
    }

    /// Skips old audio, then fills the filter so it starts at full quality.
    fn restart(&mut self, skip: usize) {
        for _ in 0..skip {
            let _ = self.queue.pop();
        }
        for _ in 0..self.sinc.taps() {
            if let Ok(frame) = self.queue.pop() {
                self.sinc.push(frame);
            }
        }
        self.fraction = 0.0;
        self.error = 0.0;
        self.running = true;
        self.declick.jump();
    }

    fn follow_clock(&mut self, left: f64, frames: usize) {
        let seconds = frames as f64 / self.output_rate;
        let error = (left - self.target as f64) / self.input_rate;
        self.error += (error - self.error) * (seconds / SMOOTHING_SECONDS).min(1.0);
        self.drift =
            (self.drift + INTEGRAL * self.error * seconds).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        let filter_delay = self.sinc.taps() as f64 / 2.0;
        let held = self.error + (self.target as f64 + filter_delay) / self.input_rate;
        let delay_ms = (held * 1_000.0) as f32;
        self.monitor
            .0
            .delay_ms
            .store(delay_ms.to_bits(), Ordering::Relaxed);
    }

    fn correction(&self) -> f64 {
        (PROPORTIONAL * self.error + self.drift).clamp(-MAX_CORRECTION, MAX_CORRECTION)
    }

    fn count_dropout(&self) {
        self.monitor.0.dropouts.fetch_add(1, Ordering::Relaxed);
    }
}
