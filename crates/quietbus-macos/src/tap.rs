//! A process tap and the private device it is read through.
#![allow(unsafe_code)] // Core Audio is a C and Objective-C interface.

use std::ffi::CStr;
use std::ptr::{null, NonNull};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioDevicePropertyNominalSampleRate, kAudioSubTapUIDKey, kAudioTapPropertyDescription,
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap, AudioObjectID,
    AudioObjectSetPropertyData, CATapDescription, CATapMuteBehavior,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use quietbus_core::platform::{Direction, PlatformError};

use crate::session::End;
use crate::{devices, hal, watch};

/// Copies what a set of processes plays, as stereo. Only Quietbus sees it.
pub struct Tap {
    id: AudioObjectID,
    description: Retained<CATapDescription>,
}

// SAFETY: the description belongs to this tap alone and is only used through
// `&mut self`, so one thread at a time touches it.
unsafe impl Send for Tap {}

impl Tap {
    /// With `mute`, the originals fall silent while the tap is being read, and
    /// return when reading stops for any reason.
    pub fn new(processes: &[AudioObjectID], mute: bool) -> Result<Self, PlatformError> {
        // SAFETY: the array holds process object ids, as the call requires.
        let description = unsafe {
            CATapDescription::initStereoMixdownOfProcesses(
                CATapDescription::alloc(),
                &numbers(processes),
            )
        };
        // SAFETY: plain setters on an object nobody else has.
        unsafe {
            description.setName(&NSString::from_str("Quietbus app"));
            description.setPrivate(true);
            description.setMuteBehavior(behavior(mute));
        }
        let mut id = 0;
        // SAFETY: the description and the output are live for the call.
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &raw mut id) };
        hal::check(status, "capturing the app")?;
        Ok(Self { id, description })
    }

    /// Captures these processes from now on, without a gap in the others.
    pub fn set_processes(&mut self, processes: &[AudioObjectID]) -> Result<(), PlatformError> {
        // SAFETY: as in `new`.
        unsafe { self.description.setProcesses(&numbers(processes)) };
        self.apply("following the app's processes")
    }

    pub fn set_mute(&mut self, mute: bool) -> Result<(), PlatformError> {
        // SAFETY: a plain setter.
        unsafe { self.description.setMuteBehavior(behavior(mute)) };
        self.apply("muting the original")
    }

    fn apply(&mut self, doing: &str) -> Result<(), PlatformError> {
        let address = hal::global(kAudioTapPropertyDescription);
        let mut description: *const CATapDescription = &raw const *self.description;
        // SAFETY: the value is one object pointer that outlives the call.
        let status = unsafe {
            AudioObjectSetPropertyData(
                self.id,
                NonNull::from(&address),
                0,
                null(),
                size_of::<*const CATapDescription>() as u32,
                NonNull::from(&mut description).cast(),
            )
        };
        hal::check(status, doing)
    }

    fn uid(&self) -> Retained<NSString> {
        // SAFETY: plain getters.
        unsafe { self.description.UUID() }.UUIDString()
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: `new` created the id. Failure means it is already gone.
        unsafe { AudioHardwareDestroyProcessTap(self.id) };
    }
}

fn numbers(ids: &[AudioObjectID]) -> Retained<NSArray<NSNumber>> {
    let numbers: Vec<_> = ids.iter().map(|id| NSNumber::new_u32(*id)).collect();
    NSArray::from_retained_slice(&numbers)
}

fn behavior(mute: bool) -> CATapMuteBehavior {
    if mute {
        CATapMuteBehavior::MutedWhenTapped
    } else {
        CATapMuteBehavior::Unmuted
    }
}

/// A device only this program sees, whose one input is a tap. It holds no real
/// device, so an interface's microphones stay closed.
pub struct TapDevice(AudioObjectID);

impl TapDevice {
    pub fn new(tap: &Tap) -> Result<Self, PlatformError> {
        let description = device_description(&tap.uid());
        // SAFETY: NSDictionary and CFDictionary are the same object type.
        let description: &CFDictionary =
            unsafe { &*Retained::as_ptr(&description).cast::<CFDictionary>() };
        let mut id = 0;
        // SAFETY: the keys and values have the types the header asks for.
        let status =
            unsafe { AudioHardwareCreateAggregateDevice(description, NonNull::from(&mut id)) };
        hal::check(status, "opening the captured audio")?;
        Ok(Self(id))
    }

    /// Current rate and channels.
    pub fn end(&self) -> Result<End, PlatformError> {
        Ok(End {
            service: watch::restarts(),
            object: self.0,
            rate: hal::get(self.0, hal::global(kAudioDevicePropertyNominalSampleRate))?,
            channels: devices::channels(self.0, Direction::Input)?,
        })
    }
}

impl Drop for TapDevice {
    fn drop(&mut self) {
        // SAFETY: `new` created the id. Failure means it is already gone.
        unsafe { AudioHardwareDestroyAggregateDevice(self.0) };
    }
}

fn device_description(tap_uid: &NSString) -> Retained<NSDictionary<NSString, AnyObject>> {
    let taps = NSArray::from_retained_slice(&[dictionary(&[(kAudioSubTapUIDKey, tap_uid)])]);
    let uid = format!("{}{}", devices::CAPTURE_UID, NSUUID::new().UUIDString());
    dictionary(&[
        (
            kAudioAggregateDeviceNameKey,
            &NSString::from_str("Quietbus app"),
        ),
        (kAudioAggregateDeviceUIDKey, &NSString::from_str(&uid)),
        (kAudioAggregateDeviceIsPrivateKey, &NSNumber::new_i32(1)),
        (kAudioAggregateDeviceTapListKey, &taps),
    ])
}

fn dictionary(entries: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<_> = entries
        .iter()
        .map(|(key, _)| NSString::from_str(&key.to_string_lossy()))
        .collect();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let values: Vec<&AnyObject> = entries.iter().map(|(_, value)| *value).collect();
    NSDictionary::from_slices(&keys, &values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_is_private_and_holds_only_the_tap() {
        let description = device_description(&NSString::from_str("tap-1"));
        let value =
            |key: &CStr| description.objectForKey(&NSString::from_str(&key.to_string_lossy()));
        let private = value(kAudioAggregateDeviceIsPrivateKey).unwrap();
        assert_eq!(private.downcast_ref::<NSNumber>().unwrap().as_i32(), 1);
        let uid = value(kAudioAggregateDeviceUIDKey).unwrap();
        let uid = uid.downcast_ref::<NSString>().unwrap().to_string();
        assert!(uid.starts_with(devices::CAPTURE_UID) && uid.len() > devices::CAPTURE_UID.len());
        let taps = value(kAudioAggregateDeviceTapListKey).unwrap();
        assert_eq!(taps.downcast_ref::<NSArray>().unwrap().count(), 1);
        assert!(value(objc2_core_audio::kAudioAggregateDeviceSubDeviceListKey).is_none());
    }
}
