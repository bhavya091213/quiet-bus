//! The code a backend calls from its audio callback.

/// Processes audio in place on the real-time audio thread.
///
/// `process` must not allocate, lock, block, log, make system calls or panic.
pub trait BlockProcessor: Send {
    /// Processes one block of interleaved `f32` audio. Any block length is legal.
    fn process(&mut self, interleaved: &mut [f32]);

    /// Delay this processor adds, in frames. Fixed for the life of the
    /// processor.
    fn latency_frames(&self) -> usize;
}

impl BlockProcessor for quietbus_dsp::ChannelStrip {
    fn process(&mut self, interleaved: &mut [f32]) {
        Self::process(self, interleaved);
    }

    fn latency_frames(&self) -> usize {
        Self::latency_frames(self)
    }
}
