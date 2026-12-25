//! Settings that outlive the mixer, and files that do not.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{app_strip, new_folder, saving_mixer, strip_of, Computer, Kind};
use quietbus_core::denoise::{ComputeTarget, NeuralModel};
use quietbus_core::platform::{DeviceId, OutputTarget};
use quietbus_mixer::{Condition, Config, Mixer, Room, Store, StripConfig, StripId};

#[test]
fn a_restart_restores_everything_and_starts_what_was_on() {
    let folder = new_folder();
    let computer = Computer::new();
    let mut mic = StripConfig::for_mic();
    mic.sound.input_gain_db = 4.3;
    mic.noise.model = NeuralModel::DeepFilterNet3;
    mic.noise.compute = ComputeTarget::Cpu;
    let mut discord = StripConfig::for_app();
    discord.eq_on = true;
    discord.sound.mid_gain_db = -2.5;
    let output = OutputTarget::Device {
        id: DeviceId("Speakers".into()),
        first_channel: Some(2),
    };
    let profile = serde_json::json!({ "hum": 50.5 });
    {
        let (mut mixer, noise) = saving_mixer(&computer, &folder);
        assert!(mixer.change_strip(&StripId::Mic, mic));
        assert!(mixer.change_strip(&strip_of("Discord"), discord));
        let second_input = mixer.snapshot().mic.inputs[2].clone();
        mixer.choose_mic(Some(second_input));
        mixer.set_output(output.clone());
        mixer.set_mic_on(true);
        mixer.set_apps_on(true);
        assert_eq!(mixer.sample_room(), Ok(()));
        *noise.learned.lock().unwrap() = Some(Ok(profile.clone()));
        mixer.tick();
    }
    assert!(computer.open().is_empty());

    let (mixer, noise) = saving_mixer(&computer, &folder);
    let shown = mixer.snapshot();
    assert_eq!(shown.settings_problem, None);
    assert_eq!(shown.mic.strip.config, mic);
    assert_eq!(shown.mic.strip.condition, Condition::Running);
    assert_eq!(shown.mic.input.unwrap().label, "Interface, input 2");
    assert_eq!(shown.mic.room, Room::Ready);
    assert_eq!(noise.last_request().room_profile, Some(profile));
    assert_eq!(shown.output, output);
    let app = app_strip(&mixer, "Discord").unwrap();
    assert_eq!(app.strip.config, discord);
    assert_eq!(app.strip.condition, Condition::Running);
    assert_eq!(
        app_strip(&mixer, "Spotify").unwrap().strip.config,
        StripConfig::for_app()
    );
}

#[test]
fn the_last_real_default_mic_survives_a_restart() {
    let folder = new_folder();
    let computer = Computer::new();
    {
        let (mut mixer, _) = saving_mixer(&computer, &folder);
        mixer.set_mic_on(true);
        computer.set_default_input("Interface");
        mixer.tick();
    }
    computer.set_default_input("Virtual out");
    let (_mixer, _) = saving_mixer(&computer, &folder);
    assert_eq!(computer.mic_route().unwrap().input.0, "Interface");
}

#[test]
fn a_damaged_file_is_kept_aside_and_the_mixer_starts_fresh() {
    let folder = new_folder();
    let file = folder.join("settings.json");
    let copies = [
        ("settings.damaged.json", ""),
        (
            "settings.damaged-2.json",
            "{ \"version\": 1, \"settings\": { \"mic_on\"",
        ),
        ("settings.damaged-3.json", "[]"),
    ];
    for (name, damaged) in copies {
        fs::write(&file, damaged).unwrap();
        let (mut mixer, _) = saving_mixer(&Computer::new(), &folder);
        let problem = mixer.snapshot().settings_problem.unwrap();
        assert!(problem.contains("damaged"), "{problem}");
        assert!(problem.contains(name), "{problem}");
        mixer.dismiss_settings_problem();
        assert_eq!(mixer.snapshot().settings_problem, None);

        mixer.set_mic_on(true);
        drop(mixer);
        assert!(Store::in_folder(&folder).load().config.mic_on);
    }
    for (name, damaged) in copies {
        assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), damaged);
    }
}

/// Does `act` with a running mic whose driver then hangs while stopping. Returns
/// what the next start would load.
fn saved_despite_a_hanging_stop(act: impl FnOnce(Mixer) + Send + 'static) -> (Config, Computer) {
    let folder = new_folder();
    let computer = Computer::new();
    let (inside, place) = (computer.clone(), folder.clone());
    std::thread::spawn(move || {
        let (mut mixer, _) = saving_mixer(&inside, &place);
        mixer.set_mic_on(true);
        mixer.set_apps_on(true);
        mixer.tick();
        inside.world().mic_never_stops = true;
        act(mixer);
    });
    let start = Instant::now();
    while !computer.world().is_stuck {
        assert!(start.elapsed() < Duration::from_secs(10), "nothing hangs");
        std::thread::sleep(Duration::from_millis(1));
    }
    (Store::in_folder(&folder).load().config, computer)
}

fn muted_mic() -> StripConfig {
    let mut config = StripConfig::for_mic();
    config.sound.mute = 1.0;
    config
}

#[test]
fn a_driver_that_hangs_cannot_undo_mic_off_or_mute() {
    let (config, _) = saved_despite_a_hanging_stop(|mut mixer| mixer.set_mic_on(false));
    assert!(!config.mic_on);

    let (config, _) = saved_despite_a_hanging_stop(|mut mixer| {
        assert!(mixer.change_strip(&StripId::Mic, muted_mic()));
        mixer.set_mic_on(true);
    });
    assert_eq!(config.mic.sound.mute, 1.0);

    // A new model needs a new stream, so the old one has to stop.
    let (config, _) = saved_despite_a_hanging_stop(|mut mixer| {
        let mut config = muted_mic();
        config.noise.model = NeuralModel::DeepFilterNet3;
        mixer.change_strip(&StripId::Mic, config);
    });
    assert_eq!(config.mic.sound.mute, 1.0);
    assert_eq!(config.mic.noise.model, NeuralModel::DeepFilterNet3);
}

#[test]
fn quitting_saves_and_silences_the_mic_before_a_driver_can_hang() {
    let (config, computer) = saved_despite_a_hanging_stop(|mut mixer| {
        let mut config = StripConfig::for_mic();
        config.sound.input_gain_db = 4.0;
        mixer.change_strip(&StripId::Mic, config);
        drop(mixer);
    });
    assert_eq!(config.mic.sound.input_gain_db, 4.0);
    assert!(
        config.mic_on && config.apps_on,
        "quitting is not turning off"
    );
    let is_mic = |kind: &Kind| matches!(kind, Kind::Mic(_));
    assert_eq!(computer.hear(is_mic, 0.3), 0.0);
}

#[test]
fn turning_all_on_waits_for_the_first_tick() {
    let computer = Computer::new();
    let noise = std::sync::Arc::new(quietbus_mixer::NoNoiseRemoval);
    let mut mixer = Mixer::new(Box::new(computer.clone()), noise, None);
    mixer.turn_all_on_at_first_tick();
    let shown = mixer.snapshot();
    assert!(shown.mic.is_on && shown.apps_on);
    assert!(computer.open().is_empty());
    mixer.tick();
    assert_eq!(computer.open().len(), 4);
}

#[test]
fn nothing_opens_before_the_first_tick() {
    let folder = new_folder();
    let computer = Computer::new();
    saving_mixer(&computer, &folder).0.set_mic_on(true);
    let store = Some(Store::in_folder(&folder));
    let noise = std::sync::Arc::new(quietbus_mixer::NoNoiseRemoval);
    let mut mixer = quietbus_mixer::Mixer::new(Box::new(computer.clone()), noise, store);
    let mic = mixer.snapshot().mic;
    assert!(mic.is_on && !mic.inputs.is_empty());
    assert!(computer.open().is_empty());
    mixer.tick();
    assert_eq!(computer.open().len(), 1);
}

#[test]
fn a_file_from_a_newer_version_is_not_overwritten() {
    let folder = new_folder();
    let newer = r#"{ "version": 2, "settings": "in a new form" }"#;
    fs::write(folder.join("settings.json"), newer).unwrap();
    let loaded = Store::in_folder(&folder).load();
    assert_eq!(loaded.config, Config::default());
    assert!(loaded.problem.unwrap().contains("newer"));
    let kept = fs::read_to_string(folder.join("settings.newer.json"));
    assert_eq!(kept.unwrap(), newer);
}

#[test]
fn a_file_that_cannot_be_read_is_never_replaced() {
    let folder = new_folder();
    // A folder in its place: it exists, but reading it as a file fails.
    fs::create_dir(folder.join("settings.json")).unwrap();
    let (mut mixer, _) = saving_mixer(&Computer::new(), &folder);
    let problem = mixer.snapshot().settings_problem.unwrap();
    assert!(problem.contains("will not be saved"), "{problem}");
    mixer.set_mic_on(true);
    drop(mixer);
    assert!(folder.join("settings.json").is_dir());
}

#[test]
fn a_failed_save_is_reported_and_tried_again() {
    let folder = new_folder().join("inner");
    let (mut mixer, _) = saving_mixer(&Computer::new(), &folder);
    // The first run already saved which mic is the default.
    fs::rename(&folder, folder.with_extension("first")).unwrap();
    fs::write(&folder, "a file where the folder should be").unwrap();
    mixer.set_mic_on(true);
    mixer.tick();
    let problem = mixer.snapshot().settings_problem.unwrap();
    assert!(problem.contains("could not be saved"), "{problem}");

    fs::rename(&folder, folder.with_extension("moved")).unwrap();
    mixer.tick();
    assert_eq!(mixer.snapshot().settings_problem, None);
    assert!(Store::in_folder(&folder).load().config.mic_on);
}

#[test]
fn an_interrupted_save_does_not_harm_the_settings() {
    let folder = new_folder();
    let store = Store::in_folder(&folder);
    let config = Config {
        mic_on: true,
        ..Config::default()
    };
    store.save(&config).unwrap();
    fs::write(folder.join("settings.json.tmp"), "{ \"vers").unwrap();
    assert_eq!(store.load().config, config);
    store.save(&Config::default()).unwrap();
    assert_eq!(store.load().config, Config::default());
}

#[test]
fn odd_values_are_corrected_without_losing_the_rest() {
    let folder = new_folder();
    let store = Store::in_folder(&folder);
    let mut config = Config {
        mic_on: true,
        ..Config::default()
    };
    config.mic.noise.model = NeuralModel::RnNoise;
    store.save(&config).unwrap();
    let text = fs::read_to_string(store.path()).unwrap();
    let edited = text
        .replace("\"rnnoise\"", "\"a model from the future\"")
        .replace("\"room_amount\": 0.7", "\"room_amount\": 70")
        .replace("\"mid_q\": 1.0,", "");
    for replaced in ["rnnoise", "0.7", "mid_q"] {
        assert!(text.contains(replaced) && !edited.contains(replaced));
    }
    fs::write(store.path(), edited).unwrap();

    let loaded = store.load();
    assert_eq!(loaded.problem, None);
    assert!(loaded.config.mic_on);
    let mic = loaded.config.mic;
    assert_eq!(mic.noise.model, NeuralModel::None);
    assert_eq!(mic.noise.room_amount, 1.0);
    assert_eq!(mic.sound.mid_q, 1.0);
}

#[test]
fn untouched_apps_do_not_fill_the_file() {
    let folder = new_folder();
    let (mut mixer, _) = saving_mixer(&Computer::new(), &folder);
    let store = Store::in_folder(&folder);
    let mut muted = StripConfig::for_app();
    muted.sound.mute = 1.0;
    assert!(mixer.change_strip(&strip_of("Discord"), muted));
    mixer.save();
    let saved: Vec<_> = store.load().config.apps.into_keys().collect();
    assert_eq!(saved, ["app.Discord"]);
    assert!(mixer.change_strip(&strip_of("Discord"), StripConfig::for_app()));
    mixer.save();
    assert!(store.load().config.apps.is_empty());
}
