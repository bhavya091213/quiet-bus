//! The HIP runtime that AMD's display driver installs.
//!
//! Declarations follow `hip_runtime_api.h` from HIP 6.4:
//! <https://github.com/ROCm/HIP/blob/rocm-6.4.0/include/hip/hip_runtime_api.h>
#![allow(unsafe_code)] // Calls into the driver.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use super::library::{driver_functions, Library};
use crate::Error;

driver_functions!(Functions {
    init: c"hipInit" fn(c_uint) -> c_int;
    device_count: c"hipGetDeviceCount" fn(*mut c_int) -> c_int;
    device_attribute: c"hipDeviceGetAttribute" fn(*mut c_int, c_int, c_int) -> c_int;
    set_device: c"hipSetDevice" fn(c_int) -> c_int;
    properties: c"hipGetDevicePropertiesR0600" fn(*mut c_void, c_int) -> c_int;
    runtime_version: c"hipRuntimeGetVersion" fn(*mut c_int) -> c_int;
    error_string: c"hipGetErrorString" fn(c_int) -> *const c_char;
    module_load: c"hipModuleLoadData" fn(*mut *mut c_void, *const c_void) -> c_int;
    module_unload: c"hipModuleUnload" fn(*mut c_void) -> c_int;
    module_function: c"hipModuleGetFunction" fn(*mut *mut c_void, *mut c_void, *const c_char) -> c_int;
    launch: c"hipModuleLaunchKernel" fn(
        *mut c_void, c_uint, c_uint, c_uint, c_uint, c_uint, c_uint, c_uint,
        *mut c_void, *mut *mut c_void, *mut *mut c_void
    ) -> c_int;
    stream_create: c"hipStreamCreateWithFlags" fn(*mut *mut c_void, c_uint) -> c_int;
    stream_destroy: c"hipStreamDestroy" fn(*mut c_void) -> c_int;
    stream_query: c"hipStreamQuery" fn(*mut c_void) -> c_int;
    host_alloc: c"hipHostMalloc" fn(*mut *mut c_void, usize, c_uint) -> c_int;
    host_free: c"hipHostFree" fn(*mut c_void) -> c_int;
    device_alloc: c"hipMalloc" fn(*mut *mut c_void, usize) -> c_int;
    device_free: c"hipFree" fn(*mut c_void) -> c_int;
    upload: c"hipMemcpyHtoDAsync" fn(*mut c_void, *mut c_void, usize, *mut c_void) -> c_int;
});

/// The major version in the file name is HIP's promise of a stable interface.
const LIBRARY: &str = "amdhip64_6.dll";

const NO_DEVICE: c_int = 100;
const INVALID_DEVICE: c_int = 101;
const NOT_READY: c_int = 600;
const STREAM_NON_BLOCKING: c_uint = 1;
/// `hipHostMallocMapped | hipHostMallocCoherent`
const HOST_MAPPED_COHERENT: c_uint = 0x2 | 0x4000_0000;

/// `hipDeviceAttributeIntegrated`
const INTEGRATED: c_int = 16;

// Where `hipDeviceProp_tR0600` keeps its two names, each 256 bytes long.
const NAME_AT: usize = 0;
const ARCHITECTURE_AT: usize = 1160;
const NAME_LEN: usize = 256;
/// More than the 1472 bytes of `hipDeviceProp_tR0600`.
const PROPERTIES_LEN: usize = 8192;

/// Set once work has never finished. HIP's free calls wait without a limit for
/// all work on the device, so from then on nothing may be released.
static STUCK: AtomicBool = AtomicBool::new(false);

pub(super) fn set_stuck() {
    STUCK.store(true, Ordering::SeqCst);
}

pub(super) fn is_stuck() -> bool {
    STUCK.load(Ordering::SeqCst)
}

/// Makes every stream look busy, because a test must not hang the real GPU.
#[cfg(test)]
pub(super) static PRETEND_BUSY: AtomicBool = AtomicBool::new(false);

pub(super) struct Hip {
    functions: Functions,
    /// The only device used.
    device: c_int,
}

/// `hipInit` can report a machine without a usable GPU in two ways.
fn means_no_device(init: c_int) -> bool {
    matches!(init, NO_DEVICE | INVALID_DEVICE)
}

/// Picks the first graphics card, or device 0 when all are integrated.
fn choose_device(integrated: &[bool]) -> c_int {
    integrated.iter().position(|on| !on).unwrap_or(0) as c_int
}

impl Hip {
    pub(super) fn open() -> Result<Self, Error> {
        let library = Library::open(LIBRARY)?;
        let hip = Self {
            functions: Functions::load(&library)?,
            device: 0,
        };
        // SAFETY: `hipInit` takes no pointer.
        let status = unsafe { (hip.functions.init)(0) };
        if means_no_device(status) {
            return Err(Error::NoDevice);
        }
        hip.check("hipInit", status)?;
        let mut count = 0;
        // SAFETY: `count` is valid for writes.
        let status = unsafe { (hip.functions.device_count)(&mut count) };
        if status == NO_DEVICE || (status == 0 && count < 1) {
            return Err(Error::NoDevice);
        }
        hip.check("hipGetDeviceCount", status)?;
        let integrated = (0..count)
            .map(|device| hip.is_integrated(device))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            device: choose_device(&integrated),
            ..hip
        })
    }

    fn is_integrated(&self, device: c_int) -> Result<bool, Error> {
        let mut value = 0;
        // SAFETY: `value` is valid for writes.
        self.check("hipDeviceGetAttribute", unsafe {
            (self.functions.device_attribute)(&mut value, INTEGRATED, device)
        })?;
        Ok(value != 0)
    }

    /// Makes this thread create its streams, kernels and buffers on the chosen
    /// device. They can be used from any thread afterwards.
    pub(super) fn select_device(&self) -> Result<(), Error> {
        // SAFETY: the call takes no pointer.
        self.check("hipSetDevice", unsafe {
            (self.functions.set_device)(self.device)
        })
    }

    /// Marketing name and architecture.
    pub(super) fn device_names(&self) -> Result<(String, String), Error> {
        #[repr(C, align(8))]
        struct Properties([u8; PROPERTIES_LEN]);
        let mut properties = Properties([0; PROPERTIES_LEN]);
        // SAFETY: the buffer is aligned and larger than the struct HIP writes.
        self.check("hipGetDeviceProperties", unsafe {
            (self.functions.properties)((&raw mut properties).cast(), self.device)
        })?;
        let text = |at: usize| {
            let field = &properties.0[at..at + NAME_LEN];
            let len = field.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
            String::from_utf8_lossy(&field[..len]).into_owned()
        };
        Ok((text(NAME_AT), text(ARCHITECTURE_AT)))
    }

    pub(super) fn version(&self) -> Result<(u32, u32, u32), Error> {
        let mut version = 0;
        // SAFETY: `version` is valid for writes.
        self.check("hipRuntimeGetVersion", unsafe {
            (self.functions.runtime_version)(&mut version)
        })?;
        // HIP packs it as major * 10^7 + minor * 10^5 + patch.
        let version = version.unsigned_abs();
        Ok((
            version / 10_000_000,
            version / 100_000 % 100,
            version % 100_000,
        ))
    }

    fn check(&self, call: &'static str, code: c_int) -> Result<(), Error> {
        if code == 0 {
            return Ok(());
        }
        // SAFETY: HIP accepts any number and returns a string it never frees.
        let message = unsafe {
            let text = (self.functions.error_string)(code);
            if text.is_null() {
                String::from("unknown error")
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            }
        };
        Err(Error::Hip {
            call,
            code,
            message,
        })
    }
}

/// A HIP object, released when dropped unless the GPU is stuck.
struct Object {
    pointer: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void) -> c_int,
}

// SAFETY: HIP objects belong to the process, not to the thread that made them.
unsafe impl Send for Object {}

impl Drop for Object {
    fn drop(&mut self) {
        if is_stuck() {
            return;
        }
        // SAFETY: the pointer came from the matching create call and is
        // released once. A failure leaves nothing to act on.
        let _ = unsafe { (self.release)(self.pointer) };
    }
}

impl Hip {
    fn object(
        &self,
        call: &'static str,
        release: unsafe extern "C" fn(*mut c_void) -> c_int,
        create: impl FnOnce(&mut *mut c_void) -> c_int,
    ) -> Result<Object, Error> {
        let mut pointer = ptr::null_mut();
        self.check(call, create(&mut pointer))?;
        if pointer.is_null() {
            return Err(Error::Hip {
                call,
                code: 0,
                message: "it returned nothing".into(),
            });
        }
        Ok(Object { pointer, release })
    }

    pub(super) fn stream(&'static self) -> Result<Stream, Error> {
        let f = &self.functions;
        let object = self.object("hipStreamCreateWithFlags", f.stream_destroy, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.stream_create)(out, STREAM_NON_BLOCKING) }
        })?;
        Ok(Stream { hip: self, object })
    }

    pub(super) fn kernel(&self, code: Vec<u8>, name: &CStr) -> Result<Kernel, Error> {
        let f = &self.functions;
        let module = self.object("hipModuleLoadData", f.module_unload, |out| {
            // SAFETY: `code` is a complete code object from the compiler, and
            // `Kernel` keeps it alive for as long as the module.
            unsafe { (f.module_load)(out, code.as_ptr().cast()) }
        })?;
        let mut function = ptr::null_mut();
        // SAFETY: the module is loaded and the name ends with a zero.
        self.check("hipModuleGetFunction", unsafe {
            (f.module_function)(&mut function, module.pointer, name.as_ptr())
        })?;
        Ok(Kernel {
            function,
            _module: module,
            _code: code,
        })
    }

    /// Main memory that the GPU can also read and write.
    pub(super) fn host_buffer(&self, len: usize) -> Result<HostBuffer, Error> {
        let f = &self.functions;
        let object = self.object("hipHostMalloc", f.host_free, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.host_alloc)(out, len, HOST_MAPPED_COHERENT) }
        })?;
        Ok(HostBuffer { object, len })
    }

    /// Memory on the graphics card.
    pub(super) fn device_buffer(&self, len: usize) -> Result<DeviceBuffer, Error> {
        let f = &self.functions;
        let object = self.object("hipMalloc", f.device_free, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.device_alloc)(out, len) }
        })?;
        Ok(DeviceBuffer { object, len })
    }
}

/// One loaded kernel. Fields drop in order: the module, then its code.
pub(super) struct Kernel {
    function: *mut c_void,
    _module: Object,
    _code: Vec<u8>,
}

// SAFETY: `function` belongs to the module, which can move between threads.
unsafe impl Send for Kernel {}

pub(super) struct DeviceBuffer {
    object: Object,
    len: usize,
}

impl DeviceBuffer {
    pub(super) fn address(&self, at: usize) -> *mut c_void {
        assert!(at < self.len, "offset outside a GPU buffer");
        self.object.pointer.wrapping_byte_add(at)
    }
}

/// HIP gives this memory the same address on the GPU.
pub(super) struct HostBuffer {
    object: Object,
    len: usize,
}

/// Plain 32-bit values that any bytes can represent.
pub(super) trait Word: Copy {}
impl Word for u32 {}
impl Word for f32 {}

impl HostBuffer {
    pub(super) fn address(&self, at: usize) -> *mut c_void {
        assert!(at < self.len, "offset outside a GPU buffer");
        self.object.pointer.wrapping_byte_add(at)
    }

    fn span<T: Word>(&self, at: usize, count: usize) -> *mut T {
        let fits = at.is_multiple_of(size_of::<T>()) && at + count * size_of::<T>() <= self.len;
        assert!(fits, "span outside a GPU buffer");
        self.address(at).cast()
    }

    /// Copies `values` to byte offset `at`.
    ///
    /// # Safety
    /// No unfinished GPU work may use this buffer.
    pub(super) unsafe fn write<T: Word>(&mut self, at: usize, values: &[T]) {
        let target = self.span(at, values.len());
        // SAFETY: `span` checked the range and alignment, HIP aligns the start
        // to a page, and the caller rules out a race.
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), target, values.len()) };
    }

    /// Fills `values` from byte offset `at`.
    ///
    /// # Safety
    /// No unfinished GPU work may use this buffer.
    pub(super) unsafe fn read<T: Word>(&self, at: usize, values: &mut [T]) {
        let source = self.span(at, values.len());
        // SAFETY: as for `write`. Any bytes are a valid `Word`.
        unsafe { ptr::copy_nonoverlapping(source, values.as_mut_ptr(), values.len()) };
    }
}

/// A queue of GPU work.
pub(super) struct Stream {
    hip: &'static Hip,
    object: Object,
}

impl Stream {
    /// Whether all submitted work is done. Does not wait.
    pub(super) fn is_idle(&self) -> Result<bool, Error> {
        #[cfg(test)]
        if PRETEND_BUSY.load(Ordering::SeqCst) {
            return Ok(false);
        }
        // SAFETY: the stream is live.
        match unsafe { (self.hip.functions.stream_query)(self.object.pointer) } {
            NOT_READY => Ok(false),
            code => self.hip.check("hipStreamQuery", code).map(|()| true),
        }
    }

    /// Queues a copy of all of `source` to the start of `target`.
    ///
    /// # Safety
    /// Both buffers must outlive the copy, and nothing may write to `source`
    /// until it is done.
    pub(super) unsafe fn upload(
        &self,
        target: &DeviceBuffer,
        source: &HostBuffer,
    ) -> Result<(), Error> {
        assert!(source.len <= target.len, "upload larger than its target");
        // SAFETY: the sizes fit and the caller keeps both buffers alive.
        self.hip.check("hipMemcpyHtoDAsync", unsafe {
            (self.hip.functions.upload)(
                target.object.pointer,
                source.object.pointer,
                source.len,
                self.object.pointer,
            )
        })
    }

    /// Queues one work-group of `group` work-items.
    ///
    /// # Safety
    /// `pointers`, then `numbers`, must match the kernel's parameters. Every
    /// buffer they point into, and the kernel, must outlive the work, and the
    /// kernel must stay inside those buffers.
    pub(super) unsafe fn launch<const P: usize, const N: usize>(
        &self,
        kernel: &Kernel,
        group: u32,
        mut pointers: [*mut c_void; P],
        mut numbers: [u32; N],
    ) -> Result<(), Error> {
        let mut arguments: Vec<*mut c_void> = pointers
            .iter_mut()
            .map(|pointer| ptr::from_mut(pointer).cast())
            .chain(numbers.iter_mut().map(|n| ptr::from_mut(n).cast()))
            .collect();
        // SAFETY: HIP copies the arguments before it returns; the caller
        // vouches for the rest.
        self.hip.check("hipModuleLaunchKernel", unsafe {
            (self.hip.functions.launch)(
                kernel.function,
                1,
                1,
                1,
                group,
                1,
                1,
                0,
                self.object.pointer,
                arguments.as_mut_ptr(),
                ptr::null_mut(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_codes_for_no_gpu_are_known() {
        assert!(means_no_device(100) && means_no_device(101));
        assert!(!means_no_device(0) && !means_no_device(1));
    }

    #[test]
    fn a_graphics_card_wins_over_an_integrated_gpu() {
        assert_eq!(choose_device(&[true, false, false]), 1);
        assert_eq!(choose_device(&[false, true]), 0);
        assert_eq!(choose_device(&[true, true]), 0);
    }
}
