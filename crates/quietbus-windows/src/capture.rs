//! Records a microphone, a cable or an app into the clock bridge.
#![allow(unsafe_code)]

use std::{ptr, slice};

use quietbus_core::bridge::BridgeWriter;
use quietbus_core::platform::{DeviceId, PlatformError};
use windows::core::Error;
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::Media::Audio::{
    eCapture, IAudioCaptureClient, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY,
    AUDCLNT_BUFFERFLAGS_SILENT,
};

use crate::health::Meters;
use crate::threads::{next_wake, Event, Wake, DEVICE_CHECK_MS};
use crate::timing::{milliseconds, PacketWatch, ZeroWatch};
use crate::wasapi::{device_error, open_client, OpenClient};

/// Frames converted at a time, on the stack.
const CHUNK: usize = 256;

/// What to take from each frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    /// One zero-based channel, as mono.
    Channel(usize),
    /// Everything, mixed to stereo.
    Stereo,
}

impl Pick {
    const fn channels(self) -> usize {
        match self {
            Self::Channel(_) => 1,
            Self::Stereo => 2,
        }
    }

    /// Whether silence arrives as packets too. A microphone always sends, but an
    /// app that plays nothing may not, and that is no failure.
    const fn always_sends(self) -> bool {
        matches!(self, Self::Channel(_))
    }

    /// The chosen channel, when the device does not have it.
    fn missing_from(self, channels: usize) -> Option<usize> {
        match self {
            Self::Channel(channel) if channel >= channels => Some(channel),
            _ => None,
        }
    }
}

/// An open input that has not started.
pub(crate) struct Capture {
    open: OpenClient,
    pick: Pick,
    id: DeviceId,
}

// SAFETY: every COM object here is created on, used on and released from threads
// that joined the same multithreaded apartment, where WASAPI objects may move
// between threads. Only one thread uses them at a time, because they move.
unsafe impl Send for Capture {}

impl Capture {
    /// Opens a device. The calling thread must have joined the multithreaded
    /// apartment.
    pub(crate) fn open(id: &DeviceId, pick: Pick) -> Result<Self, PlatformError> {
        Self::from_client(open_client(id, eCapture, None)?, id, pick)
    }

    /// Wraps an initialised client. `id` is only used to report errors.
    pub(crate) fn from_client(
        open: OpenClient,
        id: &DeviceId,
        pick: Pick,
    ) -> Result<Self, PlatformError> {
        if let Some(channel) = pick.missing_from(open.format.channels) {
            return Err(PlatformError::Unsupported(format!(
                "input {} was chosen, but this device has {}",
                channel + 1,
                open.format.channels
            )));
        }
        Ok(Self {
            open,
            pick,
            id: id.clone(),
        })
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.open.format.sample_rate
    }

    pub(crate) fn period_frames(&self) -> u32 {
        self.open.period_frames
    }

    pub(crate) fn period_ms(&self) -> f32 {
        milliseconds(self.open.period_frames, self.open.format.sample_rate)
    }

    /// Records until `stop` is set or the device fails.
    pub(crate) fn run(
        self,
        stop: &Event,
        mut writer: BridgeWriter,
        meters: &Meters,
    ) -> Result<(), PlatformError> {
        self.record(stop, &mut writer, meters)
            .map_err(|e| device_error(&self.id, &e))
    }

    fn record(
        &self,
        stop: &Event,
        writer: &mut BridgeWriter,
        meters: &Meters,
    ) -> Result<(), Error> {
        // Windows wants a service released on the thread that got it, and on the
        // one that releases the client. Both are this thread, and the service
        // goes first.
        // SAFETY: the client is initialised.
        let service: IAudioCaptureClient = unsafe { self.open.client.GetService()? };
        let mut zeros = ZeroWatch::new(self.open.format.sample_rate);
        let mut packets = PacketWatch::default();
        let mut first = true;
        // SAFETY: the client is initialised and its event is set.
        unsafe { self.open.client.Start()? };
        loop {
            let mut stopped = false;
            match next_wake(stop, &self.open.wake)? {
                Wake::Stop => break,
                Wake::Audio => {}
                Wake::Check => {
                    if zeros.pass(DEVICE_CHECK_MS) {
                        meters.nothing_arrived();
                    }
                    stopped = packets.check() && self.pick.always_sends();
                }
            }
            while self.packet(&service, writer, meters, &mut zeros, first)? {
                first = false;
                stopped = false;
                packets.arrived();
            }
            if stopped {
                // No allocation: this error carries only its code.
                return Err(Error::from_hresult(ERROR_TIMEOUT.to_hresult()));
            }
        }
        // SAFETY: the client was started above.
        unsafe { self.open.client.Stop() }
    }

    /// Moves one packet into the bridge. False when none was waiting.
    fn packet(
        &self,
        service: &IAudioCaptureClient,
        writer: &mut BridgeWriter,
        meters: &Meters,
        zeros: &mut ZeroWatch,
        first: bool,
    ) -> Result<bool, Error> {
        let mut data = ptr::null_mut();
        let mut frames = 0;
        let mut flags = 0;
        // SAFETY: all out-pointers are valid. Every packet that is received is
        // given back below, before the next call.
        unsafe {
            service.GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)?;
        }
        if frames == 0 {
            return Ok(false);
        }
        let format = self.open.format;
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
        let mut samples = [0.0; 2 * CHUNK];
        let channels = self.pick.channels();
        let mut left = frames as usize;
        let mut offset = 0;
        let mut no_signal = false;
        while left > 0 {
            let count = left.min(CHUNK);
            let block = &mut samples[..count * channels];
            if !silent {
                let size = format.bytes_per_frame();
                // SAFETY: GetBuffer returned `frames` whole frames at `data`,
                // valid until ReleaseBuffer, and offset + count <= frames.
                let bytes = unsafe { slice::from_raw_parts(data.add(offset * size), count * size) };
                match self.pick {
                    Pick::Channel(channel) => format.read_channel(bytes, channel, block),
                    Pick::Stereo => format.read_stereo(bytes, block),
                }
            }
            no_signal = zeros.hear(block, count);
            writer.write(block);
            offset += count;
            left -= count;
        }
        // SAFETY: this returns exactly the packet from GetBuffer above.
        unsafe { service.ReleaseBuffer(frames)? };
        // Windows marks the first packet of a stream too, where nothing is lost.
        if !first && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
            meters.count_loss();
        }
        meters.audio_arrived(no_signal);
        Ok(true)
    }
}
