//! Plays a source on a device. The mic path uses it for the virtual cable, and
//! the app bus uses it for the speakers.
#![allow(unsafe_code)]

use std::slice;

use quietbus_core::platform::{DeviceId, PlatformError};
use windows::core::{Error, Interface};
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::Media::Audio::{
    eRender, IAudioRenderClient, IAudioSessionControl, IAudioSessionControl2,
    AUDCLNT_BUFFERFLAGS_SILENT,
};

use crate::fill::{Progress, RenderFill, StallWatch};
use crate::health::Meters;
use crate::threads::{next_wake, Event, Wake};
use crate::timing::milliseconds;
use crate::wasapi::{device_error, open_client, OpenClient};

/// Makes the audio to play. Runs on the audio thread, so it must not allocate,
/// lock, block, log, panic or call the system.
pub(crate) trait RenderSource: Send {
    /// Fills interleaved audio. The length is a whole number of frames.
    fn fill(&mut self, interleaved: &mut [f32]);
}

/// What the source produces and where it goes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    /// 1 or 2.
    pub(crate) source_channels: usize,
    /// Zero-based device channel that gets the left side.
    pub(crate) first_channel: usize,
}

/// An open output that has not started.
pub(crate) struct Render {
    open: OpenClient,
    layout: Layout,
    scratch: Vec<f32>,
    id: DeviceId,
}

// SAFETY: every COM object here is created on, used on and released from threads
// that joined the same multithreaded apartment, where WASAPI objects may move
// between threads. Only one thread uses them at a time, because they move.
unsafe impl Send for Render {}

impl Render {
    /// Opens a device. Pass a rate to have Windows convert to the device's own
    /// when they differ, or `None` to run at the device's. The calling thread
    /// must have joined the multithreaded apartment.
    pub(crate) fn open(
        id: &DeviceId,
        wanted_rate: Option<u32>,
        layout: Layout,
    ) -> Result<Self, PlatformError> {
        let open = open_client(id, eRender, wanted_rate).map_err(refused_output)?;
        Ok(Self {
            scratch: vec![0.0; open.buffer_frames as usize * layout.source_channels],
            open,
            layout,
            id: id.clone(),
        })
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.open.format.sample_rate
    }

    pub(crate) fn channels(&self) -> usize {
        self.open.format.channels
    }

    pub(crate) fn period_frames(&self) -> u32 {
        self.open.period_frames
    }

    /// Plays until `stop` is set or the device fails.
    pub(crate) fn run(
        mut self,
        stop: &Event,
        source: &mut dyn RenderSource,
        meters: &Meters,
    ) -> Result<(), PlatformError> {
        self.play(stop, source, meters)
            .map_err(|e| refused_output(device_error(&self.id, &e)))
    }

    fn play(
        &mut self,
        stop: &Event,
        source: &mut dyn RenderSource,
        meters: &Meters,
    ) -> Result<(), Error> {
        // Windows wants a service released on the thread that got it, and on the
        // one that releases the client. Both are this thread, and the service
        // goes first.
        // SAFETY: the client is initialised.
        let service: IAudioRenderClient = unsafe { self.open.client.GetService()? };
        keep_volume_during_calls(&self.open);
        let rate = self.open.format.sample_rate;
        let mut fill = RenderFill::new(self.open.period_frames, self.open.buffer_frames, rate);
        let mut stall = StallWatch::default();
        stall.wrote(fill.before_start());
        meters.set_queued_ms(milliseconds(fill.level(), rate));
        write_silence(&service, fill.before_start())?;
        // SAFETY: the client is initialised and its event is set.
        unsafe { self.open.client.Start()? };
        loop {
            let wake = next_wake(stop, &self.open.wake)?;
            if wake == Wake::Stop {
                break;
            }
            // SAFETY: the client is initialised. An unplugged device fails here.
            let waiting = unsafe { self.open.client.GetCurrentPadding()? };
            if wake == Wake::Audio {
                stall.woken();
            } else {
                match stall.check(waiting) {
                    Progress::Moving => {}
                    Progress::Stalled if fill.is_warming_up() => {}
                    Progress::Stalled => meters.count_loss(),
                    // No allocation: this error carries only its code.
                    Progress::Stuck => return Err(Error::from_hresult(ERROR_TIMEOUT.to_hresult())),
                }
            }
            let refill = fill.on_wake(waiting);
            if refill.ran_empty {
                meters.count_loss();
            }
            meters.set_queued_ms(milliseconds(fill.level(), rate));
            match refill.frames {
                0 => {}
                frames if refill.is_warm_up => write_silence(&service, frames)?,
                frames => self.write(&service, frames, source)?,
            }
            stall.wrote(waiting + refill.frames);
        }
        // SAFETY: the client was started above.
        unsafe { self.open.client.Stop() }
    }

    fn write(
        &mut self,
        service: &IAudioRenderClient,
        frames: u32,
        source: &mut dyn RenderSource,
    ) -> Result<(), Error> {
        let count = frames as usize;
        let channels = self.layout.source_channels;
        let block = &mut self.scratch[..count * channels];
        source.fill(block);
        let format = self.open.format;
        // SAFETY: `fill` keeps waiting + frames within the buffer. GetBuffer
        // then returns room for `frames` whole frames, used only until the
        // matching ReleaseBuffer.
        unsafe {
            let data = service.GetBuffer(frames)?;
            let bytes = slice::from_raw_parts_mut(data, count * format.bytes_per_frame());
            format.write_pair(block, channels, self.layout.first_channel, bytes);
            service.ReleaseBuffer(frames, 0)
        }
    }
}

/// Queues silence without touching the source. `frames` must fit the free space.
fn write_silence(service: &IAudioRenderClient, frames: u32) -> Result<(), Error> {
    // SAFETY: Windows fails GetBuffer when the frames do not fit. The flag means
    // that the buffer's bytes are never read.
    unsafe {
        service.GetBuffer(frames)?;
        service.ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
    }
}

/// Permission is about microphones, so never blame it for an output.
fn refused_output(error: PlatformError) -> PlatformError {
    match error {
        PlatformError::PermissionDenied => {
            PlatformError::Os("Windows refused access to the output device".into())
        }
        other => other,
    }
}

/// Windows turns other sounds down while a call is active. Without this the
/// call's own microphone could be one of them. Failing here is not worth
/// stopping for: the stream still works.
fn keep_volume_during_calls(open: &OpenClient) {
    // SAFETY: the client is initialised, and both interfaces are released when
    // the block ends.
    let _ = unsafe {
        open.client
            .GetService::<IAudioSessionControl>()
            .and_then(|session| session.cast::<IAudioSessionControl2>())
            .and_then(|session| session.SetDuckingPreference(true))
    };
}
