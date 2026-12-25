//! Short logarithm and power formulas for work done on every sample.
//!
//! The library versions are function calls the compiler cannot run on several
//! samples at once. These are plain arithmetic, so it can. Both stay within
//! 0.0001 dB, far finer than anyone can hear, and give exactly 0 dB for a gain
//! of 1 and back.

/// dB per doubling of a level.
const DB_PER_OCTAVE: f32 = 6.020_6;
/// Quietest level a detector sees, -180 dB. Keeps silence away from log(0).
const FLOOR: f32 = 1.0e-9;

/// `a * b + c`. Fused where the chip always has the instruction; elsewhere
/// `mul_add` would be a slow library call.
#[inline(always)]
pub(crate) fn madd(a: f32, b: f32, c: f32) -> f32 {
    if cfg!(any(target_arch = "aarch64", target_feature = "fma")) {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

/// Level in dB of a finite gain that is zero or more.
#[inline(always)]
pub(crate) fn level_db(gain: f32) -> f32 {
    /// Bits of sqrt(0.5), so the mantissa lands between sqrt(0.5) and sqrt(2).
    const ROOT_HALF: i32 = 0x3f35_04f3;
    let bits = gain.max(FLOOR).to_bits() as i32;
    let exponent = (bits - ROOT_HALF) >> 23;
    let mantissa = f32::from_bits((bits - (exponent << 23)) as u32);
    let s = (mantissa - 1.0) / (mantissa + 1.0);
    let z = s * s;
    let series = madd(madd(0.595_759_6, z, 0.961_589), z, 2.885_390_4);
    madd(series, s, exponent as f32) * DB_PER_OCTAVE
}

/// Gain for a level between -700 and +700 dB.
#[inline(always)]
pub(crate) fn level_gain(db: f32) -> f32 {
    /// Adding this leaves the nearest whole number in the lowest bits.
    const ROUND: f32 = 12_582_912.0;
    let octaves = db * (1.0 / DB_PER_OCTAVE);
    let shifted = octaves + ROUND;
    let f = octaves - (shifted - ROUND);
    let high = madd(0.001_338_130_3, f, 0.009_666_369);
    let series = madd(madd(high, f, 0.055_503_81), f, 0.240_223_5);
    let fraction = madd(madd(series, f, std::f32::consts::LN_2), f, 1.0);
    f32::from_bits(fraction.to_bits().wrapping_add(shifted.to_bits() << 23))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db_to_gain, gain_to_db};

    #[test]
    fn both_match_the_library_over_the_whole_range() {
        for step in -17_900..=3_700 {
            let db = step as f32 * 0.01;
            let gain = db_to_gain(db);
            assert!((level_db(gain) - gain_to_db(gain)).abs() < 1.0e-4, "{db}");
            assert!((level_gain(db) / gain - 1.0).abs() < 1.0e-5, "{db}");
        }
    }

    #[test]
    fn silence_and_unity_are_exact() {
        assert!((level_db(0.0) + 180.0).abs() < 1.0e-3);
        assert_eq!(level_db(1.0), 0.0);
        assert_eq!(level_gain(0.0), 1.0);
        assert_eq!(level_gain(-0.0), 1.0);
    }
}
