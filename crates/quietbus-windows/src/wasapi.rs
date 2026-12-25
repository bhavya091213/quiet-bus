//! Opens a device, the steps that recording and playing share.
#![allow(unsafe_code)]

use std::ptr;

use quietbus_core::platform::{DeviceId, PlatformError};
use windows::core::{Error, Interface, HRESULT, HSTRING};
use windows::Win32::Foundation::{ERROR_NOT_FOUND, E_ACCESSDENIED, E_INVALIDARG};
use windows::Win32::Media::Audio::{
    EDataFlow, IAudioClient, IAudioClient3, IMMDevice, IMMEndpoint, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_ENGINE_PERIODICITY_LOCKED, AUDCLNT_E_SERVICE_NOT_RUNNING,
    AUDCLNT_E_WRONG_ENDPOINT_TYPE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};

use crate::com::os_error;
use crate::devices;
use crate::threads::Event;
use crate::timing::{frames_from_hns, EnginePeriods};
use crate::wire::{Encoding, WireFormat};

/// A device format in memory that Windows allocated.
pub(crate) struct MixFormat(ptr::NonNull<WAVEFORMATEX>);

impl MixFormat {
    pub(crate) fn of(client: &IAudioClient) -> Result<Self, Error> {
        // SAFETY: on success the call returns a CoTaskMem allocation, which the
        // new value frees.
        let raw = unsafe { client.GetMixFormat()? };
        ptr::NonNull::new(raw)
            .map(Self)
            .ok_or_else(|| Error::from_hresult(E_INVALIDARG))
    }

    fn base(&self) -> WAVEFORMATEX {
        // SAFETY: Windows returned a valid WAVEFORMATEX. It is packed, so it is
        // copied out unaligned.
        unsafe { self.0.as_ptr().read_unaligned() }
    }

    pub(crate) fn channels(&self) -> u16 {
        self.base().nChannels
    }

    fn describe(&self) -> Option<WireFormat> {
        let base = self.base();
        let extra = size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>();
        let sub_tag = (usize::from(base.cbSize) >= extra).then(|| {
            // SAFETY: cbSize says that the extensible fields follow the header.
            let full = unsafe {
                self.0
                    .as_ptr()
                    .cast::<WAVEFORMATEXTENSIBLE>()
                    .read_unaligned()
            };
            let sub_format = full.SubFormat;
            sub_format.data1
        });
        let encoding = Encoding::from_tags(base.wFormatTag, sub_tag, base.wBitsPerSample)?;
        WireFormat::new(
            encoding,
            base.nChannels,
            base.nSamplesPerSec,
            base.nBlockAlign,
        )
    }

    fn set_rate(&mut self, sample_rate: u32) {
        // SAFETY: the allocation holds a valid WAVEFORMATEX that only this value
        // refers to. It is packed, so it is read and written unaligned.
        unsafe {
            let mut base = self.0.as_ptr().read_unaligned();
            base.nSamplesPerSec = sample_rate;
            base.nAvgBytesPerSec = sample_rate.saturating_mul(u32::from(base.nBlockAlign));
            self.0.as_ptr().write_unaligned(base);
        }
    }
}

impl Drop for MixFormat {
    fn drop(&mut self) {
        // SAFETY: the pointer came from GetMixFormat and is freed only here.
        unsafe { CoTaskMemFree(Some(self.0.as_ptr().cast())) };
    }
}

/// An initialised shared-mode stream that has not started.
pub(crate) struct OpenClient {
    pub(crate) client: IAudioClient,
    pub(crate) wake: Event,
    pub(crate) format: WireFormat,
    pub(crate) period_frames: u32,
    pub(crate) buffer_frames: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Speed {
    /// The smallest period the driver allows.
    Smallest,
    /// The period another app has locked the device to.
    Current,
    /// The plain `IAudioClient` way, usually 10 ms.
    Default,
}

/// Opens a device event-driven, as fast as it allows.
///
/// A device of the other direction than `flow` is refused. `wanted_rate` asks
/// Windows to convert when the device runs at another rate. Only the default
/// period supports that, so it costs delay.
pub(crate) fn open_client(
    id: &DeviceId,
    flow: EDataFlow,
    wanted_rate: Option<u32>,
) -> Result<OpenClient, PlatformError> {
    let device = find_device(id)?;
    check_direction(&device, flow).map_err(|e| device_error(id, &e))?;
    let mut speed = Speed::Smallest;
    loop {
        // A client that failed to initialise may not be reused, so each try
        // activates a new one.
        match try_open(&device, wanted_rate, speed) {
            Ok(open) => return open,
            Err(e) if speed == Speed::Default || is_final(e.code()) => {
                return Err(device_error(id, &e));
            }
            Err(e) => {
                speed = if speed == Speed::Smallest
                    && e.code() == AUDCLNT_E_ENGINE_PERIODICITY_LOCKED
                {
                    Speed::Current
                } else {
                    Speed::Default
                };
            }
        }
    }
}

/// The outer error may go away at another speed; the inner one will not.
fn try_open(
    device: &IMMDevice,
    wanted_rate: Option<u32>,
    speed: Speed,
) -> Result<Result<OpenClient, PlatformError>, Error> {
    // SAFETY: COM runs on this thread, or no IMMDevice could exist here.
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
    let mut mix = MixFormat::of(&client)?;
    let Some(mut format) = mix.describe() else {
        let reason = "the device uses an unknown sample format";
        return Ok(Err(PlatformError::Unsupported(reason.into())));
    };
    let convert = wanted_rate.filter(|rate| *rate != format.sample_rate);
    if let Some(rate) = convert {
        mix.set_rate(rate);
        format.sample_rate = rate;
    }
    let period_frames = if speed == Speed::Default || convert.is_some() {
        initialize_default(&client, &mix, format.sample_rate, convert.is_some())?
    } else {
        initialize_fast(&client, &mix, speed)?
    };
    let wake = match Event::pulse() {
        Ok(wake) => wake,
        Err(error) => return Ok(Err(error)),
    };
    // SAFETY: the client is initialised with the event flag. `OpenClient` keeps
    // the event open until after the client is stopped and released.
    let buffer_frames = unsafe {
        client.SetEventHandle(wake.handle())?;
        client.GetBufferSize()?
    };
    Ok(Ok(OpenClient {
        client,
        wake,
        format,
        period_frames: period_frames.clamp(1, buffer_frames.max(1)),
        buffer_frames,
    }))
}

fn initialize_fast(client: &IAudioClient, mix: &MixFormat, speed: Speed) -> Result<u32, Error> {
    let client: IAudioClient3 = client.cast()?;
    let format = mix.0.as_ptr().cast_const();
    let period = if speed == Speed::Current {
        let mut current = ptr::null_mut();
        let mut period = 0;
        // SAFETY: both out-pointers are valid. The returned format is a
        // CoTaskMem allocation, freed at once because only the period matters.
        unsafe {
            let result = client.GetCurrentSharedModeEnginePeriod(&raw mut current, &raw mut period);
            CoTaskMemFree(Some(current.cast_const().cast()));
            result?;
        }
        period
    } else {
        let mut periods = EnginePeriods::default();
        // SAFETY: `format` is the device's mix format, alive in `mix`, and the
        // four out-pointers are valid.
        unsafe {
            client.GetSharedModeEnginePeriod(
                format,
                &raw mut periods.default,
                &raw mut periods.fundamental,
                &raw mut periods.min,
                &raw mut periods.max,
            )?;
        }
        periods
            .smallest()
            .ok_or_else(|| Error::from_hresult(E_INVALIDARG))?
    };
    // SAFETY: `format` is alive in `mix`, and no session id is passed.
    unsafe {
        client.InitializeSharedAudioStream(
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            format,
            None,
        )?;
    }
    Ok(period)
}

fn initialize_default(
    client: &IAudioClient,
    mix: &MixFormat,
    sample_rate: u32,
    convert: bool,
) -> Result<u32, Error> {
    let conversion = if convert {
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
    } else {
        0
    };
    let mut period = 0;
    // SAFETY: the format is alive in `mix` and the out-pointer is valid. Both
    // durations must be zero for a shared event-driven stream.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK | conversion,
            0,
            0,
            mix.0.as_ptr(),
            None,
        )?;
        client.GetDevicePeriod(Some(&raw mut period), None)?;
    }
    Ok(frames_from_hns(period, sample_rate))
}

fn find_device(id: &DeviceId) -> Result<IMMDevice, PlatformError> {
    let devices = devices::enumerator()?;
    // SAFETY: COM runs on this thread, and the id is a valid wide string for the
    // whole call. Windows checks its contents.
    unsafe {
        let device = devices
            .GetDevice(&HSTRING::from(id.0.as_str()))
            .map_err(|e| match e.code() {
                E_INVALIDARG => PlatformError::DeviceNotFound(id.clone()),
                _ => device_error(id, &e),
            })?;
        // Windows still knows unplugged devices, so finding one is not enough.
        match device.GetState() {
            Ok(DEVICE_STATE_ACTIVE) => Ok(device),
            Ok(_) => Err(PlatformError::DeviceNotFound(id.clone())),
            Err(e) => Err(device_error(id, &e)),
        }
    }
}

/// Fails early, while the caller still waits for the outcome. Without this the
/// audio thread would only find out later.
fn check_direction(device: &IMMDevice, flow: EDataFlow) -> Result<(), Error> {
    let endpoint: IMMEndpoint = device.cast()?;
    // SAFETY: COM runs on this thread, or no IMMDevice could exist here.
    if unsafe { endpoint.GetDataFlow()? } == flow {
        Ok(())
    } else {
        Err(Error::from_hresult(AUDCLNT_E_WRONG_ENDPOINT_TYPE))
    }
}

/// No other way of opening the device would help.
fn is_final(code: HRESULT) -> bool {
    [
        E_ACCESSDENIED,
        AUDCLNT_E_DEVICE_INVALIDATED,
        AUDCLNT_E_DEVICE_IN_USE,
        AUDCLNT_E_SERVICE_NOT_RUNNING,
    ]
    .contains(&code)
}

/// Explains a failure of one device.
pub(crate) fn device_error(id: &DeviceId, error: &Error) -> PlatformError {
    match error.code() {
        E_ACCESSDENIED => PlatformError::PermissionDenied,
        AUDCLNT_E_DEVICE_INVALIDATED => PlatformError::DeviceNotFound(id.clone()),
        code if code == ERROR_NOT_FOUND.to_hresult() => PlatformError::DeviceNotFound(id.clone()),
        AUDCLNT_E_DEVICE_IN_USE => {
            PlatformError::Os("another app has exclusive use of the audio device".into())
        }
        AUDCLNT_E_SERVICE_NOT_RUNNING => {
            PlatformError::Os("the Windows audio service is not running".into())
        }
        _ => os_error("using an audio device", error),
    }
}
