//! The plugins of one strip.

use std::ffi::c_void;
use std::path::Path;
use std::time::Instant;

use quietbus_plugins::{PluginRack, RackEvent, SlotId};

use super::{DeskEvent, Guard, PluginCondition, PluginId, PluginInfo};
use crate::plugins::{Offered, PluginLibrary, SavedPlugin, StripPlugins};
use crate::strip::StripId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Waiting,
    Held,
    Broken(String),
    Loaded(SlotId),
}

pub(super) struct Entry {
    pub(super) id: PluginId,
    pub(super) saved: SavedPlugin,
    pub(super) stage: Stage,
    /// When it last started something that may crash.
    pub(super) trial: Option<Instant>,
    /// It was prepared since it was loaded.
    pub(super) was_prepared: bool,
    /// It survived a trial since it was prepared, so preparing it again for
    /// another plugin's sake does not make it a suspect.
    pub(super) is_trusted: bool,
    requests: Guard,
    must_reload: bool,
    has_editor: bool,
}

impl Entry {
    pub(super) fn new(id: PluginId, saved: SavedPlugin, stage: Stage) -> Self {
        Self {
            id,
            saved,
            stage,
            trial: None,
            was_prepared: false,
            is_trusted: false,
            requests: Guard::default(),
            must_reload: false,
            has_editor: false,
        }
    }

    fn slot(&self) -> Option<SlotId> {
        match self.stage {
            Stage::Loaded(slot) => Some(slot),
            _ => None,
        }
    }
}

pub(super) struct DeskStrip {
    pub(super) id: StripId,
    pub(super) mailbox: StripPlugins,
    pub(super) entries: Vec<Entry>,
    /// Holds the loaded entries, in the same order.
    rack: PluginRack,
    /// The rack changed since its last chain.
    is_changed: bool,
    /// Streams that started without a chain.
    pub(super) formats: Guard,
    seen_streams: u64,
    was_prepared: bool,
}

impl DeskStrip {
    pub(super) fn new(id: StripId, mailbox: StripPlugins) -> Self {
        Self {
            id,
            mailbox,
            entries: Vec::new(),
            rack: PluginRack::new(),
            is_changed: false,
            formats: Guard::default(),
            seen_streams: 0,
            was_prepared: false,
        }
    }

    pub(super) fn poll(&mut self, now: Instant, events: &mut Vec<DeskEvent>) {
        for event in self.rack.poll() {
            let (RackEvent::RestartNeeded(slot)
            | RackEvent::ReloadNeeded(slot)
            | RackEvent::EditorResized(slot, ..)
            | RackEvent::Faulted(slot, _)) = event;
            let Some(entry) = self.entries.iter_mut().find(|e| e.slot() == Some(slot)) else {
                continue;
            };
            match event {
                RackEvent::RestartNeeded(_) => entry.requests.ask(now),
                RackEvent::ReloadNeeded(_) => {
                    entry.must_reload = true;
                    entry.requests.ask(now);
                }
                RackEvent::EditorResized(_, width, height) => {
                    events.push(DeskEvent::EditorResized(entry.id, width, height));
                }
                // Shown by its condition.
                RackEvent::Faulted(..) => {}
            }
        }
        for place in 0..self.entries.len() {
            if !self.entries[place].requests.take_due(now) {
                continue;
            }
            self.is_changed = true;
            if std::mem::take(&mut self.entries[place].must_reload) {
                self.capture();
                self.close(place, events);
                self.entries[place].stage = Stage::Waiting;
            }
        }
    }

    /// Loads a waiting entry. Trouble stays with that entry.
    pub(super) fn load(&mut self, place: usize, library: &dyn PluginLibrary) {
        let saved = &self.entries[place].saved;
        let opened = saved.class().and_then(|class| {
            let state = saved.state()?;
            let say = |error| format!("{error}.");
            let mut plugin = library.open(Path::new(&saved.file), &class).map_err(say)?;
            if !state.is_empty() {
                plugin.restore_state(&state).map_err(say)?;
            }
            Ok(plugin)
        });
        self.entries[place].stage = match opened {
            Ok(plugin) => {
                let slot = self.rack.push(plugin);
                let before = self.loaded_before(place);
                // The slot was made just now, so neither call can fail.
                let _ = self.rack.move_to(slot, before);
                let _ = self.rack.set_bypass(slot, self.entries[place].saved.bypass);
                self.is_changed = true;
                self.entries[place].was_prepared = false;
                self.entries[place].is_trusted = false;
                Stage::Loaded(slot)
            }
            Err(why) => Stage::Broken(why),
        };
    }

    fn loaded_before(&self, place: usize) -> usize {
        let before = self.entries.iter().take(place);
        before.filter(|e| e.slot().is_some()).count()
    }

    /// Whether the stream needs a chain now. Waits until all plugins are
    /// loaded, so that a start restarts the stream once at most. Also waits for
    /// a stream, so that a plugin's trial covers its first sound.
    pub(super) fn must_prepare(&mut self, now: Instant) -> bool {
        let streams = self.mailbox.streams();
        let is_new = std::mem::replace(&mut self.seen_streams, streams) != streams;
        let has_plugins = self.entries.iter().any(|e| e.slot().is_some());
        if is_new && has_plugins && self.mailbox.wanted().is_some() {
            if self.was_prepared {
                self.formats.ask(now);
            } else {
                self.is_changed = true;
            }
        }
        self.is_changed |= self.formats.take_due(now);
        let is_loading = self.entries.iter().any(|e| e.stage == Stage::Waiting);
        self.is_changed && !is_loading && self.mailbox.is_running()
    }

    pub(super) fn start_trials(&mut self, now: Instant) {
        let is_suspect = |e: &&mut Entry| e.slot().is_some() && !e.is_trusted;
        for entry in self.entries.iter_mut().filter(is_suspect) {
            entry.trial = Some(now);
            entry.was_prepared = true;
        }
    }

    /// Prepares the rack and hands the chain over. A plugin that refuses is
    /// set aside with its reason, and the others play.
    pub(super) fn prepare(&mut self, events: &mut Vec<DeskEvent>) {
        let Some(format) = self.mailbox.format() else {
            return;
        };
        let chain = loop {
            match self.rack.prepare(format) {
                Ok(chain) => break chain,
                Err((slot, error)) => {
                    let place = self.entries.iter().position(|e| e.slot() == Some(slot));
                    let Some(place) = place else {
                        return;
                    };
                    self.capture();
                    self.close(place, events);
                    self.entries[place].stage = Stage::Broken(format!("{error}."));
                }
            }
        };
        self.was_prepared = true;
        self.formats.settle();
        for entry in self.entries.iter_mut().filter(|e| !e.must_reload) {
            entry.requests.settle();
        }
        // An outdated chain is made again for the new format on the next tick.
        self.is_changed = self.mailbox.offer(chain) == Offered::Outdated;
    }

    /// The user changed the list.
    pub(super) fn edited(&mut self) {
        // Whatever was no longer followed is made up for now.
        self.is_changed |=
            self.formats.has_given_up() || self.entries.iter().any(|e| e.requests.has_given_up());
        self.formats.forgive();
        for entry in &mut self.entries {
            entry.requests.forgive();
        }
        self.publish();
    }

    fn publish(&self) {
        let list = self.entries.iter().map(|e| e.saved.clone());
        self.mailbox.edit(list.collect());
    }

    /// Takes a plugin out of the rack, with its window. The playing chain
    /// passes audio through in its place.
    pub(super) fn unload(&mut self, place: usize) {
        self.close_editor(place);
        if let Some(slot) = self.entries[place].slot() {
            // Only a slot that is already gone is refused.
            let _ = self.rack.remove(slot);
            self.entries[place].stage = Stage::Waiting;
            self.is_changed = true;
        }
    }

    fn close(&mut self, place: usize, events: &mut Vec<DeskEvent>) {
        if self.entries[place].has_editor {
            events.push(DeskEvent::EditorClosed(self.entries[place].id));
        }
        self.unload(place);
    }

    pub(super) fn move_to(&mut self, from: usize, to: usize) {
        let entry = self.entries.remove(from);
        let slot = entry.slot();
        let to = to.min(self.entries.len());
        self.entries.insert(to, entry);
        if let Some(slot) = slot {
            let _ = self.rack.move_to(slot, self.loaded_before(to));
            self.is_changed |= from != to;
        }
        self.edited();
    }

    pub(super) fn set_bypass(&mut self, place: usize, bypass: bool) {
        self.entries[place].saved.bypass = bypass;
        if let Some(slot) = self.entries[place].slot() {
            let _ = self.rack.set_bypass(slot, bypass);
        }
        self.edited();
    }

    pub(super) fn retry(&mut self, place: usize) {
        if self.entries[place].slot().is_none() {
            self.entries[place].stage = Stage::Waiting;
        }
        // Preparing again clears a fault.
        self.is_changed = true;
        self.edited();
    }

    /// # Safety
    /// As [`PluginDesk::open_editor`](super::PluginDesk::open_editor).
    #[allow(unsafe_code)] // The caller must vouch for a raw window handle.
    pub(super) unsafe fn open_editor(
        &mut self,
        place: usize,
        parent: *mut c_void,
    ) -> Result<(u32, u32), String> {
        self.close_editor(place);
        let slot = self.entries[place].slot();
        let slot = slot.ok_or("This plugin is not loaded.")?;
        let plugin = self.rack.plugin(slot).map_err(|e| format!("{e}."))?;
        // SAFETY: the caller makes the same promise.
        let size = unsafe { plugin.open_editor(parent) }.map_err(|e| format!("{e}."))?;
        self.entries[place].has_editor = true;
        Ok(size)
    }

    pub(super) fn close_editor(&mut self, place: usize) {
        let slot = self.entries[place].slot();
        if std::mem::take(&mut self.entries[place].has_editor) {
            if let Some(Ok(plugin)) = slot.map(|slot| self.rack.plugin(slot)) {
                plugin.close_editor();
            }
        }
    }

    /// Copies the plugins' settings into the list. One that cannot save keeps
    /// what it had.
    pub(super) fn capture(&mut self) {
        let mut changed = false;
        for entry in &mut self.entries {
            let Some(Ok(plugin)) = entry.slot().map(|slot| self.rack.plugin(slot)) else {
                continue;
            };
            if let Ok(state) = plugin.save_state() {
                let saved = entry.saved.clone().with_state(&state);
                changed |= saved != entry.saved;
                entry.saved = saved;
            }
        }
        if changed {
            self.publish();
        }
    }

    pub(super) fn show(&self) -> Vec<PluginInfo> {
        let slots = self.rack.slots();
        let show = |entry: &Entry| {
            let slot = slots.iter().find(|s| Some(s.id) == entry.slot());
            let condition = match (&entry.stage, slot.and_then(|s| s.fault)) {
                (Stage::Waiting, _) => PluginCondition::Loading,
                (Stage::Held, _) => PluginCondition::Held,
                (Stage::Broken(why), _) => PluginCondition::Broken(why.clone()),
                (Stage::Loaded(_), Some(fault)) => PluginCondition::Faulted(fault),
                _ if entry.requests.has_given_up() => PluginCondition::KeepsRestarting,
                _ => PluginCondition::Ready,
            };
            PluginInfo {
                id: entry.id,
                name: entry.saved.name.clone(),
                vendor: entry.saved.vendor.clone(),
                bypass: entry.saved.bypass,
                delay_frames: slot.map_or(0, |s| s.latency_frames),
                delay_ms: slot.map_or(0.0, |s| s.latency_ms),
                condition,
                has_editor: entry.has_editor,
            }
        };
        self.entries.iter().map(show).collect()
    }
}
