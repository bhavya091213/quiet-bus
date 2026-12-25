//! The main-thread half: owns every plugin.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quietbus_plugins::vst3::PluginClass;
use quietbus_plugins::Fault;

use super::{PluginBoard, PluginLibrary, SavedPlugin};
use crate::strip::StripId;
use guard::Guard;
use marker::{Identity, Marker};
use strip::{DeskStrip, Entry, Stage};

mod guard;
mod marker;
mod strip;

/// A plugin that ran this long after it started is not blamed for a crash.
const TRIAL: Duration = Duration::from_secs(10);

/// Names a plugin on the desk until it is removed, also after it moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PluginId(u64);

/// How a plugin is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginCondition {
    /// It is loaded on one of the next ticks.
    Loading,
    /// It plays whenever its strip does.
    Ready,
    /// It broke while playing. Audio passes it by until [`PluginDesk::retry`].
    Faulted(Fault),
    /// It keeps asking for restarts, which are no longer followed.
    KeepsRestarting,
    /// Quietbus crashed while it was starting. It is only loaded again by
    /// [`PluginDesk::retry`].
    Held,
    /// It could not be used, and why. Its settings are kept.
    Broken(String),
}

/// What a window shows for one plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginInfo {
    /// Which plugin.
    pub id: PluginId,
    /// Name to show.
    pub name: String,
    /// Who made it, or empty.
    pub vendor: String,
    /// The user switched it off.
    pub bypass: bool,
    /// Delay it adds, bypassed or not. Zero until it was prepared.
    pub delay_frames: usize,
    /// The same in milliseconds.
    pub delay_ms: f32,
    /// How it is doing.
    pub condition: PluginCondition,
    /// Its own window is open.
    pub has_editor: bool,
}

/// Something the window must do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskEvent {
    /// Resize the view that holds the editor to this width and height.
    EditorResized(PluginId, u32, u32),
    /// The plugin closed. Its view can go.
    EditorClosed(PluginId),
}

/// Loads, prepares and edits the plugins of all strips. Make it on the main
/// thread, call [`PluginDesk::tick`] with every meter refresh, and drop it
/// before the mixer, so that the mixer can save the last plugin settings.
pub struct PluginDesk {
    board: Arc<PluginBoard>,
    library: Arc<dyn PluginLibrary>,
    strips: Vec<DeskStrip>,
    marker: Option<Marker>,
    /// Plugins that were starting when Quietbus crashed.
    blamed: Vec<Identity>,
    problem: Option<String>,
    next_id: u64,
}

impl PluginDesk {
    /// `marker` is a file of the desk's own, best kept beside the settings. It
    /// names the plugins that are starting. Without it, a plugin that crashes
    /// Quietbus is loaded again at every start.
    #[must_use]
    pub fn new(
        board: Arc<PluginBoard>,
        library: Arc<dyn PluginLibrary>,
        marker: Option<PathBuf>,
    ) -> Self {
        let (marker, found) = marker.map(Marker::open).unzip();
        let (blamed, problem) = match found.unwrap_or_else(|| Ok(Vec::new())) {
            Ok(blamed) => (blamed, None),
            Err(error) => (
                Vec::new(),
                Some(format!(
                    "Quietbus could not check whether a plugin crashed it: {error}."
                )),
            ),
        };
        Self {
            board,
            library,
            strips: Vec::new(),
            marker,
            blamed,
            problem,
            next_id: 0,
        }
    }

    /// Follows the mixer and the plugins, and loads one plugin at most.
    pub fn tick(&mut self) -> Vec<DeskEvent> {
        self.tick_with(&Instant::now)
    }

    /// [`PluginDesk::tick`] with another clock, for tests. The clock is read
    /// more than once, because a plugin may take long to load or prepare.
    pub fn tick_with(&mut self, clock: &dyn Fn() -> Instant) -> Vec<DeskEvent> {
        let now = clock();
        self.find_strips();
        let mut events = Vec::new();
        for strip in &mut self.strips {
            strip.poll(now, &mut events);
        }
        self.load_one(clock);
        for index in 0..self.strips.len() {
            let now = clock();
            if self.strips[index].must_prepare(now) {
                self.strips[index].start_trials(now);
                self.mark(now);
                self.strips[index].prepare(&mut events);
                // It plays from now on, however long that took.
                self.strips[index].start_trials(clock());
            }
            self.strips[index].mailbox.collect();
        }
        self.mark(clock());
        events
    }

    fn find_strips(&mut self) {
        for id in self.board.strips() {
            if self.strips.iter().any(|strip| strip.id == id) {
                continue;
            }
            let Some(mailbox) = self.board.strip(&id) else {
                continue;
            };
            let saved = mailbox.saved();
            let mut strip = DeskStrip::new(id, mailbox);
            for saved in saved {
                let is_blamed = self.blamed.contains(&identity(&saved));
                let stage = if is_blamed {
                    Stage::Held
                } else {
                    Stage::Waiting
                };
                strip.entries.push(Entry::new(self.new_id(), saved, stage));
            }
            self.strips.push(strip);
        }
    }

    fn new_id(&mut self) -> PluginId {
        self.next_id += 1;
        PluginId(self.next_id)
    }

    fn load_one(&mut self, clock: &dyn Fn() -> Instant) {
        let now = clock();
        let next = self.strips.iter_mut().enumerate().find_map(|(index, s)| {
            let place = s.entries.iter().position(|e| e.stage == Stage::Waiting)?;
            s.entries[place].trial = Some(now);
            Some((index, place))
        });
        if let Some((index, place)) = next {
            self.mark(now);
            self.strips[index].load(place, self.library.as_ref());
            self.strips[index].entries[place].trial = Some(clock());
        }
    }

    /// Writes down which plugins a crash from now on would be blamed on.
    fn mark(&mut self, now: Instant) {
        let entries = self.strips.iter_mut().flat_map(|s| &mut s.entries);
        let mut names = self.blamed.clone();
        for entry in entries {
            let is_new = |at: &Instant| now.saturating_duration_since(*at) < TRIAL;
            if entry.trial.is_some_and(|at| !is_new(&at)) {
                entry.trial = None;
                // Loading it well says nothing about how it plays.
                entry.is_trusted = entry.was_prepared;
            }
            let name = identity(&entry.saved);
            if entry.trial.is_some() && !names.contains(&name) {
                names.push(name);
            }
        }
        if let Some(Err(error)) = self.marker.as_mut().map(|m| m.write(names)) {
            self.problem = Some(format!(
                "If a plugin crashes Quietbus, it will be loaded again at the next start: {error}."
            ));
        }
    }

    fn find(&mut self, id: PluginId) -> Option<(&mut DeskStrip, usize)> {
        self.strips.iter_mut().find_map(|strip| {
            let place = strip.entries.iter().position(|e| e.id == id)?;
            Some((strip, place))
        })
    }

    /// The plugins of a strip in the order they play.
    #[must_use]
    pub fn plugins(&self, strip: &StripId) -> Vec<PluginInfo> {
        let strip = self.strips.iter().find(|s| s.id == *strip);
        strip.map(DeskStrip::show).unwrap_or_default()
    }

    /// Why a whole strip plays without its plugins although they are ready.
    #[must_use]
    pub fn strip_problem(&self, strip: &StripId) -> Option<&'static str> {
        let strip = self.strips.iter().find(|s| s.id == *strip)?;
        strip.formats.has_given_up().then_some(
            "The sound format of this strip keeps changing, so it plays without its plugins.",
        )
    }

    /// Trouble with the crash marker.
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Adds a plugin at the end of a strip. It is loaded on one of the next
    /// ticks. `None` when the strip never ran, or this is no effect that can
    /// be saved.
    pub fn add(&mut self, strip: &StripId, file: &Path, class: &PluginClass) -> Option<PluginId> {
        self.find_strips();
        let saved = SavedPlugin::new(file, class).filter(|_| class.is_effect)?;
        let index = self.strips.iter().position(|s| s.id == *strip)?;
        let name = identity(&saved);
        self.blamed.retain(|blamed| *blamed != name);
        let id = self.new_id();
        let strip = &mut self.strips[index];
        strip.entries.push(Entry::new(id, saved, Stage::Waiting));
        strip.edited();
        Some(id)
    }

    /// Removes a plugin and its settings. False when it is already gone, as
    /// with every other call that names a plugin.
    pub fn remove(&mut self, id: PluginId) -> bool {
        let Some((strip, place)) = self.find(id) else {
            return false;
        };
        strip.unload(place);
        let gone = identity(&strip.entries.remove(place).saved);
        strip.edited();
        let mut left = self.strips.iter().flat_map(|s| &s.entries);
        if !left.any(|e| identity(&e.saved) == gone) {
            self.blamed.retain(|blamed| *blamed != gone);
        }
        true
    }

    /// Moves a plugin within its strip. Past the end means last.
    pub fn move_to(&mut self, id: PluginId, place: usize) -> bool {
        let found = self.find(id);
        found
            .map(|(strip, from)| strip.move_to(from, place))
            .is_some()
    }

    /// Switches a plugin off or on without a click. It keeps its delay.
    pub fn set_bypass(&mut self, id: PluginId, bypass: bool) -> bool {
        let found = self.find(id);
        found
            .map(|(strip, place)| strip.set_bypass(place, bypass))
            .is_some()
    }

    /// Tries a plugin again that is held, broken or switched off by a fault.
    pub fn retry(&mut self, id: PluginId) -> bool {
        let Some((strip, place)) = self.find(id) else {
            return false;
        };
        let name = identity(&strip.entries[place].saved);
        strip.retry(place);
        self.blamed.retain(|blamed| *blamed != name);
        true
    }

    /// Shows a plugin's own window inside a view and returns its size in
    /// pixels.
    ///
    /// # Safety
    /// `parent` must be a live `NSView` (macOS) or `HWND` (Windows) of the main
    /// thread. It must live until [`PluginDesk::close_editor`],
    /// [`DeskEvent::EditorClosed`] or the end of the desk.
    ///
    /// # Errors
    /// Says why there is no window to show.
    #[allow(unsafe_code)] // The caller must vouch for a raw window handle.
    pub unsafe fn open_editor(
        &mut self,
        id: PluginId,
        parent: *mut c_void,
    ) -> Result<(u32, u32), String> {
        let now = Instant::now();
        let (strip, place) = self.find(id).ok_or("That plugin is gone.")?;
        strip.entries[place].trial = Some(now);
        self.mark(now);
        let (strip, place) = self.find(id).ok_or("That plugin is gone.")?;
        // SAFETY: the caller makes the same promise.
        let opened = unsafe { strip.open_editor(place, parent) };
        strip.entries[place].trial = Some(Instant::now());
        opened
    }

    /// Closes a plugin's window and saves its settings.
    pub fn close_editor(&mut self, id: PluginId) -> bool {
        let Some((strip, place)) = self.find(id) else {
            return false;
        };
        strip.close_editor(place);
        strip.capture();
        true
    }

    /// Asks every plugin for its settings and hands them to the mixer.
    /// Dropping the desk does it too.
    pub fn capture(&mut self) {
        self.strips.iter_mut().for_each(DeskStrip::capture);
    }
}

fn identity(saved: &SavedPlugin) -> Identity {
    (saved.file.clone(), saved.class.clone())
}

impl Drop for PluginDesk {
    fn drop(&mut self) {
        self.capture();
        for strip in &mut self.strips {
            for place in 0..strip.entries.len() {
                strip.unload(place);
                strip.entries[place].trial = None;
            }
        }
        // Everything stopped without a crash.
        self.mark(Instant::now());
    }
}
