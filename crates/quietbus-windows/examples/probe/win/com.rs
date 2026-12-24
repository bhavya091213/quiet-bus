//! Owners for COM, handles and COM memory, and the device list.

#![allow(unsafe_code)]

use std::fmt::Display;

use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_DeviceInterface_FriendlyName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioClient, IAudioClient3, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::report::{Details, Periods};

pub type Res<T> = Result<T, String>;

/// Says what was being done when a call failed.
pub trait Context<T> {
    fn context(self, doing: &str) -> Res<T>;
}

impl<T, E: Display> Context<T> for Result<T, E> {
    fn context(self, doing: &str) -> Res<T> {
        self.map_err(|e| format!("{doing}: {e}"))
    }
}

/// COM on this thread. Declare it before any COM object, so it is dropped last.
pub struct Com(());

impl Com {
    pub fn start() -> Res<Self> {
        // SAFETY: plain call; CoUninitialize follows in Drop only on success.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .context("starting COM")?;
        Ok(Self(()))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: matches the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

/// A closed-on-drop handle.
pub struct Handle(pub HANDLE);

impl Handle {
    /// An event that resets itself after each wait.
    pub fn event() -> Res<Self> {
        // SAFETY: no attributes and no name, so no pointer has to stay valid.
        unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map(Self)
            .context("creating an event")
    }

    pub fn wait(&self, milliseconds: u32) -> bool {
        // SAFETY: the handle is open for as long as self exists.
        unsafe { WaitForSingleObject(self.0, milliseconds) == WAIT_OBJECT_0 }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: self is the only owner of this open handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A mix format in COM memory.
pub struct MixFormat(*mut WAVEFORMATEX);

impl MixFormat {
    pub fn of(client: &IAudioClient) -> Res<Self> {
        // SAFETY: on success the pointer is ours and Drop frees it.
        let format = unsafe { client.GetMixFormat() }.context("reading the mix format")?;
        if format.is_null() {
            return Err("the device has no mix format".into());
        }
        Ok(Self(format))
    }

    pub fn as_ptr(&self) -> *const WAVEFORMATEX {
        self.0
    }

    pub fn base(&self) -> WAVEFORMATEX {
        // SAFETY: not null, and valid until self is dropped. The type is packed.
        unsafe { *self.0 }
    }

    pub fn is_float(&self) -> bool {
        let base = self.base();
        let tag = u32::from(base.wFormatTag);
        let extra = size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>();
        let subtype: Option<GUID> = (tag == WAVE_FORMAT_EXTENSIBLE
            && usize::from(base.cbSize) >= extra)
            // SAFETY: the tag and cbSize say that the longer struct is there.
            .then(|| unsafe { (*self.0.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat });
        base.wBitsPerSample == 32
            && (tag == WAVE_FORMAT_IEEE_FLOAT || subtype == Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT))
    }
}

impl Drop for MixFormat {
    fn drop(&mut self) {
        // SAFETY: GetMixFormat allocated it with CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

/// An active audio endpoint.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
    pub adapter: String,
    pub plays: bool,
    pub is_default: bool,
}

pub fn enumerator() -> Res<IMMDeviceEnumerator> {
    // SAFETY: every caller holds a Com, so COM runs on this thread.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .context("opening the device list")
}

pub fn endpoints() -> Res<Vec<Endpoint>> {
    let list = enumerator()?;
    let mut found = Vec::new();
    for (flow, plays) in [(eCapture, false), (eRender, true)] {
        // SAFETY: plain COM calls on live objects. No default device is an
        // error here and means that none is marked.
        let (devices, default) = unsafe {
            (
                list.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
                    .context("listing devices")?,
                list.GetDefaultAudioEndpoint(flow, eConsole).ok(),
            )
        };
        let default = default.map(|device| device_id(&device)).transpose()?;
        // SAFETY: plain COM call on a live object.
        let count = unsafe { devices.GetCount() }.context("counting devices")?;
        for index in 0..count {
            // SAFETY: the index is below the count of this fixed collection.
            let device = unsafe { devices.Item(index) }.context("reading a device")?;
            let id = device_id(&device)?;
            found.push(Endpoint {
                is_default: default.as_ref() == Some(&id),
                name: property(&device, &PKEY_Device_FriendlyName)?,
                adapter: property(&device, &PKEY_DeviceInterface_FriendlyName)?,
                id,
                plays,
            });
        }
    }
    Ok(found)
}

fn device_id(device: &IMMDevice) -> Res<String> {
    // SAFETY: on success the string is ours; take_string frees it.
    unsafe { device.GetId().map(|text| take_string(text)) }.context("reading a device id")
}

/// Copies a string and frees the original.
///
/// # Safety
/// `text` must be a terminated string from CoTaskMemAlloc that nobody else frees.
unsafe fn take_string(text: PWSTR) -> String {
    // SAFETY: promised by the caller.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.as_ptr().cast_const().cast()));
        copy
    }
}

fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Res<String> {
    // SAFETY: plain COM calls; the returned value clears itself on drop.
    let value = unsafe {
        device
            .OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(key))
    };
    value
        .map(|v| v.to_string())
        .context("reading a device name")
}

pub fn device(id: &str) -> Res<IMMDevice> {
    let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
    // SAFETY: the terminated string outlives the call.
    unsafe { enumerator()?.GetDevice(PCWSTR(wide.as_ptr())) }.context("finding the device")
}

pub fn activate<T: Interface>(id: &str) -> Res<T> {
    // SAFETY: plain COM call without activation parameters.
    unsafe { device(id)?.Activate(CLSCTX_ALL, None) }.context("opening the device")
}

/// Reads the format and periods without starting a stream.
pub fn details(id: &str) -> Res<Details> {
    let client: IAudioClient = activate(id)?;
    let format = MixFormat::of(&client)?;
    let base = format.base();
    let kind = if format.is_float() {
        "float"
    } else {
        "integer"
    };
    let (rate, channels, bits) = (base.nSamplesPerSec, base.nChannels, base.wBitsPerSample);
    Ok(Details {
        rate,
        channels,
        sample: format!("{bits}-bit {kind}"),
        periods: periods(&client.cast().context("opening IAudioClient3")?, &format)?,
    })
}

pub fn periods(client: &IAudioClient3, format: &MixFormat) -> Res<Periods> {
    let (mut default, mut fundamental, mut min, mut max) = (0, 0, 0, 0);
    // SAFETY: the format and all four outputs are valid during the call.
    unsafe {
        client.GetSharedModeEnginePeriod(
            format.as_ptr(),
            &raw mut default,
            &raw mut fundamental,
            &raw mut min,
            &raw mut max,
        )
    }
    .context("reading the periods")?;
    Ok(Periods {
        default,
        fundamental,
        min,
        max,
    })
}
