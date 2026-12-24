//! Highest value in a sliding window, at a fixed average cost per frame.

/// Keeps only values that can still become the maximum, largest first.
#[derive(Clone, Debug)]
pub(crate) struct PeakWindow {
    entries: Vec<(u32, f32)>,
    head: usize,
    len: usize,
    clock: u32,
}

impl PeakWindow {
    pub(crate) fn new(window: usize) -> Self {
        Self {
            entries: vec![(0, 0.0); window],
            head: 0,
            len: 0,
            clock: 0,
        }
    }

    fn slot(&self, offset: usize) -> usize {
        let index = self.head + offset;
        if index >= self.entries.len() {
            index - self.entries.len()
        } else {
            index
        }
    }

    /// Adds a value and returns the highest of the last `window` values.
    #[inline]
    pub(crate) fn push(&mut self, value: f32) -> f32 {
        self.clock = self.clock.wrapping_add(1);
        let age = self.clock.wrapping_sub(self.entries[self.head].0) as usize;
        if self.len > 0 && age >= self.entries.len() {
            self.head = self.slot(1);
            self.len -= 1;
        }
        while self.len > 0 && self.entries[self.slot(self.len - 1)].1 <= value {
            self.len -= 1;
        }
        let end = self.slot(self.len);
        self.entries[end] = (self.clock, value);
        self.len += 1;
        self.entries[self.head].1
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
}
