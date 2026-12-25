//! The mixer on its own thread, on a pretend computer.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use quietbus_mixer::{Condition, Mixer, NoNoiseRemoval, StripId};
use quietbus_ui::engine::{Engine, State};
use quietbus_ui::fake::FakePlatform;
use quietbus_ui::strip::Controls;

const SLOW: Duration = Duration::from_millis(400);

fn engine(platform: &FakePlatform) -> Engine {
    let platform = Box::new(platform.clone());
    Engine::start(move || Mixer::new(platform, Arc::new(NoNoiseRemoval), None)).unwrap()
}

fn next(engine: &mut Engine) -> State {
    let start = Instant::now();
    loop {
        if let Some(state) = engine.news() {
            return state;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no news");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_first_run_starts_nothing_and_offers_only_what_is_built_in() {
    let platform = FakePlatform::default();
    let mut engine = engine(&platform);
    let state = next(&mut engine);
    assert_eq!(state.snapshot.mic.strip.condition, Condition::Off);
    assert_eq!(state.menu.latencies, [Some(0), None, None, None, None]);
    assert_eq!(state.menu.presets, [true, false, false]);
    assert_eq!(platform.mic_starts(), 0);
}

#[test]
fn a_slow_driver_holds_up_the_mixer_but_not_its_caller() {
    let platform = FakePlatform::default();
    let mut engine = engine(&platform);
    let config = next(&mut engine).snapshot.mic.strip.config;
    platform.open_slowly(SLOW);
    let start = Instant::now();
    engine.change(|mixer| {
        mixer.set_mic_on(true);
        Ok(())
    });
    engine.change(move |mixer| {
        mixer.change_strip(&StripId::Mic, config.with_mute(true));
        Ok(())
    });
    assert!(engine.news().is_none(), "nothing newer is known yet");
    assert!(start.elapsed() < SLOW / 2);

    let mic = next(&mut engine).snapshot.mic;
    assert_eq!(mic.strip.condition, Condition::Running);
    assert!(mic.strip.config.is_muted(), "both changes are included");
}

#[test]
fn a_refused_request_is_explained_until_the_next_one() {
    let mut engine = engine(&FakePlatform::default());
    engine.change(Mixer::sample_room);
    assert!(next(&mut engine).refusal.unwrap().contains("Turn on"));
    engine.change(|_| Ok(()));
    assert_eq!(next(&mut engine).refusal, None);
}

#[test]
fn levels_move_only_while_watched_and_quitting_stops_the_audio() {
    let platform = FakePlatform::default();
    let mut engine = engine(&platform);
    engine.change(|mixer| {
        mixer.set_apps_on(true);
        Ok(())
    });
    next(&mut engine);
    assert_eq!(platform.captured_apps().len(), 4);
    assert!(engine.levels().apps.is_empty());
    engine.set_watched(true);
    next(&mut engine);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(engine.levels().apps.len(), 4);
    drop(engine);
    assert!(platform.captured_apps().is_empty());
}

#[test]
fn a_crashed_mixer_is_noticed_and_does_not_hold_up_quitting() {
    let mut engine = engine(&FakePlatform::default());
    next(&mut engine);
    assert!(engine.is_alive());
    engine.change(|_| panic!("a test crash"));
    let start = Instant::now();
    while engine.is_alive() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!engine.is_alive());
    drop(engine);
    assert!(start.elapsed() < Duration::from_secs(5));
}
