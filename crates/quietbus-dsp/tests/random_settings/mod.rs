//! Seeded random settings, for what the hand-picked ones in the parent miss.
//!
//! Differences grow with the sample rate. Low filters in `f32` then round worse,
//! most of all while they glide, and the two strips round differently. At
//! 192 kHz that can be as loud as the signal in either strip, so there is no
//! limit on the worst case there and no claim that the sound is unchanged.

use super::{compare, noise, StripSettings, BLOCK_FRAMES};

const SEQUENCES: u64 = 200;
const CHANGES: usize = 6;

/// Sample rate, limit for 95 in 100 sequences, and limit for all of them, in dB.
const LIMITS: [(f32, f64, Option<f64>); 5] = [
    (16_000.0, -104.0, Some(-88.0)),
    (44_100.0, -86.0, Some(-74.0)),
    (48_000.0, -86.0, Some(-68.0)),
    (96_000.0, -76.0, Some(-57.0)),
    (192_000.0, -59.0, None),
];

/// A small repeatable generator (xorshift).
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        let mut random = Self((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        (0..8).for_each(|_| random.advance());
        random
    }

    fn advance(&mut self) {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
    }

    fn within(&mut self, low: f32, high: f32) -> f32 {
        self.advance();
        low + (high - low) * ((self.0 >> 40) as f32 / (1 << 24) as f32)
    }

    fn coin(&mut self) -> bool {
        self.within(0.0, 1.0) >= 0.5
    }

    fn switch(&mut self) -> f32 {
        f32::from(u8::from(self.coin()))
    }

    /// Half of all bands are flat, because flat bands take their own path.
    fn band_gain(&mut self) -> f32 {
        if self.coin() {
            0.0
        } else {
            self.within(-18.0, 18.0)
        }
    }

    /// Any legal value, except that mute stays off and gains stay above -20 dB,
    /// so there is always a signal to compare with.
    fn settings(&mut self) -> StripSettings {
        StripSettings {
            input_gain_db: self.within(-20.0, 24.0),
            high_pass_on: self.switch(),
            high_pass_hz: self.within(20.0, 500.0),
            low_gain_db: self.band_gain(),
            low_hz: self.within(40.0, 600.0),
            mid_gain_db: self.band_gain(),
            mid_hz: self.within(200.0, 8_000.0),
            mid_q: self.within(0.2, 10.0),
            high_gain_db: self.band_gain(),
            high_hz: self.within(1_500.0, 16_000.0),
            deesser_on: self.switch(),
            deesser_hz: self.within(2_000.0, 10_000.0),
            deesser_threshold_db: self.within(-60.0, 0.0),
            deesser_max_db: self.within(0.0, 24.0),
            compressor_on: self.switch(),
            compressor_threshold_db: self.within(-60.0, 0.0),
            compressor_ratio: self.within(1.0, 20.0),
            compressor_attack_ms: self.within(0.1, 100.0),
            compressor_release_ms: self.within(5.0, 2_000.0),
            compressor_makeup_db: self.within(0.0, 24.0),
            output_gain_db: self.within(-20.0, 24.0),
            mute: 0.0,
            limiter_on: self.switch(),
            limiter_ceiling_db: self.within(-30.0, 0.0),
        }
    }
}

fn difference(seed: u64, rate: f32) -> f64 {
    let mut random = Random::new(seed);
    let settings: [StripSettings; CHANGES] = std::array::from_fn(|_| random.settings());
    let channels = if random.coin() { 2 } else { 1 };
    let seconds = random.within(0.01, 0.15);
    let hold = ((seconds * rate) as usize / BLOCK_FRAMES).max(1);
    let samples = CHANGES * hold * BLOCK_FRAMES * channels;
    let input: Vec<f32> = noise(samples).iter().map(|s| s * 0.5).collect();
    let name = format!("random settings {seed}");
    compare(&name, &input, channels, rate, &settings, hold)
}

/// Differences for every seed, smallest first.
fn differences(rate: f32) -> Vec<f64> {
    let mut levels: Vec<f64> = (0..SEQUENCES).map(|seed| difference(seed, rate)).collect();
    levels.sort_by(f64::total_cmp);
    levels
}

#[test]
fn random_settings_stay_within_wider_limits() {
    for (rate, most_limit, worst_limit) in LIMITS {
        let levels = differences(rate);
        let (most, worst) = (levels[levels.len() * 95 / 100], levels[levels.len() - 1]);
        println!("{rate} Hz: 95 in 100 under {most:.1} dB, worst {worst:.1} dB");
        assert!(most < most_limit, "{rate} Hz: {most:.1} dB");
        if let Some(limit) = worst_limit {
            assert!(worst < limit, "{rate} Hz: {worst:.1} dB");
        }
    }
}
