//! Test plugin that never finishes opening.
#![allow(unsafe_code, non_snake_case, missing_docs)]

#[no_mangle]
pub extern "system" fn bundleEntry(_: *mut std::ffi::c_void) -> bool {
    true
}

#[no_mangle]
pub extern "system" fn GetPluginFactory() -> *mut std::ffi::c_void {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
