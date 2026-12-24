//! Setting changes for the audio thread. Only the newest value of each setting
//! is kept, so nothing can overflow and nobody waits.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

#[derive(Debug)]
pub(crate) struct ParamTable {
    /// Sorted, so an id is found without hashing.
    ids: Box<[u32]>,
    values: Box<[AtomicU64]>,
    changed: Box<[AtomicBool]>,
    any: AtomicBool,
}

impl ParamTable {
    pub(crate) fn new(mut ids: Vec<u32>) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self {
            values: ids.iter().map(|_| AtomicU64::new(0)).collect(),
            changed: ids.iter().map(|_| AtomicBool::new(false)).collect(),
            ids: ids.into(),
            any: AtomicBool::new(false),
        }
    }

    /// Any thread. False for an unknown id.
    pub(crate) fn set(&self, id: u32, value: f64) -> bool {
        let Ok(index) = self.ids.binary_search(&id) else {
            return false;
        };
        self.values[index].store(value.to_bits(), Release);
        self.changed[index].store(true, Release);
        self.any.store(true, Release);
        true
    }

    /// Hands over changes until `take` returns false; the rest stay queued.
    pub(crate) fn drain(&self, mut take: impl FnMut(u32, f64) -> bool) {
        if !self.any.swap(false, AcqRel) {
            return;
        }
        for (index, changed) in self.changed.iter().enumerate() {
            if changed.swap(false, AcqRel) {
                let value = f64::from_bits(self.values[index].load(Acquire));
                if !take(self.ids[index], value) {
                    changed.store(true, Release);
                    self.any.store(true, Release);
                    return;
                }
            }
        }
    }

    /// Changes the audio thread has not collected yet.
    pub(crate) fn pending(&self) -> Vec<(u32, f64)> {
        let waiting = |i: &usize| self.changed[*i].load(Acquire);
        (0..self.ids.len())
            .filter(waiting)
            .map(|i| (self.ids[i], f64::from_bits(self.values[i].load(Acquire))))
            .collect()
    }
}
