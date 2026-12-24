//! Records one channel of a device into the clock bridge.
#![allow(unsafe_code)]

use std::{ptr, slice};

use quietbus_core::bridge::BridgeWriter;
use quietbus_core::platform::{DeviceId, PlatformError};
use windows::core::Error;
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
};

use crate::health::Meters;
use crate::threads::{next_wake, Event, Wake};
use crate::timing::{milliseconds, ZeroWatch};
use crate::wasapi::{device_error, open_client, OpenClient};

/// Frames converted at a time, on the stack.
const CHUNK: usize = 256;

/// An open input that has not started.
pub(crate) struct Capture {
    // Fields drop in order: the service before the client that made it.
    service: IAudioCaptureClient,
    open: OpenClient,
    channel: usize,
    id: DeviceId,
}

// SAFETY: every COM object here is created on, used on and released from threads
// that joined the same multithreaded apartment, where WASAPI objects may move
// between threads. Only one thread uses them at a time, because they move.
unsafe impl Send for Capture {}

impl Capture {
    /// Opens a device. The calling thread must have joined the multithreaded
    /// apartment.
    pub(crate) fn open(id: &DeviceId, channel: u16) -> Result<Self, PlatformError> {
        let open = open_client(id, None)?;
        let channel = usize::from(channel);
        if channel >= open.format.channels {
            return Err(PlatformError::Unsupported(format!(
                "input {} was chosen, but this device has {}",
                channel + 1,
                open.format.channels
            )));
        }
        // SAFETY: the client is initialised. Windows refuses an output device.
        let service = unsafe { open.client.GetService() }.map_err(|e| device_error(id, &e))?;
        Ok(Self {
            service,
            open,
            channel,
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
        let mut zeros = ZeroWatch::new(self.open.format.sample_rate);
        let mut first = true;
        // SAFETY: the client is initialised and its event is set.
        unsafe { self.open.client.Start()? };
        while next_wake(stop, &self.open.wake)? == Wake::Audio {
            while self.packet(writer, meters, &mut zeros, first)? {
                first = false;
            }
        }
        // SAFETY: the client was started above.
        unsafe { self.open.client.Stop() }
    }

    /// Moves one packet into the bridge. False when none was waiting.
    fn packet(
        &self,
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
            self.service
                .GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)?;
        }
        if frames == 0 {
            return Ok(false);
        }
        let format = self.open.format;
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
        let mut mono = [0.0; CHUNK];
        let mut left = frames as usize;
        let mut offset = 0;
        let mut no_signal = false;
        while left > 0 {
            let count = left.min(CHUNK);
            let block = &mut mono[..count];
            if !silent {
                let size = format.bytes_per_frame();
                // SAFETY: GetBuffer returned `frames` whole frames at `data`,
                // valid until ReleaseBuffer, and offset + count <= frames.
                let bytes = unsafe { slice::from_raw_parts(data.add(offset * size), count * size) };
                format.read_channel(bytes, self.channel, block);
            }
            no_signal = zeros.hear(block);
            writer.write(block);
            offset += count;
            left -= count;
        }
        // SAFETY: this returns exactly the packet from GetBuffer above.
        unsafe { self.service.ReleaseBuffer(frames)? };
        // Windows marks the first packet of a stream too, where nothing is lost.
        if !first && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
            meters.count_loss();
        }
        meters.audio_arrived(no_signal);
        Ok(true)
    }
}
