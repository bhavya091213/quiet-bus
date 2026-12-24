//! Checks against this computer's real devices.
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use quietbus_core::mic_chain::MicChain;
use quietbus_core::platform::{
    AppId, AppSource, Direction, MicRoute, OutputTarget, Platform, ProcessorFactory, StreamState,
};
use quietbus_dsp::{ChannelStrip, SharedSettings, StripSettings};
use quietbus_macos::MacPlatform;

#[test]
fn listing_never_fails_and_never_shows_quietbus() {
    let before = MacPlatform.changes();
    let devices = MacPlatform.devices().unwrap();
    assert!(devices.iter().all(|d| d.channels > 0 && !d.id.0.is_empty()));
    let apps = MacPlatform.audio_apps().unwrap();
    let mut ids: Vec<_> = apps.iter().map(|a| &a.id.0).collect();
    ids.dedup();
    assert_eq!(ids.len(), apps.len());
    MacPlatform.virtual_mic().unwrap();
    assert!(MacPlatform.changes() >= before);
}

/// Opens the default microphone for five seconds. It plays only into the
/// virtual mic. Needs microphone permission and a virtual mic:
/// `cargo test -p quietbus-macos --release --test hardware -- --ignored --nocapture`
#[test]
#[ignore = "opens the real microphone"]
fn the_mic_path_runs_without_dropouts() {
    let cable = MacPlatform.virtual_mic().unwrap().expect("no virtual mic");
    let devices = MacPlatform.devices().unwrap();
    let input = devices
        .iter()
        .find(|d| d.direction == Direction::Input && d.is_default)
        .expect("no default input");
    let route = MicRoute {
        input: input.id.clone(),
        input_channel: 0,
        virtual_mic: cable.playback.id,
    };
    let settings = Arc::new(SharedSettings::new(StripSettings::default()));
    let stream = MacPlatform
        .start_mic(
            route,
            Box::new(move |format| {
                let chain = MicChain::new(format.sample_rate, Arc::clone(&settings), None);
                Ok(Box::new(chain.unwrap()))
            }),
        )
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let settled = stream.stats();
    std::thread::sleep(Duration::from_secs(4));
    let stats = stream.stats();
    println!("{}: {stats:?}", input.name);
    assert_eq!(stream.state(), StreamState::Running);
    assert_eq!(stats.dropouts, settled.dropouts);
    assert!(stats.latency_ms < 10.0);
}

/// Captures one app for five seconds, mutes it and plays the limited copy.
/// Start sound in the app first. Needs permission to record system audio:
/// `QUIETBUS_TEST_APP=com.apple.Music cargo test -p quietbus-macos --release --test hardware -- --ignored --nocapture an_app`
#[test]
#[ignore = "captures a real app and plays sound"]
fn an_app_runs_through_the_mix() {
    let app = std::env::var("QUIETBUS_TEST_APP").expect("QUIETBUS_TEST_APP is not set");
    let strip = || -> ProcessorFactory {
        let settings = Arc::new(SharedSettings::new(StripSettings::default()));
        Box::new(move |format| {
            let strip = ChannelStrip::new(format.sample_rate, 2, Arc::clone(&settings));
            Ok(Box::new(strip.unwrap()))
        })
    };
    let mut bus = MacPlatform
        .open_app_bus(OutputTarget::SystemDefault, strip())
        .unwrap();
    let stream = bus.add_app(AppSource::App(AppId(app)), strip()).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let settled = (stream.stats().dropouts, bus.stats().dropouts);
    // The private capture device must not be offered as a microphone.
    let devices = MacPlatform.devices().unwrap();
    assert!(devices.iter().all(|d| !d.id.0.starts_with("QuietbusTap-")));
    std::thread::sleep(Duration::from_secs(4));
    let (strip_stats, bus_stats) = (stream.stats(), bus.stats());
    println!("strip: {:?} {strip_stats:?}", stream.state());
    println!("output only: {:?} {bus_stats:?}", bus.state());
    assert_eq!(stream.state(), StreamState::Running);
    assert_eq!(bus.state(), StreamState::Running);
    assert_eq!((strip_stats.dropouts, bus_stats.dropouts), settled);
}
