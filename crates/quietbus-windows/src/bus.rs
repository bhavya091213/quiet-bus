//! The output that app strips are mixed into.
//!
//! The mix always runs at [`MIC_SAMPLE_RATE`]; Windows converts for a device that
//! does not. So strips and their processors outlive a change of output.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use quietbus_core::platform::{
    ActiveStream, AppBus, AppSource, DeviceId, Direction, OutputTarget, PlatformError,
    ProcessorFactory, StreamFormat, StreamState, StreamStats, VirtualCable, MIC_SAMPLE_RATE,
};
use quietbus_core::processor::BlockProcessor;
use windows::Win32::System::Com::COINIT_MULTITHREADED;

use crate::health::{Health, Meters};
use crate::mic::EndOnDrop;
use crate::mixer::{mixer, Desk, Mixer};
use crate::render::{Layout, Render, RenderSource};
use crate::routing::follow_default;
use crate::strip::{AppStrip, Place, Source};
use crate::strip_health::StripHealth;
use crate::threads::{
    audio_thread, finish, stopped_unexpectedly, thread_error, Com, Event, Outcome, SetOnDrop,
};
use crate::timing::{fixed_delay_ms, Retries};
use crate::{devices, watch};

const FORMAT: StreamFormat = StreamFormat {
    sample_rate: MIC_SAMPLE_RATE,
    channels: 2,
};
/// How often the control thread checks for a new default output.
const LOOK_MS: u32 = 250;
const RETRY_PAUSE_MS: u32 = 100;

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
        routes: Arc::default(),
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

fn processor_ms(processor: &dyn BlockProcessor) -> f32 {
    processor.latency_frames() as f32 * 1_000.0 / MIC_SAMPLE_RATE
}

/// Where the mix goes and which cables it comes from, so they never meet.
#[derive(Default)]
struct Routes {
    output: Option<String>,
    /// Playback sides, in use while the strip's half of the pair lives.
    cables: Vec<(String, Weak<()>)>,
}

impl Routes {
    fn is_source(&self, id: &str) -> bool {
        self.cables
            .iter()
            .any(|(cable, user)| cable == id && user.strong_count() > 0)
    }
}

#[derive(Clone)]
struct Shared {
    desk: Arc<Desk>,
    health: Arc<Health>,
    routes: Arc<Mutex<Routes>>,
    /// Set when the control thread is gone, which ends every strip.
    closed: Arc<Event>,
}

impl Shared {
    fn routes(&self) -> MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Claims a cable as a source, unless the mix plays into it.
    fn claim(&self, cable: &VirtualCable) -> Result<Arc<()>, PlatformError> {
        let mut routes = self.routes();
        if routes.output.as_deref() == Some(cable.playback.id.0.as_str()) {
            return Err(PlatformError::Unsupported(
                "the output is the cable that this app plays into".into(),
            ));
        }
        let claim = Arc::new(());
        routes.cables.retain(|(_, user)| user.strong_count() > 0);
        routes
            .cables
            .push((cable.playback.id.0.clone(), Arc::downgrade(&claim)));
        Ok(claim)
    }

    /// Picks the output and remembers it in one step, so no strip can claim it
    /// in between.
    fn choose(&self, target: &OutputTarget) -> Result<DeviceId, PlatformError> {
        let found = match target {
            OutputTarget::Device { id, .. } => id.0.clone(),
            OutputTarget::SystemDefault => default_output()?,
        };
        let mut routes = self.routes();
        let id = follow_default(found, routes.output.as_deref(), |id| routes.is_source(id))?;
        routes.output = Some(id.clone());
        Ok(DeviceId(id))
    }
}

fn default_output() -> Result<String, PlatformError> {
    devices::list()?
        .into_iter()
        .find(|device| device.is_default && device.direction == Direction::Output)
        .map(|device| device.id.0)
        .ok_or_else(|| PlatformError::Os("Windows has no default output".into()))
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
        let (source, cable) = resolve(source)?;
        let claim = self.shared.claim(&cable)?;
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
        AppStrip::start(source, place, ticket, claim)
            .map(|strip| Box::new(strip) as Box<dyn ActiveStream>)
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

/// Finds the cable behind a source and refuses the one that is the virtual mic.
fn resolve(source: AppSource) -> Result<(Source, VirtualCable), PlatformError> {
    let id = match &source {
        AppSource::App(_) => {
            return Err(PlatformError::Unsupported(
                "Windows cannot mute an app's own sound, so it must play into a cable".into(),
            ));
        }
        AppSource::AppThroughCable { cable, .. } => cable.clone(),
        AppSource::Cable(cable) => cable.clone(),
    };
    if let Some(mic) = devices::virtual_mic()? {
        mic.reject_as_source(&id)?;
    }
    let cable = devices::app_cables()?
        .into_iter()
        .find(|cable| cable.playback.id == id || cable.recording.id == id)
        .ok_or(PlatformError::DeviceNotFound(id))?;
    let source = match source {
        AppSource::AppThroughCable { app, .. } => Source::App(app, cable.playback.id.clone()),
        _ => Source::Cable(cable.recording.id.clone()),
    };
    Ok((source, cable))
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
    let _end = EndOnDrop(&shared.health);
    let mut opened = Some(opened);
    let mut retries = Retries::default();
    let com = Com::join(COINIT_MULTITHREADED);
    loop {
        let mut ran = Duration::ZERO;
        let outcome = match &com {
            Err(error) => Err(error.clone()),
            Ok(_) => open_output(target, shared).and_then(|(id, render)| {
                shared.health.begin(None, fixed_delay_ms(0.0, master_ms));
                if let Some(opened) = opened.take() {
                    // `open` is waiting, unless its thread is gone.
                    let _ = opened.send(Ok(()));
                }
                let began = Instant::now();
                let outcome = play(render, &mut source, shared, quit, || {
                    shared.choose(target).is_ok_and(|now| now != id)
                });
                ran = began.elapsed();
                outcome
            }),
        };
        shared.health.pause();
        let error = match outcome {
            Ok(End::Quit) => return,
            // The default output changed, so open the new one at once.
            Ok(End::Moved) => continue,
            Err(error) => error,
        };
        if let Some(opened) = opened.take() {
            // The first try failed, so the caller hears about it directly.
            let _ = opened.send(Err(error));
            return;
        }
        if !retries.again(&error, ran) {
            shared.health.end(error);
            return;
        }
        if quit.wait(RETRY_PAUSE_MS) {
            return;
        }
    }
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

enum End {
    Quit,
    Moved,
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
