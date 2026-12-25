//! Decides how far each band is turned down.

use crate::bank::{width_hz, Bands, FILTERS};
use crate::profile::NoiseProfile;
use crate::{BANDS, FLOOR_DB};

/// Narrow bands need longer to measure, or their level jumps about.
const MIN_AVERAGE_MS: f32 = 5.0;
const MAX_AVERAGE_MS: f32 = 40.0;
const PERIODS_PER_AVERAGE: f32 = 2.0;

const ATTACK_MS: f32 = 2.0;
/// Stays open this long after the last sound, so word endings survive.
const HOLD_MS: f32 = 60.0;
const RELEASE_MS: f32 = 90.0;
const AMOUNT_GLIDE_MS: f32 = 20.0;

/// The learned spread covers 95% of the noise. Half as far again, plus the
/// margin, covers nearly all of it. Lower values let quiet speech through
/// sooner, but below this the leftover noise starts to warble.
const SPREADS: f32 = 1.5;
const MAX_SPREAD_DB: f32 = 9.0;
const MARGIN_DB: f32 = 1.0;
/// From fully down to fully open.
const KNEE_DB: f32 = 6.0;
/// Close enough to the target to stop moving.
const SETTLED: f32 = 1.0e-4;
/// Far below [`FLOOR_DB`]. Smaller numbers are slow to compute with.
const SILENT_POWER: f32 = 1.0e-20;

/// Tracks the level of every band and turns it into a gain, once per tick.
#[derive(Clone, Debug)]
pub(crate) struct Gates {
    power: Bands,
    level_db: Bands,
    /// 0.0 is fully down, 1.0 is untouched.
    open: Bands,
    hold: [u32; BANDS],
    /// Below this a band is only noise. `None` leaves the sound alone.
    closed_below: Option<Bands>,
    range_db: f32,
    average: Bands,
    attack: f32,
    release: f32,
    glide: f32,
    hold_ticks: u32,
}

impl Gates {
    pub(crate) fn new(ticks_per_second: f32, range_db: f32) -> Self {
        let step = |ms: f32| 1.0 - (-1000.0 / (ms * ticks_per_second)).exp();
        let average = |band| {
            let ms = PERIODS_PER_AVERAGE * 1000.0 / width_hz(band);
            step(ms.clamp(MIN_AVERAGE_MS, MAX_AVERAGE_MS))
        };
        Self {
            power: [0.0; BANDS],
            level_db: [FLOOR_DB; BANDS],
            open: [1.0; BANDS],
            hold: [0; BANDS],
            closed_below: None,
            range_db,
            average: std::array::from_fn(average),
            attack: step(ATTACK_MS),
            release: step(RELEASE_MS),
            glide: step(AMOUNT_GLIDE_MS),
            hold_ticks: (HOLD_MS * 0.001 * ticks_per_second) as u32,
        }
    }

    pub(crate) fn set_profile(&mut self, profile: Option<&NoiseProfile>) {
        self.closed_below = profile.map(|p| {
            std::array::from_fn(|k| {
                p.level_db[k] + SPREADS * p.spread_db[k].min(MAX_SPREAD_DB) + MARGIN_DB
            })
        });
    }

    /// Forgets past audio. Every band starts open, so no word is cut.
    pub(crate) fn reset(&mut self, range_db: f32) {
        self.power = [0.0; BANDS];
        self.level_db = [FLOOR_DB; BANDS];
        self.open = [1.0; BANDS];
        self.hold = [0; BANDS];
        self.range_db = range_db;
    }

    pub(crate) fn levels_db(&self) -> &Bands {
        &self.level_db
    }

    /// Takes the mean power of the last tick. Returns the share of each band to
    /// take away: 0.0 leaves it untouched.
    #[allow(clippy::needless_range_loop)] // Several arrays move in step.
    pub(crate) fn tick(&mut self, mean_power: &Bands, range_db: f32) -> Bands {
        self.range_db = approach(self.range_db, range_db, self.glide);
        for k in 0..BANDS {
            self.power[k] += (mean_power[k] - self.power[k]) * self.average[k];
            if self.power[k] < SILENT_POWER {
                self.power[k] = 0.0;
            }
            self.level_db[k] = 10.0 * (self.power[k] + 1.0e-12).log10();
            self.move_gate(k);
        }
        let range_db = self.range_db;
        std::array::from_fn(|k| 1.0 - 10.0_f32.powf(range_db * (self.filled(k) - 1.0) / 20.0))
    }

    fn move_gate(&mut self, k: usize) {
        let target = self.closed_below.map_or(1.0, |closed| {
            let t = ((self.level_db[k] - closed[k]) / KNEE_DB).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        });
        if target >= self.open[k] {
            self.open[k] = approach(self.open[k], target, self.attack);
            self.hold[k] = self.hold_ticks;
        } else if self.hold[k] > 0 {
            self.hold[k] -= 1;
        } else {
            self.open[k] = approach(self.open[k], target, self.release);
        }
    }

    /// A band between two open ones opens too, so a voice has no holes in it.
    fn filled(&self, k: usize) -> f32 {
        if k == 0 || k + 1 >= FILTERS {
            return self.open[k];
        }
        self.open[k].max(0.5 * (self.open[k - 1] + self.open[k + 1]))
    }
}

/// Moves part of the way, and lands instead of creeping up for ever.
fn approach(value: f32, target: f32, step: f32) -> f32 {
    let next = value + (target - value) * step;
    if (target - next).abs() < SETTLED {
        target
    } else {
        next
    }
}
