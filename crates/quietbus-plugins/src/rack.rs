//! The UI-thread half: owns the plugins of one strip.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use quietbus_core::platform::StreamFormat;
use quietbus_dsp::MAX_CHANNELS;

use crate::chain::{Fault, PluginChain, SlotControl};
use crate::host::{AudioConfig, PluginError, PluginInstance};

/// Names a plugin in a rack, even after it moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotId(u64);

/// What the UI shows for one plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotInfo {
    /// Which plugin.
    pub id: SlotId,
    /// Its name.
    pub name: String,
    /// Delay it adds, bypassed or not. Zero until the rack was prepared.
    pub latency_frames: usize,
    /// The same in milliseconds.
    pub latency_ms: f32,
    /// Whether the user switched it off.
    pub bypassed: bool,
    /// Why Quietbus switched it off, if it did.
    pub fault: Option<Fault>,
}

/// Something the app must react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RackEvent {
    /// The delay or layout changed. Drop the stream, call
    /// [`PluginRack::prepare`] and start it again.
    RestartNeeded(SlotId),
    /// The plugin wants to be removed and loaded again.
    ReloadNeeded(SlotId),
    /// Resize the view that holds the editor to this width and height.
    EditorResized(SlotId, u32, u32),
    /// The plugin was switched off. Its slot now passes the audio through.
    Faulted(SlotId, Fault),
}

struct Entry {
    id: SlotId,
    plugin: Box<dyn PluginInstance>,
    control: Arc<SlotControl>,
    latency: usize,
    reported: Option<Fault>,
}

/// The plugins of one strip, in order. Create it on the UI thread and keep it
/// there. After adding, removing or moving a plugin, prepare it again.
#[derive(Default)]
pub struct PluginRack {
    entries: Vec<Entry>,
    next_id: u64,
    sample_rate: f32,
}

impl PluginRack {
    /// An empty rack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a plugin at the end.
    pub fn push(&mut self, plugin: Box<dyn PluginInstance>) -> SlotId {
        let id = SlotId(self.next_id);
        self.next_id += 1;
        self.entries.push(Entry {
            id,
            plugin,
            control: Arc::default(),
            latency: 0,
            reported: None,
        });
        id
    }

    /// Unloads a plugin. A running chain passes its audio through instead.
    ///
    /// # Errors
    /// Fails when the slot does not exist.
    pub fn remove(&mut self, id: SlotId) -> Result<(), PluginError> {
        let index = self.index(id)?;
        self.entries.remove(index);
        Ok(())
    }

    /// Moves a plugin to a new place; past the end means last.
    ///
    /// # Errors
    /// Fails when the slot does not exist.
    pub fn move_to(&mut self, id: SlotId, place: usize) -> Result<(), PluginError> {
        let index = self.index(id)?;
        let entry = self.entries.remove(index);
        self.entries.insert(place.min(self.entries.len()), entry);
        Ok(())
    }

    /// Switches a plugin off or on without a click. It keeps its delay and
    /// keeps running; only removing it saves either.
    ///
    /// # Errors
    /// Fails when the slot does not exist.
    pub fn set_bypass(&mut self, id: SlotId, bypass: bool) -> Result<(), PluginError> {
        let index = self.index(id)?;
        self.entries[index].control.bypass.store(bypass, Relaxed);
        Ok(())
    }

    /// The plugin itself, for settings, state and editor.
    ///
    /// # Errors
    /// Fails when the slot does not exist.
    pub fn plugin(&mut self, id: SlotId) -> Result<&mut dyn PluginInstance, PluginError> {
        let index = self.index(id)?;
        Ok(self.entries[index].plugin.as_mut())
    }

    /// Prepares every plugin and returns the audio half. An older chain that is
    /// still playing passes audio through from here on. Clears faults.
    ///
    /// # Errors
    /// Names the plugin that refused, so the UI can offer to remove it.
    pub fn prepare(&mut self, format: StreamFormat) -> Result<PluginChain, (SlotId, PluginError)> {
        let config = AudioConfig {
            sample_rate: format.sample_rate,
            channels: usize::from(format.channels),
        };
        let mut ready = Vec::with_capacity(self.entries.len());
        for entry in &mut self.entries {
            if !(1..=MAX_CHANNELS).contains(&config.channels) {
                let why = format!("{} channels", config.channels);
                return Err((entry.id, PluginError::Unsupported(why)));
            }
            let active = entry.plugin.activate(config).map_err(|e| (entry.id, e))?;
            entry.latency = active.latency_frames;
            // A fresh control: a fault in the old chain cannot reach this one.
            let control = SlotControl::default();
            let bypass = entry.control.bypass.load(Relaxed);
            control.bypass.store(bypass, Relaxed);
            entry.control = Arc::new(control);
            entry.reported = None;
            ready.push((active, Arc::clone(&entry.control)));
        }
        self.sample_rate = config.sample_rate;
        Ok(PluginChain::new(ready, config.channels, config.sample_rate))
    }

    /// Collects what happened. Call it regularly from the UI, for example with
    /// every meter refresh.
    pub fn poll(&mut self) -> Vec<RackEvent> {
        let mut events = Vec::new();
        for entry in &mut self.entries {
            let asked = entry.plugin.take_requests();
            if asked.reload {
                events.push(RackEvent::ReloadNeeded(entry.id));
            } else if asked.restart {
                events.push(RackEvent::RestartNeeded(entry.id));
            }
            if let Some((width, height)) = asked.editor_size {
                events.push(RackEvent::EditorResized(entry.id, width, height));
            }
            let fault = entry.control.fault();
            if fault != entry.reported {
                entry.reported = fault;
                events.extend(fault.map(|f| RackEvent::Faulted(entry.id, f)));
            }
        }
        events
    }

    /// Every plugin in order, with its delay.
    #[must_use]
    pub fn slots(&self) -> Vec<SlotInfo> {
        let show = |entry: &Entry| SlotInfo {
            id: entry.id,
            name: entry.plugin.name().to_owned(),
            latency_frames: entry.latency,
            latency_ms: entry.latency as f32 * 1_000.0 / self.sample_rate.max(1.0),
            bypassed: entry.control.bypass.load(Relaxed),
            fault: entry.control.fault(),
        };
        self.entries.iter().map(show).collect()
    }

    fn index(&self, id: SlotId) -> Result<usize, PluginError> {
        let found = self.entries.iter().position(|e| e.id == id);
        found.ok_or(PluginError::NoSuchSlot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{Activated, ParameterInfo, PluginProcessor, ProcessError, Requests};

    struct Silent;

    impl PluginProcessor for Silent {
        fn process(&mut self, _: &[f32], _: &mut [f32]) -> Result<(), ProcessError> {
            Ok(())
        }
    }

    /// Has one request waiting.
    struct Asking(Requests);

    #[allow(unsafe_code)] // Only to match the trait.
    impl PluginInstance for Asking {
        fn name(&self) -> &str {
            "Asking"
        }
        fn activate(&mut self, _: AudioConfig) -> Result<Activated, PluginError> {
            Ok(Activated {
                processor: Box::new(Silent),
                latency_frames: 0,
            })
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
            Ok(Vec::new())
        }
        fn restore_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
            Ok(())
        }
        fn take_requests(&mut self) -> Requests {
            std::mem::take(&mut self.0)
        }
        unsafe fn open_editor(
            &mut self,
            _: *mut std::ffi::c_void,
        ) -> Result<(u32, u32), PluginError> {
            Err(PluginError::Unsupported("no editor".into()))
        }
        fn close_editor(&mut self) {}
    }

    #[test]
    fn preparing_keeps_the_wish_for_another_window_size() {
        let mut rack = PluginRack::new();
        let id = rack.push(Box::new(Asking(Requests {
            editor_size: Some((640, 480)),
            ..Requests::default()
        })));
        let format = StreamFormat {
            sample_rate: 48_000.0,
            channels: 2,
        };
        assert!(rack.prepare(format).is_ok());
        assert_eq!(rack.poll(), [RackEvent::EditorResized(id, 640, 480)]);
        assert!(rack.poll().is_empty());
    }
}
