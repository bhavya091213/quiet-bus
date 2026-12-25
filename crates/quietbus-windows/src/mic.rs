//! The microphone path: device, clock bridge, processor, virtual cable.
//!
//! A control thread opens both devices and opens them again after a change. Two
//! audio threads do the rest: one records, the other processes and plays.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeReader, BridgeWriter};
use quietbus_core::platform::{
    ActiveStream, MicRoute, PlatformError, ProcessorFactory, StreamFormat, StreamState,
    StreamStats, MIC_SAMPLE_RATE,
};
use quietbus_core::processor::BlockProcessor;

use crate::cables::reject_mic_feedback;
use crate::capture::{Capture, Pick};
pub(crate) use crate::consent::{permission, request_permission};
use crate::control::{keep_open, End};
use crate::devices;
use crate::health::Health;
use crate::render::{Layout, Render, RenderSource};
use crate::threads::{
    audio_thread, finish, stopped_unexpectedly, thread_error, Event, Outcome, SetOnDrop,
};
use crate::timing::{bridge_block, bridge_target_ms, fixed_delay_ms, processor_ms};

pub(crate) fn start(
    route: MicRoute,
    processor: ProcessorFactory,
) -> Result<Box<dyn ActiveStream>, PlatformError> {
    // The virtual mic must never hear itself.
    reject_mic_feedback(&devices::endpoints()?, &route.input, &route.virtual_mic)?;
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

fn control(
    route: &MicRoute,
    mut factory: ProcessorFactory,
    quit: &Event,
    health: &Health,
    opened: SyncSender<Outcome>,
) {
    keep_open(health, quit, opened, |opening| {
        let session = Session::open(route, &mut factory, health)?;
        opening.done();
        session.run(quit, health).map(|()| End::Quit)
    });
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
        let capture = Capture::open(&route.input, Pick::Channel(route.input_channel.into()))?;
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
            input_block: capture.period_frames() as usize,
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
        health.begin(
            Some(reader.monitor()),
            fixed_delay_ms(capture.period_ms(), processor_ms(&*processor)),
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
