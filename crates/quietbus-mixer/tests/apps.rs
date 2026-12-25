//! App strips against a pretend computer.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::time::{Duration, Instant};

use common::{app, app_strip, device, mixer, strip_of, Computer, Kind};
use quietbus_core::denoise::NeuralModel;
use quietbus_core::platform::{
    AppAudioMethod, AppSource, DeviceId, Direction, OutputTarget, PlatformError, StreamState,
};
use quietbus_mixer::{Condition, StripConfig};

fn captured(name: &str) -> Kind {
    Kind::App(AppSource::App(app(name).id))
}

fn condition(mixer: &quietbus_mixer::Mixer, name: &str) -> Condition {
    app_strip(mixer, name).unwrap().strip.condition
}

#[test]
fn an_app_gets_a_strip_when_it_appears_and_keeps_it_when_it_returns() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    computer.change(|w| w.apps.push(app("Game")));
    assert!(mixer.tick());
    assert!(computer.is_open(&captured("Game")));
    let number = app_strip(&mixer, "Game").unwrap().number;
    let mut louder = StripConfig::for_app();
    louder.sound.output_gain_db = 3.0;
    assert!(mixer.change_strip(&strip_of("Game"), louder));

    computer.change(|w| w.apps.retain(|a| a.name != "Game"));
    assert!(mixer.tick());
    assert!(!computer.is_open(&captured("Game")));
    assert_eq!(app_strip(&mixer, "Game"), None);
    assert!(computer.is_open(&captured("Discord")), "others play on");

    computer.change(|w| w.apps.insert(0, app("Game")));
    mixer.tick();
    let game = app_strip(&mixer, "Game").unwrap();
    assert_eq!((game.number, game.strip.config), (number, louder));
    assert_eq!(game.strip.condition, Condition::Running);
}

#[test]
fn strips_can_be_set_up_before_apps_are_mixed() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    assert!(computer.open().is_empty());
    assert_eq!(condition(&mixer, "Discord"), Condition::Off);
    let mut half = StripConfig::for_app();
    half.sound.output_gain_db = -6.0206;
    assert!(mixer.change_strip(&strip_of("Discord"), half));
    mixer.set_apps_on(true);
    let heard = computer.hear(|k| *k == captured("Discord"), 0.5);
    assert!((heard - 0.25).abs() < 0.01, "{heard}");
    assert!(mixer.level(&strip_of("Discord")) > 0.2);
    assert_eq!(mixer.level(&strip_of("Spotify")), 0.0);
    assert!(!mixer.change_strip(&strip_of("Unknown"), half));
}

#[test]
fn one_app_that_cannot_be_captured_leaves_the_others_alone() {
    let computer = Computer::new();
    let refused = (app("Spotify").id, PlatformError::PermissionDenied);
    computer.world().app_error = Some(refused);
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    assert_eq!(condition(&mixer, "Discord"), Condition::Running);
    let Condition::Problem(text) = condition(&mixer, "Spotify") else {
        panic!("Spotify should have a problem");
    };
    assert!(text.contains("capture audio"), "{text}");

    computer.world().app_error = None;
    mixer.tick_at(Instant::now() + Duration::from_secs(5));
    assert_eq!(condition(&mixer, "Spotify"), Condition::Running);
}

#[test]
fn a_refused_app_is_tried_again_when_anything_changes() {
    let changes: [fn(&Computer); 2] = [
        |computer| computer.change(|w| w.apps.retain(|a| a.name != "Discord")),
        |computer| computer.change(|w| w.devices.push(device("Headset", Direction::Output, 2))),
    ];
    for change in changes {
        let computer = Computer::new();
        let full = PlatformError::Unsupported("more than 32 apps at once".into());
        computer.world().app_error = Some((app("Spotify").id, full));
        let (mut mixer, _) = mixer(&computer);
        mixer.set_apps_on(true);
        assert!(matches!(
            condition(&mixer, "Spotify"),
            Condition::Problem(_)
        ));

        computer.world().app_error = None;
        let far_later = Instant::now() + Duration::from_secs(3_600);
        mixer.tick_at(far_later);
        assert!(!computer.is_open(&captured("Spotify")), "nothing changed");
        change(&computer);
        mixer.tick_at(far_later);
        assert_eq!(condition(&mixer, "Spotify"), Condition::Running);
    }
}

#[test]
fn a_lost_output_is_reported_once_and_reopened() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    let headset = OutputTarget::Device {
        id: DeviceId("Headset".into()),
        first_channel: None,
    };
    mixer.set_output(headset.clone());
    mixer.set_apps_on(true);
    assert!(computer.is_open(&Kind::Bus(headset.clone())));

    let gone = PlatformError::DeviceNotFound(DeviceId("Headset".into()));
    computer.world().bus_error = Some(gone.clone());
    computer.end(gone, |kind| matches!(kind, Kind::Bus(_)));
    mixer.tick();
    assert!(computer.open().is_empty(), "apps get their own sound back");
    let shown = mixer.snapshot();
    assert!(shown.apps_problem.unwrap().contains("unplugged"));
    assert_eq!(condition(&mixer, "Discord"), Condition::Off);

    computer.world().bus_error = None;
    computer.change(|w| w.devices.push(device("Headset", Direction::Output, 2)));
    mixer.tick();
    assert!(computer.is_open(&Kind::Bus(headset)));
    assert_eq!(mixer.snapshot().apps_problem, None);
    assert_eq!(condition(&mixer, "Discord"), Condition::Running);
}

#[test]
fn app_streams_stop_before_the_output_they_play_into() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    drop(mixer);
    assert_eq!(computer.world().dropped, ["app", "app", "bus"]);
}

#[test]
fn the_output_closes_when_no_app_is_left() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    computer.change(|w| w.apps.clear());
    mixer.tick();
    assert!(computer.open().is_empty());
}

#[test]
fn where_apps_need_a_cable_its_absence_is_explained() {
    let computer = Computer::new();
    computer.world().method = AppAudioMethod::ThroughVirtualCable;
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    let problem = mixer.snapshot().apps_problem.unwrap();
    assert!(problem.contains("second virtual cable"), "{problem}");
    assert!(computer.world().attempts.is_empty());

    computer.change(|w| {
        let cable = device("Virtual apps", Direction::Output, 2);
        w.devices.push(cable);
    });
    mixer.tick();
    assert!(computer.is_open(&Kind::App(AppSource::AppThroughCable {
        app: app("Discord").id,
        cable: DeviceId("Virtual apps".into()),
    })));
}

#[test]
fn one_app_can_be_cleaned_without_touching_the_rest() {
    let computer = Computer::new();
    let (mut mixer, noise) = mixer(&computer);
    mixer.set_apps_on(true);
    assert!(noise.requests.lock().unwrap().is_empty(), "off by default");
    let before = computer.world().attempts.len();

    let mut cleaned = StripConfig::for_app();
    cleaned.noise.model = NeuralModel::RnNoise;
    cleaned.noise.room_amount = 0.5;
    assert!(mixer.change_strip(&strip_of("Discord"), cleaned));
    assert_eq!(computer.world().attempts[before..], [captured("Discord")]);
    let channels: Vec<_> = noise
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.channel)
        .collect();
    assert_eq!(channels, [0, 1]);
    let heard = computer.hear(|k| *k == captured("Discord"), 0.5);
    assert!((heard - 0.25).abs() < 0.01, "{heard}");
    let stats = app_strip(&mixer, "Discord").unwrap().strip.stats.unwrap();
    assert!(stats.latency_ms > 25.0, "includes the model: {stats:?}");
}

#[test]
fn an_app_at_a_rate_no_model_knows_plays_on_uncleaned() {
    let computer = Computer::new();
    computer.world().app_rate = 44_100.0;
    let (mut mixer, _) = mixer(&computer);
    let mut cleaned = StripConfig::for_app();
    cleaned.noise.model = NeuralModel::RnNoise;
    assert!(mixer.change_strip(&strip_of("Discord"), cleaned));
    mixer.set_apps_on(true);
    let strip = app_strip(&mixer, "Discord").unwrap().strip;
    assert_eq!(strip.condition, Condition::Running);
    assert!(strip.noise_problem.unwrap().contains("48000 Hz"));
}

#[test]
fn a_silent_app_points_to_the_capture_permission() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    computer.set_state(StreamState::NoSignal, |kind| *kind == captured("Discord"));
    let Condition::Problem(text) = condition(&mixer, "Discord") else {
        panic!("Discord should have a problem");
    };
    assert!(text.to_lowercase().contains("allow"), "{text}");
}

#[test]
fn a_quiet_app_is_no_problem_once_any_app_was_heard() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    computer.hear(|kind| *kind == captured("Spotify"), 0.3);
    computer.set_state(StreamState::NoSignal, |kind| *kind == captured("Discord"));
    assert_eq!(condition(&mixer, "Discord"), Condition::Silent);
    mixer.set_apps_on(false);
    assert_eq!(condition(&mixer, "Discord"), Condition::Off);
}

#[test]
fn a_virtual_mic_that_is_the_system_output_is_named_as_the_reason() {
    let computer = Computer::new();
    computer.change(|w| {
        for d in &mut w.devices {
            d.is_default = d.id.0 == "Virtual in";
        }
    });
    let (mut mixer, _) = mixer(&computer);
    mixer.set_apps_on(true);
    let problem = mixer.snapshot().apps_problem.unwrap();
    assert!(problem.contains("is the virtual mic"), "{problem}");
    assert!(computer.open().is_empty());

    computer.change(|w| {
        for d in &mut w.devices {
            d.is_default = d.id.0 == "Speakers";
        }
    });
    mixer.tick();
    assert_eq!(mixer.snapshot().apps_problem, None);
    assert_eq!(computer.open().len(), 3, "output, Discord, Spotify");
}

#[test]
fn apps_never_play_into_the_virtual_mic() {
    let computer = Computer::new();
    let (mut mixer, _) = mixer(&computer);
    let cable = computer.world().cable.clone().expect("a cable");
    let ends = [cable.playback.id.clone(), cable.recording.id.clone()];
    let picked = ends.map(|id| OutputTarget::Device {
        id,
        first_channel: None,
    });
    mixer.set_apps_on(true);
    for output in picked.clone() {
        assert!(!mixer.set_output(output));
        assert_eq!(mixer.snapshot().output, OutputTarget::SystemDefault);
    }

    // Picked while the driver was missing, or saved by an older version.
    computer.change(|world| world.cable = None);
    mixer.tick();
    assert!(mixer.set_output(picked[0].clone()));
    computer.change(|world| world.cable = Some(cable));
    mixer.set_apps_on(false);
    mixer.tick();
    mixer.set_apps_on(true);
    assert!(!computer.is_open(&Kind::Bus(picked[0].clone())));
    let problem = mixer.snapshot().apps_problem.expect("an explanation");
    assert!(problem.contains("virtual mic"), "{problem}");
    assert!(mixer.set_output(OutputTarget::SystemDefault));
    assert_eq!(mixer.snapshot().apps_problem, None);
    assert!(mixer.snapshot().output_stats.is_some());
}
