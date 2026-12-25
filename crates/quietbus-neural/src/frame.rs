//! Lets a model that works in whole hops serve blocks of any size.

use quietbus_core::denoise::{DenoiseFailed, Denoiser};

use crate::hop::{HopModel, HOP};

/// The only sample rate the models understand.
pub const SAMPLE_RATE: f32 = 48_000.0;

/// Collects blocks of any size into hops. Audio comes back out exactly
/// [`HopFramer::DELAY`] frames later, whatever the block sizes.
pub(crate) struct HopFramer {
    input: [f32; HOP],
    output: [f32; HOP],
    position: usize,
    /// The hop now being handed out could not be cleaned.
    failed: bool,
}

impl HopFramer {
    /// A hop must be complete before it can be processed.
    pub(crate) const DELAY: usize = HOP;

    pub(crate) fn new() -> Self {
        Self {
            input: [0.0; HOP],
            output: [0.0; HOP],
            position: 0,
            failed: false,
        }
    }

    /// Runs `clean` once for every hop that `input` completes.
    ///
    /// Fails when any frame of `output` comes from a hop that failed.
    pub(crate) fn process(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        mut clean: impl FnMut(&[f32; HOP], &mut [f32; HOP]) -> Result<(), DenoiseFailed>,
    ) -> Result<(), DenoiseFailed> {
        let mut any_failed = false;
        let total = input.len().min(output.len());
        let mut done = 0;
        while done < total {
            let count = (HOP - self.position).min(total - done);
            let hop = self.position..self.position + count;
            let block = done..done + count;
            self.input[hop.clone()].copy_from_slice(&input[block.clone()]);
            output[block].copy_from_slice(&self.output[hop]);
            any_failed |= self.failed;
            done += count;
            self.position += count;
            if self.position == HOP {
                self.position = 0;
                self.failed = clean(&self.input, &mut self.output).is_err();
            }
        }
        if any_failed {
            Err(DenoiseFailed)
        } else {
            Ok(())
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }
}

/// Runs a model directly on the audio thread.
///
/// Only for models whose [`HopModel::process_hop`] keeps the real-time rules.
/// An accelerator does not, and needs a worker thread.
pub struct InlineDenoiser {
    framer: HopFramer,
    model: Box<dyn HopModel>,
}

impl InlineDenoiser {
    /// Puts `model` behind blocks of any size.
    #[must_use]
    pub fn new(model: Box<dyn HopModel>) -> Self {
        Self {
            framer: HopFramer::new(),
            model,
        }
    }
}

impl Denoiser for InlineDenoiser {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DenoiseFailed> {
        let model = &mut self.model;
        self.framer.process(input, output, |hop, cleaned| {
            model.process_hop(hop, cleaned).map_err(|_| DenoiseFailed)
        })
    }

    fn latency_frames(&self) -> usize {
        HopFramer::DELAY + self.model.delay_frames()
    }

    fn sample_rate(&self) -> f32 {
        SAMPLE_RATE
    }

    fn reset(&mut self) {
        self.framer.reset();
        self.model.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(len: usize) -> Vec<f32> {
        (1..=len).map(|n| n as f32).collect()
    }

    #[test]
    fn every_block_size_gives_the_same_delay() {
        let input = ramp(5 * HOP);
        for size in [1, 7, 37, 128, 479, 480, 481, 1_000] {
            let mut framer = HopFramer::new();
            let mut output = vec![0.0; input.len()];
            for (x, y) in input.chunks(size).zip(output.chunks_mut(size)) {
                framer
                    .process(x, y, |hop, out| {
                        *out = *hop;
                        Ok(())
                    })
                    .unwrap();
            }
            assert!(output[..HOP].iter().all(|s| *s == 0.0));
            assert_eq!(output[HOP..], input[..4 * HOP], "block size {size}");
        }
    }

    #[test]
    fn a_failed_hop_fails_only_the_blocks_that_carry_it() {
        const BLOCK: usize = 160;
        let mut framer = HopFramer::new();
        let mut hops = 0;
        let failed: Vec<bool> = (0..12)
            .map(|_| {
                let mut out = [0.0; BLOCK];
                let clean = |_: &[f32; HOP], _: &mut [f32; HOP]| {
                    hops += 1;
                    if hops == 2 {
                        Err(DenoiseFailed)
                    } else {
                        Ok(())
                    }
                };
                framer.process(&[0.0; BLOCK], &mut out, clean).is_err()
            })
            .collect();
        let expected: Vec<bool> = (0..12).map(|block| (6..9).contains(&block)).collect();
        assert_eq!(failed, expected);
    }
}
