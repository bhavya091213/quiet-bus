//! Opens a copy of what one process and its children play.
#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::sync::Arc;

use quietbus_core::platform::{PlatformError, MIC_SAMPLE_RATE};
use windows::core::{implement, Error, IUnknown, Interface, Ref, HRESULT};
use windows::Win32::Foundation::E_UNEXPECTED;
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioClient, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Variant::VT_BLOB;

use crate::com::os_error;
use crate::threads::Event;
use crate::wasapi::OpenClient;
use crate::wire::{Encoding, WireFormat};

const SAMPLE_RATE: u32 = MIC_SAMPLE_RATE as u32;
const CHANNELS: u16 = 2;
const FRAME_BYTES: u16 = CHANNELS * 4;
/// The usual shared-mode period, 10 ms. This virtual device belongs to no real
/// one whose period could be asked for. Check it on a PC.
const PERIOD_FRAMES: u32 = SAMPLE_RATE / 100;
const PATIENCE_MS: u32 = 5_000;
const DOING: &str = "capturing one app, which needs Windows build 20348 or newer";

/// Wakes the thread that waits for the activation. It keeps its own reference to
/// the event, so an answer that comes too late still finds it open.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(Arc<Event>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        self.0.set();
        Ok(())
    }
}

/// Opens an event-driven capture of a process tree. The calling thread must have
/// joined the multithreaded apartment.
pub(crate) fn open_process(pid: u32) -> Result<OpenClient, PlatformError> {
    let done = Arc::new(Event::latch()?);
    let operation = request(pid, &done).map_err(|e| os_error(DOING, &e))?;
    if !done.wait(PATIENCE_MS) {
        return Err(PlatformError::Os(format!(
            "{DOING}: Windows did not answer"
        )));
    }
    let wake = Event::pulse()?;
    let client = activated(&operation)
        .and_then(|client| initialize(&client, &wake).map(|()| client))
        .map_err(|e| os_error(DOING, &e))?;
    Ok(OpenClient {
        client,
        wake,
        format: WireFormat {
            encoding: Encoding::F32,
            channels: CHANNELS.into(),
            sample_rate: SAMPLE_RATE,
        },
        period_frames: PERIOD_FRAMES,
        buffer_frames: PERIOD_FRAMES,
    })
}

fn request(pid: u32, done: &Arc<Event>) -> Result<IActivateAudioInterfaceAsyncOperation, Error> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Dropping a PROPVARIANT frees what it points to, and this one points to the
    // stack. It owns nothing, so never dropping it leaks nothing.
    let variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
            }),
        },
    });
    let handler: IActivateAudioInterfaceCompletionHandler = Done(Arc::clone(done)).into();
    // SAFETY: the parameters live until the call returns. Microsoft's sample also
    // keeps them on the stack, and its function may return before the answer.
    unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const *variant),
            &handler,
        )
    }
}

fn activated(operation: &IActivateAudioInterfaceAsyncOperation) -> Result<IAudioClient, Error> {
    let mut result: HRESULT = E_UNEXPECTED;
    let mut object: Option<IUnknown> = None;
    // SAFETY: the operation has completed and both out-pointers are valid. The
    // returned reference is owned by `object`.
    unsafe { operation.GetActivateResult(&raw mut result, &raw mut object)? };
    result.ok()?;
    object
        .ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?
        .cast()
}

fn initialize(client: &IAudioClient, wake: &Event) -> Result<(), Error> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: CHANNELS,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(FRAME_BYTES),
        nBlockAlign: FRAME_BYTES,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // SAFETY: the format lives through the call, and the caller keeps the event
    // open for as long as the client. Flags and zero durations are those of
    // Microsoft's ApplicationLoopback sample.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            0,
            0,
            &raw const format,
            None,
        )?;
        client.SetEventHandle(wake.handle())
    }
}
