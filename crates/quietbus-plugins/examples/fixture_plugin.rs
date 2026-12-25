//! Small effects for the tests, one per behaviour a host must handle.
#![allow(unsafe_code, non_snake_case, missing_docs, clippy::missing_safety_doc)]
// Every pointer below comes from our own host, under test.
#![allow(clippy::undocumented_unsafe_blocks, clippy::unwrap_used)]

use std::ffi::{c_char, c_void};
use std::io::Write;
use std::ptr::null_mut;
use std::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst,
};
use std::sync::Mutex;

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComRef, ComWrapper};

const NAMES: [&str; 10] = [
    "Gain",
    "Delay",
    "Shifting",
    "Not a number",
    "Stereo only",
    "Failing",
    "Split",
    "Restless",
    "Hiccup",
    "Slow",
];
const DELAY: usize = 1;
const SHIFTING: usize = 2;
const NAN: usize = 3;
const STEREO_ONLY: usize = 4;
const FAILING: usize = 5;
/// Its settings live in an object of their own, which is empty until connected.
const SPLIT: usize = 6;
/// Announces its delay again each time it starts. Setting 1 asks for a reload.
const RESTLESS: usize = 7;
/// Refuses the first block that carries a change, before reading it.
const HICCUP: usize = 8;
/// Takes its time before it reads its changes.
const SLOW: usize = 9;

/// What an [`Effect`] object shows of itself: everything, or one half.
const WHOLE: u8 = 0;
const SOUND_HALF: u8 = 1;
const SETTINGS_HALF: u8 = 2;
const SETTINGS_CLASS: c_char = 100;

/// Setting 0 is the gain. Setting 1 triggers the special behaviour.
struct Effect<const ROLE: u8> {
    kind: usize,
    settings: [AtomicU64; 2],
    channels: AtomicU32,
    latency: AtomicUsize,
    held: Mutex<(Vec<f32>, usize)>,
    handler: AtomicPtr<IComponentHandler>,
    connected: AtomicBool,
    hiccuped: AtomicBool,
}

impl<const ROLE: u8> Effect<ROLE> {
    fn new(kind: usize) -> Self {
        Self {
            kind,
            settings: [AtomicU64::new(1.0_f64.to_bits()), AtomicU64::new(0)],
            channels: AtomicU32::new(2),
            latency: AtomicUsize::new(0),
            held: Mutex::default(),
            handler: AtomicPtr::default(),
            connected: AtomicBool::new(false),
            hiccuped: AtomicBool::new(false),
        }
    }

    unsafe fn handler(&self) -> Option<ComRef<'_, IComponentHandler>> {
        ComRef::from_raw(self.handler.load(SeqCst))
    }

    fn setting(&self, index: usize) -> f64 {
        f64::from_bits(self.settings[index].load(SeqCst))
    }
}

impl Class for Effect<WHOLE> {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl Class for Effect<SOUND_HALF> {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl Class for Effect<SETTINGS_HALF> {
    type Interfaces = (IEditController, IConnectionPoint);
}

impl<const ROLE: u8> IConnectionPointTrait for Effect<ROLE> {
    unsafe fn connect(&self, _: *mut IConnectionPoint) -> tresult {
        self.connected.store(true, SeqCst);
        kResultOk
    }
    unsafe fn disconnect(&self, _: *mut IConnectionPoint) -> tresult {
        kResultOk
    }
    unsafe fn notify(&self, _: *mut IMessage) -> tresult {
        kResultOk
    }
}

impl<const ROLE: u8> IPluginBaseTrait for Effect<ROLE> {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl<const ROLE: u8> IComponentTrait for Effect<ROLE> {
    unsafe fn getControllerClassId(&self, class: *mut TUID) -> tresult {
        *class = [SETTINGS_CLASS; 16];
        kResultOk
    }
    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, _: BusDirection) -> i32 {
        i32::from(media == MediaTypes_::kAudio as MediaType)
    }
    unsafe fn getBusInfo(&self, _: MediaType, _: BusDirection, _: i32, bus: *mut BusInfo) -> i32 {
        (*bus).channelCount = self.channels.load(SeqCst) as i32;
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _: MediaType, _: BusDirection, _: i32, _: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, on: TBool) -> tresult {
        if on != 0 {
            let latency = match self.kind {
                DELAY | RESTLESS => 64,
                SHIFTING if self.setting(1) > 0.5 => 256,
                SHIFTING => 64,
                _ => 0,
            };
            self.latency.store(latency, SeqCst);
            *self.held.lock().unwrap() = (vec![0.0; latency * 2], 0);
            if let Some(handler) = self.handler().filter(|_| self.kind == RESTLESS) {
                handler.restartComponent(RestartFlags_::kLatencyChanged);
            }
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let mut value = 0.0_f64;
        let stream = ComRef::from_raw(state).unwrap();
        stream.read((&raw mut value).cast(), 8, null_mut());
        self.settings[0].store(value.to_bits(), SeqCst);
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let mut value = self.setting(0);
        let stream = ComRef::from_raw(state).unwrap();
        stream.write((&raw mut value).cast(), 8, null_mut())
    }
}

impl<const ROLE: u8> IAudioProcessorTrait for Effect<ROLE> {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        _: i32,
        _: *mut SpeakerArrangement,
        _: i32,
    ) -> tresult {
        let channels = (*inputs).count_ones();
        if self.kind == STEREO_ONLY && channels != 2 {
            return kResultFalse;
        }
        self.channels.store(channels, SeqCst);
        kResultOk
    }
    unsafe fn getBusArrangement(
        &self,
        _: BusDirection,
        _: i32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        *arrangement = SpeakerArr::kStereo;
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, _: i32) -> tresult {
        kResultOk
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        self.latency.load(SeqCst) as u32
    }
    unsafe fn setupProcessing(&self, _: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _: TBool) -> tresult {
        kNotImplemented
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = &*data;
        if self.kind == SLOW {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
            let changed = changes.getParameterCount() > 0;
            if self.kind == HICCUP && changed && !self.hiccuped.swap(true, SeqCst) {
                return kInternalError;
            }
            for index in 0..changes.getParameterCount() {
                let queue = ComRef::from_raw(changes.getParameterData(index)).unwrap();
                let (mut at, mut value) = (0, 0.0);
                queue.getPoint(0, &mut at, &mut value);
                self.settings[queue.getParameterId() as usize].store(value.to_bits(), SeqCst);
            }
        }
        let special = self.setting(1) > 0.5;
        if self.kind == FAILING && special {
            return kInternalError;
        }
        let (input, output) = (&*data.inputs, &*data.outputs);
        let gain = self.setting(0) as f32;
        let mut held = self.held.lock().unwrap();
        for frame in 0..data.numSamples as usize {
            for channel in 0..input.numChannels as usize {
                let mut sample = *(*input.__field0.channelBuffers32.add(channel)).add(frame);
                if !held.0.is_empty() {
                    let place = held.1 * 2 + channel;
                    std::mem::swap(&mut held.0[place], &mut sample);
                }
                let sample = if self.kind == NAN && special {
                    f32::NAN
                } else {
                    sample * gain
                };
                *(*output.__field0.channelBuffers32.add(channel)).add(frame) = sample;
            }
            held.1 = (held.1 + 1) % (held.0.len() / 2).max(1);
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl<const ROLE: u8> IEditControllerTrait for Effect<ROLE> {
    unsafe fn setComponentState(&self, _: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        let hidden = ROLE == SETTINGS_HALF && !self.connected.load(SeqCst);
        if hidden {
            0
        } else {
            2
        }
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        (*info).id = index as u32;
        (*info).title[0] = b'G' as TChar;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _: u32, _: f64, _: *mut String128) -> tresult {
        kNotImplemented
    }
    unsafe fn getParamValueByString(&self, _: u32, _: *mut TChar, _: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _: u32, value: f64) -> f64 {
        value
    }
    unsafe fn plainParamToNormalized(&self, _: u32, value: f64) -> f64 {
        value
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        self.setting(id as usize)
    }
    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        // The gain only takes effect through `process`, to prove that path.
        let Some(handler) = self.handler().filter(|_| id == 1) else {
            return kResultOk;
        };
        match self.kind {
            SHIFTING => {
                self.settings[1].store(value.to_bits(), SeqCst);
                handler.restartComponent(RestartFlags_::kLatencyChanged);
            }
            RESTLESS => {
                handler.restartComponent(RestartFlags_::kReloadComponent);
            }
            // As if the user turned the gain in the plugin's own window.
            SPLIT => return handler.performEdit(0, value),
            _ => {}
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.handler.store(handler, SeqCst);
        kResultOk
    }
    unsafe fn createView(&self, _: *const c_char) -> *mut IPlugView {
        null_mut()
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

fn fill(to: &mut [c_char], text: &str) {
    to.iter_mut()
        .zip(text.bytes())
        .for_each(|(to, b)| *to = b as c_char);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, _: *mut PFactoryInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn countClasses(&self) -> i32 {
        NAMES.len() as i32
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        (*info).cid = [index as c_char + 1; 16];
        fill(&mut (*info).category, "Audio Module Class");
        fill(&mut (*info).name, NAMES[index as usize]);
        kResultOk
    }
    unsafe fn createInstance(
        &self,
        class: FIDString,
        _: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        *object = match *class {
            SETTINGS_CLASS => {
                let half = ComWrapper::new(Effect::<SETTINGS_HALF>::new(SPLIT));
                let half = half.to_com_ptr::<IEditController>();
                half.unwrap().into_raw().cast()
            }
            class if class as usize - 1 == SPLIT => {
                let half = ComWrapper::new(Effect::<SOUND_HALF>::new(SPLIT));
                half.to_com_ptr::<IComponent>().unwrap().into_raw().cast()
            }
            class => {
                let whole = ComWrapper::new(Effect::<WHOLE>::new(class as usize - 1));
                whole.to_com_ptr::<IComponent>().unwrap().into_raw().cast()
            }
        };
        kResultOk
    }
}

#[no_mangle]
pub extern "system" fn bundleEntry(_: *mut c_void) -> bool {
    // Plugins do print; the scanner must cope.
    println!("hello from the test plugin");
    print!("Loading presets...");
    std::io::stdout().flush().unwrap();
    true
}

#[no_mangle]
pub extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    let factory = ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>();
    factory.unwrap().into_raw()
}
