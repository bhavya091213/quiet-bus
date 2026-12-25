//! Finding plugins, and remembering which ones a strip has.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::new_folder;
use common::plugins::{class, FakeLibrary};
use quietbus_mixer::{
    Config, InstalledPlugins, PluginLibrary, SavedPlugin, ScanResult, Store, StripConfig,
};
use serde_json::{json, Value};

fn entry() -> SavedPlugin {
    let plugin = SavedPlugin::new(Path::new("/plugins/Louder.vst3"), &class()).unwrap();
    SavedPlugin {
        bypass: true,
        ..plugin.with_state(&[0, 9, 255])
    }
}

/// Saves a config, lets `edit` change its JSON, and loads it again.
fn reload(config: &Config, edit: impl FnOnce(&mut Value)) -> Config {
    let store = Store::in_folder(&new_folder());
    store.save(config).unwrap();
    let mut json: Value = serde_json::from_slice(&std::fs::read(store.path()).unwrap()).unwrap();
    edit(&mut json["settings"]);
    std::fs::write(store.path(), json.to_string()).unwrap();
    let loaded = store.load();
    assert_eq!(loaded.problem, None);
    loaded.config
}

#[test]
fn a_library_is_shared_between_threads_and_opens_what_it_found() {
    let library: Arc<dyn PluginLibrary> = Arc::new(FakeLibrary);
    let scanner = Arc::clone(&library);
    let scan = move || {
        scanner
            .files()
            .iter()
            .map(|f| scanner.scan(f))
            .collect::<Vec<_>>()
    };
    let found = std::thread::spawn(scan).join().unwrap();
    assert_eq!(
        found,
        [ScanResult::Found(vec![class()]), ScanResult::Crashed]
    );
    let files = library.files();
    assert_eq!(library.open(&files[0], &class()).unwrap().name(), "Louder");
    assert!(library.open(&files[1], &class()).is_err());
}

#[test]
fn the_real_library_reports_a_missing_scanner_and_a_missing_plugin() {
    let folder = new_folder();
    let library = InstalledPlugins::new(folder.join("no-scanner"), Duration::from_secs(5));
    let file = folder.join("Missing.vst3");
    assert!(matches!(library.scan(&file), ScanResult::Unusable(_)));
    assert!(library.open(&file, &class()).is_err());
}

#[test]
fn an_entry_gives_back_its_class_and_state() {
    let entry = entry();
    assert_eq!(entry.class().unwrap(), class());
    assert_eq!(entry.state().unwrap(), [0, 9, 255]);
}

#[test]
fn a_damaged_class_or_state_is_an_error_only_when_it_is_used() {
    for bad in ["", "12", "zz", "0", "é1", "+1"] {
        let entry = SavedPlugin {
            class: bad.into(),
            ..entry()
        };
        assert!(entry.class().is_err(), "class {bad:?}");
    }
    for bad in ["zz", "0", "é1", "+1"] {
        let entry = SavedPlugin {
            state: bad.into(),
            ..entry()
        };
        assert!(entry.state().is_err(), "state {bad:?}");
    }
}

#[test]
fn plugin_lists_survive_a_restart_in_order() {
    let second = SavedPlugin {
        name: "Second".into(),
        ..entry()
    };
    let mut config = Config {
        mic_plugins: vec![second.clone(), entry()],
        ..Config::default()
    };
    config
        .app_plugins
        .insert("Discord".into(), vec![entry(), second]);
    assert_eq!(reload(&config, |_| {}), config);
}

#[test]
fn a_file_from_before_plugins_still_loads() {
    let config = Config {
        mic_on: true,
        ..Config::default()
    };
    let loaded = reload(&config, |settings| {
        let settings = settings.as_object_mut().unwrap();
        settings.remove("mic_plugins").unwrap();
        settings.remove("app_plugins").unwrap();
    });
    assert_eq!(loaded, config);
}

#[test]
fn a_bad_entry_costs_nothing_but_itself() {
    let mut config = Config {
        mic_on: true,
        mic_plugins: vec![entry(), entry(), entry()],
        ..Config::default()
    };
    config.apps.insert("Discord".into(), StripConfig::for_app());
    config.app_plugins.insert("Discord".into(), vec![entry()]);
    config.app_plugins.insert("Spotify".into(), vec![entry()]);
    let loaded = reload(&config, |settings| {
        settings["mic_plugins"][0] = json!(7);
        settings["mic_plugins"][1] =
            json!({"file": "/plugins/Old.vst3", "bypass": "yes", "class": 3});
        settings["app_plugins"]["Discord"] = json!("nonsense");
    });
    // What can still be read stays, so the user sees which plugin is broken.
    let broken = SavedPlugin {
        file: "/plugins/Old.vst3".into(),
        ..SavedPlugin::default()
    };
    config.mic_plugins = vec![broken, entry()];
    config.app_plugins.insert("Discord".into(), Vec::new());
    assert_eq!(loaded, config);
    let loaded = reload(&config, |settings| {
        settings["mic_plugins"] = json!(null);
        settings["app_plugins"] = json!([1]);
    });
    assert!(loaded.mic_on && loaded.mic_plugins.is_empty() && loaded.app_plugins.is_empty());
}
