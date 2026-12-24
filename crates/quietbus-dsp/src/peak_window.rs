//! Highest value in a sliding window, worked out a block at a time.
//!
//! For each new value the window splits in two: older values from before the
//! block, and new ones. One running maximum backwards over the old part and one
//! forwards over the new part give every answer without a single search.

use crate::MAX_BLOCK;

#[derive(Clone, Debug)]
pub(crate) struct PeakWindow {
    /// The last `window - 1` values, oldest first.
    recent: Vec<f32>,
}

impl PeakWindow {
    pub(crate) fn new(window: usize) -> Self {
        Self {
            recent: vec![0.0; window - 1],
        }
    }

    /// Replaces the whole history. Takes `window - 1` values, oldest first.
    pub(crate) fn refill(&mut self, values: impl Iterator<Item = f32>) {
        for (slot, value) in self.recent.iter_mut().zip(values) {
            *slot = value;
        }
    }

    /// Replaces each value with the highest of the `window` values ending
    /// there. A block holds at most `window - 1` and `MAX_BLOCK` values.
    #[inline]
    pub(crate) fn process(&mut self, values: &mut [f32]) {
        let count = values.len();
        let mut older = [0.0; MAX_BLOCK];
        let (leaving, staying) = self.recent.split_at(count);
        let mut highest = staying.iter().fold(0.0_f32, |max, v| max.max(*v));
        for (older, value) in older[..count].iter_mut().zip(leaving).rev() {
            highest = highest.max(*value);
            *older = highest;
        }
        self.recent.copy_within(count.., 0);
        let kept = self.recent.len() - count;
        self.recent[kept..].copy_from_slice(values);

        let mut newer = 0.0_f32;
        for (value, older) in values.iter_mut().zip(older) {
            newer = newer.max(*value);
            *value = newer.max(older);
        }
    }

    #[cfg(test)]
    fn push(&mut self, value: f32) -> f32 {
        let mut block = [value];
        self.process(&mut block);
        block[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_a_full_scan() {
        let values: Vec<f32> = (0..5_000_u32)
            .map(|n| (n.wrapping_mul(2_654_435_761) >> 20) as f32)
            .chain((0..100).rev().map(|n| n as f32))
            .collect();
        let mut window = PeakWindow::new(48);
        for end in 0..values.len() {
            let scan = values[end.saturating_sub(47)..=end]
                .iter()
                .fold(0.0, |max: f32, v| max.max(*v));
            assert_eq!(window.push(values[end]), scan);
        }
    }

    #[test]
    fn any_block_length_gives_the_same_answer() {
        let values: Vec<f32> = (0..2_000_u32)
            .map(|n| (n.wrapping_mul(2_654_435_761) >> 20) as f32)
            .collect();
        let mut single = PeakWindow::new(48);
        let expected: Vec<f32> = values.iter().map(|v| single.push(*v)).collect();
        for length in [2, 7, 31, MAX_BLOCK] {
            let mut window = PeakWindow::new(48);
            let mut found = values.clone();
            for block in found.chunks_mut(length) {
                window.process(block);
            }
            assert_eq!(found, expected, "{length}");
        }
    }
}
