//! Loads the driver's libraries from `System32` and nowhere else.
#![allow(unsafe_code)] // Loading a library and typing its functions.

use std::ffi::{c_char, c_void, CStr};
use std::ptr::{self, NonNull};

use crate::Error;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

/// A loaded library. It is never unloaded, because the HIP runtime starts
/// threads of its own and does not support that.
pub(super) struct Library {
    name: &'static str,
    module: NonNull<c_void>,
}

impl Library {
    pub(super) fn open(name: &'static str) -> Result<Self, Error> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero and outlives the call. The flag
        // keeps the search, dependencies included, inside System32.
        let module =
            unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        let module = NonNull::new(module).ok_or_else(|| Error::DriverMissing {
            library: name,
            reason: std::io::Error::last_os_error().to_string(),
        })?;
        Ok(Self { name, module })
    }

    /// Finds a function by its exported name.
    ///
    /// # Safety
    /// `F` must be the `extern "C"` function pointer type that the library's
    /// header declares for `symbol`.
    pub(super) unsafe fn function<F: Copy>(&self, symbol: &'static CStr) -> Result<F, Error> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        // SAFETY: the module stays loaded and the name ends with a zero.
        let found = unsafe { GetProcAddress(self.module.as_ptr(), symbol.as_ptr()) };
        let found = NonNull::new(found).ok_or_else(|| Error::FunctionMissing {
            library: self.name,
            function: symbol.to_string_lossy().into_owned(),
        })?;
        // SAFETY: both are pointers of the same size, and the caller vouches
        // for the signature.
        Ok(unsafe { std::mem::transmute_copy::<_, F>(&found) })
    }
}

/// Declares a struct of driver functions and a `load` that finds them all.
macro_rules! driver_functions {
    ($name:ident { $($field:ident: $symbol:literal fn($($arg:ty),*) $(-> $ret:ty)?;)+ }) => {
        pub(super) struct $name {
            $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)+
        }

        impl $name {
            fn load(library: &$crate::gpu::library::Library) -> Result<Self, $crate::Error> {
                // SAFETY: the declarations follow the headers named above them.
                unsafe { Ok(Self { $($field: library.function($symbol)?,)+ }) }
            }
        }
    };
}
pub(super) use driver_functions;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_libraries_and_functions_are_errors() {
        let missing = Library::open("quietbus-no-such-driver.dll").err();
        let missing = missing.expect("must fail").to_string();
        assert!(missing.contains("quietbus-no-such-driver.dll"), "{missing}");
        let library = Library::open("kernel32.dll").unwrap();
        // SAFETY: the function is never called, because it does not exist.
        let function = unsafe { library.function::<unsafe extern "C" fn()>(c"NoSuchFunction") };
        assert!(matches!(function, Err(Error::FunctionMissing { .. })));
    }
}
