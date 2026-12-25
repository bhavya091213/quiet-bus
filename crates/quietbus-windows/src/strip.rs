//! One app in the mix: finds its processes and captures them as they come and go.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use quietbus_core::bridge::{clock_bridge, BridgeConfig};
use quietbus_core::platform::{
    ActiveStream, AppId, DeviceId, PlatformError, StreamState, StreamStats, MIC_SAMPLE_RATE,
};

use crate::capture::{Capture, Pick};
use crate::com::Com;
use crate::health::Health;
use crate::mixer::{Desk, Ticket, MAX_FEEDS};
use crate::processes::{ProcessTable, ProcessWatch};
use crate::routing::{roots, Root};
use crate::strip_health::StripHealth;
use crate::threads::{audio_thread, stopped_unexpectedly, thread_error, Event, OnDrop, Outcome};
use crate::timing::{bridge_block, bridge_target_ms, milliseconds, Retries, Uptime};
use crate::{apps, loopback, watch};

/// How often a strip looks for changes. This is not an audio thread.
const LOOK_MS: u32 = 250;
/// How long opening the captures of one app may take altogether.
const PATIENCE: Duration = Duration::from_secs(5);
/// The largest output period the bridge is prepared for, 20 ms.
const OUTPUT_BLOCK: u32 = MIC_SAMPLE_RATE as u32 / 50;

pub(crate) enum Source {
    /// The app, and the cable it plays into.
    App(AppId, DeviceId),
    /// The recording side of a cable.
    Cable(DeviceId),
}

/// What a strip needs from its bus.
pub(crate) struct Place {
    pub(crate) desk: Arc<Desk>,
    pub(crate) strip: u64,
    pub(crate) processor_ms: f32,
    /// Set when the bus is gone.
    pub(crate) closed: Arc<Event>,
    pub(crate) health: Arc<StripHealth>,
}

/// Removes the app from the mix when dropped.
pub(crate) struct AppStrip {
    health: Arc<StripHealth>,
    quit: Arc<Event>,
    ticket: Option<Ticket>,
    control: Option<JoinHandle<()>>,
}

impl AppStrip {
    /// Waits until the first captures are open, or returns why they are not.
    pub(crate) fn start(
        source: Source,
        place: Place,
        ticket: Ticket,
    ) -> Result<Self, PlatformError> {
        let quit = Arc::new(Event::latch()?);
        let health = Arc::clone(&place.health);
        let (opened, first_outcome) = sync_channel(1);
        let control = {
            let quit = Arc::clone(&quit);
            thread::Builder::new()
                .name("quietbus-strip".into())
                .spawn(move || control(&source, &place, &quit, opened))
                .map_err(|e| thread_error(&e))?
        };
        // From here on, dropping `strip` stops and joins the thread.
        let strip = Self {
            health,
            quit,
            ticket: Some(ticket),
            control: Some(control),
        };
        first_outcome
            .recv()
            .unwrap_or_else(|_| Err(stopped_unexpectedly()))
            .map(|()| strip)
    }
}

impl ActiveStream for AppStrip {
    fn stats(&self) -> StreamStats {
        self.health.stats()
    }

    fn state(&self) -> StreamState {
        self.health.state()
    }
}

impl Drop for AppStrip {
    fn drop(&mut self) {
        // Fade out first, while audio still arrives.
        self.ticket = None;
        self.quit.set();
        if let Some(control) = self.control.take() {
            // A panic there was already reported through `health`.
            let _ = control.join();
        }
    }
}

fn control(source: &Source, place: &Place, quit: &Event, opened: SyncSender<Outcome>) {
    // Reports an end even if this thread panics. An earlier reason is kept.
    let _end = OnDrop(|| place.health.end(stopped_unexpectedly()));
    let _com = match Com::multithreaded() {
        Ok(com) => com,
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    let mut opened = Some(opened);
    let mut feeds: Vec<Feed> = Vec::new();
    let mut retries = Retries::default();
    let mut uptime = Uptime::default();
    let mut seen = None;
    let mut playing = None;
    loop {
        let look = Instant::now();
        // Read before looking, so a change during the look is seen next time.
        let changes = watch::changes();
        let ended = reap(&mut feeds);
        let mut outcome = ended.map_or(Ok(()), Err);
        // Windows announces ended sessions, but not ended processes.
        let process_ended = feeds.iter().any(Feed::process_ended);
        if seen != Some(changes) || process_ended || outcome.is_err() {
            seen = Some(changes);
            playing = None;
            outcome = outcome.and(follow(source, place, quit, &mut feeds, opened.is_some()));
        }
        if outcome.is_ok() {
            uptime.works(Instant::now());
        }
        match (outcome, opened.take()) {
            // `start` is waiting, unless its thread is gone.
            (Ok(()), Some(opened)) => drop(opened.send(Ok(()))),
            (Err(error), Some(opened)) => {
                let _ = opened.send(Err(error));
                return;
            }
            (Ok(()), None) => {}
            (Err(error), None) => {
                if !retries.again(&error, uptime.failed(look)) {
                    place.health.end(error);
                    return;
                }
                seen = None;
            }
        }
        let silent = place.health.is_silent();
        if silent && playing.is_none() {
            playing = says_it_plays(source);
        }
        place.health.look(silent && playing == Some(true));
        match quit.wait_or_for(&place.closed, LOOK_MS) {
            None => {}
            Some(true) => return,
            Some(false) => {
                let reason = "the output for app audio was closed";
                place.health.end(PlatformError::Os(reason.into()));
                return;
            }
        }
    }
}

/// Removes captures that stopped by themselves and returns the first reason.
fn reap(feeds: &mut Vec<Feed>) -> Option<PlatformError> {
    let (ended, running) = std::mem::take(feeds)
        .into_iter()
        .partition::<Vec<_>, _>(Feed::has_ended);
    *feeds = running;
    ended
        .into_iter()
        .filter_map(|mut feed| feed.finish().err())
        .next()
}

/// Opens what is missing and closes what is no longer wanted. Stops early when
/// `quit` is set.
fn follow(
    source: &Source,
    place: &Place,
    quit: &Event,
    feeds: &mut Vec<Feed>,
    is_first: bool,
) -> Outcome {
    let wanted = match source {
        Source::Cable(_) => vec![None],
        Source::App(app, _) => {
            let table = ProcessTable::snapshot()?;
            let lookup = |pid| table.facts(pid);
            let found = roots(&table.ids(), lookup, app, std::process::id());
            if is_first && found.is_empty() {
                return Err(PlatformError::Os(format!("{} is not running", app.0)));
            }
            found.into_iter().take(MAX_FEEDS).map(Some).collect()
        }
    };
    feeds.retain(|feed| wanted.contains(&feed.root));
    let deadline = Instant::now() + PATIENCE;
    for root in wanted {
        if quit.wait(0) {
            return Ok(());
        }
        if feeds.iter().all(|feed| feed.root != root) {
            feeds.push(Feed::open(source, root, place, deadline, quit)?);
        }
    }
    Ok(())
}

/// Whether Windows lists the app as playing. A cable cannot say, because other
/// apps may use it too. `None` when the query failed, so that it is asked again.
fn says_it_plays(source: &Source) -> Option<bool> {
    match source {
        Source::Cable(_) => Some(false),
        Source::App(app, _) => apps::list().ok().map(|apps| {
            apps.iter()
                .any(|listed| listed.id == *app && listed.is_playing)
        }),
    }
}

/// One running capture.
struct Feed {
    /// `None` when this is a whole cable.
    root: Option<Root>,
    /// `None` for a cable, and for a process that refuses to be watched.
    process: Option<ProcessWatch>,
    stop: Arc<Event>,
    health: Arc<Health>,
    strip: Arc<StripHealth>,
    ticket: Option<Ticket>,
    thread: Option<JoinHandle<Outcome>>,
}

impl Feed {
    fn open(
        source: &Source,
        root: Option<Root>,
        place: &Place,
        deadline: Instant,
        quit: &Event,
    ) -> Result<Self, PlatformError> {
        let process = root.and_then(|root| ProcessWatch::new(root.pid));
        let capture = match (source, root) {
            (Source::App(_, cable), Some(root)) => {
                let client = loopback::open_process(root.pid, deadline, quit)?;
                Capture::from_client(client, cable, Pick::Stereo)?
            }
            (Source::App(_, id) | Source::Cable(id), _) => Capture::open(id, Pick::Stereo)?,
        };
        let output_rate = MIC_SAMPLE_RATE as u32;
        let (writer, reader) = clock_bridge(BridgeConfig {
            input_rate: capture.sample_rate() as f32,
            output_rate: MIC_SAMPLE_RATE,
            channels: 2,
            target_ms: bridge_target_ms(capture.period_ms()),
            max_block: bridge_block(
                (capture.period_frames(), capture.sample_rate()),
                (OUTPUT_BLOCK, output_rate),
            ),
        })
        .map_err(|e| PlatformError::Unsupported(e.to_string()))?;
        let health = Arc::new(Health::default());
        // The bus adds the output's share.
        let waits = milliseconds(capture.period_frames(), capture.sample_rate()) * 0.5;
        health.begin(Some(reader.monitor()), waits + place.processor_ms);

        let stop = Arc::new(Event::latch()?);
        let thread = {
            let (stop, meters) = (Arc::clone(&stop), health.meters());
            thread::Builder::new()
                .name("quietbus-app".into())
                .spawn(move || audio_thread(&stop, || capture.run(&stop, writer, &meters)))
                .map_err(|e| thread_error(&e))?
        };
        place.health.add(Arc::clone(&health));
        // From here on, dropping `feed` stops and joins the thread.
        let mut feed = Self {
            root,
            process,
            stop,
            health,
            strip: Arc::clone(&place.health),
            ticket: None,
            thread: Some(thread),
        };
        let ticket = place
            .desk
            .feed(place.strip, reader)
            .map_err(|_| PlatformError::Os("the output is not taking new audio".into()))?;
        feed.ticket = Some(ticket);
        Ok(feed)
    }

    /// Its children may live on and then need a capture of their own.
    fn process_ended(&self) -> bool {
        self.process.as_ref().is_some_and(ProcessWatch::has_ended)
    }

    fn has_ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn finish(&mut self) -> Outcome {
        // Fade out first, while audio still arrives.
        self.ticket = None;
        self.stop.set();
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let outcome = thread
            .join()
            .unwrap_or_else(|_| Err(stopped_unexpectedly()));
        // It stopped by itself, so the listener hears a gap.
        self.health.interrupted(outcome.is_err());
        self.strip.remove(&self.health);
        outcome
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        // The capture is no longer wanted, so why it ended does not matter.
        let _ = self.finish();
    }
}
