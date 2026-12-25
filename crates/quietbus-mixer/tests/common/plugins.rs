//! Plugins that exist only in tests.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use quietbus_mixer::{PluginClass, PluginInstance, PluginLibrary, ScanResult};
use quietbus_plugins::host::{
    Activated, AudioConfig, ParameterInfo, PluginError, PluginProcessor, ProcessError, Requests,
};

/// Makes sound louder, and says it is late by `delay` frames.
pub struct FakePlugin {
    pub gain: f32,
    pub delay: usize,
}

struct Louder(f32);

impl PluginProcessor for Louder {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), ProcessError> {
        for (to, from) in output.iter_mut().zip(input) {
            *to = from * self.0;
        }
        Ok(())
    }
}

#[allow(unsafe_code)] // The trait's editor call is unsafe.
impl PluginInstance for FakePlugin {
    fn name(&self) -> &str {
        "Louder"
    }
    fn activate(&mut self, _: AudioConfig) -> Result<Activated, PluginError> {
        Ok(Activated {
            processor: Box::new(Louder(self.gain)),
            latency_frames: self.delay,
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
        Ok(self.gain.to_le_bytes().to_vec())
    }
    fn restore_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        let bytes = state.try_into().map_err(|_| PluginError::State)?;
        self.gain = f32::from_le_bytes(bytes);
        Ok(())
    }
    fn take_requests(&mut self) -> Requests {
        Requests::default()
    }
    unsafe fn open_editor(&mut self, _: *mut c_void) -> Result<(u32, u32), PluginError> {
        Err(PluginError::Unsupported("no window".into()))
    }
    fn close_editor(&mut self) {}
}

pub fn class() -> PluginClass {
    PluginClass {
        id: *b"\x00\xffquietbus-tests",
        name: "Louder".into(),
        vendor: "Nobody".into(),
        version: "1.2".into(),
        is_effect: true,
    }
}

/// Has one good file. Every other file is broken.
pub struct FakeLibrary;

const GOOD: &str = "/plugins/Louder.vst3";

impl PluginLibrary for FakeLibrary {
    fn files(&self) -> Vec<PathBuf> {
        vec![GOOD.into(), "/plugins/Broken.vst3".into()]
    }
    fn scan(&self, file: &Path) -> ScanResult {
        if file == Path::new(GOOD) {
            ScanResult::Found(vec![class()])
        } else {
            ScanResult::Crashed
        }
    }
    fn open(
        &self,
        file: &Path,
        wanted: &PluginClass,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if file == Path::new(GOOD) && wanted.id == class().id {
            Ok(Box::new(FakePlugin {
                gain: 2.0,
                delay: 0,
            }))
        } else {
            Err(PluginError::Load("it is not there".into()))
        }
    }
}
