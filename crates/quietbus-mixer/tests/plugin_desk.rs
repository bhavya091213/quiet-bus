//! The main-thread desk together with a mixer, on a pretend computer.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

mod common;

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::plugins::{class, FakePlugin};
use common::{new_folder, Computer, FakeNoise, Kind};
use quietbus_mixer::{
    DeskEvent, Mixer, PluginBoard, PluginClass, PluginCondition, PluginDesk, PluginError, PluginId,
    PluginInstance, PluginLibrary, ScanResult, Store, StripConfig, StripId,
};
use quietbus_plugins::host::{Activated, AudioConfig, ParameterInfo, Requests};

const MIC: StripId = StripId::Mic;

/// What the plugins of a test do, and what happened to them. Files are named
/// after the plugin.
#[derive(Default)]
struct Script {
    /// Delay of each file that exists.
    delays: BTreeMap<String, usize>,
    requests: BTreeMap<String, Requests>,
    /// Asks for a restart whenever it was prepared.
    restless: Option<String>,
    refuses_format: Option<String>,
    log: Vec<String>,
    /// What the crash marker said while a plugin was opened.
    marker: Option<PathBuf>,
    marked: Vec<String>,
    /// How long opening and preparing a plugin take.
    opening: Duration,
    preparing: Duration,
    /// Time spent on that so far.
    spent: Duration,
}

#[derive(Clone, Default)]
struct Rig(Arc<Mutex<Script>>);

struct Scripted {
    name: String,
    rig: Rig,
    inner: FakePlugin,
}

#[allow(unsafe_code)] // The trait's editor call is unsafe.
impl PluginInstance for Scripted {
    fn name(&self) -> &str {
        &self.name
    }
    fn activate(&mut self, config: AudioConfig) -> Result<Activated, PluginError> {
        let mut script = self.rig.0.lock().unwrap();
        script.log.push(format!("prepare {}", self.name));
        let took = script.preparing;
        script.spent += took;
        if script.refuses_format.as_ref() == Some(&self.name) {
            return Err(PluginError::Unsupported("mono".into()));
        }
        let restart = script.restless.as_ref() == Some(&self.name);
        script
            .requests
            .entry(self.name.clone())
            .or_default()
            .restart = restart;
        self.inner.delay = script.delays[&self.name];
        self.inner.activate(config)
    }
    fn deactivate(&mut self) -> Result<(), PluginError> {
        Ok(())
    }
    fn parameters(&self) -> Vec<ParameterInfo> {
        Vec::new()
    }
    fn parameter(&self, _: u32) -> f64 {
        0.0
    }
    fn set_parameter(&mut self, id: u32, _: f64) -> Result<(), PluginError> {
        Err(PluginError::Parameter(id))
    }
    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        self.inner.save_state()
    }
    fn restore_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        self.inner.restore_state(state)
    }
    fn take_requests(&mut self) -> Requests {
        let mut script = self.rig.0.lock().unwrap();
        script.requests.remove(&self.name).unwrap_or_default()
    }
    unsafe fn open_editor(&mut self, _: *mut c_void) -> Result<(u32, u32), PluginError> {
        Ok((300, 200))
    }
    fn close_editor(&mut self) {
        let line = format!("close {}", self.name);
        self.rig.0.lock().unwrap().log.push(line);
    }
}

impl PluginLibrary for Rig {
    fn files(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn scan(&self, _: &Path) -> ScanResult {
        ScanResult::Crashed
    }
    fn open(&self, file: &Path, _: &PluginClass) -> Result<Box<dyn PluginInstance>, PluginError> {
        let name = file.to_str().unwrap().to_owned();
        let mut script = self.0.lock().unwrap();
        script.log.push(format!("open {name}"));
        let took = script.opening;
        script.spent += took;
        if let Some(marker) = &script.marker {
            let marked = std::fs::read_to_string(marker).unwrap_or_default();
            script.marked.push(marked);
        }
        if !script.delays.contains_key(&name) {
            return Err(PluginError::Load("it is not there".into()));
        }
        let inner = FakePlugin {
            gain: 2.0,
            delay: 0,
        };
        let rig = self.clone();
        Ok(Box::new(Scripted { name, rig, inner }))
    }
}

struct Test {
    // Dropped in this order, as in the app.
    desk: PluginDesk,
    mixer: Mixer,
    computer: Computer,
    rig: Rig,
    now: Instant,
    folder: PathBuf,
}

fn start(rig: &Rig, folder: PathBuf) -> Test {
    start_with(rig, folder, true)
}

fn start_with(rig: &Rig, folder: PathBuf, mic_on: bool) -> Test {
    let computer = Computer::new();
    let board = Arc::new(PluginBoard::default());
    let mut mixer = Mixer::with_plugins(
        Box::new(computer.clone()),
        Arc::new(FakeNoise::default()),
        Some(Store::in_folder(&folder)),
        Arc::clone(&board),
    );
    // Nothing but the limiter, so levels can be compared.
    mixer.change_strip(&MIC, StripConfig::for_app());
    mixer.set_mic_on(mic_on);
    let marker = folder.join("starting.json");
    rig.0.lock().unwrap().marker = Some(marker.clone());
    let desk = PluginDesk::new(board, Arc::new(rig.clone()), Some(marker));
    Test {
        desk,
        mixer,
        computer,
        rig: rig.clone(),
        now: Instant::now(),
        folder,
    }
}

fn with(delays: &[(&str, usize)]) -> Test {
    let rig = Rig::default();
    let delays = delays.iter().map(|(name, delay)| ((*name).into(), *delay));
    rig.0.lock().unwrap().delays = delays.collect();
    start(&rig, new_folder())
}

impl Test {
    fn add(&mut self, name: &str) -> PluginId {
        self.desk.add(&MIC, Path::new(name), &class()).unwrap()
    }
    /// Lets 100 ms pass, `steps` times.
    fn run(&mut self, steps: u32) -> Vec<DeskEvent> {
        let mut events = Vec::new();
        for _ in 0..steps {
            self.now += Duration::from_millis(100);
            let clock = || self.now + self.rig.0.lock().unwrap().spent;
            events.extend(self.desk.tick_with(&clock));
            self.mixer.tick_at(clock());
        }
        events
    }
    /// Whether the plugin would be held if Quietbus crashed now.
    fn is_on_trial(&self, name: &str) -> bool {
        let marker = std::fs::read_to_string(self.folder.join("starting.json"));
        marker.unwrap().contains(&format!("\"{name}\""))
    }
    fn hear(&self) -> f32 {
        self.computer.hear(|k| matches!(k, Kind::Mic(_)), 0.02)
    }
    fn conditions(&self) -> Vec<PluginCondition> {
        let plugins = self.desk.plugins(&MIC).into_iter();
        plugins.map(|p| p.condition).collect()
    }
    fn count(&self, line: &str) -> usize {
        let script = self.rig.0.lock().unwrap();
        script.log.iter().filter(|l| *l == line).count()
    }
    fn delay(&self) -> usize {
        self.mixer.snapshot().mic.strip.plugin_delay_frames
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02 * b.abs()
}

use PluginCondition::{Broken, Held, KeepsRestarting, Loading, Ready};

#[test]
fn the_user_can_add_move_bypass_and_remove() {
    let mut test = with(&[("a", 0), ("b", 0)]);
    let dry = test.hear();
    let (a, b) = (test.add("a"), test.add("b"));
    test.run(1);
    assert_eq!(test.conditions(), [Ready, Loading], "one plugin per tick");
    let attempts = test.computer.mic_attempts();
    test.run(1);
    assert!(close(test.hear(), 4.0 * dry));
    assert!(test.desk.set_bypass(a, true));
    test.hear();
    assert!(close(test.hear(), 2.0 * dry));
    assert!(test.desk.move_to(a, 9));
    let order: Vec<_> = test.desk.plugins(&MIC).iter().map(|p| p.id).collect();
    assert_eq!(order, [b, a]);
    test.run(1);
    test.rig.0.lock().unwrap().log.clear();
    test.desk.retry(a);
    test.run(1);
    let log = test.rig.0.lock().unwrap().log.clone();
    assert_eq!(log, ["prepare b", "prepare a"], "the rack has moved too");
    assert!(test.desk.remove(b) && !test.desk.remove(b));
    test.run(1);
    test.hear();
    assert!(close(test.hear(), dry));
    assert_eq!(test.computer.mic_attempts(), attempts, "no restart needed");
}

#[test]
fn delays_restart_the_stream_once_and_leave_with_the_plugin() {
    let mut test = with(&[("a", 64), ("b", 100)]);
    let attempts = test.computer.mic_attempts();
    let a = test.add("a");
    test.add("b");
    test.run(20);
    assert_eq!(test.delay(), 164);
    assert_eq!(test.desk.plugins(&MIC)[0].delay_frames, 64);
    assert_eq!(test.computer.mic_attempts(), attempts + 1);
    test.desk.remove(a);
    test.run(20);
    assert_eq!(test.delay(), 100);
    assert_eq!(test.computer.mic_attempts(), attempts + 2);
}

#[test]
fn plugins_and_their_settings_come_back() {
    let mut test = with(&[("a", 0), ("gone", 0), ("b", 0)]);
    let ids = ["a", "gone", "b"].map(|name| test.add(name));
    test.desk.set_bypass(ids[2], true);
    test.run(4);
    let Test {
        desk,
        mixer,
        rig,
        folder,
        ..
    } = test;
    drop(desk);
    drop(mixer);
    rig.0.lock().unwrap().delays.remove("gone");
    let mut test = start(&rig, folder.clone());
    test.run(4);
    let missing = Broken("the plugin could not be loaded: it is not there.".into());
    assert_eq!(test.conditions(), [Ready, missing, Ready]);
    assert!(test.desk.plugins(&MIC)[2].bypass);
    drop(test);
    let kept = Store::in_folder(&folder).load().config.mic_plugins;
    assert_eq!(kept.len(), 3);
    assert_eq!(kept[1].file, "gone");
    assert_eq!(kept[1].state().unwrap(), 2.0_f32.to_le_bytes());
}

#[test]
fn a_plugin_that_refuses_the_format_does_not_silence_the_others() {
    let mut test = with(&[("a", 0), ("b", 0)]);
    let dry = test.hear();
    test.rig.0.lock().unwrap().refuses_format = Some("a".into());
    let a = test.add("a");
    test.add("b");
    test.run(3);
    assert!(matches!(&test.conditions()[..], [Broken(_), Ready]));
    test.hear();
    assert!(close(test.hear(), 2.0 * dry));
    test.rig.0.lock().unwrap().refuses_format = None;
    test.desk.retry(a);
    test.run(2);
    assert_eq!(test.conditions(), [Ready, Ready]);
}

#[test]
fn a_plugin_that_crashed_quietbus_waits_for_the_user() {
    let mut test = with(&[("a", 0), ("b", 0)]);
    test.add("a");
    test.run(150);
    test.add("b");
    test.run(2);
    let marked = test.rig.0.lock().unwrap().marked.clone();
    assert!(marked[0].contains("\"a\""), "written before it is opened");
    test.desk.capture();
    test.mixer.tick();
    // A crash runs no destructor.
    let (rig, folder) = (test.rig.clone(), test.folder.clone());
    std::mem::forget(test);

    // It stays held for as many starts as the user needs to decide.
    for _ in 0..2 {
        let mut test = start(&rig, folder.clone());
        test.run(150);
        assert_eq!(test.conditions(), [Ready, Held]);
    }
    let mut test = start(&rig, folder.clone());
    test.run(2);
    let b = test.desk.plugins(&MIC)[1].id;
    test.desk.retry(b);
    test.run(2);
    assert_eq!(test.conditions(), [Ready, Ready]);
    drop(test);
    let mut test = start(&rig, folder);
    test.run(3);
    assert_eq!(test.conditions(), [Ready, Ready]);
}

#[test]
fn a_plugin_that_never_played_is_not_trusted() {
    // Saved while the mic was on, but the mic is off at the next start.
    let mut test = with(&[("a", 0)]);
    test.add("a");
    test.run(2);
    test.mixer.set_mic_on(false);
    test.run(2);
    let (rig, folder) = (test.rig.clone(), test.folder.clone());
    drop(test);

    let mut test = start_with(&rig, folder, false);
    test.run(150);
    assert!(!test.is_on_trial("a"), "loading it went well");
    let prepared = test.count("prepare a");
    test.mixer.set_mic_on(true);
    test.run(2);
    assert_eq!(test.count("prepare a"), prepared + 1);
    assert!(test.is_on_trial("a"), "it plays for the first time");
    test.run(150);
    assert!(!test.is_on_trial("a"));

    // It is trusted now, so another plugin's sake does not put it on trial.
    test.add("b");
    test.rig.0.lock().unwrap().delays.insert("b".into(), 0);
    test.run(2);
    assert!(test.is_on_trial("b") && !test.is_on_trial("a"));
}

#[test]
fn a_plugin_added_while_the_mic_is_off_is_on_trial_once_it_plays() {
    let mut test = with(&[("a", 0)]);
    test.run(2);
    test.mixer.set_mic_on(false);
    test.run(2);
    test.add("a");
    test.run(150);
    assert!(!test.is_on_trial("a"));
    test.mixer.set_mic_on(true);
    test.run(3);
    assert!(test.is_on_trial("a"));
}

#[test]
fn a_trial_starts_after_a_slow_load_or_start() {
    let long = Duration::from_secs(11);
    for (opening, preparing) in [(long, Duration::ZERO), (Duration::ZERO, long)] {
        let mut test = with(&[("a", 0)]);
        {
            let mut script = test.rig.0.lock().unwrap();
            (script.opening, script.preparing) = (opening, preparing);
        }
        test.add("a");
        test.run(20);
        assert!(test.is_on_trial("a"), "{opening:?} {preparing:?}");
        test.run(150);
        assert!(!test.is_on_trial("a"));
    }
}

#[test]
fn a_plugin_that_keeps_asking_is_followed_six_times() {
    let mut test = with(&[("a", 0)]);
    let a = test.add("a");
    test.rig.0.lock().unwrap().restless = Some("a".into());
    test.run(900);
    assert_eq!(test.count("prepare a"), 1 + 6);
    assert_eq!(test.conditions(), [KeepsRestarting]);
    test.rig.0.lock().unwrap().restless = None;
    test.desk.set_bypass(a, false);
    test.run(1);
    assert_eq!(test.conditions(), [Ready]);
    assert_eq!(test.count("prepare a"), 8);
}

#[test]
fn a_reload_keeps_the_settings_and_closes_the_editor() {
    let mut test = with(&[("a", 0)]);
    let dry = test.hear();
    let a = test.add("a");
    test.run(2);
    // SAFETY: the fake never touches its parent.
    #[allow(unsafe_code)]
    let size = unsafe { test.desk.open_editor(a, std::ptr::null_mut()) };
    assert_eq!(size, Ok((300, 200)));
    let asks = Requests {
        reload: true,
        editor_size: Some((640, 480)),
        ..Requests::default()
    };
    test.rig.0.lock().unwrap().requests.insert("a".into(), asks);
    let expected = [
        DeskEvent::EditorResized(a, 640, 480),
        DeskEvent::EditorClosed(a),
    ];
    assert_eq!(test.run(8), expected);
    assert_eq!((test.count("open a"), test.count("close a")), (2, 1));
    assert!(!test.desk.plugins(&MIC)[0].has_editor);
    test.hear();
    assert!(close(test.hear(), 2.0 * dry));
}
