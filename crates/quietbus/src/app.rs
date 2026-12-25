//! Limits one app from the command line.

use std::sync::Arc;

use quietbus_core::platform::{
    ActiveStream, AppAudioMethod, AppBus, AppSource, AudioApp, OutputTarget, Platform,
    PlatformError, ProcessorFactory, StreamState, StreamStats,
};
use quietbus_core::processor::BlockProcessor;
use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};

use crate::mic::{on_ctrl_c, report_until_stopped};

const SILENCE: &str = "if the app is making sound, allow audio recording for \
this program (or your terminal) in System Settings > Privacy & Security > \
Screen & System Audio Recording. Until then you hear the original";

/// An app together with the output it plays on, so clicks from either show up.
/// The strip comes first because it must stop first.
struct AppInMix {
    strip: Box<dyn ActiveStream>,
    bus: Box<dyn AppBus>,
}

impl ActiveStream for AppInMix {
    fn stats(&self) -> StreamStats {
        let strip = self.strip.stats();
        let bus = self.bus.stats();
        StreamStats {
            dropouts: strip.dropouts + bus.dropouts,
            latency_ms: strip.latency_ms + bus.latency_ms,
        }
    }

    fn state(&self) -> StreamState {
        self.strip.state()
    }
}

/// Runs until Ctrl-C or until the stream ends on its own.
pub fn run(platform: &impl Platform, wanted: &str) -> Result<(), String> {
    let text = |error: PlatformError| error.to_string();
    if platform.app_audio_method() != AppAudioMethod::CaptureAndMute {
        return Err("this system cannot capture an app directly".into());
    }
    let apps = platform.audio_apps().map_err(text)?;
    let app = find(&apps, wanted)
        .ok_or_else(|| format!("no running app '{wanted}' has audio; run quietbus to list them"))?;
    let stopped = on_ctrl_c()?;
    let mut bus = platform
        .open_app_bus(OutputTarget::SystemDefault, limiter())
        .map_err(text)?;
    let strip = bus
        .add_app(AppSource::App(app.id.clone()), limiter())
        .map_err(text)?;
    println!("limiting {}. Press Ctrl-C to stop.", app.name);
    report_until_stopped(&AppInMix { strip, bus }, &stopped, SILENCE)
}

/// An exact id wins over a name.
fn find<'a>(apps: &'a [AudioApp], wanted: &str) -> Option<&'a AudioApp> {
    apps.iter().find(|app| app.id.0 == wanted).or_else(|| {
        apps.iter()
            .find(|app| app.name.to_lowercase() == wanted.to_lowercase())
    })
}

/// The pop limiter with every other effect off.
fn limiter() -> ProcessorFactory {
    // The rumble filter is the only other effect that starts switched on.
    let settings = Arc::new(SharedSettings::new(StripSettings {
        high_pass_on: 0.0,
        ..StripSettings::default()
    }));
    Box::new(move |format| {
        let channels = usize::from(format.channels);
        ChannelStrip::new(format.sample_rate, channels, Arc::clone(&settings))
            .map(|strip| Box::new(strip) as Box<dyn BlockProcessor>)
            .map_err(|error| PlatformError::Unsupported(error.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(StreamStats);

    impl ActiveStream for Fake {
        fn stats(&self) -> StreamStats {
            self.0
        }
        fn state(&self) -> StreamState {
            StreamState::Running
        }
    }

    impl AppBus for Fake {
        fn add_app(
            &mut self,
            _: AppSource,
            _: ProcessorFactory,
        ) -> Result<Box<dyn ActiveStream>, PlatformError> {
            Err(PlatformError::NotImplemented("adding apps"))
        }
    }

    #[test]
    fn dropouts_and_delay_of_the_output_are_reported_too() {
        let fake = |dropouts, latency_ms| {
            Box::new(Fake(StreamStats {
                dropouts,
                latency_ms,
            }))
        };
        let both = AppInMix {
            strip: fake(2, 8.0),
            bus: fake(3, 5.0),
        };
        let wanted = StreamStats {
            dropouts: 5,
            // The strip's delay leaves out the output.
            latency_ms: 13.0,
        };
        assert_eq!(both.stats(), wanted);
    }
}
