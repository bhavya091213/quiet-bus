//! The real window, drawn into memory and pressed like a user would.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use quietbus_core::denoise::NeuralModel;
use quietbus_core::platform::{MicPermission, OutputTarget};
use quietbus_mixer::{Condition, Mixer, Preset, Store, StripId};
use quietbus_ui::engine::Engine;
use quietbus_ui::fake::{FakeNoise, FakePlatform, FakePlugins};
use quietbus_ui::strip::Controls;
use quietbus_ui::{DeskWindow, Plugins};
use slint::platform::WindowEvent;
use slint::{LogicalPosition, PhysicalSize};

mod headless;
use headless::Screen;

/// The preset in the middle.
const PRESET_MEETING: (f32, f32) = (236.0, 203.0);
const FRAME: Duration = Duration::from_millis(50);

struct Rig {
    screen: Screen,
    platform: FakePlatform,
    desk: DeskWindow,
}

fn rig() -> Rig {
    rig_with(None)
}

fn rig_with(store: Option<Store>) -> Rig {
    let rig = starting_rig(store, |_, _| {});
    assert!(rig.desk.settle());
    rig.draw();
    rig
}

/// A window whose mixer has not reported yet. `prepare` runs on its thread.
fn starting_rig(
    store: Option<Store>,
    prepare: impl FnOnce(&FakePlatform, &mut Mixer) + Send + 'static,
) -> Rig {
    let screen = Screen::install(PhysicalSize::new(980, 740), 1.0);
    let platform = FakePlatform::default();
    let fake = platform.clone();
    let plugins = Plugins::new(Arc::new(FakePlugins), None);
    let board = plugins.board();
    let engine = Engine::start(move || {
        let noise = Arc::new(FakeNoise::default());
        let mut mixer = Mixer::with_plugins(Box::new(fake.clone()), noise, store, board);
        prepare(&fake, &mut mixer);
        mixer
    });
    let desk = DeskWindow::new(engine.unwrap(), plugins).unwrap();
    desk.show().unwrap();
    let rig = Rig {
        screen,
        platform,
        desk,
    };
    rig.draw();
    rig
}

impl Rig {
    /// Draws if anything changed, and says whether it did.
    fn draw(&self) -> bool {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 980 * 740];
        self.screen.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 980);
        })
    }

    fn press(&self, x: f32, y: f32) {
        self.click(x, y);
        assert!(self.desk.settle());
        self.draw();
    }

    /// Presses without waiting for the mixer.
    fn click(&self, x: f32, y: f32) {
        headless::press(self.desk.window(), x, y);
    }

    /// Runs `read` on the mixer thread and returns what it found.
    fn ask<T: Send + 'static>(&self, read: impl FnOnce(&mut Mixer) -> T + Send + 'static) -> T {
        let (sender, answer) = std::sync::mpsc::channel();
        self.desk.with_mixer(move |mixer| {
            let _ = sender.send(read(mixer));
        });
        let answer = answer.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(self.desk.settle());
        answer
    }

    /// Plays until `is_so`, for at most 100 frames. A busy computer plays frames
    /// slowly, so what takes real time is waited for and not counted in frames.
    fn play_until(&self, is_so: impl Fn(&Self) -> bool) -> bool {
        (0..100).any(|_| {
            self.play(1);
            is_so(self)
        })
    }

    /// Plays for a while and counts how often the window was drawn.
    fn play(&self, frames: usize) -> usize {
        (0..frames)
            .filter(|_| {
                (0..5).for_each(|_| self.platform.step());
                // The mixer thread reads the meters on its own clock.
                std::thread::sleep(FRAME);
                self.screen.wait(FRAME);
                self.draw()
            })
            .count()
    }
}

#[test]
fn pressing_the_window_changes_the_sound() {
    let rig = rig();
    // "Send my mic" and "Mix apps".
    rig.press(316.0, 27.0);
    rig.press(934.0, 27.0);
    assert_eq!(rig.platform.mic_starts(), 1);
    assert_eq!(rig.platform.captured_apps().len(), 4);

    // Discord's fader near the left end, then its mute button.
    rig.press(560.0, 68.0);
    rig.press(944.0, 68.0);
    // The DeepFilterNet3 line.
    rig.press(100.0, 363.0);
    let state = rig.ask(|mixer| mixer.snapshot());
    let discord = &state.apps[0].strip.config;
    assert!(discord.sound.output_gain_db < -20.0);
    assert!(discord.is_muted());
    let mic = state.mic.strip.config;
    assert!(!mic.is_muted());
    assert_eq!(mic.noise.model, NeuralModel::DeepFilterNet3);
}

#[test]
fn the_mic_list_switches_the_input() {
    let rig = rig();
    rig.ask(|mixer| mixer.set_mic_on(true));
    // Open the list, then press the built-in microphone on its fourth line.
    rig.press(225.0, 85.0);
    rig.press(225.0, 198.0);
    let route = rig.platform.last_route().unwrap();
    assert_eq!(route.input.0, "built-in");
    assert!(!rig.ask(|mixer| mixer.snapshot().mic.follows_default));
    // The first line goes back to whatever the system uses.
    rig.press(225.0, 85.0);
    rig.press(225.0, 117.0);
    assert!(rig.ask(|mixer| mixer.snapshot().mic.follows_default));
}

#[test]
fn every_input_of_a_large_interface_can_be_chosen() {
    let rig = rig();
    rig.platform.add_input("Studio", 32);
    rig.play(25);
    rig.ask(|mixer| mixer.set_mic_on(true));
    rig.press(225.0, 85.0);
    let scroll = WindowEvent::PointerScrolled {
        position: LogicalPosition::new(225.0, 200.0),
        delta_x: 0.0,
        delta_y: -5_000.0,
    };
    rig.desk
        .window()
        .dispatch_event_with_result(scroll)
        .unwrap();
    rig.play(10);
    // The last of twelve rows in sight.
    rig.press(225.0, 414.0);
    let route = rig.platform.last_route().unwrap();
    assert_eq!(
        (route.input.0.as_str(), route.input_channel),
        ("Studio", 31)
    );
}

#[test]
fn a_closed_window_keeps_the_audio_and_draws_nothing() {
    let rig = rig();
    rig.ask(|mixer| mixer.set_mic_on(true));
    assert!(rig.play(20) > 10, "the meter should move");

    let close = WindowEvent::CloseRequested;
    rig.desk.window().dispatch_event_with_result(close).unwrap();
    assert!(!rig.desk.window().is_visible());
    assert!(!rig.desk.are_meters_running());
    // This pretend window, unlike a real one, still draws what was pending.
    rig.play(2);
    assert_eq!(rig.play(40), 0);
    rig.platform.step();
    let level = rig.ask(|mixer| mixer.level(&StripId::Mic));
    assert!(level > 0.1, "audio must go on");
    // Apps that start meanwhile are still noticed.
    rig.platform.set_apps(&["Zoom"]);
    rig.play(25);
    let apps = rig.ask(|mixer| mixer.snapshot().apps);
    assert!(apps.iter().any(|app| app.name == "Zoom"));

    rig.desk.show().unwrap();
    assert!(rig.play(20) > 10, "the meter should move again");
}

#[test]
fn silence_costs_no_drawing() {
    let rig = rig();
    rig.ask(|mixer| mixer.set_mic_on(false));
    // Let the CPU figure settle, then count: only its once-a-second update may
    // draw.
    rig.play(20);
    let drawn = rig.play(100);
    assert!(drawn <= 5, "{drawn} frames drawn in five silent seconds");
}

#[test]
fn an_output_can_be_picked_for_the_apps() {
    let rig = rig();
    let outputs = rig.ask(|mixer| mixer.snapshot().outputs);
    assert!(!outputs.is_empty());
    // Open the list in the top row, then press the line after "System output".
    rig.press(700.0, 27.0);
    rig.press(700.0, 85.0);
    let chosen = rig.ask(|mixer| mixer.snapshot().output);
    assert!(matches!(chosen, OutputTarget::Device { id, .. } if id == outputs[0].id));
}

#[test]
fn a_plugin_is_added_played_and_saved_before_the_mixer_ends() {
    // The time too: the system gives an ended run's process number out again, and
    // its folder would bring its plugin along.
    let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
    let unique = format!("{}-{}", std::process::id(), now.as_nanos());
    let folder = std::env::temp_dir().join(format!("quietbus-window-{unique}"));
    let rig = rig_with(Some(Store::in_folder(&folder)));
    let run = |rounds| {
        for _ in 0..rounds {
            rig.platform.step();
            std::thread::sleep(Duration::from_millis(5));
            rig.screen.wait(FRAME);
            rig.draw();
        }
    };
    rig.ask(|mixer| mixer.set_mic_on(true));
    run(4);
    // "Add a plugin", then the second plugin in the list.
    rig.press(920.0, 539.0);
    run(20);
    rig.press(665.0, 302.0);
    run(20);
    rig.ask(Mixer::tick);
    let delay = rig.ask(|mixer| mixer.snapshot().mic.strip.plugin_delay_frames);
    assert_eq!(delay, 960);

    drop(rig);
    let saved = Store::in_folder(&folder).load().config.mic_plugins;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "Clear Voice Linear Phase EQ");
    assert!(!saved[0].state.is_empty());
}

#[test]
fn one_press_turns_off_a_mic_that_has_a_problem() {
    let rig = rig();
    rig.platform.set_permission(MicPermission::Denied);
    rig.press(316.0, 27.0);
    let mic = rig.ask(|mixer| mixer.snapshot().mic);
    assert!(mic.is_on && matches!(mic.strip.condition, Condition::Problem(_)));
    rig.press(316.0, 27.0);
    assert!(!rig.ask(|mixer| mixer.snapshot().mic.is_on));
    // It must not go live by itself once the problem is gone.
    rig.platform.set_permission(MicPermission::Granted);
    rig.ask(|mixer| mixer.tick());
    assert_eq!(rig.platform.mic_starts(), 0);
}

#[test]
fn one_press_turns_off_app_mixing_that_has_a_problem() {
    let rig = rig();
    rig.platform.need_app_cable();
    rig.press(934.0, 27.0);
    let state = rig.ask(|mixer| mixer.snapshot());
    assert!(state.apps_on && state.apps_problem.is_some());
    rig.press(934.0, 27.0);
    assert!(!rig.ask(|mixer| mixer.snapshot().apps_on));
}

#[test]
fn a_second_press_cancels_a_mic_that_is_still_opening() {
    let rig = rig();
    rig.platform.open_slowly(Duration::from_millis(300));
    rig.click(316.0, 27.0);
    rig.click(316.0, 27.0);
    assert!(!rig.ask(|mixer| mixer.snapshot().mic.is_on));
}

#[test]
fn presses_before_the_first_report_change_nothing() {
    let rig = starting_rig(None, |_, mixer| {
        mixer.set_mic_on(true);
        std::thread::sleep(Duration::from_millis(300));
    });
    rig.click(316.0, 27.0);
    assert!(rig.ask(|mixer| mixer.snapshot().mic.is_on));
}

#[test]
fn a_slow_mixer_is_admitted_and_a_message_can_be_closed() {
    let rig = rig();
    rig.platform.open_slowly(Duration::from_millis(2_500));
    rig.click(316.0, 27.0);
    assert!(rig.play_until(|rig| rig.desk.notice().starts_with("Still working")));
    assert!(rig.desk.settle());
    rig.play(2);
    assert_eq!(rig.desk.notice(), "");

    rig.desk.with_mixer(|_| panic!("a test crash"));
    assert!(rig.play_until(|rig| rig.desk.notice().contains("fault")));
    rig.click(936.0, 492.0);
    rig.play(25);
    assert_eq!(rig.desk.notice(), "");
}

#[test]
fn a_mic_from_last_time_can_be_muted_while_an_output_is_slow() {
    let rig = starting_rig(None, |platform, mixer| {
        platform.open_output_slowly(Duration::from_secs(4));
        mixer.turn_all_on_at_first_tick();
        // Slow to list its devices too, which a closed message must not hide.
        std::thread::sleep(Duration::from_millis(3_000));
    });
    assert!(rig.play_until(|rig| rig.desk.notice().contains("not being sent yet")));
    assert_eq!(rig.platform.mic_output(), 0.0);
    rig.click(936.0, 492.0);
    let is_live = rig.play_until(|rig| rig.platform.mic_output() > 0.01);
    assert!(is_live, "calls hear the mic");
    // The window takes the first report on its next look, one frame later.
    rig.play(2);
    assert!(!rig.desk.notice().contains("not being sent"));

    rig.click(336.0, 119.0);
    rig.platform.step();
    for _ in 0..100 {
        rig.platform.step();
        assert_eq!(rig.platform.mic_output(), 0.0);
    }
    assert!(rig.platform.captured_apps().is_empty(), "still opening");
    assert!(rig.play_until(|rig| rig.desk.notice().starts_with("Still working")));
    assert!(rig.ask(|mixer| mixer.snapshot().mic.strip.config.is_muted()));
}

#[test]
fn mute_right_after_a_preset_keeps_both() {
    let rig = rig();
    rig.ask(|mixer| mixer.set_mic_on(true));
    rig.platform.open_slowly(Duration::from_millis(400));
    rig.click(PRESET_MEETING.0, PRESET_MEETING.1);
    rig.click(336.0, 119.0);
    let mic = rig.ask(|mixer| mixer.snapshot().mic);
    assert!(mic.strip.config.is_muted());
    assert_eq!(mic.preset, Some(Preset::Meeting));
    assert_eq!(mic.strip.config.noise.model, NeuralModel::DeepFilterNet3);
}

/// Presses while the mixer is stuck, and listens to what calls get.
fn hushes_at_once((x, y): (f32, f32)) {
    let rig = rig();
    rig.ask(|mixer| mixer.set_mic_on(true));
    assert!(rig.desk.settle());
    rig.play(20);
    assert!(rig.platform.mic_output() > 0.01, "calls hear the mic");

    let (busy, is_free) = std::sync::mpsc::channel::<()>();
    rig.desk.with_mixer(move |_| {
        let _ = is_free.recv();
    });
    rig.click(x, y);
    // One block to fade out.
    rig.platform.step();
    let stays_silent = || {
        for _ in 0..200 {
            rig.platform.step();
            assert_eq!(rig.platform.mic_output(), 0.0);
        }
    };
    stays_silent();
    // Also when the mixer catches up and takes over.
    drop(busy);
    assert!(rig.desk.settle());
    stays_silent();
}

#[test]
fn mute_silences_the_mic_while_the_mixer_is_busy() {
    hushes_at_once((336.0, 119.0));
}

#[test]
fn mic_off_silences_the_mic_while_the_mixer_is_busy() {
    hushes_at_once((316.0, 27.0));
}
