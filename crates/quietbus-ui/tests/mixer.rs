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
fn failed_lists_are_reported_and_tried_again() {
    let platform = FakePlatform::default();
    platform.fail_lists(true, true);
    let mut mixer = Mixer::new(Box::new(platform.clone()), Arc::new(FakeNoise::default()));
    assert!(mixer.apps_problem().unwrap().contains("apps are busy"));
    mixer.set_mic_on(true);
    assert!(problem(mixer.mic_condition()).contains("devices are busy"));

    platform.fail_lists(false, false);
    assert!(mixer.tick());
    assert_eq!(mixer.apps_problem(), None);
    assert_eq!(mixer.apps.len(), 4);
    assert_eq!(mixer.mic_condition(), Condition::Running);
    assert!(!mixer.tick(), "a complete list is not read again");
}

#[test]
fn a_failed_list_keeps_what_was_known_and_running() {
    let (platform, mut mixer) = mixer();
    mixer.set_mic_on(true);
    mixer.set_apps_on(true);
    platform.fail_lists(true, true);
    platform.plug_in();
    mixer.tick();
    assert_eq!(mixer.mic_choices().len(), 3);
    assert_eq!(mixer.mic_condition(), Condition::Running);
    assert_eq!(platform.captured_apps().len(), 4);
    assert!(mixer.apps_problem().is_some());
    assert!(!mixer.is_app_mixing_stopped());
}

#[test]
fn a_broken_app_list_does_not_make_the_mic_retry_for_ever() {
    let (platform, mut mixer) = mixer();
    mixer.set_mic_on(true);
    platform.fail_lists(false, true);
    platform.plug_in();
    mixer.tick();
    platform.unplug_mic();
    mixer.tick();
    mixer.tick();
    assert_eq!(platform.mic_starts(), 1);
    assert!(problem(mixer.mic_condition()).contains("unplugged"));
}

#[test]
fn a_rebuilt_mic_uses_the_amount_chosen_since_it_started() {
    let platform = FakePlatform::default();
    let noise = Arc::new(FakeNoise::default());
    let mut mixer = Mixer::new(Box::new(platform.clone()), noise.clone());
    mixer.set_mic_on(true);
    mixer.set_noise(DenoiseSettings {
        room_amount: 0.1,
        ..mixer.mic.noise
    });
    platform.rebuild_mic().unwrap();
    assert_eq!(platform.mic_starts(), 1);
    assert_eq!(noise.built_with().unwrap().room_amount, 0.1);
}

#[test]
fn app_sound_reports_its_own_delay_and_dropouts() {
    let (platform, mut mixer) = mixer();
    assert_eq!(mixer.app_stats(), None);
    mixer.set_apps_on(true);
    platform.drop_app_audio(2, 3);
    let stats = mixer.app_stats().unwrap();
    assert_eq!(stats.dropouts, 5);
    // The slowest strip and then the shared output.
    assert!(stats.latency_ms > 9.4, "{}", stats.latency_ms);
}

#[test]
fn an_app_is_mixed_only_after_the_user_sent_it_to_the_cable() {
    let (platform, mut mixer) = mixer();
    platform.need_app_cable();
    platform.add_app_cable("CABLE-B Input");
    mixer.tick();
    mixer.set_apps_on(true);
    assert_eq!(mixer.apps_problem(), None);
    assert!(platform.captured_apps().is_empty());
    assert_eq!(mixer.cable_needed(&mixer.apps[0]), Some("CABLE-B Input"));

    mixer.confirm_app_cable(0);
    assert_eq!(platform.captured_apps(), ["app.discord"]);
    assert_eq!(mixer.cable_needed(&mixer.apps[0]), None);
    assert!(mixer.cable_needed(&mixer.apps[1]).is_some());
}

#[test]
fn apps_captured_directly_need_no_cable() {
    let (_, mut mixer) = mixer();
    mixer.set_apps_on(true);
    assert_eq!(mixer.cable_needed(&mixer.apps[0]), None);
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
