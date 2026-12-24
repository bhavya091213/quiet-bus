//! The mixer against a pretend platform.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};
use quietbus_core::platform::{DeviceId, MicPermission};
use quietbus_ui::fake::{FakeNoise, FakePlatform};
use quietbus_ui::mixer::{Condition, Mixer};

fn mixer() -> (FakePlatform, Mixer) {
    let platform = FakePlatform::default();
    let mixer = Mixer::new(Box::new(platform.clone()), Arc::new(FakeNoise::default()));
    (platform, mixer)
}

fn problem(condition: Condition) -> String {
    match condition {
        Condition::Problem(text) => text,
        other => panic!("expected a problem, got {other:?}"),
    }
}

#[test]
fn nothing_runs_until_the_user_turns_it_on() {
    let (platform, mixer) = mixer();
    assert_eq!(platform.mic_starts(), 0);
    assert!(platform.captured_apps().is_empty());
    assert_eq!(mixer.mic_condition(), Condition::Off);
    assert_eq!(mixer.apps.len(), 4);
}

#[test]
fn the_mic_plays_into_the_virtual_mic_from_the_chosen_jack() {
    let (platform, mut mixer) = mixer();
    mixer.set_mic_on(true);
    mixer.choose_mic(1);
    let route = platform.last_route().unwrap();
    assert_eq!(route.input, DeviceId("interface".into()));
    assert_eq!(route.input_channel, 1);
    assert_eq!(route.virtual_mic, DeviceId("cable-in".into()));
    assert_eq!(mixer.mic_condition(), Condition::Running);
}

#[test]
fn the_virtual_mic_is_never_offered_as_an_input() {
    let (_, mixer) = mixer();
    let labels: Vec<_> = mixer.mic_choices().iter().map(|c| &c.label).collect();
    assert_eq!(
        labels,
        [
            "Scarlett 2i2, input 1",
            "Scarlett 2i2, input 2",
            "Built-in microphone"
        ]
    );
}

#[test]
fn a_missing_virtual_mic_is_explained() {
    let (platform, mut mixer) = mixer();
    platform.remove_virtual_mic();
    mixer.tick();
    mixer.set_mic_on(true);
    assert!(problem(mixer.mic_condition()).contains("virtual mic"));
}

#[test]
fn the_mic_waits_for_permission_and_then_starts() {
    let (platform, mut mixer) = mixer();
    platform.set_permission(MicPermission::NotDetermined);
    mixer.set_mic_on(true);
    assert_eq!(mixer.mic_condition(), Condition::Starting);
    platform.set_permission(MicPermission::Granted);
    mixer.tick();
    assert_eq!(mixer.mic_condition(), Condition::Running);
}

#[test]
fn an_unplugged_mic_is_explained_and_comes_back() {
    let (platform, mut mixer) = mixer();
    mixer.set_mic_on(true);
    platform.unplug_mic();
    mixer.tick();
    assert!(problem(mixer.mic_condition()).contains("unplugged"));
    mixer.tick();
    assert_eq!(
        platform.mic_starts(),
        1,
        "retrying blindly would never stop"
    );
    platform.plug_in();
    mixer.tick();
    assert_eq!(mixer.mic_condition(), Condition::Running);
}

#[test]
fn a_new_model_restarts_the_mic_and_shows_its_delay() {
    let (platform, mut mixer) = mixer();
    mixer.set_mic_on(true);
    let before = mixer.mic_stats().unwrap().latency_ms;
    let quieter = DenoiseSettings {
        room_amount: 0.2,
        ..mixer.mic.noise
    };
    mixer.set_noise(quieter);
    assert_eq!(platform.mic_starts(), 1);
    mixer.set_noise(DenoiseSettings {
        model: NeuralModel::DeepFilterNet3,
        ..quieter
    });
    assert_eq!(platform.mic_starts(), 2);
    let added = mixer.mic_stats().unwrap().latency_ms - before;
    assert!((added - 40.0).abs() < 0.1, "{added}");
}

#[test]
fn choosing_a_model_while_off_leaves_the_mic_off() {
    let (platform, mut mixer) = mixer();
    mixer.set_noise(DenoiseSettings {
        model: NeuralModel::RnNoise,
        ..DenoiseSettings::default()
    });
    assert_eq!(platform.mic_starts(), 0);
}

#[test]
fn apps_join_leave_and_come_back_with_their_settings() {
    let (platform, mut mixer) = mixer();
    mixer.set_apps_on(true);
    assert_eq!(platform.captured_apps().len(), 4);
    mixer.apps[0].strip.set_muted(true);

    platform.set_apps(&["Zoom"]);
    assert!(mixer.tick());
    assert_eq!(platform.captured_apps(), ["app.zoom"]);
    assert!(!mixer.apps[0].is_present);

    platform.set_apps(&["Discord", "Zoom"]);
    mixer.tick();
    assert_eq!(platform.captured_apps().len(), 2);
    assert!(mixer.apps[0].is_present && mixer.apps[0].strip.is_muted());

    mixer.set_apps_on(false);
    assert!(platform.captured_apps().is_empty());
}

#[test]
fn a_missing_app_cable_is_explained() {
    let (platform, mut mixer) = mixer();
    platform.need_app_cable();
    mixer.set_apps_on(true);
    assert!(mixer
        .apps_problem()
        .unwrap()
        .contains("second virtual cable"));
}

#[test]
fn meters_follow_the_sound_and_mute() {
    let (platform, mut mixer) = mixer();
    mixer.set_mic_on(true);
    for _ in 0..50 {
        platform.step();
    }
    assert!(mixer.mic.strip.level().take() > 0.1);
    mixer.mic.strip.set_muted(true);
    for _ in 0..50 {
        platform.step();
    }
    let _ = mixer.mic.strip.level().take();
    platform.step();
    assert_eq!(mixer.mic.strip.level().take(), 0.0);
}
