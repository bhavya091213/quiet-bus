//! The mic strip against a pretend computer.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::time::{Duration, Instant};

use common::{device, mic_problem, mixer, Computer, Kind};
use quietbus_core::denoise::{ComputeTarget, DenoiseSettings, NeuralModel};
use quietbus_core::platform::{Direction, MicPermission, PlatformError, StreamState};
use quietbus_mixer::{Condition, Mixer, Preset, Room, StripConfig, StripId};

fn is_mic(kind: &Kind) -> bool {
    matches!(kind, Kind::Mic(_))
}

fn choose(mixer: &mut Mixer, label: &str) {
    let inputs = mixer.snapshot().mic.inputs;
    let input = inputs.into_iter().find(|i| i.label == label);
    mixer.choose_mic(Some(input.unwrap()));
}

fn set_noise(mixer: &mut Mixer, change: impl FnOnce(&mut DenoiseSettings)) {
    let mut config = mixer.strip_config(&StripId::Mic).unwrap();
    change(&mut config.noise);
    assert!(mixer.change_strip(&StripId::Mic, config));
}

#[test]
fn a_first_run_opens_nothing_and_asks_nothing() {
    let computer = Computer::new();
    computer.world().permission = MicPermission::NotDetermined;
    let (mixer, _) = mixer(&computer);
    assert!(computer.open().is_empty());
    assert_eq!(computer.world().times_asked, 0);
    assert_eq!(mixer.snapshot().mic.strip.condition, Condition::Off);
}

#[test]
fn the_virtual_mic_is_never_offered_as_an_input() {
    let (mixer, _) = mixer(&Computer::new());
    let mic = mixer.snapshot().mic;
    let labels: Vec<_> = mic.inputs.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(
        labels,
        ["Built-in", "Interface, input 1", "Interface, input 2"]
    );
    assert_eq!(mic.virtual_mic.as_deref(), Some("Virtual out"));
}

#[test]
fn an_unplugged_mic_is_waited_for_and_never_swapped() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    choose(&mut mixer, "Interface, input 2");
    mixer.set_mic_on(true);
    let route = computer.mic_route().unwrap();
    assert_eq!(
        (route.input.0.as_str(), route.input_channel),
        ("Interface", 1)
    );

    computer.unplug("Interface");
    mixer.tick();
    assert_eq!(computer.mic_route(), None);
    assert!(mic_problem(&mixer).starts_with("Interface, input 2 is not connected."));
    let far_later = Instant::now() + Duration::from_secs(3_600);
    mixer.tick_at(far_later);
    assert_eq!(computer.mic_route(), None);

    computer.change(|w| w.devices.push(device("Interface", Direction::Input, 2)));
    mixer.tick();
    assert_eq!(computer.mic_route(), Some(route));
    assert_eq!(mixer.snapshot().mic.strip.condition, Condition::Running);
}

#[test]
fn without_a_choice_the_mic_follows_the_system_default() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    assert_eq!(computer.mic_route().unwrap().input.0, "Built-in");
    computer.set_default_input("Interface");
    mixer.tick();
    assert_eq!(computer.mic_route().unwrap().input.0, "Interface");
    assert!(mixer.snapshot().mic.follows_default);
}

#[test]
fn making_the_virtual_mic_the_default_does_not_swap_the_real_one() {
    let computer = Computer::new();
    computer.set_default_input("Interface");
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    let route = computer.mic_route();
    assert_eq!(route.as_ref().unwrap().input.0, "Interface");

    computer.set_default_input("Virtual out");
    mixer.tick();
    assert_eq!(computer.mic_route(), route);
    assert_eq!(computer.mic_attempts(), 1, "the stream was not touched");
    let mic = mixer.snapshot().mic;
    assert!(mic.follows_default);
    assert_eq!(mic.input.unwrap().label, "Interface, input 1");

    computer.unplug("Interface");
    mixer.tick();
    assert_eq!(computer.mic_route(), None, "no other mic takes its place");
    assert!(mic_problem(&mixer).starts_with("Interface, input 1 is not connected."));
    computer.change(|w| w.devices.push(device("Interface", Direction::Input, 2)));
    mixer.tick();
    assert_eq!(computer.mic_route(), route);

    computer.set_default_input("Built-in");
    mixer.tick();
    assert_eq!(computer.mic_route().unwrap().input.0, "Built-in");
}

#[test]
fn without_any_known_default_a_real_mic_is_used() {
    let computer = Computer::new();
    computer.set_default_input("Virtual out");
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    assert_eq!(computer.mic_route().unwrap().input.0, "Built-in");

    computer.change(|w| w.devices.insert(0, device("Webcam", Direction::Input, 1)));
    mixer.tick();
    assert_eq!(computer.mic_route().unwrap().input.0, "Built-in");
}

#[test]
fn a_refused_mic_starts_by_itself_once_allowed() {
    let computer = Computer::new();
    computer.world().permission = MicPermission::Denied;
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    mixer.tick();
    assert!(mic_problem(&mixer).contains("system settings"));
    assert_eq!(computer.mic_attempts(), 0);

    computer.world().permission = MicPermission::Granted;
    mixer.tick();
    assert_eq!(mixer.snapshot().mic.strip.condition, Condition::Running);
}

#[test]
fn permission_is_not_asked_for_without_a_virtual_mic() {
    let computer = Computer::new();
    let cable = computer.world().cable.clone();
    computer.change(|w| {
        w.permission = MicPermission::NotDetermined;
        w.cable = None;
    });
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    mixer.tick();
    assert!(mic_problem(&mixer).contains("The Quietbus mic is not installed. Install"));
    assert_eq!(computer.world().times_asked, 0);

    computer.change(|w| w.cable = cable);
    mixer.tick();
    assert_eq!(computer.world().times_asked, 1);
}

#[test]
fn permission_is_asked_once_and_waited_for() {
    let computer = Computer::new();
    computer.world().permission = MicPermission::NotDetermined;
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    mixer.tick();
    mixer.tick();
    assert_eq!(computer.world().times_asked, 1);
    assert_eq!(mixer.snapshot().mic.strip.condition, Condition::Starting);
    computer.world().permission = MicPermission::Granted;
    mixer.tick();
    assert!(computer.mic_route().is_some());
}

#[test]
fn a_failed_start_is_retried_less_and_less_often() {
    let computer = Computer::new();
    computer.world().mic_error = Some(PlatformError::Os("device is busy".into()));
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    assert_eq!(
        mic_problem(&mixer),
        "The system reported an audio error: device is busy."
    );
    let start = Instant::now();
    for second in 1..=60 {
        mixer.tick_at(start + Duration::from_secs(second));
    }
    let attempts = computer.mic_attempts();
    assert!((4..=8).contains(&attempts), "{attempts}");

    computer.world().mic_error = None;
    mixer.tick_at(start + Duration::from_secs(200));
    assert_eq!(mixer.snapshot().mic.strip.condition, Condition::Running);
}

#[test]
fn a_start_that_can_never_work_waits_for_a_change() {
    let computer = Computer::new();
    computer.change(|w| w.cable = None);
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    assert!(mic_problem(&mixer).starts_with("The Quietbus mic is not installed."));
    assert_eq!(computer.mic_attempts(), 0);
}

#[test]
fn a_failed_device_listing_is_tried_again() {
    let computer = Computer::new();
    computer.world().listing_error = Some(PlatformError::Os("no answer".into()));
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    assert!(mic_problem(&mixer).contains("no answer"));
    computer.world().listing_error = None;
    assert!(mixer.tick(), "the lists changed");
    assert_eq!(mixer.snapshot().mic.strip.condition, Condition::Running);
}

#[test]
fn only_a_new_model_or_compute_target_restarts_the_mic() {
    let computer = Computer::new();
    let (mut mixer, noise) = mixer(&computer);
    mixer.set_mic_on(true);
    let mut config = mixer.strip_config(&StripId::Mic).unwrap();
    config.sound.output_gain_db = -6.0;
    assert!(mixer.change_strip(&StripId::Mic, config));
    set_noise(&mut mixer, |n| n.room_amount = 0.2);
    assert_eq!(computer.mic_attempts(), 1);

    set_noise(&mut mixer, |n| n.model = NeuralModel::RnNoise);
    assert_eq!(computer.mic_attempts(), 2);
    set_noise(&mut mixer, |n| n.compute = ComputeTarget::Accelerator);
    assert_eq!(computer.mic_attempts(), 3);
    assert_eq!(
        noise.last_request().settings.compute,
        ComputeTarget::Accelerator
    );
    assert_eq!(computer.open().len(), 1, "the old stream is gone");
}

#[test]
fn faders_and_amounts_reach_running_audio() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    let quiet = StripConfig {
        eq_on: false,
        ..StripConfig::for_mic()
    };
    assert!(mixer.change_strip(&StripId::Mic, quiet));
    set_noise(&mut mixer, |n| n.room_amount = 0.0);
    mixer.set_mic_on(true);
    assert!((computer.hear(is_mic, 0.5) - 0.5).abs() < 0.01);
    assert!((mixer.level(&StripId::Mic) - 0.5).abs() < 0.05);

    set_noise(&mut mixer, |n| n.room_amount = 0.5);
    assert!((computer.hear(is_mic, 0.5) - 0.25).abs() < 0.01);
    let mut config = mixer.strip_config(&StripId::Mic).unwrap();
    config.sound.mute = 1.0;
    assert!(mixer.change_strip(&StripId::Mic, config));
    assert!(computer.hear(is_mic, 0.5).abs() < 0.001);
}

#[test]
fn a_model_that_cannot_start_leaves_the_voice_on_and_says_so() {
    let computer = Computer::new();
    let (mut mixer, noise) = mixer(&computer);
    *noise.broken.lock().unwrap() = Some("The model file is missing.".into());
    mixer.set_mic_on(true);
    let strip = mixer.snapshot().mic.strip;
    assert_eq!(strip.condition, Condition::Running);
    assert_eq!(
        strip.noise_problem.as_deref(),
        Some("The model file is missing.")
    );
}

#[test]
fn a_model_that_fails_after_the_stream_opened_is_reported_too() {
    let computer = Computer::new();
    let (mut mixer, noise) = mixer(&computer);
    *noise.late_problem.lock().unwrap() = Some("The model did not load.".into());
    assert_eq!(mixer.snapshot().mic.strip.noise_problem, None, "it is off");
    mixer.set_mic_on(true);
    let strip = mixer.snapshot().mic.strip;
    assert_eq!(strip.condition, Condition::Running);
    assert_eq!(
        strip.noise_problem.as_deref(),
        Some("The model did not load.")
    );
}

#[test]
fn a_silent_mic_and_live_numbers_are_reported() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    set_noise(&mut mixer, |n| n.model = NeuralModel::RnNoise);
    let strip = mixer.snapshot().mic.strip;
    let stats = strip.stats.unwrap();
    assert_eq!(stats.dropouts, 2);
    assert!(stats.latency_ms > 25.0, "includes the model: {stats:?}");
    assert_eq!(strip.noise_delay_frames, Some(960));
    computer.set_state(StreamState::NoSignal, is_mic);
    assert!(mic_problem(&mixer).starts_with("No sound arrives"));
    mixer.set_mic_on(false);
    assert_eq!(mixer.snapshot().mic.strip.stats, None);
}

#[test]
fn presets_pick_what_the_decisions_say() {
    let (mut mixer, _) = mixer(&Computer::new());
    let model = |mixer: &Mixer| mixer.strip_config(&StripId::Mic).unwrap().noise.model;
    assert_eq!(mixer.snapshot().mic.preset, Some(Preset::Gaming));
    assert!(mixer.apply_preset(Preset::Meeting));
    assert_eq!(model(&mixer), NeuralModel::DeepFilterNet3);
    // The strongest model in this pretend build is the one Meeting uses.
    assert!(mixer.apply_preset(Preset::Maximum));
    assert_eq!(model(&mixer), NeuralModel::DeepFilterNet3);
    set_noise(&mut mixer, |n| n.room_profile = false);
    assert_eq!(mixer.snapshot().mic.preset, None);
}

#[test]
fn a_learned_room_is_kept_for_the_next_stream() {
    let computer = Computer::new();
    let (mut mixer, noise) = mixer(&computer);
    assert!(mixer.sample_room().is_err(), "the mic is off");
    mixer.set_mic_on(true);
    assert_eq!(mixer.sample_room(), Ok(()));
    assert_eq!(mixer.snapshot().mic.room, Room::Listening(0.25));

    let profile = serde_json::json!({ "hum": 50 });
    *noise.learned.lock().unwrap() = Some(Ok(profile.clone()));
    mixer.tick();
    assert_eq!(mixer.snapshot().mic.room, Room::Ready);
    assert_eq!(computer.mic_attempts(), 1, "learning needs no restart");
    set_noise(&mut mixer, |n| n.model = NeuralModel::RnNoise);
    assert_eq!(noise.last_request().room_profile, Some(profile));

    assert_eq!(mixer.sample_room(), Ok(()));
    *noise.learned.lock().unwrap() = Some(Err("Someone was talking.".into()));
    mixer.tick();
    let mic = mixer.snapshot().mic;
    assert_eq!(mic.room, Room::Ready, "the old sample still works");
    assert_eq!(mic.room_problem.as_deref(), Some("Someone was talking."));
}

#[test]
fn a_mute_before_the_first_block_lets_nothing_out() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_mic_on(true);
    let mut muted = StripConfig::for_mic();
    muted.sound.mute = 1.0;
    assert!(mixer.change_strip(&StripId::Mic, muted));
    let mut audio = [0.5; 960];
    computer.process(|kind| matches!(kind, Kind::Mic(_)), &mut audio);
    assert!(audio.iter().all(|s| *s == 0.0));
}
