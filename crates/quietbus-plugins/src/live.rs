//! Replaces the plugins of a running stream without restarting it.
//!
//! This only works while the total delay and the format stay the same, because
//! a stream reports its delay once. Otherwise the stream must be restarted.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering::*};
use std::sync::{Arc, Mutex, PoisonError};

use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::MAX_CHANNELS;

use crate::chain::{PluginChain, FADE_MS};

/// Each pointer is null or a `Box` that belongs to whoever swaps it out.
#[derive(Default)]
struct Handover {
    /// Written by the feed, taken by the audio thread.
    next: AtomicPtr<PluginChain>,
    /// Written by the audio thread, taken by the feed. Freeing memory is not
    /// allowed on the audio thread.
    old: AtomicPtr<PluginChain>,
    /// What a dropped stream leaves for the next one.
    left: Mutex<Option<PluginChain>>,
}

fn take(slot: &AtomicPtr<PluginChain>) -> Option<Box<PluginChain>> {
    let chain = slot.swap(null_mut(), AcqRel);
    // SAFETY: a non-null pointer came from `Box::into_raw`, and the swap made
    // this the only place that has it.
    (!chain.is_null()).then(|| unsafe { Box::from_raw(chain) })
}

impl Drop for Handover {
    fn drop(&mut self) {
        drop(take(&self.next));
        drop(take(&self.old));
    }
}

/// The audio-thread end: a [`PluginChain`] that can be replaced while it plays.
/// Drop it off the audio thread, like every processor.
pub struct LiveChain {
    /// `None` only while dropping.
    chain: Option<Box<PluginChain>>,
    handover: Arc<Handover>,
    channels: usize,
    latency: usize,
    step: f32,
    /// Hides the edge between two chains.
    last: [f32; MAX_CHANNELS],
    offset: [f32; MAX_CHANNELS],
}

/// The other end of a [`LiveChain`]. Never use it on the audio thread.
pub struct ChainFeed {
    handover: Arc<Handover>,
    format: StreamFormat,
    latency: usize,
}

impl LiveChain {
    /// Wraps the first chain of a stream.
    #[must_use]
    pub fn new(chain: PluginChain) -> (Self, ChainFeed) {
        let handover = Arc::new(Handover::default());
        let (format, latency) = (chain.format(), chain.latency_frames());
        let live = Self {
            chain: Some(Box::new(chain)),
            handover: Arc::clone(&handover),
            channels: usize::from(format.channels),
            latency,
            step: 1.0 / (FADE_MS * 0.001 * format.sample_rate),
            last: [0.0; MAX_CHANNELS],
            offset: [0.0; MAX_CHANNELS],
        };
        let feed = ChainFeed {
            handover,
            format,
            latency,
        };
        (live, feed)
    }

    /// Takes a waiting chain. True when there was one.
    fn follow(&mut self) -> bool {
        // There is one place for old chains. Wait until the feed emptied it.
        if self.handover.next.load(Relaxed).is_null() || !self.handover.old.load(Acquire).is_null()
        {
            return false;
        }
        let Some(next) = take(&self.handover.next) else {
            return false;
        };
        if let Some(old) = self.chain.replace(next) {
            // Only this thread fills the place, and it was empty above.
            self.handover.old.store(Box::into_raw(old), Release);
        }
        true
    }
}

impl BlockProcessor for LiveChain {
    fn process(&mut self, interleaved: &mut [f32]) {
        let jumped = self.follow();
        if let Some(chain) = &mut self.chain {
            chain.process(interleaved);
        }
        if jumped {
            if let Some(first) = interleaved.get(..self.channels) {
                for ((offset, last), new) in self.offset.iter_mut().zip(&self.last).zip(first) {
                    *offset = last - new;
                }
            }
        }
        if self.offset.iter().any(|o| *o != 0.0) {
            for frame in interleaved.chunks_exact_mut(self.channels.max(1)) {
                for (sample, offset) in frame.iter_mut().zip(&mut self.offset) {
                    *sample += *offset;
                    // Straight to zero at the end, so no denormals linger.
                    *offset -= offset.clamp(-self.step, self.step);
                }
            }
        }
        if let Some(end) = interleaved.rchunks_exact(self.channels.max(1)).next() {
            for (last, sample) in self.last.iter_mut().zip(end) {
                *last = *sample;
            }
        }
    }

    fn latency_frames(&self) -> usize {
        self.latency
    }
}

impl Drop for LiveChain {
    fn drop(&mut self) {
        let mut left = self
            .handover
            .left
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *left = self.chain.take().map(|chain| *chain);
    }
}

impl ChainFeed {
    /// Plays this chain from the next block on.
    ///
    /// # Errors
    /// Gives the chain back when its delay or format differs from the running
    /// stream's. Restart the stream with it instead.
    pub fn offer(&self, chain: PluginChain) -> Result<(), PluginChain> {
        if chain.latency_frames() != self.latency || chain.format() != self.format {
            return Err(chain);
        }
        self.collect();
        let next = Box::into_raw(Box::new(chain));
        let unused = self.handover.next.swap(next, AcqRel);
        if !unused.is_null() {
            // SAFETY: it came from `Box::into_raw`, and the audio thread did
            // not take it, because the swap still found it.
            drop(unsafe { Box::from_raw(unused) });
        }
        Ok(())
    }

    /// Frees a chain the audio thread no longer uses. Every offer does it too;
    /// call it now and then so the last one does not stay in memory.
    pub fn collect(&self) {
        drop(take(&self.handover.old));
    }

    /// The newest chain of a stream that was dropped, for its successor. `None`
    /// while the stream lives.
    #[must_use]
    pub fn reclaim(&self) -> Option<PluginChain> {
        let mut left = self
            .handover
            .left
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let left = left.take()?;
        Some(take(&self.handover.next).map_or(left, |newer| *newer))
    }
}
