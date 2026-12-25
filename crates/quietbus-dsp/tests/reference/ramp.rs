//! Straight-line parameter changes, so no setting can jump and click.

/// How long any setting takes to reach its new value.
pub(super) const RAMP_MS: f32 = 10.0;

/// A group of values that glide to their targets together.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ramp<const N: usize> {
    now: [f32; N],
    target: [f32; N],
    step: [f32; N],
    left: u32,
    frames: u32,
}

impl<const N: usize> Ramp<N> {
    pub(super) fn new(start: [f32; N], sample_rate: f32) -> Self {
        Self {
            now: start,
            target: start,
            step: [0.0; N],
            left: 0,
            frames: ((RAMP_MS * 0.001 * sample_rate) as u32).max(1),
        }
    }

    pub(super) fn set(&mut self, target: [f32; N]) {
        if target == self.target {
            return;
        }
        self.target = target;
        self.left = self.frames;
        self.step = std::array::from_fn(|i| (target[i] - self.now[i]) / self.frames as f32);
    }

    /// Goes to the target at once. Only for before audio starts.
    pub(super) fn snap(&mut self) {
        self.now = self.target;
        self.left = 0;
    }

    pub(super) fn is_moving(&self) -> bool {
        self.left > 0
    }

    pub(super) fn now(&self) -> &[f32; N] {
        &self.now
    }

    /// Moves one frame on and lands exactly on the target.
    #[inline]
    pub(super) fn tick(&mut self) {
        match self.left {
            0 => {}
            1 => self.snap(),
            _ => {
                for (now, step) in self.now.iter_mut().zip(self.step) {
                    *now += step;
                }
                self.left -= 1;
            }
        }
    }
}
