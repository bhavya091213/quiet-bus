//! Plugins on strips, from the mailbox to the sound.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::sync::Arc;

use common::plugins::{class, FakePlugin};
use common::{app, new_folder, strip_of, Computer, FakeNoise, Kind};
use quietbus_core::denoise::NeuralModel;
use quietbus_core::platform::StreamFormat;
use quietbus_mixer::{
    Mixer, Offered, PluginBoard, SavedPlugin, Store, StripConfig, StripId, StripPlugins,
};
use quietbus_plugins::{PluginChain, PluginRack};

const QUIET: f32 = 0.05;

fn mixer(computer: &Computer, store: Option<Store>) -> (Mixer, Arc<PluginBoard>) {
    let board = Arc::new(PluginBoard::default());
    let noise = Arc::new(FakeNoise::default());
    let mixer = Mixer::with_plugins(Box::new(computer.clone()), noise, store, Arc::clone(&board));
    (mixer, board)
}

fn chain(format: StreamFormat, gain: f32, delay: usize) -> PluginChain {
    let mut rack = PluginRack::new();
    rack.push(Box::new(FakePlugin { gain, delay }));
    rack.prepare(format).unwrap()
}

/// Every effect off except the limiter, so a level comes out as it went in.
fn flat(model: NeuralModel) -> StripConfig {
    let mut config = StripConfig::for_app();
    config.noise.model = model;
    config
}

fn is_mic(kind: &Kind) -> bool {
    matches!(kind, Kind::Mic(_))
}

fn is_app(kind: &Kind) -> bool {
    matches!(kind, Kind::App(..))
}

/// One running strip, its mailbox, and how to find its stream.
type Running = (Mixer, StripPlugins, fn(&Kind) -> bool);

fn running(computer: &Computer, id: &StripId, model: NeuralModel) -> Running {
    computer.change(|world| world.apps = vec![app("Discord")]);
    let (mut mixer, board) = mixer(computer, None);
    assert!(mixer.change_strip(id, flat(model)));
    let is_this = if *id == StripId::Mic {
        mixer.set_mic_on(true);
        is_mic
    } else {
        mixer.set_apps_on(true);
        is_app
    };
    (mixer, board.strip(id).unwrap(), is_this)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02 * b.abs()
}

#[test]
fn a_plugin_is_heard_on_every_path_without_a_restart() {
    for id in [StripId::Mic, strip_of("Discord")] {
        for model in [NeuralModel::None, NeuralModel::RnNoise] {
            let computer = Computer::new();
            let (_mixer, plugins, is_this) = running(&computer, &id, model);
            let before = computer.hear(is_this, QUIET);
            assert!(before > 0.0, "{id:?} {model:?}");
            let format = plugins.wanted().expect("a dry stream says what it needs");
            assert_eq!(plugins.offer(chain(format, 3.0, 0)), Offered::Playing);
            assert_eq!(plugins.wanted(), None);
            let after = computer.hear(is_this, QUIET);
            assert!(
                close(after, 3.0 * before),
                "{id:?} {model:?}: {before} {after}"
            );
        }
    }
}

#[test]
fn a_plugin_cannot_be_louder_than_the_limiter_allows() {
    for id in [StripId::Mic, strip_of("Discord")] {
        for model in [NeuralModel::None, NeuralModel::RnNoise] {
            let computer = Computer::new();
            let (_mixer, plugins, is_this) = running(&computer, &id, model);
            let format = plugins.wanted().unwrap();
            assert_eq!(plugins.offer(chain(format, 1_000.0, 0)), Offered::Playing);
            let mut audio = vec![0.5_f32; 9_600];
            computer.process(is_this, &mut audio);
            let peak = audio.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
            assert!(peak > 0.5 && peak <= 1.0, "{id:?} {model:?}: {peak}");
        }
    }
}

#[test]
fn a_new_delay_restarts_the_strip_once_and_is_reported() {
    let computer = Computer::new();
    let (mut mixer, plugins, is_this) = running(&computer, &StripId::Mic, NeuralModel::None);
    let format = plugins.wanted().unwrap();
    let before = computer.hear(is_this, QUIET);
    let offered = plugins.offer(chain(format, 3.0, 64));
    assert_eq!(offered, Offered::NeedsRestart);
    assert!(plugins.needs_restart());
    assert!(
        close(computer.hear(is_this, QUIET), before),
        "it still plays dry"
    );
    assert_eq!(mixer.snapshot().mic.strip.plugin_delay_frames, 0);
    let attempts = computer.mic_attempts();
    mixer.tick();
    mixer.tick();
    assert_eq!(computer.mic_attempts(), attempts + 1);
    assert!(!plugins.needs_restart());
    assert_eq!(plugins.wanted(), None);
    assert_eq!(mixer.snapshot().mic.strip.plugin_delay_frames, 64);
    assert!(close(computer.hear(is_this, QUIET), 3.0 * before));
}

#[test]
fn the_shown_delay_holds_noise_removal_and_plugins_once_each() {
    let shown = |id: &StripId, model, plugin: usize| {
        let computer = Computer::new();
        let (mut mixer, mailbox, _) = running(&computer, id, model);
        let format = mailbox.wanted().unwrap();
        let offered = mailbox.offer(chain(format, 1.0, plugin));
        assert_ne!(offered, Offered::Outdated);
        mixer.tick();
        mixer.tick();
        let snapshot = mixer.snapshot();
        let strip = match id {
            StripId::Mic => &snapshot.mic.strip,
            StripId::App(_) => &snapshot.apps[0].strip,
        };
        strip.stats.unwrap().latency_ms
    };
    for id in [StripId::Mic, strip_of("Discord")] {
        let bare = shown(&id, NeuralModel::None, 0);
        let cleaned = shown(&id, NeuralModel::DeepFilterNet3, 0);
        let both = shown(&id, NeuralModel::DeepFilterNet3, 480);
        // An app's noise removal has a limiter of its own, which is idle but
        // delays as much as the strip's. The fake devices take 5 ms.
        let idle = if id == StripId::Mic { 0.0 } else { bare - 5.0 };
        // The fake model needs 960 frames and the plugin 480, at 48 kHz.
        assert!((cleaned - bare - idle - 20.0).abs() < 0.01, "{id:?}");
        assert!((both - cleaned - 10.0).abs() < 0.01, "{id:?}");
    }
}

#[test]
fn a_restart_for_another_reason_keeps_the_plugins() {
    for id in [StripId::Mic, strip_of("Discord")] {
        let computer = Computer::new();
        let (mut mixer, plugins, is_this) = running(&computer, &id, NeuralModel::None);
        assert_eq!(
            plugins.offer(chain(plugins.wanted().unwrap(), 3.0, 0)),
            Offered::Playing
        );
        let before = computer.hear(is_this, QUIET);
        assert!(mixer.change_strip(&id, flat(NeuralModel::RnNoise)));
        assert_eq!(plugins.wanted(), None, "{id:?}");
        assert!(mixer.change_strip(&id, flat(NeuralModel::None)));
        assert!(close(computer.hear(is_this, QUIET), before), "{id:?}");
    }
}

#[test]
fn a_restarted_dry_stream_still_asks_for_its_plugins() {
    let computer = Computer::new();
    let (mut mixer, plugins, _) = running(&computer, &StripId::Mic, NeuralModel::None);
    let format = plugins.wanted();
    mixer.set_mic_on(false);
    mixer.set_mic_on(true);
    assert!(format.is_some());
    assert_eq!(plugins.wanted(), format);
}

#[test]
fn another_format_plays_dry_and_refuses_old_chains() {
    let computer = Computer::new();
    let id = strip_of("Discord");
    let (mut mixer, plugins, is_this) = running(&computer, &id, NeuralModel::None);
    let dry = computer.hear(is_this, QUIET);
    let old = plugins.wanted().unwrap();
    assert_eq!(plugins.offer(chain(old, 3.0, 0)), Offered::Playing);
    computer.change(|world| world.app_rate = 44_100.0);
    mixer.set_apps_on(false);
    mixer.set_apps_on(true);
    let new = plugins.wanted().unwrap();
    assert_eq!(new.sample_rate, 44_100.0);
    assert!(close(computer.hear(is_this, QUIET), dry));
    assert_eq!(plugins.offer(chain(old, 3.0, 0)), Offered::Outdated);
    assert_eq!(plugins.offer(chain(new, 3.0, 0)), Offered::Playing);
}

#[test]
fn an_edited_list_is_saved_and_comes_back() {
    let folder = new_folder();
    let entry = SavedPlugin::new("/plugins/Louder.vst3".as_ref(), &class()).unwrap();
    let ids = [StripId::Mic, strip_of("Discord")];
    let store = || Some(Store::in_folder(&folder));
    {
        let (mut mixer, board) = mixer(&Computer::new(), store());
        assert!(board.strips().contains(&ids[0]) && board.strips().contains(&ids[1]));
        for id in &ids {
            assert!(board.strip(id).unwrap().saved().is_empty());
            board.strip(id).unwrap().edit(vec![entry.clone()]);
        }
        mixer.tick();
        assert_eq!(
            store().unwrap().load().config.mic_plugins,
            std::slice::from_ref(&entry)
        );
        // The last edit must not be lost when the app closes before a tick.
        board
            .strip(&ids[1])
            .unwrap()
            .edit(vec![entry.clone(), entry.clone()]);
    }
    let (mut mixer, board) = mixer(&Computer::new(), store());
    assert_eq!(board.strip(&ids[0]).unwrap().saved().len(), 1);
    assert_eq!(board.strip(&ids[1]).unwrap().saved().len(), 2);
    board.strip(&ids[1]).unwrap().edit(Vec::new());
    mixer.tick();
    assert!(store().unwrap().load().config.app_plugins.is_empty());
}

#[test]
fn a_mixer_without_plugins_keeps_the_saved_lists() {
    let folder = new_folder();
    let entry = SavedPlugin::new("/plugins/Louder.vst3".as_ref(), &class()).unwrap();
    {
        let (_mixer, board) = mixer(&Computer::new(), Some(Store::in_folder(&folder)));
        board
            .strip(&StripId::Mic)
            .unwrap()
            .edit(vec![entry.clone()]);
    }
    let (mut mixer, _) = common::saving_mixer(&Computer::new(), &folder);
    mixer.change_strip(&StripId::Mic, flat(NeuralModel::None));
    drop(mixer);
    let config = Store::in_folder(&folder).load().config;
    assert_eq!(config.mic_plugins, [entry]);
}
