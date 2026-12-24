//! Records from a source on its own thread.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{w, Interface};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioClient, IAudioClient3, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};

use super::com::{activate, periods, Com, Context, Handle, MixFormat, Res};
use super::process;
use crate::recording::Recording;

/// Set by Ctrl+C. Every loop ends soon after, so that volumes are restored.
pub static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Longest wait for a buffer. Loopback sends none while nothing plays.
pub const WAIT_MS: u32 = 100;
/// WASAPI times are in units of 100 ns.
pub const UNITS_PER_MS: f64 = 10_000.0;
/// Room beyond the requested time, for the packets around both ends.
const SPARE_SECONDS: f64 = 1.0;

pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

/// Waits, but not past Ctrl+C.
pub fn pause(milliseconds: u64) -> Res<()> {
    let end = Instant::now() + Duration::from_millis(milliseconds);
    while Instant::now() < end {
        if cancelled() {
            return Err("stopped by Ctrl+C".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Milliseconds on the program's own clock.
pub fn ms_since(epoch: Instant) -> f64 {
    epoch.elapsed().as_secs_f64() * 1_000.0
}

/// Raises this thread to audio priority until dropped.
pub struct ProAudio(Option<HANDLE>);

impl ProAudio {
    pub fn start() -> Self {
        let mut task = 0;
        // SAFETY: the name is static and the index is a valid output. Without
        // the priority a measurement still works, only less evenly.
        Self(unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &raw mut task) }.ok())
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            // SAFETY: the handle came from the matching call on this thread.
            let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
        }
    }
}

/// What to record.
#[derive(Clone, Debug)]
pub enum Source {
    /// The recording endpoint with this id.
    Input(String),
    /// Everything the playback endpoint with this id plays.
    Output(String),
    /// Everything one process and its children play.
    Process(u32),
}

/// An opened client with its event. The mix format is always `f32`.
pub struct Opened {
    pub client: IAudioClient,
    pub event: Handle,
    pub rate: u32,
    pub channels: usize,
    pub period: u32,
}

/// Opens an endpoint with the shortest shared-mode period it allows.
pub fn open_low_latency(id: &str) -> Res<Opened> {
    let client: IAudioClient3 = activate(id)?;
    let base: IAudioClient = client.cast().context("opening the stream")?;
    let format = MixFormat::of(&base)?;
    let period = periods(&client, &format)?.min;
    // SAFETY: the format is the endpoint's own and valid during the call.
    unsafe {
        client.InitializeSharedAudioStream(
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            format.as_ptr(),
            None,
        )
    }
    .context("opening the stream")?;
    finish_opening(base, &format, period)
}

fn open_loopback(id: &str) -> Res<Opened> {
    let client: IAudioClient = activate(id)?;
    let format = MixFormat::of(&client)?;
    // IAudioClient3 does not accept the loopback flag.
    // SAFETY: the format is the endpoint's own and valid during the call.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            0,
            0,
            format.as_ptr(),
            None,
        )
    }
    .context("recording the output device")?;
    finish_opening(client, &format, 0)
}

fn finish_opening(client: IAudioClient, format: &MixFormat, period: u32) -> Res<Opened> {
    if !format.is_float() {
        return Err("the device's mix format is not 32-bit float".into());
    }
    let base = format.base();
    with_event(client, base.nSamplesPerSec, base.nChannels, period)
}

/// Adds the event to an initialised client.
pub fn with_event(client: IAudioClient, rate: u32, channels: u16, period: u32) -> Res<Opened> {
    let event = Handle::event()?;
    // SAFETY: Opened drops the client before the event it signals.
    unsafe { client.SetEventHandle(event.0) }.context("connecting the event")?;
    Ok(Opened {
        client,
        event,
        rate,
        channels: usize::from(channels).max(1),
        period,
    })
}

/// A recording in progress.
pub struct Recorder(JoinHandle<Res<Recording>>);

impl Recorder {
    /// Returns once the source is open and recording. Arrival times count from
    /// `epoch`.
    pub fn start(source: Source, seconds: f64, epoch: Instant) -> Res<Self> {
        let (ready, opened) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _com = Com::start()?;
            let stream = match source {
                Source::Input(id) => open_low_latency(&id),
                Source::Output(id) => open_loopback(&id),
                Source::Process(pid) => process::open_loopback(pid),
            }?;
            record(&stream, seconds, epoch, &ready)
        });
        if opened.recv().is_ok() {
            return Ok(Self(thread));
        }
        // The sender is gone without a word, so the thread has failed.
        match Self(thread).finish() {
            Err(why) => Err(why),
            Ok(_) => Err("the recording ended at once".into()),
        }
    }

    pub fn finish(self) -> Res<Recording> {
        self.0
            .join()
            .map_err(|_| "the recording thread crashed".to_string())?
    }
}

fn record(
    stream: &Opened,
    seconds: f64,
    epoch: Instant,
    ready: &mpsc::Sender<()>,
) -> Res<Recording> {
    let mut recording = Recording::with_room(f64::from(stream.rate), seconds + SPARE_SECONDS);
    // SAFETY: the client is initialised for capture and has its event.
    let service: IAudioCaptureClient = unsafe {
        let service = stream.client.GetService().context("opening the recorder")?;
        stream.client.Start().context("starting to record")?;
        service
    };
    let _ = ready.send(());
    let priority = ProAudio::start();
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let mut result = Ok(());
    // From here to Stop: no allocation, no lock, no output.
    while Instant::now() < end && !cancelled() {
        stream.event.wait(WAIT_MS);
        match drain(&service, stream.channels, epoch, &mut recording) {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                result = Err(error);
                break;
            }
        }
    }
    // SAFETY: the client was started above.
    let stopped = unsafe { stream.client.Stop() };
    drop(priority);
    result.context("recording")?;
    stopped.context("stopping the recording")?;
    Ok(recording)
}

/// Reads every waiting packet. Returns false when the recording is full.
fn drain(
    service: &IAudioCaptureClient,
    channels: usize,
    epoch: Instant,
    recording: &mut Recording,
) -> windows::core::Result<bool> {
    // SAFETY: plain COM call on a live object.
    while unsafe { service.GetNextPacketSize() }? > 0 {
        let (mut data, mut frames, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
        // SAFETY: all outputs are valid; ReleaseBuffer follows below.
        unsafe {
            service.GetBuffer(
                &raw mut data,
                &raw mut frames,
                &raw mut flags,
                None,
                Some(&raw mut time),
            )?;
        }
        if frames == 0 {
            // The packet was withdrawn, so there is nothing to release.
            break;
        }
        let arrived = ms_since(epoch);
        let has = |flag: i32| flags & flag as u32 != 0;
        let recorded =
            (!has(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0)).then_some(time as f64 / UNITS_PER_MS);
        // Every stream starts with a discontinuity that means nothing.
        if has(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0) && !recording.samples.is_empty() {
            recording.gaps += 1;
        }
        let count = frames as usize;
        let more = if has(AUDCLNT_BUFFERFLAGS_SILENT.0) || data.is_null() {
            recording.push(recorded, arrived, std::iter::repeat_n(0.0, count))
        } else {
            // SAFETY: WASAPI returned this many aligned f32 frames, valid until
            // ReleaseBuffer.
            let samples =
                unsafe { std::slice::from_raw_parts(data.cast::<f32>(), count * channels) };
            recording.push(
                recorded,
                arrived,
                samples.chunks_exact(channels).map(loudest),
            )
        };
        // SAFETY: releases exactly what GetBuffer returned; `samples` is gone.
        unsafe { service.ReleaseBuffer(frames) }?;
        if !more {
            return Ok(false);
        }
    }
    Ok(true)
}

fn loudest(frame: &[f32]) -> f32 {
    frame.iter().fold(
        0.0,
        |top: f32, s| if s.abs() > top.abs() { *s } else { top },
    )
}
