//! What app audio does inside the audio callbacks.
#![allow(unsafe_code)] // Strips are handed to the audio thread without a lock.

use std::array;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quietbus_core::bridge::{BridgeReader, BridgeWriter};
use quietbus_core::platform::PlatformError;
use quietbus_core::processor::BlockProcessor;

use crate::io::{Buffers, IoCallback};
use crate::mic_io::SkipDetector;

const MAX_APPS: usize = 32;
/// Longest wait for the output to let go of a strip.
const LEAVE_TIMEOUT: Duration = Duration::from_millis(200);

/// Written by one app's capture callback.
#[derive(Debug, Default)]
pub struct TapHealth {
    /// Callbacks in the current session.
    pub calls: AtomicU64,
    pub skips: AtomicU64,
    /// Blocks that held anything but exact zeros.
    pub loud_blocks: AtomicU64,
}

/// Capture side of one app: queues what the tap delivers.
pub struct TapInput {
    writer: BridgeWriter,
    stereo: Vec<f32>,
    skips: SkipDetector,
    health: Arc<TapHealth>,
}

impl TapInput {
    pub fn new(writer: BridgeWriter, max_block: usize, health: Arc<TapHealth>) -> Self {
        Self {
            writer,
            stereo: vec![0.0; max_block.max(1) * 2],
            skips: SkipDetector::default(),
            health,
        }
    }
}

impl IoCallback for TapInput {
    fn call(&mut self, buffers: Buffers<'_>, time: Option<f64>) {
        let Some((channels, samples)) = buffers.iter().find(|(channels, _)| *channels > 0) else {
            return;
        };
        self.skips
            .check(time, samples.len() / channels, &self.health.skips);
        self.health.calls.fetch_add(1, Ordering::Relaxed);
        let mut loud = false;
        for block in samples.chunks(self.stereo.len() / 2 * channels) {
            let mut filled = 0;
            for (pair, frame) in self
                .stereo
                .chunks_exact_mut(2)
                .zip(block.chunks_exact(channels))
            {
                pair[0] = frame[0];
                pair[1] = frame[usize::from(channels > 1)];
                loud |= pair[0] != 0.0 || pair[1] != 0.0;
                filled += 2;
            }
            self.writer.write(&self.stereo[..filled]);
        }
        if loud {
            self.health.loud_blocks.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// One app inside the mix.
pub struct Strip {
    reader: BridgeReader,
    processor: Box<dyn BlockProcessor>,
    block: Vec<f32>,
    gain: f32,
    /// False while the original is audible, so it is not heard twice.
    open: Arc<AtomicBool>,
}

impl Strip {
    pub fn new(
        reader: BridgeReader,
        processor: Box<dyn BlockProcessor>,
        max_block: usize,
        open: Arc<AtomicBool>,
    ) -> Self {
        Self {
            reader,
            processor,
            block: vec![0.0; max_block.max(1) * 2],
            gain: 0.0,
            open,
        }
    }

    /// Adds a block to `mix`, fading over it when the strip opens or closes.
    fn add_to(&mut self, mix: &mut [f32], leaving: bool) {
        let count = mix.len().min(self.block.len());
        let block = &mut self.block[..count];
        self.reader.read(block);
        self.processor.process(block);
        let open = !leaving && self.open.load(Ordering::Relaxed);
        let target = if open { 1.0 } else { 0.0 };
        let step = (target - self.gain) / (count / 2).max(1) as f32;
        for (out, frame) in mix.chunks_exact_mut(2).zip(block.chunks_exact(2)) {
            self.gain += step;
            out[0] += frame[0] * self.gain;
            out[1] += frame[1] * self.gain;
        }
        self.gain = target;
    }
}

// A slot goes round this circle. The audio thread owns the strip in READY and
// LEAVING, a control thread in the others.
const FREE: u8 = 0;
const CLAIMED: u8 = 1;
const READY: u8 = 2;
const LEAVING: u8 = 3;
const GONE: u8 = 4;

struct Slot {
    state: AtomicU8,
    strip: UnsafeCell<Option<Box<Strip>>>,
}

// SAFETY: `state` gives the strip, which is `Send`, to one thread at a time.
unsafe impl Sync for Slot {}

/// The strips one output plays. Joining and leaving never blocks the audio.
pub struct Slots {
    slots: [Slot; MAX_APPS],
    /// The output has stopped and will not answer.
    closed: AtomicBool,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            slots: array::from_fn(|_| Slot {
                state: AtomicU8::new(FREE),
                strip: UnsafeCell::new(None),
            }),
            closed: AtomicBool::new(false),
        }
    }
}

impl Slots {
    pub fn add(self: &Arc<Self>, strip: Strip) -> Result<Seat, PlatformError> {
        let claim = |slot: &Slot| {
            slot.state
                .compare_exchange(FREE, CLAIMED, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        };
        let index = self.slots.iter().position(claim).ok_or_else(|| {
            PlatformError::Unsupported(format!("more than {MAX_APPS} apps at once"))
        })?;
        let slot = &self.slots[index];
        // SAFETY: this thread claimed the slot, so nobody else looks at it.
        unsafe { *slot.strip.get() = Some(Box::new(strip)) };
        slot.state.store(READY, Ordering::Release);
        Ok(Seat {
            slots: Arc::clone(self),
            index,
        })
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    /// Only the output's callback may call this.
    fn mix_into(&self, mix: &mut [f32]) {
        for slot in &self.slots {
            let state = slot.state.load(Ordering::Acquire);
            if state != READY && state != LEAVING {
                continue;
            }
            // SAFETY: in these two states only this thread uses the strip.
            if let Some(strip) = unsafe { &mut *slot.strip.get() } {
                strip.add_to(mix, state == LEAVING);
            }
            if state == LEAVING {
                slot.state.store(GONE, Ordering::Release);
            }
        }
    }
}

/// A strip's place in the mix. Dropping it fades the strip out and frees it.
pub struct Seat {
    slots: Arc<Slots>,
    index: usize,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let slot = &self.slots.slots[self.index];
        slot.state.store(LEAVING, Ordering::Release);
        let deadline = Instant::now() + LEAVE_TIMEOUT;
        while slot.state.load(Ordering::Acquire) != GONE {
            if self.slots.closed.load(Ordering::Relaxed) || Instant::now() > deadline {
                // The strip stays in its slot and is freed with the output.
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: the audio thread gave the slot up with GONE.
        drop(unsafe { (*slot.strip.get()).take() });
        slot.state.store(FREE, Ordering::Release);
    }
}

/// Written by the output's callback.
#[derive(Debug, Default)]
pub struct BusHealth {
    /// Callbacks since the output was last opened.
    pub calls: AtomicU64,
    /// Blocks lost since the bus was created.
    pub skips: AtomicU64,
}

/// Playing side: mixes every strip, runs the master and plays the result.
pub struct BusOutput {
    slots: Arc<Slots>,
    master: Box<dyn BlockProcessor>,
    mix: Vec<f32>,
    /// Zero-based output channels for left and right.
    pair: [usize; 2],
    skips: SkipDetector,
    health: Arc<BusHealth>,
}

impl BusOutput {
    pub fn new(
        slots: Arc<Slots>,
        master: Box<dyn BlockProcessor>,
        max_block: usize,
        pair: [usize; 2],
        health: Arc<BusHealth>,
    ) -> Self {
        Self {
            slots,
            master,
            mix: vec![0.0; max_block.max(1) * 2],
            pair,
            skips: SkipDetector::default(),
            health,
        }
    }
}

impl IoCallback for BusOutput {
    fn call(&mut self, mut buffers: Buffers<'_>, time: Option<f64>) {
        let frames = buffers
            .iter()
            .filter(|(channels, _)| *channels > 0)
            .map(|(channels, samples)| samples.len() / channels)
            .max()
            .unwrap_or(0);
        self.skips.check(time, frames, &self.health.skips);
        self.health.calls.fetch_add(1, Ordering::Relaxed);
        let mut done = 0;
        while done < frames {
            let count = (frames - done).min(self.mix.len() / 2);
            let mix = &mut self.mix[..count * 2];
            mix.fill(0.0);
            self.slots.mix_into(mix);
            self.master.process(mix);
            if self.pair[0] == self.pair[1] {
                // Both sides share one speaker, so keep their sum in range.
                mix.iter_mut().for_each(|sample| *sample *= 0.5);
            }
            let mut first = 0;
            for (channels, samples) in buffers.iter_mut().filter(|(channels, _)| *channels > 0) {
                let block = samples.chunks_exact_mut(channels).skip(done);
                for (frame, stereo) in block.zip(mix.chunks_exact(2)) {
                    frame.fill(0.0);
                    for (side, sample) in self.pair.iter().zip(stereo) {
                        if let Some(out) = side.checked_sub(first).and_then(|c| frame.get_mut(c)) {
                            *out += *sample;
                        }
                    }
                }
                first += channels;
            }
            done += count;
        }
    }
}

#[cfg(test)]
#[path = "app_io_tests.rs"]
mod tests;
