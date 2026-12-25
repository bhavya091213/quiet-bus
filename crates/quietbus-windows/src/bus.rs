//! The output that app strips are mixed into.
//!
//! The mix always runs at [`MIC_SAMPLE_RATE`]; Windows converts for a device that
//! does not. So strips and their processors outlive a change of output.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use quietbus_core::platform::{
    ActiveStream, AppBus, AppSource, DeviceId, OutputTarget, PlatformError, ProcessorFactory,
    StreamFormat, StreamState, StreamStats, MIC_SAMPLE_RATE,
};

use crate::cables::{app_source, cable_adapter, pair, Output};
use crate::control::{keep_open, End};
use crate::health::{Health, Meters};
use crate::mixer::{mixer, Desk, Mixer};
use crate::render::{Layout, Render, RenderSource};
use crate::routing::follow_default;
use crate::strip::{AppStrip, Place, Source};
use crate::strip_health::StripHealth;
use crate::threads::{
    audio_thread, finish, stopped_unexpectedly, thread_error, Event, Outcome, SetOnDrop,
};
use crate::timing::{fixed_delay_ms, processor_ms};
use crate::{devices, watch};

const FORMAT: StreamFormat = StreamFormat {
    sample_rate: MIC_SAMPLE_RATE,
    channels: 2,
};
/// How often the control thread checks for a new default output.
const LOOK_MS: u32 = 250;

pub(crate) fn open(
    output: OutputTarget,
    mut master: ProcessorFactory,
) -> Result<Box<dyn AppBus>, PlatformError> {
    let master = master(FORMAT)?;
    let master_ms = processor_ms(&*master);
    let (desk, mixer) = mixer(master);
    let shared = Shared {
        desk: Arc::new(desk),
        health: Arc::default(),
        output: Arc::default(),
        closed: Arc::new(Event::latch()?),
    };
    let quit = Arc::new(Event::latch()?);
    let (opened, first_outcome) = sync_channel(1);
    let control = {
        let (shared, quit) = (shared.clone(), Arc::clone(&quit));
        let source = MixSource {
            mixer,
            meters: shared.health.meters(),
        };
        thread::Builder::new()
            .name("quietbus-bus".into())
            .spawn(move || control(&output, master_ms, source, &shared, &quit, opened))
            .map_err(|e| thread_error(&e))?
    };
    // From here on, dropping `bus` stops and joins the thread.
    let bus = Bus {
        shared,
        quit,
        control: Some(control),
    };
    first_outcome
        .recv()
        .unwrap_or_else(|_| Err(stopped_unexpectedly()))
        .map(|()| Box::new(bus) as Box<dyn AppBus>)
}

#[derive(Clone)]
struct Shared {
    desk: Arc<Desk>,
    health: Arc<Health>,
    output: Arc<Mutex<Option<Output>>>,
    /// Set when the control thread is gone, which ends every strip.
    closed: Arc<Event>,
}

impl Shared {
    /// Set before the first strip is added.
    fn output(&self) -> MutexGuard<'_, Option<Output>> {
        self.output.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Picks the output and remembers it. A device the user picked is respected,
    /// and strips refuse to take their sound from it. The default is never a
    /// cable, so it needs no look at the strips.
    fn choose(&self, target: &OutputTarget) -> Result<DeviceId, PlatformError> {
        let found = devices::output(target)?;
        let mut output = self.output();
        let chosen = match target {
            OutputTarget::Device { .. } => found,
            OutputTarget::SystemDefault => follow_default(found, output.clone())?,
        };
        let id = chosen.id.clone();
        *output = Some(chosen);
        Ok(id)
    }
}

struct Bus {
    shared: Shared,
    quit: Arc<Event>,
    control: Option<JoinHandle<()>>,
}

impl ActiveStream for Bus {
    fn stats(&self) -> StreamStats {
        self.shared.health.stats()
    }

    fn state(&self) -> StreamState {
        self.shared.health.state()
    }
}

impl AppBus for Bus {
    fn add_app(
        &mut self,
        source: AppSource,
        mut processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        if let StreamState::Ended(error) = self.state() {
            return Err(error);
        }
        let output = self.shared.output().clone();
        let source = resolve(source, output.as_ref())?;
        let processor = processor(FORMAT)?;
        let processor_ms = processor_ms(&*processor);
        self.shared.desk.tidy();
        let (strip, ticket) = self
            .shared
            .desk
            .strip(processor)
            .map_err(|_| PlatformError::Unsupported("too many apps in one mix".into()))?;
        let place = Place {
            desk: Arc::clone(&self.shared.desk),
            strip,
            processor_ms,
            closed: Arc::clone(&self.shared.closed),
            health: Arc::new(StripHealth::new(Arc::clone(&self.shared.health))),
        };
        AppStrip::start(source, place, ticket).map(|strip| Box::new(strip) as Box<dyn ActiveStream>)
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.quit.set();
        if let Some(control) = self.control.take() {
            // A panic there was already reported through `health`.
            let _ = control.join();
        }
    }
}

/// Finds the cable behind a source. Refuses the virtual mic and the cable that
/// the mix plays into.
fn resolve(source: AppSource, output: Option<&Output>) -> Result<Source, PlatformError> {
    let id = match &source {
        AppSource::App(_) => {
            return Err(PlatformError::Unsupported(
                "Windows cannot mute an app's own sound, so it must play into a cable".into(),
            ));
        }
        AppSource::AppThroughCable { cable, .. } => cable.clone(),
        AppSource::Cable(cable) => cable.clone(),
    };
    let endpoints = devices::endpoints()?;
    let cables = pair(&endpoints);
    let cable = app_source(&cables, &id)?;
    if let Some(output) = output {
        output.reject_source(cable_adapter(&endpoints, &cable.playback.id))?;
    }
    Ok(match source {
        AppSource::AppThroughCable { app, .. } => Source::App(app, cable.playback.id.clone()),
        _ => Source::Cable(cable.recording.id.clone()),
    })
}

/// Keeps the output open until `quit`, or until opening it again is hopeless.
fn control(
    target: &OutputTarget,
    master_ms: f32,
    mut source: MixSource,
    shared: &Shared,
    quit: &Event,
    opened: SyncSender<Outcome>,
) {
    let _closed = SetOnDrop(&shared.closed);
    keep_open(&shared.health, quit, opened, |opening| {
        let (id, render) = open_output(target, shared)?;
        shared.health.begin(None, fixed_delay_ms(0.0, master_ms));
        opening.done();
        play(render, &mut source, shared, quit, || {
            *target == OutputTarget::SystemDefault
                && shared.choose(target).is_ok_and(|now| now != id)
        })
    });
}

fn open_output(
    target: &OutputTarget,
    shared: &Shared,
) -> Result<(DeviceId, Render), PlatformError> {
    let id = shared.choose(target)?;
    let first_channel = match target {
        OutputTarget::Device { first_channel, .. } => first_channel.unwrap_or(0).into(),
        OutputTarget::SystemDefault => 0,
    };
    let layout = Layout {
        source_channels: 2,
        first_channel,
    };
    let render = Render::open(&id, Some(MIC_SAMPLE_RATE as u32), layout)?;
    if first_channel > 0 && first_channel + 1 >= render.channels() {
        return Err(PlatformError::Unsupported(format!(
            "outputs {} and {} were chosen, but this device has {}",
            first_channel + 1,
            first_channel + 2,
            render.channels()
        )));
    }
    Ok((id, render))
}

/// Runs the audio thread until `quit`, a failure or `has_moved`.
fn play(
    render: Render,
    source: &mut MixSource,
    shared: &Shared,
    quit: &Event,
    has_moved: impl Fn() -> bool,
) -> Result<End, PlatformError> {
    let stop = Event::latch()?;
    let meters = shared.health.meters();
    let (stop, meters) = (&stop, &*meters);
    thread::scope(|scope| {
        // The scope waits for its thread, so an early return must stop it.
        let _stop = SetOnDrop(stop);
        let player = thread::Builder::new()
            .name("quietbus-play".into())
            .spawn_scoped(scope, move || {
                audio_thread(stop, move || render.run(stop, source, meters))
            })
            .map_err(|e| thread_error(&e))?;
        // Not read before opening the device, so look once in any case.
        let mut seen = None;
        let end = loop {
            let changes = watch::changes();
            if seen.replace(changes) != Some(changes) && has_moved() {
                break End::Moved;
            }
            shared.desk.tidy();
            if quit.wait_or_for(stop, LOOK_MS).is_some() {
                break End::Quit;
            }
        };
        stop.set();
        finish(player).map(|()| end)
    })
}

/// The finished mix, made on the output's clock.
struct MixSource {
    mixer: Mixer,
    meters: Arc<Meters>,
}

impl RenderSource for MixSource {
    fn fill(&mut self, stereo: &mut [f32]) {
        self.mixer.fill(stereo);
        // Silence is normal here: no app may be playing.
        self.meters.audio_arrived(false);
    }
}
