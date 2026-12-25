//! Highest value in a sliding window, at a fixed average cost per frame.

/// Keeps only values that can still become the maximum, largest first.
#[derive(Clone, Debug)]
pub(super) struct PeakWindow {
    entries: Vec<(u32, f32)>,
    head: usize,
    len: usize,
    clock: u32,
}

impl PeakWindow {
    pub(super) fn new(window: usize) -> Self {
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
    pub(super) fn push(&mut self, value: f32) -> f32 {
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
