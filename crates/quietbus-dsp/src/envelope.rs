//! How far a dynamics effect turns the level down, over time.

use crate::{approach, MAX_BLOCK};

/// Highest sample of each frame across its channels.
#[inline]
pub(crate) fn frame_peaks<const C: usize>(block: &[[f32; C]]) -> [f32; MAX_BLOCK] {
    let mut peaks = [0.0; MAX_BLOCK];
    for (peak, frame) in peaks.iter_mut().zip(block) {
        *peak = frame.iter().fold(0.0, |max, s| s.abs().max(max));
    }
    peaks
}

/// Follows the wanted reduction with separate attack and release speeds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Envelope {
    pub(crate) attack: f32,
    pub(crate) release: f32,
    reduction_db: f32,
}

impl Envelope {
    pub(crate) fn new(attack: f32, release: f32) -> Self {
        Self {
            attack,
            release,
            reduction_db: 0.0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.reduction_db = 0.0;
    }

    /// Replaces each wanted reduction with the smoothed one. Returns false if
    /// nothing is turned down in the whole block.
    #[inline]
    pub(crate) fn follow(&mut self, targets: &mut [f32]) -> bool {
        if self.reduction_db == 0.0 && targets.iter().all(|t| *t == 0.0) {
            return false;
        }
        let mut reduction = self.reduction_db;
        for target in targets {
            let coefficient = if *target > reduction {
                self.attack
            } else {
                self.release
            };
            reduction = approach(reduction, *target, coefficient);
            *target = reduction;
        }
        self.reduction_db = reduction;
        true
    }
}
