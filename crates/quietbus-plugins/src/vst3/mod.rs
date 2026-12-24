//! Runs VST3 plugins inside this process.
#![allow(clippy::unnecessary_cast)] // C enums are signed on Windows only.

mod com;
mod module;
mod process;
mod state;

use std::ffi::c_void;
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering::*};
use std::sync::Arc;

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper, Interface};

pub use module::{classes, PluginClass};

use crate::gate::Gate;
use crate::host::{
    Activated, AudioConfig, ParameterInfo, PluginError, PluginInstance, Requests, MAX_BLOCK_FRAMES,
    MAX_LATENCY_FRAMES,
};
use crate::params::ParamTable;
use com::{Frame, Handler, Host, Stream};
use process::Vst3Processor;

const AUDIO: MediaType = MediaTypes_::kAudio as MediaType;
const INPUT: BusDirection = BusDirections_::kInput as BusDirection;
const OUTPUT: BusDirection = BusDirections_::kOutput as BusDirection;
/// Preparing the plugin again answers these.
const RESTART: i32 = RestartFlags_::kLatencyChanged | RestartFlags_::kIoChanged;
const MAX_BUSES: i32 = 16;
const MAX_BUS_CHANNELS: i32 = 64;

fn text(chars: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().map(|c| *c as u8).collect();
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn wide_text(chars: &[TChar]) -> String {
    let units: Vec<u16> = chars.to_vec();
    let end = units.iter().position(|c| *c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn size_of(rect: &ViewRect) -> (u32, u32) {
    let side = |a: i32, b: i32| u32::try_from(b.saturating_sub(a)).unwrap_or(0);
    (side(rect.left, rect.right), side(rect.top, rect.bottom))
}

fn check(result: tresult, call: &'static str) -> Result<(), PluginError> {
    if result == kResultOk {
        Ok(())
    } else {
        Err(PluginError::Call(call))
    }
}

/// A loaded VST3 plugin. Create, use and drop it on the UI thread.
///
/// It cannot be sent to or shared with another thread:
///
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<quietbus_plugins::vst3::Vst3Plugin>();
/// ```
///
/// ```compile_fail
/// fn share<T: Sync>() {}
/// share::<quietbus_plugins::vst3::Vst3Plugin>();
/// ```
pub struct Vst3Plugin {
    id: [u8; 16],
    name: String,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    /// The controller is an object of its own, not the component again.
    separate: bool,
    handler: ComWrapper<Handler>,
    params: Arc<ParamTable>,
    /// Open while the audio thread may call the plugin.
    gate: Option<Arc<Gate>>,
    editor: Option<ComPtr<IPlugView>>,
    frame: ComWrapper<Frame>,
    host: ComWrapper<Host>,
    /// The bindings allow COM pointers on any thread, but VST3 does not.
    ui_thread_only: PhantomData<*const ()>,
}

impl Vst3Plugin {
    /// Loads one plugin from a file. This runs the plugin's code in this
    /// process, so scan the file first. Call it on the UI thread.
    ///
    /// # Errors
    /// Fails when the file or the plugin inside it cannot be used.
    pub fn load(path: &Path, class: &PluginClass) -> Result<Self, PluginError> {
        if !class.is_effect {
            return Err(PluginError::Unsupported("it is an instrument".into()));
        }
        let factory = module::factory(path)?;
        let host = ComWrapper::new(Host);
        let context = host
            .as_com_ref::<IHostApplication>()
            .map_or(null_mut(), |h| h.as_ptr().cast());
        // SAFETY: the factory is valid and every object is used as VST3 orders.
        unsafe {
            let component: ComPtr<IComponent> = create(&factory, module::class_id(class.id))?;
            let processor = component
                .cast::<IAudioProcessor>()
                .ok_or_else(|| PluginError::Unsupported("it does not process audio".into()))?;
            check(component.initialize(context), "initialize")?;
            let (controller, separate) = match component.cast::<IEditController>() {
                Some(same) => (Some(same), false),
                None => (separate_controller(&factory, &component, context), true),
            };
            let params = Arc::new(ParamTable::default());
            let handler = ComWrapper::new(Handler {
                params: Arc::clone(&params),
                restart: AtomicI32::new(0),
            });
            let plugin = Self {
                id: class.id,
                name: class.name.clone(),
                component,
                processor,
                controller,
                separate,
                handler,
                params,
                gate: None,
                editor: None,
                frame: ComWrapper::new(Frame::default()),
                host,
                ui_thread_only: PhantomData,
            };
            plugin.connect();
            // Only now: some controllers are empty until they are connected.
            plugin.learn_parameters();
            Ok(plugin)
        }
    }

    /// # Safety
    /// Call once, right after both halves were initialised.
    unsafe fn connect(&self) {
        let Some(controller) = &self.controller else {
            return;
        };
        // SAFETY: both halves are alive; they hold references to each other
        // until `drop` disconnects them.
        unsafe {
            if let Some(handler) = self.handler.as_com_ref::<IComponentHandler>() {
                controller.setComponentHandler(handler.as_ptr());
            }
            if let Some((a, b)) = self.connection() {
                a.connect(b.as_ptr());
                b.connect(a.as_ptr());
            }
            let state = Stream::new(&[]);
            if let Some(stream) = state.as_com_ref::<IBStream>() {
                if self.component.getState(stream.as_ptr()) == kResultOk {
                    stream.seek(0, 0, null_mut());
                    controller.setComponentState(stream.as_ptr());
                }
            }
        }
    }

    /// Accepts edits of settings the plugin has added since the last call.
    fn learn_parameters(&self) {
        if let Some(controller) = &self.controller {
            let all = parameter_info(controller);
            self.params.learn(all.iter().map(|p| p.id));
        }
    }

    fn connection(&self) -> Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)> {
        let controller = self.controller.as_ref().filter(|_| self.separate)?;
        Some((self.component.cast()?, controller.cast()?))
    }

    /// Channel counts of all buses in one direction.
    fn buses(&self, direction: BusDirection) -> Vec<usize> {
        // SAFETY: the component is alive and `info` is plain data.
        unsafe {
            let count = self.component.getBusCount(AUDIO, direction);
            let channels = |index| {
                let mut info: BusInfo = std::mem::zeroed();
                self.component
                    .getBusInfo(AUDIO, direction, index, &mut info);
                info.channelCount.clamp(0, MAX_BUS_CHANNELS) as usize
            };
            (0..count.clamp(0, MAX_BUSES)).map(channels).collect()
        }
    }

    /// Asks for the strip's own layout; a mono strip also accepts stereo.
    fn arrange(&self, channels: usize) -> Result<(Vec<usize>, Vec<usize>), PluginError> {
        let fits = |buses: &[usize]| match channels {
            1 => matches!(buses.first(), Some(1 | 2)),
            _ => buses.first() == Some(&channels),
        };
        for main in channels..=2 {
            let wanted = if main == 1 {
                SpeakerArr::kMono
            } else {
                SpeakerArr::kStereo
            };
            let layout = |direction| {
                let mut all: Vec<SpeakerArrangement> = vec![0; self.buses(direction).len()];
                for (index, slot) in all.iter_mut().enumerate() {
                    // SAFETY: the processor is alive and `slot` is valid.
                    unsafe {
                        self.processor
                            .getBusArrangement(direction, index as i32, slot);
                    }
                }
                if let Some(first) = all.first_mut() {
                    *first = wanted;
                }
                all
            };
            let (mut ins, mut outs) = (layout(INPUT), layout(OUTPUT));
            let (ins_len, outs_len) = (ins.len() as i32, outs.len() as i32);
            // SAFETY: both arrays have the lengths given.
            let accepted = unsafe {
                self.processor.setBusArrangements(
                    ins.as_mut_ptr(),
                    ins_len,
                    outs.as_mut_ptr(),
                    outs_len,
                )
            } == kResultOk;
            let (ins, outs) = (self.buses(INPUT), self.buses(OUTPUT));
            // The last try also takes whatever the plugin settled on.
            if (accepted || main == 2) && fits(&ins) && fits(&outs) {
                return Ok((ins, outs));
            }
        }
        let kind = if channels == 1 { "mono" } else { "stereo" };
        Err(PluginError::Unsupported(format!("it cannot run in {kind}")))
    }

    fn start(&mut self, config: AudioConfig) -> Result<Activated, PluginError> {
        let (ins, outs) = self.arrange(config.channels)?;
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: MAX_BLOCK_FRAMES as i32,
            sampleRate: f64::from(config.sample_rate),
        };
        // SAFETY: the plugin is inactive, and this is the order VST3 requires.
        unsafe {
            check(
                self.processor.setupProcessing(&mut setup),
                "setupProcessing",
            )?;
            for (direction, count) in [(INPUT, ins.len()), (OUTPUT, outs.len())] {
                for index in 0..count as i32 {
                    let on = TBool::from(index == 0);
                    self.component.activateBus(AUDIO, direction, index, on);
                }
            }
            check(self.component.setActive(1), "setActive")?;
            // Many plugins do not implement this call, so its result says little.
            self.processor.setProcessing(1);
            // Some plugins announce their delay or layout each time they start.
            // Clear that before reading both, so a later change is not missed.
            let asked = self.handler.restart.fetch_and(!RESTART, AcqRel);
            let latency = self.processor.getLatencySamples() as usize;
            if latency > MAX_LATENCY_FRAMES {
                self.processor.setProcessing(0);
                self.component.setActive(0);
                return Err(PluginError::Latency(latency));
            }
            let same_layout = self.buses(INPUT) == ins && self.buses(OUTPUT) == outs;
            if asked & RestartFlags_::kIoChanged != 0 && !same_layout {
                let again = RestartFlags_::kIoChanged;
                self.handler.restart.fetch_or(again, AcqRel);
            }
            let gate = Arc::new(Gate::default());
            self.gate = Some(Arc::clone(&gate));
            let params = Arc::clone(&self.params);
            let raw = self.processor.as_ptr();
            Ok(Activated {
                processor: Box::new(Vst3Processor::new(raw, gate, params, config, &ins, &outs)),
                latency_frames: latency,
            })
        }
    }
}

/// # Safety
/// `factory` must be valid and `class` one of its classes.
unsafe fn create<I: Interface>(
    factory: &ComPtr<IPluginFactory>,
    class: TUID,
) -> Result<ComPtr<I>, PluginError> {
    let mut object: *mut c_void = null_mut();
    let interface = I::IID.map(|byte| byte as std::ffi::c_char);
    // SAFETY: on success the factory hands over one reference of type `I`.
    unsafe {
        let result = factory.createInstance(class.as_ptr(), interface.as_ptr(), &mut object);
        check(result, "createInstance")?;
        ComPtr::from_raw(object.cast()).ok_or(PluginError::Call("createInstance"))
    }
}

/// # Safety
/// `component` must be initialised and `context` valid.
unsafe fn separate_controller(
    factory: &ComPtr<IPluginFactory>,
    component: &ComPtr<IComponent>,
    context: *mut FUnknown,
) -> Option<ComPtr<IEditController>> {
    let mut class: TUID = [0; 16];
    // SAFETY: promised by the caller. A plugin without a controller still works.
    unsafe {
        check(component.getControllerClassId(&mut class), "").ok()?;
        let controller: ComPtr<IEditController> = create(factory, class).ok()?;
        check(controller.initialize(context), "").ok()?;
        Some(controller)
    }
}

fn parameter_info(
    controller: &ComPtr<IEditController>,
) -> Vec<vst3::Steinberg::Vst::ParameterInfo> {
    // SAFETY: the controller is alive and `info` is plain data.
    unsafe {
        let read = |index| {
            let mut info = std::mem::zeroed();
            (controller.getParameterInfo(index, &mut info) == kResultOk).then_some(info)
        };
        (0..controller.getParameterCount())
            .filter_map(read)
            .collect()
    }
}

impl PluginInstance for Vst3Plugin {
    fn name(&self) -> &str {
        &self.name
    }

    fn activate(&mut self, config: AudioConfig) -> Result<Activated, PluginError> {
        self.learn_parameters();
        let started = self.deactivate().and_then(|()| self.start(config));
        if started.is_err() {
            // The caller learns of it here; asking for more restarts would loop.
            self.handler.restart.fetch_and(!RESTART, AcqRel);
        }
        started
    }

    fn deactivate(&mut self) -> Result<(), PluginError> {
        let Some(gate) = &self.gate else {
            return Ok(());
        };
        if !gate.close() {
            return Err(PluginError::Stuck);
        }
        self.gate = None;
        // SAFETY: the audio thread is out for good, so this thread owns the plugin.
        unsafe {
            self.processor.setProcessing(0);
            self.component.setActive(0);
        }
        Ok(())
    }

    fn parameters(&self) -> Vec<ParameterInfo> {
        let show = |p: &vst3::Steinberg::Vst::ParameterInfo| ParameterInfo {
            id: p.id,
            name: wide_text(&p.title),
            unit: wide_text(&p.units),
            default: p.defaultNormalizedValue,
        };
        self.learn_parameters();
        let all = self.controller.as_ref().map(parameter_info);
        all.unwrap_or_default().iter().map(show).collect()
    }

    fn parameter(&self, id: u32) -> f64 {
        // SAFETY: the controller is alive.
        self.controller
            .as_ref()
            .map_or(0.0, |c| unsafe { c.getParamNormalized(id) })
    }

    fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), PluginError> {
        if !(0.0..=1.0).contains(&value) || !self.params.set(id, value) {
            return Err(PluginError::Parameter(id));
        }
        if let Some(controller) = &self.controller {
            // SAFETY: the controller is alive.
            unsafe { controller.setParamNormalized(id, value) };
        }
        Ok(())
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        state::save(self)
    }

    fn restore_state(&mut self, bytes: &[u8]) -> Result<(), PluginError> {
        state::restore(self, bytes)
    }

    fn take_requests(&mut self) -> Requests {
        let flags = self.handler.restart.swap(0, AcqRel);
        if flags & RestartFlags_::kParamTitlesChanged != 0 {
            self.learn_parameters();
        }
        let size = self.frame.wanted.swap(0, AcqRel);
        Requests {
            restart: flags & RESTART != 0,
            reload: flags & RestartFlags_::kReloadComponent != 0,
            editor_size: (size != 0).then_some(((size >> 32) as u32, size as u32)),
        }
    }

    unsafe fn open_editor(&mut self, parent: *mut c_void) -> Result<(u32, u32), PluginError> {
        self.close_editor();
        let kind = if cfg!(windows) {
            kPlatformTypeHWND
        } else {
            kPlatformTypeNSView
        };
        let none = || PluginError::Unsupported("it has no editor window".into());
        let controller = self.controller.as_ref().ok_or_else(none)?;
        // SAFETY: the caller vouches for `parent`; the view is ours.
        unsafe {
            let view =
                ComPtr::from_raw(controller.createView(ViewType::kEditor)).ok_or_else(none)?;
            if view.isPlatformTypeSupported(kind) != kResultOk {
                return Err(none());
            }
            if let Some(frame) = self.frame.as_com_ref::<IPlugFrame>() {
                view.setFrame(frame.as_ptr());
            }
            if view.attached(parent, kind) != kResultOk {
                view.setFrame(null_mut());
                return Err(PluginError::Call("attached"));
            }
            let mut rect: ViewRect = std::mem::zeroed();
            view.getSize(&mut rect);
            self.editor = Some(view);
            Ok(size_of(&rect))
        }
    }

    fn close_editor(&mut self) {
        if let Some(view) = self.editor.take() {
            // SAFETY: the view was attached and is detached exactly once.
            unsafe {
                view.removed();
                view.setFrame(null_mut());
            }
        }
    }
}

impl Drop for Vst3Plugin {
    fn drop(&mut self) {
        self.close_editor();
        if self.deactivate().is_err() {
            // The audio thread is still inside. Freeing the plugin now would be
            // a use after free, so it is left behind on purpose.
            std::mem::forget((
                (self.component.clone(), self.controller.clone()),
                (self.handler.clone(), self.frame.clone(), self.host.clone()),
            ));
            return;
        }
        // SAFETY: the plugin is inactive; this is the reverse of `load`.
        unsafe {
            if let Some((a, b)) = self.connection() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(controller) = &self.controller {
                controller.setComponentHandler(null_mut());
                if self.separate {
                    controller.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::text;

    #[test]
    fn names_keep_their_accents() {
        let mut raw = [0; 16];
        for (to, from) in raw.iter_mut().zip("Écho 2".bytes()) {
            *to = from as _;
        }
        assert_eq!(text(&raw), "Écho 2");
    }
}
