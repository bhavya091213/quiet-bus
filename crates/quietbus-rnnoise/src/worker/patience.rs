//! Decides when the accelerator has missed too many hops.

/// Late hops in a row after which the CPU takes over: 50 ms.
pub(super) const MAX_LATE: u32 = 5;
/// One missed hop in this many is fine for good: 1%, or one a second.
pub(super) const HOPS_PER_MISS: u32 = 100;
/// About how many misses beyond that rate it takes for the CPU to take over. A
/// stall too short for [`MAX_LATE`] causes half as many.
const SPARE_MISSES: u32 = 10;
const FULL: u32 = SPARE_MISSES * HOPS_PER_MISS;

/// Counts misses in two ways: in a row, and over time in a leaky bucket.
#[derive(Default)]
pub(super) struct Patience {
    late_in_a_row: u32,
    /// A miss adds [`HOPS_PER_MISS`], and every hop takes away one.
    bucket: u32,
}

impl Patience {
    pub(super) fn clean(&mut self) {
        self.late_in_a_row = 0;
        self.bucket = self.bucket.saturating_sub(1);
    }

    /// The result came in time but must not be heard.
    pub(super) fn unusable(&mut self) {
        self.late_in_a_row = 0;
        self.miss();
    }

    pub(super) fn late(&mut self) {
        self.late_in_a_row = self.late_in_a_row.saturating_add(1);
        self.miss();
    }

    pub(super) fn is_over(&self) -> bool {
        self.late_in_a_row >= MAX_LATE || self.bucket >= FULL
    }

    fn miss(&mut self) {
        self.bucket = (self.bucket + HOPS_PER_MISS - 1).min(FULL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hops until it gives up when the first of every `period` hops is missed.
    fn hops_until_over(period: u32) -> Option<u32> {
        let mut patience = Patience::default();
        (0..1_000_000).find(|hop| {
            if hop % period == 0 {
                patience.late();
            } else {
                patience.clean();
            }
            patience.is_over()
        })
    }

    #[test]
    fn one_percent_is_tolerated_for_good_and_more_is_not() {
        assert_eq!(hops_until_over(HOPS_PER_MISS), None);
        assert!(hops_until_over(HOPS_PER_MISS - 1).is_some());
        // Within 11 s at 2%, and within half a second at 25%.
        assert!(hops_until_over(50).unwrap() < 1_100);
        assert!(hops_until_over(4).unwrap() < 50);
    }

    #[test]
    fn unusable_results_count_too() {
        let mut patience = Patience::default();
        for _ in 0..=SPARE_MISSES {
            assert!(!patience.is_over());
            patience.unusable();
        }
        assert!(patience.is_over());
    }
}
