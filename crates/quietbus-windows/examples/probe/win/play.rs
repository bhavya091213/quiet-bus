//! Plays the clicks and the tone.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::Media::Audio::{IAudioClock, IAudioRenderClient, AUDCLNT_BUFFERFLAGS_SILENT};

use super::com::{Com, Context, Res};
use super::stream::{
    cancelled, ms_since, open_low_latency, Opened, ProAudio, UNITS_PER_MS, WAIT_MS,
};
use crate::signal::{Click, CLICK_GAP_MS, CLICK_LEVEL, CLICK_MS};

/// -40 dBFS.
const TONE_LEVEL: f32 = 0.01;
const TONE_HZ: f64 = 440.0;
/// A device that takes no sound for this long has stalled.
const STALL: Duration = Duration::from_secs(2);

/// A started output that keeps two periods queued.
struct Player {
    // Dropped in this order: services before the client that made them.
    service: IAudioRenderClient,
    clock: IAudioClock,
    stream: Opened,
    queue: u32,
    last_written: Instant,
}

impl Player {
    fn start(id: &str) -> Res<Self> {
        let stream = open_low_latency(id)?;
        // SAFETY: the client is initialised for playback and has its event.
        // The buffer is filled with silence before the start, as WASAPI asks.
        unsafe {
            let size = stream
                .client
                .GetBufferSize()
                .context("reading the buffer")?;
            let service: IAudioRenderClient =
                stream.client.GetService().context("opening the player")?;
            let clock = stream.client.GetService().context("opening the clock")?;
            let queue = (stream.period * 2).min(size);
            service.GetBuffer(queue).context("filling the buffer")?;
            service
                .ReleaseBuffer(queue, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                .context("filling the buffer")?;
            stream.client.Start().context("starting to play")?;
            Ok(Self {
                service,
                clock,
                stream,
                queue,
                last_written: Instant::now(),
            })
        }
    }

    /// Waits for room and fills it, one value per frame. Returns the frames
    /// written, and fails once the device has stalled. Does not allocate, lock or
    /// print.
    fn fill(&mut self, mut next: impl FnMut() -> f32) -> windows::core::Result<u32> {
        self.stream.event.wait(WAIT_MS);
        // SAFETY: plain COM call on a started client.
        let waiting = unsafe { self.stream.client.GetCurrentPadding() }?;
        let room = self.queue.saturating_sub(waiting);
        if room == 0 {
            if self.last_written.elapsed() > STALL {
                return Err(ERROR_TIMEOUT.into());
            }
            return Ok(0);
        }
        // SAFETY: at most `queue - waiting` frames, which the buffer has free.
        // Until ReleaseBuffer the memory is ours: aligned f32 in mix format.
        unsafe {
            let data = self.service.GetBuffer(room)?.cast::<f32>();
            let count = room as usize * self.stream.channels;
            for frame in 0..count / self.stream.channels {
                let value = next();
                for channel in 0..self.stream.channels {
                    data.add(frame * self.stream.channels + channel)
                        .write(value);
                }
            }
            self.service.ReleaseBuffer(room, 0)?;
        }
        self.last_written = Instant::now();
        Ok(room)
    }

    /// When the device plays a frame of this stream, on the system's counter.
    fn played_ms(&self, frame: u64, frequency: u64) -> Option<f64> {
        let (mut position, mut time) = (0, 0);
        // SAFETY: both outputs are valid.
        unsafe {
            self.clock
                .GetPosition(&raw mut position, Some(&raw mut time))
        }
        .ok()?;
        // Position 0 means that the device has not started yet.
        if position == 0 || frequency == 0 {
            return None;
        }
        let played = position as f64 / frequency as f64;
        let wanted = frame as f64 / f64::from(self.stream.rate);
        Some(time as f64 / UNITS_PER_MS + (wanted - played) * 1_000.0)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: the client was started in Player::start.
        let _ = unsafe { self.stream.client.Stop() };
    }
}

/// Clicks that were played, and the stream they went through.
pub struct Played {
    pub clicks: Vec<Click>,
    pub setup: String,
}

/// Plays `count` clicks after one gap of silence, then two gaps of silence.
pub fn clicks(id: &str, count: usize, epoch: Instant) -> Res<Played> {
    let mut player = Player::start(id)?;
    // SAFETY: plain COM call on a live object.
    let frequency = unsafe { player.clock.GetFrequency() }.context("reading the clock")?;
    let rate = f64::from(player.stream.rate);
    let gap = (CLICK_GAP_MS * rate / 1_000.0) as u64;
    let length = ((CLICK_MS * rate / 1_000.0) as u64).max(1);
    let queued = u64::from(player.queue);
    let mut clicks = Vec::with_capacity(count);
    let mut frame = 0_u64;
    let end = gap * (count as u64 + 3);
    let priority = ProAudio::start();
    let mut result = Ok(0);
    while frame < end && !cancelled() {
        let from = frame;
        result = player.fill(|| {
            let index = frame / gap;
            let on = index >= 1 && index <= count as u64 && frame % gap < length;
            frame += 1;
            if on {
                CLICK_LEVEL
            } else {
                0.0
            }
        });
        if result.is_err() {
            break;
        }
        let next = (clicks.len() as u64 + 1) * gap;
        if clicks.len() < count && (from..frame).contains(&next) {
            clicks.push(Click {
                written_ms: ms_since(epoch),
                // The first frames of the stream were the silence in `start`.
                played_ms: player.played_ms(queued + next, frequency),
            });
        }
    }
    drop(priority);
    result.context("playing clicks")?;
    if cancelled() {
        return Err("stopped by Ctrl+C".into());
    }
    let ms = |frames: u32| f64::from(frames) * 1_000.0 / rate;
    Ok(Played {
        clicks,
        setup: format!(
            "{rate} Hz, playback period {:.2} ms, {:.2} ms queued",
            ms(player.stream.period),
            ms(player.queue)
        ),
    })
}

/// A quiet tone on its own thread, stopped when dropped.
pub struct Tone {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Res<()>>>,
}

impl Tone {
    pub fn start(id: &str) -> Res<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (id, stopped) = (id.to_string(), Arc::clone(&stop));
        let (ready, opened) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _com = Com::start()?;
            let mut player = Player::start(&id)?;
            let _ = ready.send(());
            let _priority = ProAudio::start();
            let step = std::f64::consts::TAU * TONE_HZ / f64::from(player.stream.rate);
            let mut phase = 0.0_f64;
            while !stopped.load(Ordering::Relaxed) {
                player
                    .fill(|| {
                        phase = (phase + step) % std::f64::consts::TAU;
                        phase.sin() as f32 * TONE_LEVEL
                    })
                    .context("playing the tone")?;
            }
            Ok(())
        });
        if opened.recv().is_ok() {
            return Ok(Self {
                stop,
                thread: Some(thread),
            });
        }
        // The sender is gone without a word, so the thread has failed.
        match thread.join() {
            Ok(Err(why)) => Err(why),
            _ => Err("the tone ended at once".into()),
        }
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(Ok(Err(why))) = self.thread.take().map(JoinHandle::join) {
            eprintln!("The tone stopped early, so ignore its levels: {why}");
        }
    }
}
