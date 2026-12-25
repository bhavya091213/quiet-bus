//! Connects the mixer to the Slint window.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, PlatformError, Timer, TimerMode,
    VecModel,
};

use quietbus_core::denoise::NeuralModel;
use quietbus_core::platform::OutputTarget;
use quietbus_mixer::{MicInput, Mixer, Preset, StripConfig, StripLine};

use crate::cpu::CpuMeter;
use crate::engine::{Engine, Levels, State};
use crate::generated::{ChoiceView, Desk, FoundView, KnobView, MixerWindow, Ruler, StripView};
use crate::meter::{ruler_position, Needle};
use crate::noise::COMPUTE;
use crate::plugins::{PluginSide, Plugins, ScanView};
use crate::strip::{Controls, Effect, KNOBS};
use crate::view::{self, Pending};

/// Meters move this often while the window can be seen, and never otherwise.
const METER_PERIOD: Duration = Duration::from_millis(50);
/// How often devices, apps and the numbers at the bottom are looked at.
const TICK_PERIOD: Duration = Duration::from_secs(1);
/// Shown when the mixer thread is gone.
const CRASHED: &str = "The mixer stopped because of a fault. Quit Quietbus and open it again.";
/// While changes wait longer than this, levels come straight from the strips.
const BUSY: Duration = Duration::from_millis(200);
/// Shown when a press waits this long for the mixer.
const PATIENCE: Duration = Duration::from_secs(1);
const STUCK: &str = "Still working: an audio device is slow to answer. Mute and turning off \
                     your mic work at once, other changes have to wait.";
const SLOW_START: &str = "An audio device is slow to answer. Your mic is not being sent yet.";
/// Marks under every fader, in dB.
const RULER_MARKS: [f32; 6] = [-48.0, -36.0, -24.0, -12.0, -6.0, 0.0];

/// Lists the window keeps, changed row by row so little is redrawn.
#[derive(Default)]
struct Lists {
    apps: Rc<VecModel<StripView>>,
    app_levels: Rc<VecModel<f32>>,
    knobs: Rc<VecModel<KnobView>>,
    presets: Rc<VecModel<ChoiceView>>,
    models: Rc<VecModel<ChoiceView>>,
    compute: Rc<VecModel<ChoiceView>>,
    found: Rc<VecModel<FoundView>>,
    unusable: Rc<VecModel<FoundView>>,
}

struct Inner {
    window: MixerWindow,
    /// Before the engine, so the mixer can still save the last plugin settings.
    plugins: RefCell<PluginSide>,
    engine: RefCell<Engine>,
    /// The mixer as last heard of, with the user's newest edits on top.
    state: RefCell<Option<State>>,
    pending: RefCell<Pending>,
    /// Messages the user has closed, for as long as they stay true.
    dismissed: RefCell<Vec<String>>,
    lists: Lists,
    selected: Cell<i32>,
    mic_needle: Cell<Needle>,
    /// By the app's number.
    app_needles: RefCell<HashMap<usize, Needle>>,
    cpu: RefCell<CpuMeter>,
    noise_failures_seen: Cell<u32>,
    meters: Timer,
    ticks: Timer,
    /// Hidden behind other windows, such as a game. macOS reports changes at
    /// once; `tick` looks for itself, as Windows reports nothing.
    covered: Cell<bool>,
}

/// The mixer window. Dropping it stops all audio; closing the window does not.
pub struct DeskWindow(Rc<Inner>);

/// Changes only the rows that differ.
pub(crate) fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

fn at<T: Copy>(list: &[T], index: i32) -> Option<T> {
    list.get(usize::try_from(index).ok()?).copied()
}

/// The output on a line of the picker; the first line follows the system.
fn output_at(state: &State, row: i32) -> Option<OutputTarget> {
    let row = usize::try_from(row).ok()?;
    let Some(index) = row.checked_sub(1) else {
        return Some(OutputTarget::SystemDefault);
    };
    let device = state.snapshot.outputs.get(index)?;
    Some(OutputTarget::Device {
        id: device.id.clone(),
        first_channel: None,
    })
}

/// The input on a line of the picker; the first line, `Some(None)`, follows the
/// system.
fn input_at(state: &State, row: i32) -> Option<Option<MicInput>> {
    let Some(index) = usize::try_from(row).ok()?.checked_sub(1) else {
        return Some(None);
    };
    state.snapshot.mic.inputs.get(index).cloned().map(Some)
}

impl Inner {
    fn desk(&self) -> Desk<'_> {
        self.window.global::<Desk>()
    }

    /// Edits one strip, which also becomes the one to adjust.
    fn edit(&self, key: i32, change: impl FnOnce(StripConfig) -> StripConfig) {
        self.selected.set(key);
        self.configure(key, change);
    }

    /// Shows an edit at once and sends it to the mixer.
    fn configure(&self, key: i32, change: impl FnOnce(StripConfig) -> StripConfig) {
        if let Some(state) = self.state.borrow_mut().as_mut() {
            let id = view::strip_id(&state.snapshot, key);
            let config = view::config_mut(&mut state.snapshot, key);
            if let (Some(id), Some(config)) = (id, config) {
                let new = change(*config);
                if new != *config {
                    let must_hush = new.is_muted() && !config.is_muted();
                    *config = new;
                    // Silent from now on, however long the mixer is busy.
                    let line = view::line(&state.snapshot, key);
                    let hold = line.filter(|_| must_hush).map(StripLine::hold);
                    // False means that the app has quit, which the next state shows.
                    self.engine.borrow_mut().change(move |mixer| {
                        mixer.change_strip(&id, new);
                        drop(hold);
                        Ok(())
                    });
                }
            }
        }
        self.refresh();
    }

    /// Asks the mixer for a change that shows once it is done.
    fn change(&self, change: impl FnOnce(&mut Mixer) -> Result<(), String> + Send + 'static) {
        self.engine.borrow_mut().change(change);
    }

    /// Reads from the last known state. `None` before the first.
    fn read<T>(&self, read: impl FnOnce(&State) -> T) -> Option<T> {
        self.state.borrow().as_ref().map(read)
    }

    fn is_ready(&self) -> bool {
        self.state.borrow().is_some()
    }

    /// Turns the mic on or off, which shows as pending until it is done.
    fn turn_mic(&self, on: bool) {
        self.pending.borrow_mut().mic = Some(on);
        // Off is silent from now on, however long the mixer is busy.
        let hold = self.read(|s| (!on).then(|| s.snapshot.mic.strip.line.hold()));
        self.change(move |m| {
            m.set_mic_on(on);
            drop(hold);
            Ok(())
        });
        self.refresh();
    }

    /// Turns app mixing on or off, which shows as pending until it is done.
    fn turn_apps(&self, on: bool) {
        self.pending.borrow_mut().apps = Some(on);
        self.change(move |m| {
            m.set_apps_on(on);
            Ok(())
        });
        self.refresh();
    }

    /// Everything the user should know now, most important first.
    fn messages(&self) -> Vec<String> {
        let mut messages = Vec::new();
        let (is_alive, waited) = {
            let mut engine = self.engine.borrow_mut();
            (engine.is_alive(), engine.waited())
        };
        if !is_alive {
            messages.push(CRASHED.into());
        } else if waited >= PATIENCE {
            let text = if self.is_ready() { STUCK } else { SLOW_START };
            messages.push(text.into());
        }
        if let Some(state) = self.state.borrow().as_ref() {
            messages.extend(state.refusal.clone());
            messages.extend(state.snapshot.settings_problem.clone());
        }
        messages.extend(self.plugin_notice());
        messages
    }

    fn plugin_notice(&self) -> Option<String> {
        self.plugins.try_borrow().ok()?.notice()
    }

    /// Shows the first message the user has not closed.
    fn show_notice(&self) {
        let messages = self.messages();
        let mut dismissed = self.dismissed.borrow_mut();
        dismissed.retain(|text| messages.contains(text));
        let shown = messages.iter().find(|text| !dismissed.contains(text));
        let shown = shown.map(String::as_str).unwrap_or_default();
        self.desk().set_notice(shown.into());
    }

    /// Closes the message on show until it stops being true or another comes.
    fn dismiss_notice(&self) {
        let shown = self.desk().get_notice().to_string();
        if self.plugin_notice().as_ref() == Some(&shown) {
            self.on_plugins(PluginSide::dismiss);
        }
        self.dismissed.borrow_mut().push(shown);
        self.show_notice();
        if !self.is_ready() {
            // Only the mixer's own messages have to be closed there too.
            return;
        }
        self.change(|m| {
            m.dismiss_settings_problem();
            Ok(())
        });
    }

    /// Takes a new state from the mixer thread. False when there is none.
    fn pull(&self) -> bool {
        let Some(state) = self.engine.borrow_mut().news() else {
            return false;
        };
        *self.state.borrow_mut() = Some(state);
        // The engine only hands out states that include every change so far.
        *self.pending.borrow_mut() = Pending::default();
        self.desk().set_ready(true);
        self.refresh();
        true
    }

    /// Writes the whole state to the window. Slint redraws only what differs.
    fn refresh(&self) {
        let state = self.state.borrow();
        let Some(state) = state.as_ref() else { return };
        let snapshot = &state.snapshot;
        let mic = &snapshot.mic;
        let desk = self.desk();
        let pending = &*self.pending.borrow();
        let problem = view::mic_problem(mic, pending);
        let switch = view::switch(mic.is_on, !problem.is_empty(), pending.mic);
        desk.set_mic(self.with_plugins(state, view::mic(mic)));
        desk.set_mic_on(switch.is_lit);
        desk.set_mic_armed(switch.is_armed);
        desk.set_mic_stopping(pending.mic == Some(false));
        desk.set_mic_problem(problem.into());
        desk.set_mic_advice(view::mic_advice(mic, pending).into());
        desk.set_mic_input(view::mic_input(mic).into());

        sync(&self.lists.presets, view::presets(state));
        sync(&self.lists.models, view::models(state));
        sync(&self.lists.compute, view::compute(state));
        let noise = mic.strip.config.noise;
        desk.set_noise_delay(view::noise_delay(state).into());
        desk.set_room_on(noise.room_profile);
        desk.set_room_amount(noise.room_amount);
        desk.set_model_on(noise.model != NeuralModel::None);
        desk.set_model_amount(noise.model_amount);
        let (button, enabled, note) = view::room(mic);
        desk.set_room_button(button.into());
        desk.set_room_button_enabled(enabled);
        desk.set_room_note(note.into());

        let has_problem = snapshot.apps_problem.is_some();
        let switch = view::switch(snapshot.apps_on, has_problem, pending.apps);
        desk.set_apps_on(switch.is_lit);
        desk.set_apps_armed(switch.is_armed);
        desk.set_apps_can_retry(snapshot.apps_on && has_problem && pending.apps.is_none());
        desk.set_apps_problem(snapshot.apps_problem.as_deref().unwrap_or_default().into());
        desk.set_output(view::output(snapshot).into());
        let apps = view::apps(snapshot).into_iter();
        let apps: Vec<_> = apps.map(|a| self.with_plugins(state, a)).collect();
        if self.lists.app_levels.row_count() != apps.len() {
            self.lists.app_levels.set_vec(vec![0.0; apps.len()]);
        }
        sync(&self.lists.apps, apps);

        let (adjusting, config) = view::adjusted(snapshot, self.selected.get());
        self.selected.set(adjusting.key);
        desk.set_selected(adjusting.key);
        desk.set_adjusting(adjusting);
        sync(&self.lists.knobs, view::knobs(config));

        desk.set_delay(view::delay(mic, pending).into());
        desk.set_app_delay(view::app_delay(snapshot).into());
        self.show_notice();
    }

    /// Adds a strip's plugins to what the mixer knows about it.
    fn with_plugins(&self, state: &State, strip: StripView) -> StripView {
        let id = view::strip_id(&state.snapshot, strip.key);
        let (Some(id), Ok(mut side)) = (id, self.plugins.try_borrow_mut()) else {
            return strip;
        };
        let (plugins, plugin_problem) = side.strip(strip.key, id);
        StripView {
            plugins,
            plugin_problem,
            ..strip
        }
    }

    /// Does something with the plugins. A plugin may run the event loop while
    /// it loads or opens its window; a press or timer in there does nothing.
    fn on_plugins(&self, action: impl FnOnce(&mut PluginSide)) {
        if let Ok(mut side) = self.plugins.try_borrow_mut() {
            action(&mut side);
        }
        self.refresh();
    }

    fn tick_plugins(&self) {
        let Ok(mut side) = self.plugins.try_borrow_mut() else {
            return;
        };
        side.tick();
        if let Some(news) = side.scan_news() {
            self.show_scan(news);
        }
    }

    fn show_scan(&self, scan: ScanView) {
        sync(&self.lists.found, scan.found);
        sync(&self.lists.unusable, scan.unusable);
        self.desk().set_scanning(scan.is_running);
        self.desk().set_scan_note(scan.note.into());
    }

    fn scan(&self, again: bool) {
        self.on_plugins(|side| {
            side.scan(again);
            self.show_scan(side.scan_view());
        });
    }

    /// The lists behind the two pickers. Rebuilt only when a device came or
    /// went, so an open list keeps its place.
    fn list_devices(&self) {
        let lists = self.read(|s| (view::mics(&s.snapshot.mic), view::outputs(&s.snapshot)));
        let Some((mics, outputs)) = lists else { return };
        let desk = self.desk();
        let differs = |shown: ModelRc<slint::SharedString>, names: &[String]| {
            !shown.iter().eq(names.iter().map(String::as_str))
        };
        if differs(desk.get_mic_inputs(), &mics) {
            desk.set_mic_inputs(view::strings(mics));
        }
        if differs(desk.get_outputs(), &outputs) {
            desk.set_outputs(view::strings(outputs));
        }
    }

    /// Moves the meters. A meter at rest sets nothing, so nothing is redrawn.
    fn move_meters(&self) {
        let is_busy = self.engine.borrow_mut().waited() > BUSY;
        let direct = self.read(|s| is_busy.then(|| view::levels(&s.snapshot)));
        let levels: Levels = match direct.flatten() {
            Some(levels) => levels,
            None => self.engine.borrow().levels(),
        };
        let mic = self.mic_needle.get().moved(levels.mic);
        self.mic_needle.set(mic);
        self.desk().set_mic_level(mic.position());

        let mut needles = self.app_needles.borrow_mut();
        needles.retain(|number, _| levels.apps.iter().any(|(n, _)| n == number));
        for (number, level) in levels.apps {
            let needle = needles.entry(number).or_default();
            *needle = needle.moved(level);
        }
        let shown = self.read(|s| s.snapshot.apps.iter().map(|a| a.number).collect::<Vec<_>>());
        let shown = shown.unwrap_or_default();
        for (row, number) in shown.iter().enumerate() {
            let position = needles.get(number).copied().unwrap_or_default().position();
            let rows = &self.lists.app_levels;
            if rows.row_data(row).is_some_and(|l| l != position) {
                rows.set_row_data(row, position);
            }
        }
    }

    /// What the window does while someone can see it.
    fn animate(&self) {
        if self.pull() {
            self.list_devices();
        }
        self.show_notice();
        self.move_meters();
        self.tick_plugins();
    }

    /// Looks after the slow numbers and whether the window can be seen.
    fn tick(&self) {
        #[cfg(target_os = "macos")]
        self.covered.set(crate::macos::is_covered());
        #[cfg(windows)]
        self.covered
            .set(crate::windows::is_covered(self.window.window()));
        self.watch_visibility();
        if !self.meters.running() {
            // Saved plugins also play while the window is closed.
            self.tick_plugins();
            return;
        }
        let desk = self.desk();
        let dropouts = self.read(|state| {
            let strip = &state.snapshot.mic.strip;
            let failures = strip.noise_failures;
            let misses_blocks = failures > self.noise_failures_seen.replace(failures);
            let count = view::dropout_count(&state.snapshot);
            view::dropouts(count, misses_blocks, strip.noise_problem.as_deref())
        });
        desk.set_dropouts(dropouts.unwrap_or_default().into());
        desk.set_cpu(view::cpu(self.cpu.borrow_mut().sample()).into());
    }

    /// Runs the meter timer only while someone can see the meters.
    fn watch_visibility(&self) {
        let window = self.window.window();
        let seen = window.is_visible() && !window.is_minimized() && !self.covered.get();
        if seen && !self.meters.running() {
            self.engine.borrow_mut().set_watched(true);
            self.meters.restart();
        } else if !seen && self.meters.running() {
            self.engine.borrow_mut().set_watched(false);
            self.meters.stop();
        }
    }
}

impl DeskWindow {
    /// Builds the window for a running mixer, which must use the board of
    /// `plugins`. Shows nothing yet.
    ///
    /// # Errors
    /// Fails when Slint cannot create a window.
    pub fn new(engine: Engine, plugins: Plugins) -> Result<Self, PlatformError> {
        let inner = Rc::new(Inner {
            window: MixerWindow::new()?,
            plugins: RefCell::new(PluginSide::new(plugins)),
            engine: RefCell::new(engine),
            state: RefCell::default(),
            pending: RefCell::default(),
            dismissed: RefCell::default(),
            lists: Lists::default(),
            selected: Cell::new(view::MIC_KEY),
            mic_needle: Cell::default(),
            app_needles: RefCell::default(),
            cpu: RefCell::default(),
            noise_failures_seen: Cell::default(),
            meters: Timer::default(),
            ticks: Timer::default(),
            covered: Cell::new(false),
        });
        let desk = inner.desk();
        desk.set_apps(ModelRc::from(inner.lists.apps.clone()));
        desk.set_app_levels(ModelRc::from(inner.lists.app_levels.clone()));
        desk.set_knobs(ModelRc::from(inner.lists.knobs.clone()));
        desk.set_presets(ModelRc::from(inner.lists.presets.clone()));
        desk.set_models(ModelRc::from(inner.lists.models.clone()));
        desk.set_compute(ModelRc::from(inner.lists.compute.clone()));
        desk.set_found(ModelRc::from(inner.lists.found.clone()));
        desk.set_unusable(ModelRc::from(inner.lists.unusable.clone()));
        let ruler = inner.window.global::<Ruler>();
        ruler.set_zero(ruler_position(0.0));
        let marks: Vec<f32> = RULER_MARKS.map(ruler_position).into();
        ruler.set_marks(ModelRc::new(VecModel::from(marks)));

        let window = Self(inner);
        window.connect_strips();
        window.connect_plugins();
        window.connect_mic();
        window.connect_window();
        window.start_timers();
        Ok(window)
    }

    /// The generated window, for tests and screenshots.
    #[must_use]
    pub fn window(&self) -> &slint::Window {
        self.0.window.window()
    }

    /// Shows the window in front of all others and wakes the meters.
    ///
    /// # Errors
    /// Fails when the system cannot show a window.
    pub fn show(&self) -> Result<(), PlatformError> {
        let window = self.window();
        let was_shown = window.is_visible();
        self.0.window.show()?;
        if !was_shown {
            self.0.covered.set(false);
        }
        // Slint does nothing for a window that is minimised or behind others.
        window.set_minimized(false);
        window.with_winit_window(|window| window.focus_window());
        #[cfg(target_os = "macos")]
        crate::macos::raise_window();
        self.0.watch_visibility();
        self.0.tick();
        Ok(())
    }

    /// Hides the window. Audio keeps running and the meters rest.
    ///
    /// # Errors
    /// Fails when the system cannot hide it.
    pub fn hide(&self) -> Result<(), PlatformError> {
        self.0.window.hide()?;
        self.0.watch_visibility();
        Ok(())
    }

    /// Runs `action` on the mixer thread. The result shows once it is done.
    pub fn with_mixer(&self, action: impl FnOnce(&mut Mixer) + Send + 'static) {
        self.0.change(|mixer| {
            action(mixer);
            Ok(())
        });
    }

    /// Waits until the window shows every change asked for so far. For tests
    /// and screenshots: it blocks. False when the mixer took over 10 seconds.
    #[must_use]
    pub fn settle(&self) -> bool {
        self.0.change(|_| Ok(()));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.0.pull() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.0.list_devices();
        true
    }

    /// The message in the bar above the effects. Empty when there is none.
    #[must_use]
    pub fn notice(&self) -> String {
        self.0.desk().get_notice().into()
    }

    /// True while the meters are being updated.
    #[must_use]
    pub fn are_meters_running(&self) -> bool {
        self.0.meters.running()
    }

    /// Opens the page with the licence and credits.
    pub fn show_about(&self) {
        self.0.desk().set_about_open(true);
    }

    fn connect_strips(&self) {
        let desk = self.0.desk();
        let me = Rc::downgrade(&self.0);
        macro_rules! on {
            ($connect:ident, |$inner:ident $(, $arg:ident)*| $body:expr) => {{
                let me = me.clone();
                desk.$connect(move |$($arg),*| {
                    if let Some($inner) = me.upgrade() {
                        $body;
                    }
                });
            }};
        }
        on!(on_select, |inner, key| inner.edit(key, |c| c));
        on!(on_volume, |inner, key, to| inner
            .edit(key, |c| c.with_volume(to)));
        on!(on_mute, |inner, key| inner.edit(key, |c| {
            let to = !c.is_muted();
            c.with_mute(to)
        }));
        on!(on_effect, |inner, key, effect| {
            if let Some(effect) = at(&Effect::ALL, effect) {
                inner.edit(key, |c| {
                    let to = !c.is_on(effect);
                    c.with(effect, to)
                });
            }
        });
        on!(on_knob, |inner, number, to| {
            let knob = usize::try_from(number).ok().and_then(|n| KNOBS.get(n));
            if let Some(knob) = knob {
                inner.edit(inner.selected.get(), |c| c.turned(knob, to));
            }
        });
        on!(on_toggle_apps, |inner| {
            let pending = inner.pending.borrow().apps;
            let to = inner.read(|s| view::pressed(s.snapshot.apps_on, pending));
            to.into_iter().for_each(|to| inner.turn_apps(to));
        });
        // Turning on what is on tries again.
        on!(on_retry_apps, |inner| {
            let is_on = inner.read(|s| s.snapshot.apps_on) == Some(true);
            if is_on && inner.pending.borrow().apps.is_none() {
                inner.turn_apps(true);
            }
        });
        on!(on_choose_output, |inner, row| {
            if let Some(target) = inner.read(|s| output_at(s, row)) {
                inner.change(move |m| {
                    let done = target.is_some_and(|t| m.set_output(t));
                    done.then_some(())
                        .ok_or("That output cannot be used for apps.".into())
                });
            }
        });
        on!(on_dismiss_notice, |inner| inner.dismiss_notice());
    }

    fn connect_plugins(&self) {
        let desk = self.0.desk();
        let me = Rc::downgrade(&self.0);
        macro_rules! on {
            ($connect:ident, $action:expr) => {{
                let me = me.clone();
                desk.$connect(move |number| {
                    if let Some(inner) = me.upgrade() {
                        inner.on_plugins(|side| $action(side, number));
                    }
                });
            }};
        }
        on!(on_bypass_plugin, PluginSide::toggle_bypass);
        on!(on_raise_plugin, PluginSide::raise);
        on!(on_remove_plugin, PluginSide::remove);
        on!(on_retry_plugin, PluginSide::retry);
        on!(on_open_plugin, PluginSide::open);
        let inner = me.clone();
        desk.on_open_adding(move || {
            if let Some(inner) = inner.upgrade() {
                inner.scan(false);
                inner.desk().set_adding(true);
            }
        });
        let inner = me.clone();
        desk.on_scan_again(move || {
            if let Some(inner) = inner.upgrade() {
                inner.scan(true);
            }
        });
        desk.on_add_plugin(move |line| {
            let Some(inner) = me.upgrade() else { return };
            let key = inner.selected.get();
            let strip = inner.read(|state| view::strip_id(&state.snapshot, key));
            if let Some(strip) = strip.flatten() {
                inner.on_plugins(|side| side.add(&strip, line));
            }
            inner.desk().set_adding(false);
        });
    }

    fn connect_mic(&self) {
        let desk = self.0.desk();
        let me = Rc::downgrade(&self.0);
        macro_rules! on {
            ($connect:ident, |$inner:ident $(, $arg:ident)*| $body:expr) => {{
                let me = me.clone();
                desk.$connect(move |$($arg),*| {
                    if let Some($inner) = me.upgrade() {
                        $body;
                    }
                });
            }};
        }
        /// Edits one of the mic's noise settings.
        macro_rules! noise {
            ($inner:ident, $noise:ident => $field:ident = $value:expr) => {
                $inner.configure(view::MIC_KEY, |mut config| {
                    let $noise = &mut config.noise;
                    $noise.$field = $value;
                    config
                })
            };
        }
        on!(on_toggle_mic, |inner| {
            let pending = inner.pending.borrow().mic;
            let to = inner.read(|s| view::pressed(s.snapshot.mic.is_on, pending));
            to.into_iter().for_each(|to| inner.turn_mic(to));
        });
        // Turning on what is on tries again.
        on!(on_retry_mic, |inner| {
            let is_on = inner.read(|s| s.snapshot.mic.is_on) == Some(true);
            if is_on && inner.pending.borrow().mic.is_none() {
                inner.turn_mic(true);
            }
        });
        on!(on_choose_mic, |inner, row| {
            if let Some(input) = inner.read(|s| input_at(s, row)).flatten() {
                inner.change(move |m| {
                    m.choose_mic(input);
                    Ok(())
                });
            }
        });
        on!(on_choose_preset, |inner, row| {
            // Part of the window's own copy at once, or the next edit would send
            // the old noise settings back.
            let menu = inner.read(|s| s.menu.clone());
            if let Some((preset, menu)) = at(&Preset::ALL, row).zip(menu) {
                inner.configure(view::MIC_KEY, |mut config| {
                    if let Some(noise) = menu.choose(preset, config.noise) {
                        config.noise = noise;
                    }
                    config
                });
            }
        });
        on!(on_choose_model, |inner, row| {
            if let Some(model) = inner.read(view::offered).and_then(|m| at(&m, row)) {
                noise!(inner, noise => model = model);
            }
        });
        on!(on_choose_compute, |inner, row| {
            if let Some((target, _)) = at(&COMPUTE, row) {
                noise!(inner, noise => compute = target);
            }
        });
        on!(
            on_toggle_room,
            |inner| noise!(inner, noise => room_profile = !noise.room_profile)
        );
        on!(
            on_set_room_amount,
            |inner, to| noise!(inner, noise => room_amount = to)
        );
        on!(
            on_set_model_amount,
            |inner, to| noise!(inner, noise => model_amount = to)
        );
        on!(on_sample_room, |inner| if inner.is_ready() {
            inner.change(Mixer::sample_room);
        });
    }

    fn connect_window(&self) {
        let window = self.window();
        let me = Rc::downgrade(&self.0);
        window.on_close_requested(move || {
            if let Some(inner) = me.upgrade() {
                inner.engine.borrow_mut().set_watched(false);
                inner.meters.stop();
            }
            CloseRequestResponse::HideWindow
        });
        let me = Rc::downgrade(&self.0);
        window.on_winit_window_event(move |_, event| {
            if let (WindowEvent::Occluded(covered), Some(inner)) = (event, me.upgrade()) {
                inner.covered.set(*covered);
                #[cfg(target_os = "macos")]
                crate::macos::match_frame_colours();
                inner.watch_visibility();
            }
            EventResult::Propagate
        });
    }

    fn start_timers(&self) {
        let me = Rc::downgrade(&self.0);
        let meters = &self.0.meters;
        meters.start(TimerMode::Repeated, METER_PERIOD, move || {
            if let Some(inner) = me.upgrade() {
                inner.animate();
            }
        });
        meters.stop();
        let me = Rc::downgrade(&self.0);
        self.0
            .ticks
            .start(TimerMode::Repeated, TICK_PERIOD, move || {
                if let Some(inner) = me.upgrade() {
                    inner.tick();
                }
            });
    }
}
