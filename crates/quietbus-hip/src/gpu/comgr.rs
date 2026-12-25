//! Compiles the kernel with AMD's code object manager, which the driver ships.
//!
//! Declarations follow `amd_comgr.h`, interface 2.9:
//! <https://github.com/ROCm/llvm-project/blob/rocm-6.4.0/amd/comgr/include/amd_comgr.h.in>
#![allow(unsafe_code)] // Calls into the driver's compiler.

use std::ffi::{c_char, c_int, CStr, CString};
use std::ptr;

use super::library::{driver_functions, Library};
use crate::Error;

// Each handle is a struct holding one `uint64_t`, which 64-bit Windows passes
// exactly like a plain integer.
driver_functions!(Functions {
    get_version: c"amd_comgr_get_version" fn(*mut usize, *mut usize);
    status_string: c"amd_comgr_status_string" fn(c_int, *mut *const c_char) -> c_int;
    create_data: c"amd_comgr_create_data" fn(c_int, *mut u64) -> c_int;
    release_data: c"amd_comgr_release_data" fn(u64) -> c_int;
    set_data: c"amd_comgr_set_data" fn(u64, usize, *const c_char) -> c_int;
    set_data_name: c"amd_comgr_set_data_name" fn(u64, *const c_char) -> c_int;
    get_data: c"amd_comgr_get_data" fn(u64, *mut usize, *mut c_char) -> c_int;
    create_set: c"amd_comgr_create_data_set" fn(*mut u64) -> c_int;
    destroy_set: c"amd_comgr_destroy_data_set" fn(u64) -> c_int;
    set_add: c"amd_comgr_data_set_add" fn(u64, u64) -> c_int;
    count: c"amd_comgr_action_data_count" fn(u64, c_int, *mut usize) -> c_int;
    nth: c"amd_comgr_action_data_get_data" fn(u64, c_int, usize, *mut u64) -> c_int;
    create_info: c"amd_comgr_create_action_info" fn(*mut u64) -> c_int;
    destroy_info: c"amd_comgr_destroy_action_info" fn(u64) -> c_int;
    set_isa: c"amd_comgr_action_info_set_isa_name" fn(u64, *const c_char) -> c_int;
    set_language: c"amd_comgr_action_info_set_language" fn(u64, c_int) -> c_int;
    set_options: c"amd_comgr_action_info_set_option_list" fn(u64, *const *const c_char, usize) -> c_int;
    set_logging: c"amd_comgr_action_info_set_logging" fn(u64, bool) -> c_int;
    run: c"amd_comgr_do_action" fn(c_int, u64, u64, u64) -> c_int;
});

const LIBRARY: &str = "amd_comgr_2.dll";

const KIND_SOURCE: c_int = 1;
const KIND_LOG: c_int = 5;
const KIND_EXECUTABLE: c_int = 8;

/// Numbers that AMD changed without renaming the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Numbers {
    language_hip: c_int,
    compile_with_device_libs: c_int,
    bitcode_to_relocatable: c_int,
    relocatable_to_executable: c_int,
}

/// ROCm 6.4 and newer.
const NEW: Numbers = Numbers {
    language_hip: 3,
    compile_with_device_libs: 0xC,
    bitcode_to_relocatable: 4,
    relocatable_to_executable: 7,
};

/// ROCm 6.1 to 6.3, from the same header at tag rocm-6.3.0.
const OLD: Numbers = Numbers {
    language_hip: 4,
    compile_with_device_libs: 0xF,
    bitcode_to_relocatable: 6,
    relocatable_to_executable: 9,
};

/// Likely numbers first. The version does not settle it, because 2.9 may have
/// been current before the change.
fn numbers(version: (usize, usize)) -> [Numbers; 2] {
    if version >= (2, 9) {
        [NEW, OLD]
    } else {
        [OLD, NEW]
    }
}

/// Longest compiler output kept in an error.
const MAX_LOG: usize = 4096;

pub(super) struct Compiler {
    functions: Functions,
}

/// A Comgr object, released when dropped.
struct Object {
    handle: u64,
    release: unsafe extern "C" fn(u64) -> c_int,
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: the handle came from the matching create call and is
        // released once. A failure leaves nothing to act on.
        let _ = unsafe { (self.release)(self.handle) };
    }
}

impl Compiler {
    pub(super) fn open() -> Result<Self, Error> {
        let library = Library::open(LIBRARY)?;
        Ok(Self {
            functions: Functions::load(&library)?,
        })
    }

    pub(super) fn version(&self) -> (usize, usize) {
        let (mut major, mut minor) = (0, 0);
        // SAFETY: both pointers are valid for writes.
        unsafe { (self.functions.get_version)(&mut major, &mut minor) };
        (major, minor)
    }

    /// Turns HIP source into a code object for `architecture`, such as
    /// "gfx1030".
    pub(super) fn compile(
        &self,
        source: &str,
        architecture: &str,
        options: &[String],
    ) -> Result<Vec<u8>, Error> {
        let target = c_string(&format!("amdgcn-amd-amdhsa--{architecture}"))?;
        let options = options
            .iter()
            .map(|option| c_string(option))
            .collect::<Result<Vec<_>, _>>()?;
        let [likely, other] = numbers(self.version());
        // The wrong numbers name steps that refuse this input or make no code.
        self.compile_with(likely, source, &target, &options)
            .or_else(|error| {
                self.compile_with(other, source, &target, &options)
                    .map_err(|_| error)
            })
    }

    fn compile_with(
        &self,
        numbers: Numbers,
        source: &str,
        target: &CStr,
        options: &[CString],
    ) -> Result<Vec<u8>, Error> {
        let input = self.source_set(source)?;
        let language = Some(numbers.language_hip);
        let compile = numbers.compile_with_device_libs;
        let bitcode = self.step(compile, language, target, options, &input)?;
        let optimise = [c"-O3".to_owned()];
        let generate = numbers.bitcode_to_relocatable;
        let object = self.step(generate, None, target, &optimise, &bitcode)?;
        let link = numbers.relocatable_to_executable;
        let linked = self.step(link, None, target, &[], &object)?;
        self.first(&linked, KIND_EXECUTABLE)?
            .ok_or_else(|| Error::Compiler {
                call: "amd_comgr_do_action",
                message: "it produced no code".into(),
                log: String::new(),
            })
    }

    fn source_set(&self, source: &str) -> Result<Object, Error> {
        let f = &self.functions;
        let set = self.object("amd_comgr_create_data_set", f.destroy_set, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.create_set)(out) }
        })?;
        let data = self.object("amd_comgr_create_data", f.release_data, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.create_data)(KIND_SOURCE, out) }
        })?;
        // SAFETY: the handles are live. Comgr copies the bytes and the name,
        // and the set keeps its own reference to the data.
        unsafe {
            self.check(
                "amd_comgr_set_data",
                (f.set_data)(data.handle, source.len(), source.as_ptr().cast()),
            )?;
            self.check(
                "amd_comgr_set_data_name",
                (f.set_data_name)(data.handle, c"kernel.hip".as_ptr()),
            )?;
            self.check(
                "amd_comgr_data_set_add",
                (f.set_add)(set.handle, data.handle),
            )?;
        }
        Ok(set)
    }

    fn step(
        &self,
        action: c_int,
        language: Option<c_int>,
        target: &CStr,
        options: &[CString],
        input: &Object,
    ) -> Result<Object, Error> {
        let f = &self.functions;
        let info = self.object("amd_comgr_create_action_info", f.destroy_info, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.create_info)(out) }
        })?;
        let output = self.object("amd_comgr_create_data_set", f.destroy_set, |out| {
            // SAFETY: `out` is valid for writes.
            unsafe { (f.create_set)(out) }
        })?;
        let options: Vec<_> = options.iter().map(|option| option.as_ptr()).collect();
        // SAFETY: the handles are live, and Comgr copies every string.
        let status = unsafe {
            self.check(
                "amd_comgr_action_info_set_isa_name",
                (f.set_isa)(info.handle, target.as_ptr()),
            )?;
            if let Some(language) = language {
                self.check(
                    "amd_comgr_action_info_set_language",
                    (f.set_language)(info.handle, language),
                )?;
            }
            self.check(
                "amd_comgr_action_info_set_option_list",
                (f.set_options)(info.handle, options.as_ptr(), options.len()),
            )?;
            self.check(
                "amd_comgr_action_info_set_logging",
                (f.set_logging)(info.handle, true),
            )?;
            (f.run)(action, info.handle, input.handle, output.handle)
        };
        self.check("amd_comgr_do_action", status)
            .map_err(|error| self.with_log(error, &output))?;
        Ok(output)
    }

    fn with_log(&self, error: Error, output: &Object) -> Error {
        match (error, self.first(output, KIND_LOG)) {
            (Error::Compiler { call, message, .. }, Ok(Some(log))) => {
                let kept = &log[..log.len().min(MAX_LOG)];
                Error::Compiler {
                    call,
                    message,
                    log: String::from_utf8_lossy(kept)
                        .trim_end_matches('\0')
                        .to_owned(),
                }
            }
            (error, _) => error,
        }
    }

    /// The bytes of the first item of `kind`, if there is one.
    fn first(&self, set: &Object, kind: c_int) -> Result<Option<Vec<u8>>, Error> {
        let f = &self.functions;
        let mut count = 0;
        // SAFETY: the handle is live and `count` is valid for writes.
        self.check("amd_comgr_action_data_count", unsafe {
            (f.count)(set.handle, kind, &mut count)
        })?;
        if count == 0 {
            return Ok(None);
        }
        let data = self.object("amd_comgr_action_data_get_data", f.release_data, |out| {
            // SAFETY: index 0 exists and `out` is valid for writes.
            unsafe { (f.nth)(set.handle, kind, 0, out) }
        })?;
        let mut size = 0;
        // SAFETY: without a buffer, Comgr only reports the size.
        self.check("amd_comgr_get_data", unsafe {
            (f.get_data)(data.handle, &mut size, ptr::null_mut())
        })?;
        let mut bytes = vec![0; size];
        // SAFETY: the buffer holds exactly `size` bytes.
        self.check("amd_comgr_get_data", unsafe {
            (f.get_data)(data.handle, &mut size, bytes.as_mut_ptr().cast())
        })?;
        Ok(Some(bytes))
    }

    fn object(
        &self,
        call: &'static str,
        release: unsafe extern "C" fn(u64) -> c_int,
        create: impl FnOnce(&mut u64) -> c_int,
    ) -> Result<Object, Error> {
        let mut handle = 0;
        self.check(call, create(&mut handle))?;
        Ok(Object { handle, release })
    }

    fn check(&self, call: &'static str, status: c_int) -> Result<(), Error> {
        if status == 0 {
            return Ok(());
        }
        let mut text = ptr::null();
        // SAFETY: `text` is valid for writes. On success it points to a string
        // that Comgr never frees.
        let message = unsafe {
            if (self.functions.status_string)(status, &mut text) == 0 && !text.is_null() {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            } else {
                format!("status {status}")
            }
        };
        Err(Error::Compiler {
            call,
            message,
            log: String::new(),
        })
    }
}

fn c_string(text: &str) -> Result<CString, Error> {
    CString::new(text).map_err(|_| Error::Invalid("a compiler setting contains a zero".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_decides_which_numbers_come_first() {
        assert_eq!(numbers((2, 8)), [OLD, NEW]);
        assert_eq!(numbers((2, 9)), [NEW, OLD]);
        assert_eq!(numbers((3, 0)), [NEW, OLD]);
    }

    /// The set for another driver must give an error, or the second try would
    /// never happen.
    #[test]
    fn only_one_set_of_numbers_works_and_the_other_is_an_error() {
        let compiler = match Compiler::open() {
            Ok(compiler) => compiler,
            Err(error) => return eprintln!("skipped: {error}"),
        };
        let works = [NEW, OLD].map(|numbers| {
            let target = c"amdgcn-amd-amdhsa--gfx1030";
            let options = [c"-nogpuinc".to_owned()];
            compiler
                .compile_with(numbers, "int nothing;", target, &options)
                .is_ok()
        });
        assert!(works[0] != works[1], "{works:?}");
    }

    #[test]
    fn a_syntax_error_reports_the_compiler_log() {
        let compiler = match Compiler::open() {
            Ok(compiler) => compiler,
            Err(error) => return eprintln!("skipped: {error}"),
        };
        match compiler.compile("this is not code", "gfx1030", &[]) {
            Err(Error::Compiler { log, .. }) => assert!(log.contains("error:"), "{log}"),
            other => panic!("{other:?}"),
        }
        assert!(compiler.compile("", "gfx0", &[]).is_err());
    }
}
