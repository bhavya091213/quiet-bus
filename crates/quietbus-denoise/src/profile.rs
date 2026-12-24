//! What a room sounds like when nobody speaks.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::bank::{centre_hz, Bands};
use crate::{BANDS, FLOOR_DB};

const VERSION: u32 = 1;
const LOUDEST_DB: f32 = 40.0;

/// The learned noise in one band.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BandNoise {
    /// Centre of the band.
    pub hz: f32,
    /// Usual level, in dB below full scale.
    pub level_db: f32,
    /// How far the noise rises above its usual level at its loudest.
    pub spread_db: f32,
}

/// A sample of room noise. Save it with any `serde` format.
///
/// It only fits the sample rate it was learned at.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "SavedProfile", into = "SavedProfile")]
pub struct NoiseProfile {
    pub(crate) sample_rate: f32,
    pub(crate) level_db: Bands,
    pub(crate) spread_db: Bands,
}

impl NoiseProfile {
    /// The rate it was learned at.
    #[must_use]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// The noise in every band, for a display. The last two bands hold
    /// everything below and above the others.
    pub fn bands(&self) -> impl ExactSizeIterator<Item = BandNoise> + '_ {
        (0..BANDS).map(|band| BandNoise {
            hz: centre_hz(band),
            level_db: self.level_db[band],
            spread_db: self.spread_db[band],
        })
    }
}

/// Why a saved profile was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// Written by a version of Quietbus with other bands.
    OtherVersion,
    /// The numbers make no sense.
    Damaged,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OtherVersion => "this noise profile was made by another version of Quietbus",
            Self::Damaged => "this noise profile is damaged",
        })
    }
}

impl std::error::Error for ProfileError {}

/// The saved form. Nothing in it is trusted.
#[derive(Serialize, Deserialize)]
struct SavedProfile {
    version: u32,
    sample_rate: f32,
    bands: Vec<BandNoise>,
}

impl From<NoiseProfile> for SavedProfile {
    fn from(profile: NoiseProfile) -> Self {
        Self {
            version: VERSION,
            sample_rate: profile.sample_rate,
            bands: profile.bands().collect(),
        }
    }
}

impl TryFrom<SavedProfile> for NoiseProfile {
    type Error = ProfileError;

    fn try_from(saved: SavedProfile) -> Result<Self, ProfileError> {
        if saved.version != VERSION {
            return Err(ProfileError::OtherVersion);
        }
        let sane = |(index, band): (usize, &BandNoise)| {
            (band.hz / centre_hz(index) - 1.0).abs() < 0.01
                && (FLOOR_DB..=LOUDEST_DB).contains(&band.level_db)
                && (0.0..=LOUDEST_DB - FLOOR_DB).contains(&band.spread_db)
        };
        if saved.bands.len() != BANDS
            || !saved.sample_rate.is_finite()
            || !saved.bands.iter().enumerate().all(sane)
        {
            return Err(ProfileError::Damaged);
        }
        Ok(Self {
            sample_rate: saved.sample_rate,
            level_db: std::array::from_fn(|k| saved.bands[k].level_db),
            spread_db: std::array::from_fn(|k| saved.bands[k].spread_db),
        })
    }
}
