//! Lists audio devices and virtual cables.

#![allow(unsafe_code)]

use quietbus_core::platform::{Device, DeviceId, Direction, PlatformError, VirtualCable};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_DeviceInterface_FriendlyName, PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, PKEY_AudioEngine_DeviceFormat, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Variant::{VT_BLOB, VT_LPWSTR};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

use crate::cables::{self, Endpoint};
use crate::com::{on_mta, os_error, take_string};
use crate::wasapi::MixFormat;

pub(crate) fn list() -> Result<Vec<Device>, PlatformError> {
    Ok(endpoints()?.into_iter().map(|end| end.device).collect())
}

pub(crate) fn virtual_mic() -> Result<Option<VirtualCable>, PlatformError> {
    Ok(cables::mic_cable(&endpoints()?))
}

pub(crate) fn app_cables() -> Result<Vec<VirtualCable>, PlatformError> {
    Ok(cables::app_cables(&endpoints()?))
}

/// Every cable, the mic's first.
pub(crate) fn cables() -> Result<Vec<VirtualCable>, PlatformError> {
    Ok(cables::pair(&endpoints()?))
}

/// The default output and the mic's cable, both from one look at the devices.
pub(crate) fn default_output() -> Result<(DeviceId, Option<VirtualCable>), PlatformError> {
    let endpoints = endpoints()?;
    let default = endpoints
        .iter()
        .map(|end| &end.device)
        .find(|device| device.is_default && device.direction == Direction::Output)
        .map(|device| device.id.clone())
        .ok_or_else(|| PlatformError::Os("Windows has no default output".into()))?;
    Ok((default, cables::mic_cable(&endpoints)))
}

/// The entry point to every audio device. Call it in the multithreaded apartment.
pub(crate) fn enumerator() -> Result<IMMDeviceEnumerator, PlatformError> {
    // SAFETY: the class id and the requested interface belong together, and the
    // calling thread has entered an apartment.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|error| os_error("opening the device list", &error))
}

/// Devices that are plugged in and enabled, for one direction. One that is
/// unplugged during the call is left out.
pub(crate) fn active(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> Result<Vec<IMMDevice>, PlatformError> {
    // SAFETY: plain calls on a live COM object with values, not pointers.
    let (collection, count) = unsafe {
        enumerator
            .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
            .and_then(|collection| {
                let count = collection.GetCount()?;
                Ok((collection, count))
            })
    }
    .map_err(|error| os_error("listing devices", &error))?;
    Ok((0..count)
        // SAFETY: the index is below the collection's fixed count.
        .filter_map(|index| unsafe { collection.Item(index) }.ok())
        .collect())
}

fn endpoints() -> Result<Vec<Endpoint>, PlatformError> {
    on_mta(|| {
        let enumerator = enumerator()?;
        let mut endpoints = Vec::new();
        for (flow, direction) in [(eCapture, Direction::Input), (eRender, Direction::Output)] {
            // Fails when there is no device at all, which is not an error here.
            // SAFETY: a plain call on a live COM object.
            let default = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
                .and_then(|device| id_of(&device))
                .ok();
            for device in active(&enumerator, flow)? {
                endpoints.extend(read(&device, direction, default.as_deref()));
            }
        }
        Ok(endpoints)
    })
}

/// `None` when the device was unplugged meanwhile or cannot be opened.
fn read(device: &IMMDevice, direction: Direction, default: Option<&str>) -> Option<Endpoint> {
    let id = id_of(device).ok()?;
    // SAFETY: a plain call on a live COM object.
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    let name = text(&store, &PKEY_Device_FriendlyName).unwrap_or_else(|| "Unnamed device".into());
    let adapter = text(&store, &PKEY_DeviceInterface_FriendlyName)
        .unwrap_or_else(|| cables::adapter_from_name(&name).to_owned());
    let enumerator = text(&store, &PKEY_Device_EnumeratorName).unwrap_or_default();
    Some(Endpoint {
        device: Device {
            is_default: default == Some(id.as_str()),
            id: DeviceId(id),
            name,
            direction,
            channels: channels(&store).or_else(|| mix_channels(device))?,
            is_virtual: cables::is_virtual(&enumerator, &adapter),
        },
        adapter,
    })
}

fn id_of(device: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: `GetId` returns a string the caller must free with
    // `CoTaskMemFree`, which `take_string` does.
    unsafe { Ok(take_string(device.GetId()?)) }
}

/// A text property. `None` when it is missing, empty or of another type.
fn text(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: `key` outlives the call. The returned value clears itself on drop.
    let value = unsafe { store.GetValue(key) }.ok()?;
    if value.vt() != VT_LPWSTR {
        return None;
    }
    // SAFETY: the type tag says the union holds `pwszVal`.
    let pointer = unsafe { value.Anonymous.Anonymous.Anonymous.pwszVal };
    if pointer.is_null() {
        return None;
    }
    // SAFETY: a non-null `VT_LPWSTR` is null-terminated and lives as long as `value`.
    let text = String::from_utf16_lossy(unsafe { pointer.as_wide() });
    Some(text).filter(|text| !text.is_empty())
}

/// Channels of the shared-mode format chosen in the Sound settings. Reading the
/// property does not open the device.
fn channels(store: &IPropertyStore) -> Option<u16> {
    // SAFETY: the key is a static. The returned value clears itself on drop.
    let value = unsafe { store.GetValue(&PKEY_AudioEngine_DeviceFormat) }.ok()?;
    if value.vt() != VT_BLOB {
        return None;
    }
    // SAFETY: the type tag says the union holds `blob`.
    let blob = unsafe { value.Anonymous.Anonymous.Anonymous.blob };
    if blob.pBlobData.is_null() || blob.cbSize < 4 {
        return None;
    }
    // The blob is a WAVEFORMATEX: a u16 format tag, then a u16 channel count.
    // SAFETY: at least four bytes are readable, and `value` keeps them alive.
    let head = unsafe { std::slice::from_raw_parts(blob.pBlobData, 4) };
    Some(u16::from_le_bytes([head[2], head[3]])).filter(|channels| *channels > 0)
}

/// The slower way, for a device that does not store its format.
fn mix_channels(device: &IMMDevice) -> Option<u16> {
    // SAFETY: a plain call on a live COM object, without activation parameters.
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;
    let channels = MixFormat::of(&client).ok()?.channels();
    Some(channels).filter(|channels| *channels > 0)
}
