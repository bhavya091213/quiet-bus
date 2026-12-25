//! Strip settings and the lock-free way they reach the audio thread.

use std::sync::atomic::{fence, AtomicU32, Ordering};

macro_rules! strip_settings {
    ($( $(#[$doc:meta])* $field:ident : $default:expr, $min:expr, $max:expr; )*) => {
        /// Everything a user can change on one channel strip.
        ///
        /// Switches are `0.0` for off and `1.0` for on, so the whole set can
        /// cross to the audio thread as plain numbers.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct StripSettings {
            $( $(#[$doc])* pub $field: f32, )*
        }

        const FIELD_COUNT: usize = [$(stringify!($field)),*].len();

        impl Default for StripSettings {
            fn default() -> Self {
                Self { $( $field: $default, )* }
            }
        }

        impl StripSettings {
            /// A copy with every value inside its legal range. NaN becomes the default.
            #[must_use]
            pub fn sanitised(self) -> Self {
                Self { $( $field: if self.$field.is_nan() {
                    $default
                } else {
                    self.$field.clamp($min, $max)
                }, )* }
            }

            fn to_array(self) -> [f32; FIELD_COUNT] {
                [$( self.$field, )*]
            }

            fn from_array(values: [f32; FIELD_COUNT]) -> Self {
                let [$( $field, )*] = values;
                Self { $( $field, )* }
            }
        }
    };
}

strip_settings! {
    /// Gain before any effect, in dB.
    input_gain_db: 0.0, -60.0, 24.0;
    /// Rumble filter switch.
    high_pass_on: 1.0, 0.0, 1.0;
    /// Rumble filter corner in Hz.
    high_pass_hz: 80.0, 20.0, 500.0;
    /// Low shelf gain in dB.
    low_gain_db: 0.0, -18.0, 18.0;
    /// Low shelf corner in Hz.
    low_hz: 150.0, 40.0, 600.0;
    /// Mid band gain in dB.
    mid_gain_db: 0.0, -18.0, 18.0;
    /// Mid band centre in Hz.
    mid_hz: 1_500.0, 200.0, 8_000.0;
    /// Mid band width; higher is narrower.
    mid_q: 1.0, 0.2, 10.0;
    /// High shelf gain in dB.
    high_gain_db: 0.0, -18.0, 18.0;
    /// High shelf corner in Hz.
    high_hz: 8_000.0, 1_500.0, 16_000.0;
    /// De-esser switch.
    deesser_on: 0.0, 0.0, 1.0;
    /// Where the sibilant band starts, in Hz.
    deesser_hz: 5_500.0, 2_000.0, 10_000.0;
    /// Sibilant level that starts reduction, in dBFS.
    deesser_threshold_db: -30.0, -60.0, 0.0;
    /// Most reduction the de-esser may apply, in dB.
    deesser_max_db: 8.0, 0.0, 24.0;
    /// Compressor switch.
    compressor_on: 0.0, 0.0, 1.0;
    /// Compressor threshold in dBFS.
    compressor_threshold_db: -20.0, -60.0, 0.0;
    /// Compressor ratio.
    compressor_ratio: 3.0, 1.0, 20.0;
    /// Compressor attack in milliseconds.
    compressor_attack_ms: 5.0, 0.1, 100.0;
    /// Compressor release in milliseconds.
    compressor_release_ms: 100.0, 5.0, 2_000.0;
    /// Compressor make-up gain in dB.
    compressor_makeup_db: 0.0, 0.0, 24.0;
    /// The mixer fader, after the compressor, in dB.
    output_gain_db: 0.0, -60.0, 24.0;
    /// Mute switch. Fades to complete silence.
    mute: 0.0, 0.0, 1.0;
    /// Pop limiter switch.
    limiter_on: 1.0, 0.0, 1.0;
    /// Highest level that may leave the strip, in dBFS.
    limiter_ceiling_db: -1.0, -30.0, 0.0;
}

/// Settings shared by the UI and one audio thread.
///
/// A sequence lock: the version is odd while an update is being written. The
/// audio thread never waits. If it meets a half-written update it keeps its
/// old settings and looks again on the next block.
#[derive(Debug)]
pub struct SharedSettings {
    values: [AtomicU32; FIELD_COUNT],
    version: AtomicU32,
}

impl SharedSettings {
    /// Starts from the given settings.
    #[must_use]
    pub fn new(settings: StripSettings) -> Self {
        let values = settings.sanitised().to_array();
        Self {
            values: values.map(|v| AtomicU32::new(v.to_bits())),
            version: AtomicU32::new(0),
        }
    }

    /// Publishes new settings. Out-of-range values are clamped.
    ///
    /// Not for the audio thread: it waits if another thread is also storing.
    pub fn store(&self, settings: StripSettings) {
        let mut version = self.version.load(Ordering::Relaxed);
        while version % 2 == 1
            || self
                .version
                .compare_exchange_weak(
                    version,
                    version.wrapping_add(1),
                    Ordering::Acquire,
                    Ordering::Relaxed,
                )
                .is_err()
        {
            std::thread::yield_now();
            version = self.version.load(Ordering::Relaxed);
        }
        // Readers that see any new value must also see the odd version.
        fence(Ordering::Release);
        for (slot, value) in self.values.iter().zip(settings.sanitised().to_array()) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        self.version
            .store(version.wrapping_add(2), Ordering::Release);
    }

    /// Reads the current settings. Not for the audio thread: it retries while
    /// an update is being written.
    #[must_use]
    pub fn load(&self) -> StripSettings {
        self.load_versioned().1
    }

    pub(crate) fn load_versioned(&self) -> (u32, StripSettings) {
        loop {
            if let Some(found) = self.try_load() {
                return found;
            }
            std::thread::yield_now();
        }
    }

    /// One attempt that never waits. `None` means an update is in progress.
    pub(crate) fn try_load(&self) -> Option<(u32, StripSettings)> {
        let version = self.version();
        let values =
            std::array::from_fn(|i| f32::from_bits(self.values[i].load(Ordering::Relaxed)));
        fence(Ordering::Acquire);
        let unchanged = self.version.load(Ordering::Relaxed) == version;
        (version.is_multiple_of(2) && unchanged)
            .then(|| (version, StripSettings::from_array(values)))
    }

    pub(crate) fn version(&self) -> u32 {
        self.version.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_already_legal() {
        assert_eq!(
            StripSettings::default(),
            StripSettings::default().sanitised()
        );
    }

    #[test]
    fn store_clamps_and_replaces_nan() {
        let shared = SharedSettings::new(StripSettings::default());
        shared.store(StripSettings {
            high_pass_hz: f32::NAN,
            limiter_ceiling_db: 40.0,
            ..StripSettings::default()
        });
        assert_eq!(shared.load().high_pass_hz, 80.0);
        assert_eq!(shared.load().limiter_ceiling_db, 0.0);
    }
}
