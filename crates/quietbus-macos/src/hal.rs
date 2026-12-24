//! Reads and writes Core Audio object properties.
#![allow(unsafe_code)] // Core Audio is a C interface.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::{null, NonNull};

use objc2_core_audio::{
    kAudioDevicePermissionsError, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectPropertyScope, AudioObjectPropertySelector,
    AudioObjectSetPropertyData,
};
use objc2_core_audio_types::AudioValueRange;
use objc2_core_foundation::{CFRetained, CFString};
use quietbus_core::platform::PlatformError;

/// The object that owns every device and process.
pub const SYSTEM: AudioObjectID = 1;

/// A type Core Audio fills in as plain bytes.
///
/// # Safety
/// Every bit pattern must be a valid value.
pub unsafe trait Plain: Copy {}
// SAFETY: any bits are a valid integer or float.
unsafe impl Plain for u32 {}
// SAFETY: as above.
unsafe impl Plain for i32 {}
// SAFETY: as above.
unsafe impl Plain for f64 {}
// SAFETY: two integers without padding.
unsafe impl Plain for [u32; 2] {}
// SAFETY: two floats without padding.
unsafe impl Plain for AudioValueRange {}

pub fn global(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    scoped(selector, kAudioObjectPropertyScopeGlobal)
}

pub fn scoped(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Turns a status into a result, naming what was attempted.
pub fn check(status: i32, doing: &str) -> Result<(), PlatformError> {
    if status == 0 {
        return Ok(());
    }
    if status == kAudioDevicePermissionsError {
        return Err(PlatformError::Os(format!(
            "{doing}: another app has exclusive use of the device"
        )));
    }
    Err(PlatformError::Os(format!("{doing}: {}", code(status))))
}

/// Core Audio codes are usually four readable letters.
fn code(status: i32) -> String {
    let letters = status.to_be_bytes();
    if letters.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        format!("'{}'", String::from_utf8_lossy(&letters))
    } else {
        status.to_string()
    }
}

/// Reads one fixed-size value.
pub fn get<T: Plain>(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
) -> Result<T, PlatformError> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    // SAFETY: both pointers refer to live locals, and `size` is the exact room
    // in `value`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    check(status, "reading a property")?;
    // SAFETY: it was zeroed, and `Plain` allows any bits.
    Ok(unsafe { value.assume_init() })
}

/// Size of a property in bytes.
pub fn size(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
) -> Result<usize, PlatformError> {
    let mut size = 0_u32;
    // SAFETY: both pointers refer to live locals.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
        )
    };
    check(status, "reading a property size")?;
    Ok(size as usize)
}

/// Reads a property of any length into 8-byte aligned memory. Returns the
/// memory and the number of bytes filled.
pub fn get_bytes(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
) -> Result<(Vec<u64>, usize), PlatformError> {
    let room = size(object, address)?;
    let mut words = vec![0_u64; room.div_ceil(8)];
    if room == 0 {
        return Ok((words, 0));
    }
    let mut filled = room as u32;
    // SAFETY: `words` has at least `filled` bytes, and both outlive the call.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut filled),
            NonNull::from(words.as_mut_slice()).cast(),
        )
    };
    check(status, "reading a list")?;
    Ok((words, room.min(filled as usize)))
}

/// Reads a list of object ids.
pub fn get_ids(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
) -> Result<Vec<AudioObjectID>, PlatformError> {
    let (words, bytes) = get_bytes(object, address)?;
    let ids = words.iter().flat_map(|word| {
        let b = word.to_ne_bytes();
        [
            u32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
            u32::from_ne_bytes([b[4], b[5], b[6], b[7]]),
        ]
    });
    Ok(ids.take(bytes / 4).collect())
}

/// Reads a text property.
pub fn get_string(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
) -> Result<String, PlatformError> {
    let mut text: *const CFString = null();
    let mut size = size_of::<*const CFString>() as u32;
    // SAFETY: both pointers refer to live locals, and the caller names a
    // property whose value is one CFString pointer.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut text).cast(),
        )
    };
    check(status, "reading a name")?;
    let text = NonNull::new(text.cast_mut())
        .ok_or_else(|| PlatformError::Os("reading a name: it is missing".into()))?;
    // SAFETY: Core Audio hands the caller one reference to release.
    Ok(unsafe { CFRetained::from_raw(text) }.to_string())
}

/// Writes one fixed-size value.
pub fn set<T: Plain>(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    mut value: T,
    doing: &str,
) -> Result<(), PlatformError> {
    // SAFETY: `value` is live and exactly the size given.
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            size_of::<T>() as u32,
            NonNull::from(&mut value).cast(),
        )
    };
    check(status, doing)
}

/// Finds a device by its stable id. `None` when it is not connected.
pub fn device_by_uid(uid: &str) -> Result<Option<AudioObjectID>, PlatformError> {
    let uid = CFString::from_str(uid);
    let uid_pointer: *const CFString = &raw const *uid;
    let mut device: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    let address = global(objc2_core_audio::kAudioHardwarePropertyTranslateUIDToDevice);
    // SAFETY: the qualifier is one CFString pointer, kept alive by `uid`, and
    // the outputs are live locals of the stated size.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&address),
            size_of::<*const CFString>() as u32,
            (&raw const uid_pointer).cast::<c_void>(),
            NonNull::from(&mut size),
            NonNull::from(&mut device).cast(),
        )
    };
    check(status, "finding a device")?;
    Ok((device != 0).then_some(device))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_failed_in_readable_form() {
        assert!(check(0, "x").is_ok());
        let text = |status| check(status, "starting").unwrap_err().to_string();
        assert!(text(i32::from_be_bytes(*b"!dev")).contains("starting: '!dev'"));
        assert!(text(-50).contains("starting: -50"));
        assert!(text(kAudioDevicePermissionsError).contains("another app"));
    }

    #[test]
    fn an_unknown_uid_is_not_an_error() {
        assert_eq!(device_by_uid("quietbus-no-such-device"), Ok(None));
    }
}
