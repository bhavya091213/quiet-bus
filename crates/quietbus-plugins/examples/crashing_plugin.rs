//! Test plugin that crashes as soon as it is opened.
#![allow(unsafe_code, non_snake_case, missing_docs)]

#[no_mangle]
pub extern "system" fn bundleEntry(_: *mut std::ffi::c_void) -> bool {
    std::process::abort()
}

#[no_mangle]
pub extern "system" fn GetPluginFactory() -> *mut std::ffi::c_void {
    std::process::abort()
}
