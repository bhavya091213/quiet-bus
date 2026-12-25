//! Loads a VST3 file and asks it what it contains.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use vst3::ComPtr;
use vst3::Steinberg::{kResultOk, PClassInfo, PClassInfo2, TUID};
use vst3::Steinberg::{IPluginFactory, IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait};

use super::text;
use crate::host::PluginError;

type GetFactory = unsafe extern "system" fn() -> *mut IPluginFactory;

/// One effect or instrument inside a VST3 file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginClass {
    /// The plugin's permanent identity.
    pub id: [u8; 16],
    /// Name to show.
    pub name: String,
    /// Who made it, or empty.
    pub vendor: String,
    /// Version text, or empty.
    pub version: String,
    /// False for instruments, which make sound instead of changing it.
    pub is_effect: bool,
}

/// Loads the file, or returns the factory of a file loaded before. Files stay
/// loaded until the app exits: system frameworks may keep pointers into them.
pub(super) fn factory(path: &Path) -> Result<ComPtr<IPluginFactory>, PluginError> {
    static LOADED: Mutex<Option<HashMap<PathBuf, ComPtr<IPluginFactory>>>> = Mutex::new(None);
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    let loaded = loaded.get_or_insert_with(HashMap::new);
    if let Some(factory) = loaded.get(path) {
        return Ok(factory.clone());
    }
    let get_factory = system::load(path).map_err(PluginError::Load)?;
    // SAFETY: the symbol has this signature in every VST3 file, and the
    // returned reference is ours.
    let factory = unsafe { ComPtr::from_raw(get_factory()) };
    let factory = factory.ok_or_else(|| PluginError::Load("it is empty".into()))?;
    loaded.insert(path.to_owned(), factory.clone());
    Ok(factory)
}

/// Lists what a VST3 file contains. This runs the plugin's code, so scanning
/// does it in a child process.
///
/// # Errors
/// Fails when the file cannot be loaded.
pub fn classes(path: &Path) -> Result<Vec<PluginClass>, PluginError> {
    let factory = factory(path)?;
    let newer = factory.cast::<IPluginFactory2>();
    let mut found = Vec::new();
    // SAFETY: the factory is valid, and both structs are plain data for which
    // all zeros is a valid value.
    unsafe {
        for index in 0..factory.countClasses() {
            let mut basic: PClassInfo = std::mem::zeroed();
            if factory.getClassInfo(index, &mut basic) != kResultOk
                || text(&basic.category) != "Audio Module Class"
            {
                continue;
            }
            let mut more: PClassInfo2 = std::mem::zeroed();
            let has_more = newer
                .as_ref()
                .is_some_and(|f| f.getClassInfo2(index, &mut more) == kResultOk);
            found.push(PluginClass {
                id: basic.cid.map(|byte| byte as u8),
                name: text(&basic.name),
                vendor: text(&more.vendor),
                version: text(&more.version),
                is_effect: !has_more || !text(&more.subCategories).contains("Instrument"),
            });
        }
    }
    Ok(found)
}

pub(super) fn class_id(id: [u8; 16]) -> TUID {
    id.map(|byte| byte as _)
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use core_foundation_sys::base::CFRelease;
    use core_foundation_sys::bundle::{
        CFBundleCreate, CFBundleGetFunctionPointerForName, CFBundleLoadExecutable, CFBundleRef,
    };
    use core_foundation_sys::string::{kCFStringEncodingUTF8, CFStringCreateWithBytes};
    use core_foundation_sys::url::CFURLCreateFromFileSystemRepresentation;

    pub(super) fn load(path: &Path) -> Result<super::GetFactory, String> {
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: plain Core Foundation calls with checked results. The bundle
        // is never released, so the code stays loaded.
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(
                null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                1,
            );
            if url.is_null() {
                return Err("the path is not valid".into());
            }
            let bundle = CFBundleCreate(null(), url);
            CFRelease(url.cast());
            if bundle.is_null() {
                return Err("it is not a plugin bundle".into());
            }
            if CFBundleLoadExecutable(bundle) == 0 {
                return Err("macOS refused to load its code".into());
            }
            let entry = symbol(bundle, "bundleEntry");
            let factory = symbol(bundle, "GetPluginFactory");
            if entry.is_null() || factory.is_null() {
                return Err("it is not a VST3 plugin".into());
            }
            let entry: extern "C" fn(CFBundleRef) -> bool = std::mem::transmute(entry);
            if !entry(bundle) {
                return Err("it refused to start".into());
            }
            Ok(std::mem::transmute::<*const c_void, super::GetFactory>(
                factory,
            ))
        }
    }

    /// # Safety
    /// `bundle` must be valid.
    unsafe fn symbol(bundle: CFBundleRef, name: &str) -> *const c_void {
        // SAFETY: `name` outlives the call and the string is released once.
        unsafe {
            let len = name.len() as isize;
            let name =
                CFStringCreateWithBytes(null_mut(), name.as_ptr(), len, kCFStringEncodingUTF8, 0);
            let found = CFBundleGetFunctionPointerForName(bundle, name);
            CFRelease(name.cast());
            found
        }
    }
}

#[cfg(windows)]
mod system {
    use std::path::Path;

    use libloading::os::windows::{Library, LOAD_WITH_ALTERED_SEARCH_PATH};

    pub(super) fn load(path: &Path) -> Result<super::GetFactory, String> {
        let file = crate::scan::windows_binary(path);
        // SAFETY: loading runs the plugin's start code, which is the point.
        // The library is leaked, so the symbols stay valid.
        unsafe {
            let library = Library::load_with_flags(file, LOAD_WITH_ALTERED_SEARCH_PATH)
                .map_err(|e| e.to_string())?;
            let library = Box::leak(Box::new(library));
            if let Ok(init) = library.get::<extern "system" fn() -> bool>(b"InitDll\0") {
                if !init() {
                    return Err("it refused to start".into());
                }
            }
            let factory = library
                .get::<super::GetFactory>(b"GetPluginFactory\0")
                .map_err(|_| "it is not a VST3 plugin".to_owned())?;
            Ok(*factory)
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    pub(super) fn load(_: &std::path::Path) -> Result<super::GetFactory, String> {
        Err("plugins need macOS or Windows".into())
    }
}
