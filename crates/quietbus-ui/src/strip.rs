//! One strip's settings, as the window edits them.

use quietbus_dsp::StripSettings;
use quietbus_mixer::StripConfig;

use crate::meter::{ruler_db, ruler_position};

/// The four effects every strip has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Rumble filter and three bands.
    Eq,
    /// Softens harsh S sounds.
    DeEsser,
    /// Evens out quiet and loud.
    Compressor,
    /// Catches sudden loud pops.
    PopLimiter,
}

impl Effect {
    /// Every effect, in the order the audio passes through them.
    pub const ALL: [Self; 4] = [Self::Eq, Self::DeEsser, Self::Compressor, Self::PopLimiter];

    /// Name on the button.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Eq => "EQ",
            Self::DeEsser => "De-esser",
            Self::Compressor => "Compressor",
            Self::PopLimiter => "Pop limiter",
        }
    }
}

/// How a value is written and how its slider moves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    Db,
    /// An amount in dB that has no direction.
    Cut,
    /// Sliders for these move in equal ratios, as hearing does.
    Hz,
    Ms,
    Ratio,
}

/// One slider in the adjust panel.
pub struct Knob {
    /// Which effect it belongs to.
    pub effect: Effect,
    /// Label to show.
    pub label: &'static str,
    unit: Unit,
    min: f32,
    max: f32,
    get: fn(&StripSettings) -> f32,
    set: fn(&mut StripSettings, f32),
}

macro_rules! knobs {
    ($( $effect:ident $label:literal $unit:ident $field:ident $min:literal $max:literal; )*) => {
        /// Every slider. Its place in this list is its number.
        pub static KNOBS: &[Knob] = &[$( Knob {
            effect: Effect::$effect,
            label: $label,
            unit: Unit::$unit,
            min: $min,
            max: $max,
            get: |s| s.$field,
            set: |s, value| s.$field = value,
        }, )*];
    };
}

knobs! {
    Eq "Low" Db low_gain_db -18.0 18.0;
    Eq "Mid" Db mid_gain_db -18.0 18.0;
    Eq "High" Db high_gain_db -18.0 18.0;
    Eq "Cut below" Hz high_pass_hz 20.0 500.0;
    Eq "Mid centre" Hz mid_hz 200.0 8_000.0;
    DeEsser "Acts above" Hz deesser_hz 2_000.0 10_000.0;
    DeEsser "Starts at" Db deesser_threshold_db -60.0 0.0;
    DeEsser "Most cut" Cut deesser_max_db 0.0 24.0;
    Compressor "Starts at" Db compressor_threshold_db -60.0 0.0;
    Compressor "Ratio" Ratio compressor_ratio 1.0 20.0;
    Compressor "Attack" Ms compressor_attack_ms 0.1 100.0;
    Compressor "Release" Ms compressor_release_ms 5.0 2_000.0;
    Compressor "Make-up" Db compressor_makeup_db 0.0 24.0;
    PopLimiter "Never louder than" Db limiter_ceiling_db -30.0 0.0;
}

impl Knob {
    fn is_logarithmic(&self) -> bool {
        !matches!(self.unit, Unit::Db | Unit::Cut)
    }

    fn position_of(&self, value: f32) -> f32 {
        let place = if self.is_logarithmic() {
            (value / self.min).ln() / (self.max / self.min).ln()
        } else {
            (value - self.min) / (self.max - self.min)
        };
        place.clamp(0.0, 1.0)
    }

    fn value_at(&self, position: f32) -> f32 {
        let place = position.clamp(0.0, 1.0);
        if self.is_logarithmic() {
            return self.min * (self.max / self.min).powf(place);
        }
        let value = self.min + place * (self.max - self.min);
        // Half-dB steps make zero easy to hit.
        (value * 2.0).round() / 2.0
    }

    /// Slider position for these settings, from 0.0 to 1.0.
    #[must_use]
    pub fn position(&self, settings: &StripSettings) -> f32 {
        self.position_of((self.get)(settings))
    }

    /// Slider position of no change, for sliders that go both ways.
    #[must_use]
    pub fn centre(&self) -> f32 {
        if self.min < 0.0 && self.max > 0.0 {
            0.5
        } else {
            0.0
        }
    }

    /// The value in words.
    #[must_use]
    pub fn text(&self, settings: &StripSettings) -> String {
        let value = (self.get)(settings);
        match self.unit {
            Unit::Db => format!("{} dB", decibels(value)),
            Unit::Cut => format!("{value:.1} dB"),
            Unit::Hz if value >= 1_000.0 => format!("{:.1} kHz", value / 1_000.0),
            Unit::Hz => format!("{value:.0} Hz"),
            Unit::Ms if value < 10.0 => format!("{value:.1} ms"),
            Unit::Ms => format!("{value:.0} ms"),
            Unit::Ratio => format!("{value:.1} to 1"),
        }
    }
}

/// A gain with an explicit sign, and no "-0.0".
#[must_use]
pub fn decibels(db: f32) -> String {
    if db.abs() < 0.05 {
        "0".into()
    } else {
        format!("{db:+.1}").replace('-', "\u{2212}")
    }
}

/// What the window's buttons and sliders do to a strip. Each returns a changed
/// copy.
pub trait Controls: Sized {
    /// Whether an effect is on.
    fn is_on(&self, effect: Effect) -> bool;
    /// Switches an effect.
    #[must_use]
    fn with(self, effect: Effect, on: bool) -> Self;
    /// Moves one slider and switches its effect on, so the change is heard.
    #[must_use]
    fn turned(self, knob: &Knob, position: f32) -> Self;
    /// Whether the strip is muted.
    fn is_muted(&self) -> bool;
    /// Mutes or unmutes.
    #[must_use]
    fn with_mute(self, muted: bool) -> Self;
    /// Fader position on the ruler.
    fn volume(&self) -> f32;
    /// Moves the fader to a place on the ruler. It catches at 0 dB.
    #[must_use]
    fn with_volume(self, position: f32) -> Self;
}

impl Controls for StripConfig {
    fn is_on(&self, effect: Effect) -> bool {
        match effect {
            Effect::Eq => self.eq_on,
            Effect::DeEsser => self.sound.deesser_on > 0.5,
            Effect::Compressor => self.sound.compressor_on > 0.5,
            Effect::PopLimiter => self.sound.limiter_on > 0.5,
        }
    }

    fn with(mut self, effect: Effect, on: bool) -> Self {
        let value = f32::from(u8::from(on));
        match effect {
            Effect::Eq => self.eq_on = on,
            Effect::DeEsser => self.sound.deesser_on = value,
            Effect::Compressor => self.sound.compressor_on = value,
            Effect::PopLimiter => self.sound.limiter_on = value,
        }
        self
    }

    fn turned(mut self, knob: &Knob, position: f32) -> Self {
        (knob.set)(&mut self.sound, knob.value_at(position));
        self.with(knob.effect, true)
    }

    fn is_muted(&self) -> bool {
        self.sound.mute > 0.5
    }

    fn with_mute(mut self, muted: bool) -> Self {
        self.sound.mute = f32::from(u8::from(muted));
        self
    }

    fn volume(&self) -> f32 {
        ruler_position(self.sound.output_gain_db)
    }

    fn with_volume(mut self, position: f32) -> Self {
        let db = ruler_db(position);
        self.sound.output_gain_db = if db.abs() < 0.4 { 0.0 } else { db };
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knob(label: &str) -> &'static Knob {
        KNOBS.iter().find(|k| k.label == label).unwrap()
    }

    #[test]
    fn every_slider_covers_a_legal_range_and_reads_back() {
        for knob in KNOBS {
            for place in [0.0, 0.25, 0.5, 1.0] {
                let strip = StripConfig::for_mic().turned(knob, place);
                assert_eq!(strip.sound, strip.sound.sanitised());
                let back = knob.position(&strip.sound);
                assert!((back - place).abs() < 0.03, "{} at {place}", knob.label);
                assert!(strip.is_on(knob.effect));
            }
        }
    }

    #[test]
    fn the_fader_catches_at_zero() {
        let strip = StripConfig::for_app().with_volume(ruler_position(0.2));
        assert_eq!(strip.sound.output_gain_db, 0.0);
    }

    #[test]
    fn values_read_like_words() {
        let settings = StripSettings::default();
        assert_eq!(knob("Low").text(&settings), "0 dB");
        assert_eq!(knob("Mid centre").text(&settings), "1.5 kHz");
        assert_eq!(knob("Ratio").text(&settings), "3.0 to 1");
        assert_eq!(decibels(-6.0), "\u{2212}6.0");
    }

    #[test]
    fn a_changed_copy_keeps_the_rest_of_the_strip() {
        let start = StripConfig::for_app();
        let turned = start.turned(knob("Low"), 1.0);
        assert!(turned.is_on(Effect::Eq) && !start.is_on(Effect::Eq));
        assert_eq!(turned.sound.low_gain_db, 18.0);
        assert_eq!(turned.with(Effect::Eq, false).sound.low_gain_db, 18.0);
        let quiet = turned.with_volume(ruler_position(-12.0)).with_mute(true);
        assert!((quiet.volume() - ruler_position(-12.0)).abs() < 0.01);
        assert!(quiet.is_muted());
        assert_eq!(
            turned.with_volume(ruler_position(0.2)).sound.output_gain_db,
            0.0
        );
    }
}
