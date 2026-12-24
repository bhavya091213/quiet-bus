//! The microphone path: device, clock bridge, processor, virtual cable.
//!
//! A control thread opens both devices and opens them again after a change. Two
//! audio threads do the rest: one records, the other processes and plays.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle, ScopedJoinHandle};
use std::time::{Duration, Instant};

use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeReader, BridgeWriter};
use quietbus_core::platform::{
    ActiveStream, MicRoute, PlatformError, ProcessorFactory, StreamFormat, StreamState,
    StreamStats, MIC_SAMPLE_RATE,
};
use quietbus_core::processor::BlockProcessor;
use windows::Win32::System::Com::COINIT_MULTITHREADED;

use crate::capture::Capture;
pub(crate) use crate::consent::{permission, request_permission};
use crate::devices;
use crate::health::Health;
use crate::render::{Layout, Render, RenderSource};
use crate::threads::{AudioPriority, Com, Event, SetOnDrop};
use crate::timing::{bridge_block, bridge_target_ms, fixed_delay_ms, Retries};

const RETRY_PAUSE_MS: u32 = 100;

type Outcome = Result<(), PlatformError>;

pub(crate) fn start(
    route: MicRoute,
    processor: ProcessorFactory,
) -> Result<Box<dyn ActiveStream>, PlatformError> {
    reject_feedback(&route)?;
    let quit = Arc::new(Event::latch()?);
    let health = Arc::new(Health::default());
    let (opened, first_outcome) = sync_channel(1);
    let control = {
        let (quit, health) = (Arc::clone(&quit), Arc::clone(&health));
        thread::Builder::new()
            .name("quietbus-mic".into())
            .spawn(move || control(&route, processor, &quit, &health, opened))
            .map_err(|e| thread_error(&e))?
    };
    // From here on, dropping `stream` stops and joins the thread.
    let stream = MicStream {
        quit,
        health,
        control: Some(control),
    };
    match first_outcome.recv() {
        Ok(outcome) => outcome.map(|()| Box::new(stream) as Box<dyn ActiveStream>),
        Err(_) => Err(stopped_unexpectedly()),
    }
}

/// The virtual mic must never hear itself.
fn reject_feedback(route: &MicRoute) -> Outcome {
    if route.input == route.virtual_mic {
        return Err(PlatformError::Unsupported(
            "the virtual mic cannot also be a source".into(),
        ));
    }
    match devices::virtual_mic()? {
        Some(cable) => cable.reject_as_source(&route.input),
        // Opening the missing device reports it by name.
        None => Ok(()),
    }
}

struct MicStream {
    quit: Arc<Event>,
    health: Arc<Health>,
    control: Option<JoinHandle<()>>,
}

impl ActiveStream for MicStream {
    fn stats(&self) -> StreamStats {
        self.health.stats()
    }

    fn state(&self) -> StreamState {
        self.health.state()
    }
}

impl Drop for MicStream {
    fn drop(&mut self) {
        self.quit.set();
        if let Some(control) = self.control.take() {
            // A panic there was already reported through `health`.
            let _ = control.join();
        }
    }
}

/// Reports an end even if the control thread panics, for example in the
/// processor factory. An earlier reason is kept.
struct EndOnDrop<'a>(&'a Health);

impl Drop for EndOnDrop<'_> {
    fn drop(&mut self) {
        self.0.end(stopped_unexpectedly());
    }
}

/// Keeps the stream alive until `quit`, or until opening it again is hopeless.
fn control(
    route: &MicRoute,
    mut factory: ProcessorFactory,
    quit: &Event,
    health: &Health,
    opened: SyncSender<Outcome>,
) {
    let _end = EndOnDrop(health);
    let mut opened = Some(opened);
    let mut retries = Retries::default();
    let com = Com::join(COINIT_MULTITHREADED);
    loop {
        let mut ran = Duration::ZERO;
        let outcome = match &com {
            Err(error) => Err(error.clone()),
            Ok(_) => Session::open(route, &mut factory, health).and_then(|session| {
                if let Some(opened) = opened.take() {
                    // `start` is waiting, unless its thread is gone.
                    let _ = opened.send(Ok(()));
                }
                let began = Instant::now();
                let outcome = session.run(quit, health);
                ran = began.elapsed();
                outcome
            }),
        };
        health.pause();
        let Err(error) = outcome else { return };
        if let Some(opened) = opened.take() {
            // The first try failed, so the caller hears about it directly.
            let _ = opened.send(Err(error));
            return;
        }
        if !retries.again(&error, ran) {
            health.end(error);
            return;
        }
        if quit.wait(RETRY_PAUSE_MS) {
            return;
        }
    }
}

/// Both devices, open and joined, but not started.
struct Session {
    capture: Capture,
    writer: BridgeWriter,
    render: Render,
    source: MicSource,
}

impl Session {
    fn open(
        route: &MicRoute,
        factory: &mut ProcessorFactory,
        health: &Health,
    ) -> Result<Self, PlatformError> {
        let capture = Capture::open(&route.input, route.input_channel)?;
        let layout = Layout {
            source_channels: 1,
            first_channel: 0,
        };
        let render = Render::open(&route.virtual_mic, Some(MIC_SAMPLE_RATE as u32), layout)?;
        let (writer, reader) = clock_bridge(BridgeConfig {
            input_rate: capture.sample_rate() as f32,
            output_rate: render.sample_rate() as f32,
            channels: 1,
            target_ms: bridge_target_ms(capture.period_ms()),
            max_block: bridge_block(
                (capture.period_frames(), capture.sample_rate()),
                (render.period_frames(), render.sample_rate()),
            ),
        })
        .map_err(|e| PlatformError::Unsupported(e.to_string()))?;
        let processor = factory(StreamFormat {
            sample_rate: MIC_SAMPLE_RATE,
            channels: 1,
        })?;
        let processor_ms = processor.latency_frames() as f32 * 1_000.0 / MIC_SAMPLE_RATE;
        health.begin(
            reader.monitor(),
            fixed_delay_ms(capture.period_ms(), processor_ms),
        );
        Ok(Self {
            capture,
            writer,
            render,
            source: MicSource { reader, processor },
        })
    }

    /// Runs both audio threads. `Ok` means that `quit` was set.
    fn run(self, quit: &Event, health: &Health) -> Outcome {
        let Self {
            capture,
            writer,
            render,
            mut source,
        } = self;
        let stop = Event::latch()?;
        let meters = health.meters();
        let (stop, meters) = (&stop, &*meters);
        thread::scope(|scope| {
            // The scope waits for its threads, so an early return must stop them.
            let _stop = SetOnDrop(stop);
            let player = thread::Builder::new()
                .name("quietbus-play".into())
                .spawn_scoped(scope, move || {
                    audio_thread(stop, move || render.run(stop, &mut source, meters))
                })
                .map_err(|e| thread_error(&e))?;
            let recorder = thread::Builder::new()
                .name("quietbus-record".into())
                .spawn_scoped(scope, move || {
                    audio_thread(stop, move || capture.run(stop, writer, meters))
                })
                .map_err(|e| thread_error(&e))?;
            quit.wait_or(stop);
            stop.set();
            // Join both before returning, whatever the first one says.
            let (recorded, played) = (finish(recorder), finish(player));
            recorded.and(played)
        })
    }
}

/// Prepares a thread for audio, and stops the other one when this one is done.
fn audio_thread(stop: &Event, work: impl FnOnce() -> Outcome) -> Outcome {
    let _stop = SetOnDrop(stop);
    let _com = Com::join(COINIT_MULTITHREADED)?;
    let _priority = AudioPriority::raise();
    work()
}

fn finish(thread: ScopedJoinHandle<'_, Outcome>) -> Outcome {
    thread
        .join()
        .unwrap_or_else(|_| Err(stopped_unexpectedly()))
}

/// The clean voice, made on the output's clock.
struct MicSource {
    reader: BridgeReader,
    processor: Box<dyn BlockProcessor>,
}

impl RenderSource for MicSource {
    fn fill(&mut self, mono: &mut [f32]) {
        self.reader.read(mono);
        self.processor.process(mono);
    }
}

fn thread_error(error: &std::io::Error) -> PlatformError {
    PlatformError::Os(format!("starting an audio thread: {error}"))
}

fn stopped_unexpectedly() -> PlatformError {
    PlatformError::Os("the audio thread stopped unexpectedly".into())
}
