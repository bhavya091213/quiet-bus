//! Pretend plugins that change nothing.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use quietbus_mixer::{PluginClass, PluginError, PluginInstance, PluginLibrary, ScanResult};
use quietbus_plugins::host::{
    Activated, AudioConfig, ParameterInfo, PluginProcessor, ProcessError, Requests,
};

/// Name, maker and delay in frames.
const PLUGINS: [(&str, &str, usize); 3] = [
    ("Warm Tape", "Example Audio", 0),
    ("Clear Voice Linear Phase EQ", "Example Audio", 960),
    ("Broken Echo", "Sample Sounds", 0),
];
const BROKEN: &str = "Broken Echo";

/// A pretend plugin folder: two that work, one that cannot be loaded and one
/// that crashes the scanner.
#[derive(Clone, Copy, Debug, Default)]
pub struct FakePlugins;

impl PluginLibrary for FakePlugins {
    fn files(&self) -> Vec<PathBuf> {
        let names = PLUGINS.iter().map(|(name, ..)| *name).chain(["Old Reverb"]);
        names
            .map(|n| PathBuf::from(format!("/fake/{n}.vst3")))
            .collect()
    }

    fn scan(&self, file: &Path) -> ScanResult {
        let stem = file.file_stem().and_then(|s| s.to_str());
        let mut plugins = PLUGINS.iter().zip(1..);
        let Some(((name, vendor, _), number)) = plugins.find(|((n, ..), _)| Some(*n) == stem)
        else {
            return ScanResult::Crashed;
        };
        ScanResult::Found(vec![PluginClass {
            id: [number; 16],
            name: (*name).into(),
            vendor: (*vendor).into(),
            version: "1.0".into(),
            is_effect: true,
        }])
    }

    fn open(
        &self,
        _file: &Path,
        class: &PluginClass,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        let known = PLUGINS.iter().find(|(name, ..)| *name == class.name);
        match known {
            Some((name, _, delay)) if *name != BROKEN => Ok(Box::new(FakePlugin {
                name,
                delay: *delay,
            })),
            _ => Err(PluginError::Load("the file is damaged".into())),
        }
    }
}

struct FakePlugin {
    name: &'static str,
    delay: usize,
}

struct Copying;

impl PluginProcessor for Copying {
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), ProcessError> {
        for (to, from) in output.iter_mut().zip(input) {
            *to = *from;
        }
        Ok(())
    }
}

impl PluginInstance for FakePlugin {
    fn name(&self) -> &str {
        self.name
    }

    fn activate(&mut self, _config: AudioConfig) -> Result<Activated, PluginError> {
        Ok(Activated {
            processor: Box::new(Copying),
            latency_frames: self.delay,
        })
    }

    fn deactivate(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    fn parameters(&self) -> Vec<ParameterInfo> {
        Vec::new()
    }

    fn parameter(&self, _id: u32) -> f64 {
        0.0
    }

    fn set_parameter(&mut self, id: u32, _value: f64) -> Result<(), PluginError> {
        Err(PluginError::Parameter(id))
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        Ok(vec![1])
    }

    fn restore_state(&mut self, _state: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }

    fn take_requests(&mut self) -> Requests {
        Requests::default()
    }

    #[allow(unsafe_code)]
    unsafe fn open_editor(&mut self, _parent: *mut c_void) -> Result<(u32, u32), PluginError> {
        Ok((480, 280))
    }

    fn close_editor(&mut self) {}
}
