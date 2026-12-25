//! Finds audio devices and virtual cables.

use objc2_core_audio::{
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyDeviceUID, kAudioDevicePropertyIsHidden,
    kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyTransportType,
    kAudioDeviceTransportTypeVirtual, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioObjectPropertyName, kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput,
    AudioObjectID, AudioObjectPropertyScope,
};
use quietbus_core::platform::{Device, DeviceId, Direction, PlatformError, VirtualCable};

use crate::hal;

/// Unique id of our own driver's device.
const OWN_MIC_UID: &str = "QuietbusMic_UID";
/// Start of every BlackHole device's unique id. Users may already have one.
const BLACKHOLE_UID: &str = "BlackHole";

/// Start of the unique id of each private device an app is captured through.
/// Other programs cannot see those, but this one can.
pub const CAPTURE_UID: &str = "QuietbusTap-";

pub fn scope(direction: Direction) -> AudioObjectPropertyScope {
    match direction {
        Direction::Input => kAudioObjectPropertyScopeInput,
        Direction::Output => kAudioObjectPropertyScopeOutput,
    }
}

pub fn list() -> Result<Vec<Device>, PlatformError> {
    let ids = hal::get_ids(hal::SYSTEM, hal::global(kAudioHardwarePropertyDevices))?;
    let default = |selector| hal::get::<u32>(hal::SYSTEM, hal::global(selector)).ok();
    let default_input = default(kAudioHardwarePropertyDefaultInputDevice);
    let default_output = default(kAudioHardwarePropertyDefaultOutputDevice);
    Ok(ids
        .into_iter()
        // A device unplugged while we look at it is left out.
        .filter_map(|id| describe(id, default_input, default_output).ok())
        .flatten()
        .collect())
}

/// One entry for each direction the device works in.
fn describe(
    object: AudioObjectID,
    default_input: Option<AudioObjectID>,
    default_output: Option<AudioObjectID>,
) -> Result<Vec<Device>, PlatformError> {
    if hal::get::<u32>(object, hal::global(kAudioDevicePropertyIsHidden)).unwrap_or(0) != 0 {
        return Ok(Vec::new());
    }
    let id = DeviceId(hal::get_string(
        object,
        hal::global(kAudioDevicePropertyDeviceUID),
    )?);
    if is_own_capture(&id) {
        return Ok(Vec::new());
    }
    let name = hal::get_string(object, hal::global(kAudioObjectPropertyName))?;
    let transport = hal::get::<u32>(object, hal::global(kAudioDevicePropertyTransportType));
    let is_virtual = transport.is_ok_and(|t| t == kAudioDeviceTransportTypeVirtual);
    let mut entries = Vec::new();
    for (direction, default) in [
        (Direction::Input, default_input),
        (Direction::Output, default_output),
    ] {
        let channels = channels(object, direction)?;
        if channels > 0 {
            entries.push(Device {
                id: id.clone(),
                name: name.clone(),
                direction,
                channels,
                is_virtual,
                is_default: default == Some(object),
            });
        }
    }
    Ok(entries)
}

/// Counts channels over all of a device's streams.
pub fn channels(object: AudioObjectID, direction: Direction) -> Result<u16, PlatformError> {
    let address = hal::scoped(kAudioDevicePropertyStreamConfiguration, scope(direction));
    let (words, bytes) = hal::get_bytes(object, address)?;
    Ok(count_channels(&words[..bytes / 8]))
}

/// Adds up an `AudioBufferList` read as 8-byte words: the buffer count, then
/// two words for each buffer, starting with its channel count.
fn count_channels(words: &[u64]) -> u16 {
    let low = |word: u64| word as u32;
    let buffers = words.first().map_or(0, |w| low(*w) as usize);
    let total: u32 = words
        .iter()
        .skip(1)
        .step_by(2)
        .take(buffers)
        .map(|w| low(*w))
        .sum();
    u16::try_from(total).unwrap_or(u16::MAX)
}

/// Capture devices are not for the user: one chosen as the mic would send an
/// app's sound into the call.
fn is_own_capture(id: &DeviceId) -> bool {
    id.0.starts_with(CAPTURE_UID)
}

/// Finds a connected device that [`list`] may show.
pub fn find(id: &DeviceId) -> Result<AudioObjectID, PlatformError> {
    let missing = || PlatformError::DeviceNotFound(id.clone());
    if is_own_capture(id) {
        return Err(missing());
    }
    let object = hal::device_by_uid(&id.0)?.ok_or_else(missing)?;
    let alive = hal::get::<u32>(object, hal::global(kAudioDevicePropertyDeviceIsAlive));
    match alive {
        Ok(0) | Err(_) => Err(missing()),
        Ok(_) => Ok(object),
    }
}

/// Picks the cable reserved for the mic: ours, or else the smallest BlackHole.
pub fn mic_cable(devices: &[Device]) -> Option<VirtualCable> {
    let with_id = |id: &DeviceId, direction| {
        devices
            .iter()
            .find(|d| d.id == *id && d.direction == direction)
    };
    let cable = |id: &DeviceId| {
        Some(VirtualCable {
            playback: with_id(id, Direction::Output)?.clone(),
            recording: with_id(id, Direction::Input)?.clone(),
        })
    };
    cable(&DeviceId(OWN_MIC_UID.into())).or_else(|| {
        devices
            .iter()
            .filter(|d| d.is_virtual && d.id.0.starts_with(BLACKHOLE_UID))
            .filter_map(|d| cable(&d.id))
            .min_by_key(|c| c.recording.channels)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both_ways(uid: &str, channels: u16, is_virtual: bool) -> [Device; 2] {
        [Direction::Input, Direction::Output].map(|direction| Device {
            id: DeviceId(uid.into()),
            name: uid.into(),
            direction,
            channels,
            is_virtual,
            is_default: false,
        })
    }

    fn chosen(devices: &[Device]) -> Option<String> {
        mic_cable(devices).map(|c| c.playback.id.0)
    }

    #[test]
    fn our_own_mic_wins_over_blackhole() {
        let mut devices = both_ways("BlackHole16ch_UID", 16, true).to_vec();
        devices.extend(both_ways("BlackHole2ch_UID", 2, true));
        assert_eq!(chosen(&devices).as_deref(), Some("BlackHole2ch_UID"));
        devices.extend(both_ways(OWN_MIC_UID, 2, true));
        assert_eq!(chosen(&devices).as_deref(), Some(OWN_MIC_UID));
    }

    #[test]
    fn a_real_or_one_way_device_is_not_a_virtual_mic() {
        assert_eq!(chosen(&both_ways("Interface", 2, false)), None);
        assert_eq!(chosen(&both_ways(OWN_MIC_UID, 2, true)[..1]), None);
    }

    #[test]
    fn channels_are_added_over_streams() {
        // Two buffers, of 2 and 8 channels, each with a size and a pointer.
        let size = 512_u64 << 32;
        assert_eq!(count_channels(&[2, 2 | size, 0, 8 | size, 0]), 10);
        assert_eq!(count_channels(&[0]), 0);
        assert_eq!(count_channels(&[]), 0);
    }

    #[test]
    fn only_our_capture_devices_are_kept_from_the_user() {
        assert!(is_own_capture(&DeviceId(format!("{CAPTURE_UID}1234"))));
        assert!(!is_own_capture(&DeviceId(OWN_MIC_UID.into())));
        assert!(!is_own_capture(&DeviceId("BuiltInMicrophoneDevice".into())));
    }

    #[test]
    fn a_missing_device_is_reported_by_its_id() {
        let id = DeviceId("quietbus-no-such-device".into());
        assert_eq!(find(&id), Err(PlatformError::DeviceNotFound(id)));
    }
}
