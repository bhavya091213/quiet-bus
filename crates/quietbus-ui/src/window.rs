//! Connects the mixer to the Slint window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, PlatformError, Timer, TimerMode,
    VecModel,
};

use crate::cpu::CpuMeter;
use crate::generated::{ChoiceView, Desk, KnobView, MixerWindow, Ruler, StripView};
use crate::meter::{ruler_position, Needle};
use crate::mixer::{Condition, Mixer};
use crate::noise::{included_models, Preset, COMPUTE};
use crate::strip::{Effect, Strip, KNOBS};
use crate::view;

/// Meters move this often while the window can be seen, and never otherwise.
const METER_PERIOD: Duration = Duration::from_millis(50);
/// How often devices, apps and the numbers at the bottom are looked at.
const TICK_PERIOD: Duration = Duration::from_secs(1);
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
}

struct Inner {
    window: MixerWindow,
    mixer: RefCell<Mixer>,
    lists: Lists,
    selected: Cell<i32>,
    mic_needle: Cell<Needle>,
    /// One per app in the mixer, present or not.
    app_needles: RefCell<Vec<Needle>>,
    cpu: RefCell<CpuMeter>,
    fallbacks_seen: Cell<u32>,
    meters: Timer,
    ticks: Timer,
    /// Hidden behind other windows, such as a game. macOS reports changes at
    /// once; `tick` looks for itself, as Windows reports nothing.
    covered: Cell<bool>,
}

/// The mixer window. Dropping it stops all audio; closing the window does not.
pub struct DeskWindow(Rc<Inner>);

/// Changes only the rows that differ.
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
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

fn strip_mut(mixer: &mut Mixer, key: i32) -> Option<&mut Strip> {
    match view::app_index(key) {
        None => Some(&mut mixer.mic.strip),
        Some(index) => mixer.apps.get_mut(index).map(|app| &mut app.strip),
    }
}

fn at<T: Copy>(list: &[T], index: i32) -> Option<T> {
    list.get(usize::try_from(index).ok()?).copied()
}

impl Inner {
    fn desk(&self) -> Desk<'_> {
        self.window.global::<Desk>()
    }

    /// Edits one strip, which also becomes the one to adjust.
    fn edit(&self, key: i32, change: impl FnOnce(&mut Strip)) {
        if let Some(strip) = strip_mut(&mut self.mixer.borrow_mut(), key) {
            change(strip);
        }
        self.selected.set(key);
        self.refresh();
    }

    fn change(&self, change: impl FnOnce(&mut Mixer)) {
        change(&mut self.mixer.borrow_mut());
        self.refresh();
    }

    /// Writes the whole state to the window. Slint redraws only what differs.
    fn refresh(&self) {
        let mixer = self.mixer.borrow();
        let desk = self.desk();
        desk.set_mic(view::mic(&mixer));
        desk.set_mic_on(mixer.is_mic_on());
        desk.set_mic_advice(view::mic_advice(&mixer).into());
        let input = mixer.chosen_mic().map(|c| c.label.as_str());
        desk.set_mic_input(input.unwrap_or("No microphone").into());

        sync(&self.lists.presets, view::presets(&mixer));
        sync(&self.lists.models, view::models(&mixer));
        sync(&self.lists.compute, view::compute(&mixer));
        let noise = mixer.mic.noise;
        desk.set_noise_delay(view::noise_delay(&mixer).into());
        desk.set_room_on(noise.room_profile);
        desk.set_room_amount(noise.room_amount);
        desk.set_model_on(view::model_on(&mixer));
        desk.set_model_amount(noise.model_amount);
        self.show_room(&mixer);

        desk.set_apps_on(mixer.are_apps_on() && !mixer.is_app_mixing_stopped());
        desk.set_apps_problem(mixer.apps_problem().unwrap_or_default().into());
        let apps = view::apps(&mixer);
        if self.lists.app_levels.row_count() != apps.len() {
            self.lists.app_levels.set_vec(vec![0.0; apps.len()]);
        }
        sync(&self.lists.apps, apps);

        let (adjusting, strip) = view::adjusted(&mixer, self.selected.get());
        self.selected.set(adjusting.key);
        desk.set_selected(adjusting.key);
        desk.set_adjusting(adjusting);
        sync(&self.lists.knobs, view::knobs(strip));
    }

    fn show_room(&self, mixer: &Mixer) {
        let (button, enabled, note) = view::room(mixer);
        let desk = self.desk();
        desk.set_room_button(button.into());
        desk.set_room_button_enabled(enabled);
        desk.set_room_note(note.into());
    }

    fn list_mics(&self) {
        let mixer = self.mixer.borrow();
        let labels = mixer.mic_choices().iter().map(|c| c.label.clone());
        self.desk().set_mic_inputs(view::strings(labels));
    }

    /// Moves the meters. A meter at rest sets nothing, so nothing is redrawn.
    fn move_meters(&self) {
        let mixer = self.mixer.borrow();
        let mic = self.mic_needle.get().moved(mixer.mic.strip.level().take());
        self.mic_needle.set(mic);
        self.desk().set_mic_level(mic.position());

        let mut needles = self.app_needles.borrow_mut();
        needles.resize(mixer.apps.len(), Needle::default());
        let mut row = 0;
        for (app, needle) in mixer.apps.iter().zip(needles.iter_mut()) {
            *needle = needle.moved(app.strip.level().take());
            if app.is_present {
                let levels = &self.lists.app_levels;
                if levels.row_data(row).is_some_and(|l| l != needle.position()) {
                    levels.set_row_data(row, needle.position());
                }
                row += 1;
            }
        }
    }

    /// Keeps the audio side up to date. Runs while the window is closed too.
    fn tick(&self) {
        let changed = self.mixer.borrow_mut().tick();
        if changed {
            self.list_mics();
        }
        #[cfg(target_os = "macos")]
        self.covered.set(crate::macos::is_covered());
        #[cfg(windows)]
        self.covered
            .set(crate::windows::is_covered(self.window.window()));
        self.watch_visibility();
        if !self.meters.running() {
            return;
        }
        self.refresh();
        let mixer = self.mixer.borrow();
        let fallbacks = mixer.noise_fallbacks();
        let is_late = fallbacks > self.fallbacks_seen.replace(fallbacks);
        let desk = self.desk();
        desk.set_delay(view::delay(mixer.mic_stats()).into());
        let apps = mixer.app_stats();
        desk.set_app_delay(view::app_delay(apps).into());
        desk.set_dropouts(view::dropouts(mixer.mic_stats(), apps, is_late).into());
        desk.set_cpu(view::cpu(self.cpu.borrow_mut().sample()).into());
    }

    /// Runs the meter timer only while someone can see the meters.
    fn watch_visibility(&self) {
        let window = self.window.window();
        let seen = window.is_visible() && !window.is_minimized() && !self.covered.get();
        if seen && !self.meters.running() {
            // Forget the peaks that nobody saw.
            self.move_meters();
            self.meters.restart();
        } else if !seen && self.meters.running() {
            self.meters.stop();
        }
    }
}

impl DeskWindow {
    /// Builds the window around `mixer`. Shows nothing yet.
    ///
    /// # Errors
    /// Fails when Slint cannot create a window.
    pub fn new(mixer: Mixer) -> Result<Self, PlatformError> {
        let inner = Rc::new(Inner {
            window: MixerWindow::new()?,
            mixer: RefCell::new(mixer),
            lists: Lists::default(),
            selected: Cell::new(view::MIC_KEY),
            mic_needle: Cell::default(),
            app_needles: RefCell::default(),
            cpu: RefCell::default(),
            fallbacks_seen: Cell::default(),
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
        let ruler = inner.window.global::<Ruler>();
        ruler.set_zero(ruler_position(0.0));
        let marks: Vec<f32> = RULER_MARKS.map(ruler_position).into();
        ruler.set_marks(ModelRc::new(VecModel::from(marks)));

        let window = Self(inner);
        window.connect_strips();
        window.connect_mic();
        window.connect_window();
        window.start_timers();
        window.0.list_mics();
        window.0.refresh();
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

    /// Runs `action` with the mixer, then shows the result.
    pub fn with_mixer(&self, action: impl FnOnce(&mut Mixer)) {
        self.0.change(action);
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
        on!(on_select, |inner, key| inner.edit(key, |_| {}));
        on!(on_volume, |inner, key, to| inner
            .edit(key, |s| s.set_volume(to)));
        on!(on_mute, |inner, key| inner
            .edit(key, |s| s.set_muted(!s.is_muted())));
        on!(on_effect, |inner, key, effect| {
            if let Some(effect) = at(&Effect::ALL, effect) {
                inner.edit(key, |s| s.set_on(effect, !s.is_on(effect)));
            }
        });
        on!(on_knob, |inner, number, to| {
            let knob = usize::try_from(number).ok().and_then(|n| KNOBS.get(n));
            if let Some(knob) = knob {
                inner.edit(inner.selected.get(), |s| s.turn(knob, to));
            }
        });
        on!(on_sent_to_cable, |inner, key| {
            if let Some(index) = view::app_index(key) {
                inner.change(|m| m.confirm_app_cable(index));
            }
        });
        on!(on_toggle_apps, |inner| inner
            // After a problem, pressing again means try again.
            .change(|m| m.set_apps_on(
                m.is_app_mixing_stopped() || !m.are_apps_on()
            )));
    }

    fn connect_mic(&self) {
        let desk = self.0.desk();
        let me = Rc::downgrade(&self.0);
        macro_rules! on {
            ($connect:ident, |$mixer:ident $(, $arg:ident)*| $body:expr) => {{
                let me = me.clone();
                desk.$connect(move |$($arg),*| {
                    if let Some(inner) = me.upgrade() {
                        inner.change(|$mixer| $body);
                    }
                });
            }};
        }
        /// Copies the noise settings, edits the copy and hands it over.
        macro_rules! noise {
            ($mixer:ident, $field:ident = $value:expr) => {{
                let mut noise = $mixer.mic.noise;
                noise.$field = $value;
                $mixer.set_noise(noise);
            }};
        }
        // After a problem, pressing again means try again.
        on!(on_toggle_mic, |m| {
            let failed = matches!(m.mic_condition(), Condition::Problem(_));
            m.set_mic_on(failed || !m.is_mic_on());
        });
        on!(on_choose_mic, |m, i| if let Ok(i) = usize::try_from(i) {
            m.choose_mic(i);
        });
        on!(on_choose_preset, |m, i| {
            let applied = at(&Preset::ALL, i).and_then(|p| p.apply(m.mic.noise, m.noise_library()));
            if let Some(noise) = applied {
                m.set_noise(noise);
            }
        });
        on!(on_choose_model, |m, i| if let Some((model, ..)) =
            at(&included_models(m.noise_library()), i)
        {
            noise!(m, model = model);
        });
        on!(
            on_choose_compute,
            |m, i| if let Some((target, _)) = at(&COMPUTE, i) {
                noise!(m, compute = target);
            }
        );
        on!(on_toggle_room, |m| noise!(
            m,
            room_profile = !m.mic.noise.room_profile
        ));
        on!(on_set_room_amount, |m, to| noise!(m, room_amount = to));
        on!(on_set_model_amount, |m, to| noise!(m, model_amount = to));
        on!(on_sample_room, |m| m.noise_library().sample_room());
    }

    fn connect_window(&self) {
        let window = self.window();
        let me = Rc::downgrade(&self.0);
        window.on_close_requested(move || {
            if let Some(inner) = me.upgrade() {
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
                inner.move_meters();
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
