//! Lets a model stop its network while nothing comes in.

use crate::frame::HOP;

/// Mean power below which a hop counts as silence, about -70 dBFS.
const SILENCE: f32 = 1.0e-7;

/// Counts silent hops until the last sound has left the model.
pub(crate) struct SilenceGate {
    flush_hops: usize,
    silent_hops: usize,
}

impl SilenceGate {
    /// `flush_hops` is at least the model's delay, so that sound still inside it
    /// comes out first.
    pub(crate) fn new(flush_hops: usize) -> Self {
        Self {
            flush_hops,
            silent_hops: 0,
        }
    }

    /// Takes every hop in turn. True while the network may rest: its answer
    /// would be silence. Any sound ends that at once.
    pub(crate) fn may_rest(&mut self, input: &[f32; HOP]) -> bool {
        let power = input.iter().map(|s| s * s).sum::<f32>() / HOP as f32;
        self.silent_hops = if power < SILENCE {
            self.silent_hops.saturating_add(1)
        } else {
            0
        };
        self.silent_hops > self.flush_hops
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rests_after_the_flush_and_wakes_at_the_first_sound() {
        let mut gate = SilenceGate::new(3);
        let mut rests = |level: f32| gate.may_rest(&[level; HOP]);
        assert!(!rests(0.1));
        assert_eq!([0.0; 5].map(&mut rests), [false, false, false, true, true]);
        assert!(!rests(0.001), "-60 dBFS is not silence");
        assert_eq!([0.0; 4].map(&mut rests), [false, false, false, true]);
    }
}
