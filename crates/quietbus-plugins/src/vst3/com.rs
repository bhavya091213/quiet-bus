//! The objects Quietbus shows to a plugin.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, PoisonError};

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComRef, ComWrapper};

use crate::params::ParamTable;

/// A plugin state larger than this is refused.
const MAX_STATE_BYTES: usize = 64 << 20;
/// Settings handed over per block. Any more follow in the next block.
const MAX_CHANGES: usize = 64;

pub(super) struct Host;

impl Class for Host {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for Host {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        // SAFETY: the plugin passes a valid buffer or null.
        let Some(name) = (unsafe { name.as_mut() }) else {
            return kInvalidArgument;
        };
        name.fill(0);
        for (to, from) in name.iter_mut().zip("Quietbus".encode_utf16()) {
            *to = from as _;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _: *mut TUID,
        _: *mut TUID,
        object: *mut *mut c_void,
    ) -> tresult {
        // SAFETY: the plugin passes a valid pointer or null.
        if let Some(object) = unsafe { object.as_mut() } {
            *object = std::ptr::null_mut();
        }
        kNotImplemented
    }
}

/// Hears about edits in the plugin's own window. Any thread may call it.
pub(super) struct Handler {
    pub(super) params: Arc<ParamTable>,
    pub(super) restart: AtomicI32,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        if value.is_finite() && self.params.set(id, value.clamp(0.0, 1.0)) {
            kResultOk
        } else {
            kInvalidArgument
        }
    }

    unsafe fn endEdit(&self, _: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        self.restart.fetch_or(flags, AcqRel);
        kResultOk
    }
}

/// Lets the editor ask for another size. Zero means it did not.
#[derive(Default)]
pub(super) struct Frame {
    pub(super) wanted: AtomicU64,
}

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, size: *mut ViewRect) -> tresult {
        // SAFETY: the plugin passes its own live view and a valid size.
        let (view, rect) = unsafe { (ComRef::from_raw(view), size.as_ref()) };
        let (Some(view), Some(rect)) = (view, rect) else {
            return kInvalidArgument;
        };
        let (width, height) = super::size_of(rect);
        self.wanted
            .store(u64::from(width) << 32 | u64::from(height), Release);
        // SAFETY: as above.
        unsafe { view.onSize(size) }
    }
}

/// Saved plugin state in memory.
#[derive(Default)]
pub(super) struct Stream(Mutex<(Vec<u8>, usize)>);

impl Stream {
    pub(super) fn new(bytes: &[u8]) -> ComWrapper<Self> {
        ComWrapper::new(Self(Mutex::new((bytes.to_vec(), 0))))
    }

    pub(super) fn bytes(&self) -> Vec<u8> {
        self.lock().0.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (Vec<u8>, usize)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Class for Stream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for Stream {
    unsafe fn read(&self, to: *mut c_void, wanted: int32, done: *mut int32) -> tresult {
        let mut guard = self.lock();
        let (bytes, position) = &mut *guard;
        let rest = bytes.get(*position..).unwrap_or_default();
        let count = rest.len().min(usize::try_from(wanted).unwrap_or(0));
        if to.is_null() && count > 0 {
            return kInvalidArgument;
        }
        // SAFETY: the plugin says `to` holds `wanted` bytes, and `done` is
        // valid or null.
        unsafe {
            if count > 0 {
                std::ptr::copy_nonoverlapping(rest.as_ptr(), to.cast(), count);
            }
            if let Some(done) = done.as_mut() {
                *done = count as int32;
            }
        }
        *position += count;
        kResultOk
    }

    unsafe fn write(&self, from: *mut c_void, wanted: int32, done: *mut int32) -> tresult {
        let mut guard = self.lock();
        let (bytes, position) = &mut *guard;
        let count = usize::try_from(wanted).unwrap_or(0);
        let end = *position + count;
        if (from.is_null() && count > 0) || end > MAX_STATE_BYTES {
            return kInvalidArgument;
        }
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        // SAFETY: the plugin says `from` holds `wanted` bytes, our buffer was
        // just made large enough, and `done` is valid or null.
        unsafe {
            if count > 0 {
                let to = bytes[*position..end].as_mut_ptr();
                std::ptr::copy_nonoverlapping(from.cast(), to, count);
            }
            if let Some(done) = done.as_mut() {
                *done = count as int32;
            }
        }
        *position = end;
        kResultOk
    }

    unsafe fn seek(&self, by: int64, mode: int32, result: *mut int64) -> tresult {
        let mut guard = self.lock();
        let from = match mode {
            0 => 0,
            1 => guard.1 as i64,
            2 => guard.0.len() as i64,
            _ => return kInvalidArgument,
        };
        let to = from.saturating_add(by).clamp(0, MAX_STATE_BYTES as i64);
        guard.1 = to as usize;
        // SAFETY: `result` is valid or null.
        if let Some(result) = unsafe { result.as_mut() } {
            *result = to;
        }
        kResultOk
    }

    unsafe fn tell(&self, position: *mut int64) -> tresult {
        // SAFETY: `position` is valid or null.
        let Some(position) = (unsafe { position.as_mut() }) else {
            return kInvalidArgument;
        };
        *position = self.lock().1 as i64;
        kResultOk
    }
}

/// One changed setting. Audio thread only.
#[derive(Default)]
struct Change {
    id: Cell<ParamID>,
    value: Cell<ParamValue>,
    edit: Cell<u64>,
}

impl Class for Change {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for Change {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> int32 {
        1
    }

    unsafe fn getPoint(&self, index: int32, at: *mut int32, value: *mut ParamValue) -> tresult {
        // SAFETY: the plugin passes valid pointers or null.
        match (index, unsafe { (at.as_mut(), value.as_mut()) }) {
            (0, (Some(at), Some(value))) => {
                *at = 0;
                *value = self.value.get();
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn addPoint(&self, _: int32, _: ParamValue, _: *mut int32) -> tresult {
        kResultFalse
    }
}

/// The settings that changed since the last block. Audio thread only.
pub(super) struct Changes {
    all: Vec<ComWrapper<Change>>,
    used: Cell<usize>,
}

impl Changes {
    pub(super) fn new() -> ComWrapper<Self> {
        let change = |_| ComWrapper::new(Change::default());
        ComWrapper::new(Self {
            all: (0..MAX_CHANGES).map(change).collect(),
            used: Cell::new(0),
        })
    }

    pub(super) fn collect(&self, params: &ParamTable) {
        self.used.set(0);
        params.collect(|id, value, edit| {
            let Some(change) = self.all.get(self.used.get()) else {
                return false;
            };
            change.id.set(id);
            change.value.set(value);
            change.edit.set(edit);
            self.used.set(self.used.get() + 1);
            true
        });
    }

    /// Call after the block, with whether the plugin processed it. If not, it
    /// gets the same changes again.
    pub(super) fn settle(&self, params: &ParamTable, taken: bool) {
        let used = &self.all[..self.used.get()];
        if taken {
            used.iter()
                .for_each(|c| params.confirm(c.id.get(), c.edit.get()));
        } else if !used.is_empty() {
            params.retry();
        }
    }
}

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.get() as int32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        let used = &self.all[..self.used.get()];
        let change = usize::try_from(index).ok().and_then(|i| used.get(i));
        change
            .and_then(|c| c.as_com_ref::<IParamValueQueue>())
            .map_or(std::ptr::null_mut(), |c| c.as_ptr())
    }

    unsafe fn addParameterData(&self, _: *const ParamID, _: *mut int32) -> *mut IParamValueQueue {
        std::ptr::null_mut()
    }
}
