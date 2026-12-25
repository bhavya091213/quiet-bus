//! Measures the room while sound keeps playing.

use std::fmt;

use crate::bank::Bands;
use crate::profile::NoiseProfile;
use crate::{BANDS, FLOOR_DB};

/// Histogram steps of 1 dB, from [`FLOOR_DB`] to +20 dB.
const STEPS: usize = 140;
/// Lets the filters and level meters settle first.
const SKIP_SECONDS: f32 = 0.25;
/// From its quiet moments to its loud ones, steady noise varies less than this.
/// Speech varies more. Both ends count: when someone hardly pauses, the usual
/// level is speech, and only the dips between syllables stand out.
const STEADY_DB: f32 = 11.0;
/// More bands than this must vary before the room is refused.
const UNSTEADY_BANDS: usize = BANDS / 4;
/// A real microphone is never quieter than this in its loudest band.
const SILENCE_DB: f32 = -110.0;

/// Why a recording of the room was refused. The previous profile stays in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnError {
    /// The level moved too much, so someone probably spoke. Speech that is
    /// hardly louder than the room can go unnoticed.
    Unsteady,
    /// There was no sound at all. The mic may be muted.
    TooQuiet,
}

impl fmt::Display for LearnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unsteady => "the room was not steady; stay quiet and try again",
            Self::TooQuiet => "no sound arrived; check that the mic is not muted",
        })
    }
}

impl std::error::Error for LearnError {}

/// Counts how often each band has each level. Unlike an average, the counts
/// are not thrown off by one cough or a bumped desk.
#[derive(Debug)]
pub(crate) struct Learner {
    counts: Box<[[u32; STEPS]; BANDS]>,
    skip: u32,
    seen: u32,
    wanted: u32,
    running: bool,
}

impl Learner {
    pub(crate) fn new() -> Self {
        Self {
            counts: Box::new([[0; STEPS]; BANDS]),
            skip: 0,
            seen: 0,
            wanted: 1,
            running: false,
        }
    }

    pub(crate) fn start(&mut self, seconds: f32, ticks_per_second: f32) {
        self.wanted = ((seconds * ticks_per_second) as u32).max(1);
        self.skip = (SKIP_SECONDS * ticks_per_second) as u32;
        self.running = true;
        self.clear();
    }

    pub(crate) fn cancel(&mut self) {
        self.running = false;
    }

    /// Starts over, for when the audio so far cannot be trusted.
    pub(crate) fn restart(&mut self) {
        if self.running {
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.seen = 0;
        self.counts.iter_mut().for_each(|band| band.fill(0));
    }

    /// From 0.0 to 1.0 while running.
    pub(crate) fn progress(&self) -> Option<f32> {
        self.running
            .then(|| self.seen.saturating_sub(self.skip) as f32 / self.wanted as f32)
    }

    /// Takes in one set of levels, and returns the result once it has enough.
    pub(crate) fn tick(
        &mut self,
        levels_db: &Bands,
        sample_rate: f32,
    ) -> Option<Result<NoiseProfile, LearnError>> {
        if !self.running {
            return None;
        }
        self.seen += 1;
        if self.seen <= self.skip {
            return None;
        }
        for (counts, level) in self.counts.iter_mut().zip(levels_db) {
            // A cast from a float saturates, so any level finds a step.
            let step = (level - FLOOR_DB) as usize;
            counts[step.min(STEPS - 1)] += 1;
        }
        if self.seen - self.skip < self.wanted {
            return None;
        }
        self.running = false;
        Some(self.finish(sample_rate))
    }

    fn finish(&self, sample_rate: f32) -> Result<NoiseProfile, LearnError> {
        let level_db: Bands = std::array::from_fn(|k| self.percentile(k, 0.5));
        let spread_db: Bands = std::array::from_fn(|k| self.percentile(k, 0.95) - level_db[k]);
        if level_db.iter().all(|level| *level < SILENCE_DB) {
            return Err(LearnError::TooQuiet);
        }
        let varies = |k: &usize| {
            let quiet_db = self.percentile(*k, 0.05);
            level_db[*k] + spread_db[*k] - quiet_db > STEADY_DB
        };
        if (0..BANDS).filter(varies).count() > UNSTEADY_BANDS {
            return Err(LearnError::Unsteady);
        }
        Ok(NoiseProfile {
            sample_rate,
            level_db,
            spread_db,
        })
    }

    /// The level a band stays below for `share` of the time.
    fn percentile(&self, band: usize, share: f32) -> f32 {
        let target = (share * self.wanted as f32) as u32;
        let mut below = 0;
        for (step, count) in self.counts[band].iter().enumerate() {
            if below + count > target {
                let part = (target - below) as f32 / *count as f32;
                return FLOOR_DB + step as f32 + part;
            }
            below += count;
        }
        FLOOR_DB
    }
}
