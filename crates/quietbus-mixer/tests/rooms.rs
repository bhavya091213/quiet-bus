//! Which room sample goes with which sound.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use common::{app_strip, mixer, new_folder, saving_mixer, strip_of, Computer, FakeNoise};
use quietbus_core::denoise::NeuralModel;
use quietbus_mixer::{Mixer, Room, RoomProfile, StripConfig, StripId};

fn choose(mixer: &mut Mixer, label: &str) {
    let inputs = mixer.snapshot().mic.inputs;
    let input = inputs.into_iter().find(|i| i.label == label);
    mixer.choose_mic(Some(input.unwrap()));
}

fn finish(noise: &FakeNoise, profile: &RoomProfile) {
    *noise.learned.lock().unwrap() = Some(Ok(profile.clone()));
}

fn learn(mixer: &mut Mixer, noise: &FakeNoise, profile: &RoomProfile) {
    assert_eq!(mixer.sample_room(), Ok(()));
    finish(noise, profile);
    mixer.tick();
    assert_eq!(mixer.snapshot().mic.room, Room::Ready);
}

#[test]
fn each_input_has_its_own_room() {
    let folder = new_folder();
    let computer = Computer::new();
    let (loud, quiet) = (serde_json::json!("loud"), serde_json::json!("quiet"));
    {
        let (mut mixer, noise) = saving_mixer(&computer, &folder);
        mixer.set_mic_on(true);
        learn(&mut mixer, &noise, &loud);

        choose(&mut mixer, "Interface, input 1");
        assert_eq!(mixer.snapshot().mic.room, Room::Missing);
        assert_eq!(noise.last_request().room_profile, None);
        learn(&mut mixer, &noise, &quiet);

        choose(&mut mixer, "Interface, input 2");
        assert_eq!(mixer.snapshot().mic.room, Room::Missing);
        assert_eq!(noise.last_request().room_profile, None);
    }

    let (mut mixer, noise) = saving_mixer(&computer, &folder);
    assert_eq!(mixer.snapshot().mic.room, Room::Missing);
    choose(&mut mixer, "Interface, input 1");
    assert_eq!(noise.last_request().room_profile, Some(quiet));
    choose(&mut mixer, "Built-in");
    assert_eq!(noise.last_request().room_profile, Some(loud));
    assert_eq!(mixer.snapshot().mic.room, Room::Ready);
}

#[test]
fn a_new_sample_replaces_the_old_one() {
    let (mut mixer, noise) = mixer(&Computer::new());
    mixer.set_mic_on(true);
    learn(&mut mixer, &noise, &serde_json::json!("old"));
    learn(&mut mixer, &noise, &serde_json::json!("new"));
    mixer.set_mic_on(false);
    mixer.set_mic_on(true);
    let used = noise.last_request().room_profile;
    assert_eq!(used, Some(serde_json::json!("new")));
}

#[test]
fn a_sample_cut_short_by_another_mic_is_dropped_and_explained() {
    let (mut mixer, noise) = mixer(&Computer::new());
    mixer.set_mic_on(true);
    assert_eq!(mixer.sample_room(), Ok(()));
    choose(&mut mixer, "Interface, input 1");
    let mic = mixer.snapshot().mic;
    assert_eq!(mic.room, Room::Missing, "not listening to this one");
    assert!(mic.room_problem.unwrap().contains("Sample the room again"));

    finish(&noise, &serde_json::json!("a bit of both"));
    mixer.tick();
    assert_eq!(mixer.snapshot().mic.room, Room::Missing);
    choose(&mut mixer, "Built-in");
    let mic = mixer.snapshot().mic;
    assert_eq!((mic.room, mic.room_problem), (Room::Missing, None));
}

#[test]
fn a_sample_finished_just_before_a_switch_belongs_to_the_old_mic() {
    let (mut mixer, noise) = mixer(&Computer::new());
    mixer.set_mic_on(true);
    assert_eq!(mixer.sample_room(), Ok(()));
    finish(&noise, &serde_json::json!("loud"));
    choose(&mut mixer, "Interface, input 1");
    let mic = mixer.snapshot().mic;
    assert_eq!((mic.room, mic.room_problem), (Room::Missing, None));
    choose(&mut mixer, "Built-in");
    assert_eq!(mixer.snapshot().mic.room, Room::Ready);
}

#[test]
fn an_app_never_gets_the_room_of_the_mic() {
    let (mut mixer, noise) = mixer(&Computer::new());
    mixer.set_mic_on(true);
    learn(&mut mixer, &noise, &serde_json::json!("fan"));
    mixer.set_apps_on(true);
    let before = noise.requests.lock().unwrap().len();

    let mut cleaned = StripConfig::for_app();
    cleaned.noise.room_profile = true;
    assert!(mixer.change_strip(&strip_of("Discord"), cleaned));
    let config = app_strip(&mixer, "Discord").unwrap().strip.config;
    assert!(!config.noise.room_profile, "the window sees it stay off");
    assert_eq!(noise.requests.lock().unwrap().len(), before);

    cleaned.noise.model = NeuralModel::RnNoise;
    assert!(mixer.change_strip(&strip_of("Discord"), cleaned));
    let request = noise.last_request();
    assert_eq!(request.strip, strip_of("Discord"));
    assert_eq!(request.room_profile, None);
    assert!(!request.settings.room_profile);
    assert!(
        mixer
            .strip_config(&StripId::Mic)
            .unwrap()
            .noise
            .room_profile
    );
}
