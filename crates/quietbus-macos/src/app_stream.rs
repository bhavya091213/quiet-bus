//! Captures one app and keeps it in the mix while things change around it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use objc2_core_audio::AudioObjectID;
use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeMonitor};
use quietbus_core::platform::{
    ActiveStream, AppId, Direction, PlatformError, ProcessorFactory, StreamFormat, StreamState,
    StreamStats,
};

use crate::app_bus::{BusPhase, BusShared, Output};
use crate::app_io::{Seat, Strip, TapHealth, TapInput};
use crate::io::IoProc;
use crate::mic::{stopped, Event};
use crate::recovery::{may_pass, REOPEN_ATTEMPTS, REOPEN_INTERVAL};
use crate::session::{bridge_target_ms, hardware_delay_ms, shrink_buffer, End};
use crate::tap::{Tap, TapDevice};
use crate::watchdog::{Heard, Verdict, Watchdog};
use crate::{apps, watch};

/// How soon the original is muted again once a silent tap comes back.
const TICK: Duration = Duration::from_millis(50);
/// How often the capture format is compared with what the session assumed.
const FORMAT_INTERVAL: Duration = Duration::from_secs(1);
/// A new private device needs a moment before it knows its format.
const DEVICE_TIMEOUT: Duration = Duration::from_secs(1);

enum Phase {
    /// Between sessions, or the app has no audio process at the moment.
    Starting,
    Open {
        monitor: BridgeMonitor,
        delay_ms: f32,
        no_signal: bool,
    },
    Ended(PlatformError),
}

struct Status {
    phase: Phase,
    earlier_dropouts: u64,
}

struct Shared {
    status: Mutex<Status>,
    health: Arc<TapHealth>,
}

impl Shared {
    fn new() -> Self {
        Self {
            status: Mutex::new(Status {
                phase: Phase::Starting,
                earlier_dropouts: 0,
            }),
            health: Arc::default(),
        }
    }

    /// Never taken on an audio thread.
    fn status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enter(&self, phase: Phase) {
        let mut status = self.status();
        if let Phase::Open { monitor, .. } = &status.phase {
            status.earlier_dropouts += monitor.dropouts();
        }
        status.phase = phase;
    }

    fn set_no_signal(&self, value: bool) {
        if let Phase::Open { no_signal, .. } = &mut self.status().phase {
            *no_signal = value;
        }
    }
}

struct AppStream {
    shared: Arc<Shared>,
    events: Sender<Event>,
    control: Option<JoinHandle<()>>,
}

impl ActiveStream for AppStream {
    fn stats(&self) -> StreamStats {
        let status = self.shared.status();
        let (dropouts, latency_ms) = match &status.phase {
            Phase::Open {
                monitor, delay_ms, ..
            } => (monitor.dropouts(), delay_ms + monitor.delay_ms()),
            Phase::Starting | Phase::Ended(_) => (0, 0.0),
        };
        let skips = self.shared.health.skips.load(Ordering::Relaxed);
        StreamStats {
            dropouts: status.earlier_dropouts + skips + dropouts,
            latency_ms,
        }
    }

    fn state(&self) -> StreamState {
        match &self.shared.status().phase {
            Phase::Starting => StreamState::Starting,
            Phase::Open {
                no_signal: true, ..
            } => StreamState::NoSignal,
            Phase::Open { .. } if self.shared.health.calls.load(Ordering::Relaxed) == 0 => {
                StreamState::Starting
            }
            Phase::Open { .. } => StreamState::Running,
            Phase::Ended(error) => StreamState::Ended(error.clone()),
        }
    }
}

impl Drop for AppStream {
    fn drop(&mut self) {
        // Both fail only when the thread has already ended.
        let _ = self.events.send(Event::Stop);
        if let Some(control) = self.control.take() {
            let _ = control.join();
        }
    }
}

/// One capture. The fields drop in order: leave the mix, stop reading, which
/// brings the original back, then remove the device and the tap.
struct Session {
    _seat: Seat,
    _input: IoProc<TapInput>,
    device: TapDevice,
    tap: Tap,
    end: End,
    generation: u64,
    /// Whether the strip is heard.
    gate: Arc<AtomicBool>,
}

impl Session {
    /// Starts the capture. With `audible` false the original keeps playing and
    /// the strip stays silent.
    fn open(
        processes: &[AudioObjectID],
        output: &Output,
        factory: &mut ProcessorFactory,
        shared: &Shared,
        audible: bool,
    ) -> Result<Self, PlatformError> {
        let processor = factory(StreamFormat {
            sample_rate: output.rate as f32,
            channels: 2,
        })?;
        let tap = Tap::new(processes, audible)?;
        let device = TapDevice::new(&tap)?;
        let end = ready(&device)?;
        let block = shrink_buffer(end)?;
        let max_block = block.max(output.block) as usize;
        let half_block_ms = f64::from(block) * 500.0 / end.rate;
        let (writer, reader) = clock_bridge(BridgeConfig {
            input_rate: end.rate as f32,
            output_rate: output.rate as f32,
            channels: 2,
            target_ms: bridge_target_ms(block, end.rate),
            input_block: block as usize,
            max_block,
        })
        .map_err(|error| PlatformError::Unsupported(error.to_string()))?;
        let monitor = reader.monitor();
        let processing_ms = processor.latency_frames() as f64 * 1_000.0 / output.rate;
        let capture_ms = half_block_ms + hardware_delay_ms(end, Direction::Input);
        shared.health.calls.store(0, Ordering::Relaxed);
        let input = TapInput::new(writer, max_block, Arc::clone(&shared.health));
        let input = IoProc::start(end.object, Direction::Input, input)?;
        let gate = Arc::new(AtomicBool::new(audible));
        let strip = Strip::new(reader, processor, max_block, Arc::clone(&gate));
        let seat = output.slots.add(strip)?;
        shared.enter(Phase::Open {
            monitor,
            delay_ms: strip_delay_ms(capture_ms, processing_ms),
            no_signal: !audible,
        });
        Ok(Self {
            _seat: seat,
            _input: input,
            device,
            tap,
            end,
            generation: output.generation,
            gate,
        })
    }

    /// Swaps between the processed strip and the untouched original.
    fn set_audible(&mut self, audible: bool) -> Result<(), PlatformError> {
        if self.gate.load(Ordering::Relaxed) == audible {
            return Ok(());
        }
        if !audible {
            self.gate.store(false, Ordering::Relaxed);
        }
        self.tap.set_mute(audible)?;
        self.gate.store(audible, Ordering::Relaxed);
        Ok(())
    }
}

/// The strip's own delay. The bus reports the output's share, which every strip
/// has in common, so adding it here would count it twice.
fn strip_delay_ms(capture_ms: f64, processing_ms: f64) -> f32 {
    (capture_ms + processing_ms) as f32
}

fn ready(device: &TapDevice) -> Result<End, PlatformError> {
    let deadline = Instant::now() + DEVICE_TIMEOUT;
    loop {
        match device.end() {
            Ok(end) if end.channels > 0 && end.rate > 0.0 => return Ok(end),
            Err(error) if Instant::now() > deadline => return Err(error),
            Ok(_) if Instant::now() > deadline => {
                return Err(PlatformError::Os(
                    "the captured app has no audio format".into(),
                ))
            }
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

pub fn start(
    app: AppId,
    bus: Arc<BusShared>,
    factory: ProcessorFactory,
) -> Result<Box<dyn ActiveStream>, PlatformError> {
    let changes = watch::changes();
    let (processes, playing) = apps::processes_of(&app)?;
    if processes.is_empty() {
        return Err(PlatformError::Unsupported(format!(
            "{} is not running or has not opened any audio",
            app.0
        )));
    }
    let shared = Arc::new(Shared::new());
    let (events, inbox) = channel();
    let mut control = Control {
        app,
        bus,
        factory,
        shared: Arc::clone(&shared),
        changes,
        processes,
        playing,
        watchdog: Watchdog::new(Instant::now()),
        away: true,
    };
    let session = match control.bus.phase() {
        BusPhase::Open(output) => Some(control.open(&output)?),
        BusPhase::Starting => None,
        BusPhase::Ended(error) => return Err(error),
    };
    let thread = std::thread::Builder::new()
        .name("quietbus-app".into())
        .spawn(move || control.run(session, &inbox))
        .map_err(|error| PlatformError::Os(error.to_string()))?;
    Ok(Box::new(AppStream {
        shared,
        events,
        control: Some(thread),
    }))
}

/// Owns the session and rebuilds it. Not an audio thread, so it may block.
struct Control {
    app: AppId,
    bus: Arc<BusShared>,
    factory: ProcessorFactory,
    shared: Arc<Shared>,
    /// Value of [`watch::changes`] when `processes` was read.
    changes: u64,
    processes: Vec<AudioObjectID>,
    playing: bool,
    watchdog: Watchdog,
    /// The app or the output was missing since the last session.
    away: bool,
}

impl Control {
    fn run(mut self, session: Option<Session>, inbox: &Receiver<Event>) {
        if let Err(error) = self.keep_running(session, inbox) {
            self.shared.enter(Phase::Ended(error));
        }
    }

    fn open(&mut self, output: &Output) -> Result<Session, PlatformError> {
        let audible = !self.watchdog.no_signal();
        let session = Session::open(
            &self.processes,
            output,
            &mut self.factory,
            &self.shared,
            audible,
        )?;
        self.watchdog.session_opened(Instant::now(), self.away);
        self.away = false;
        Ok(session)
    }

    /// Returns `Ok` when the user removes the app.
    fn keep_running(
        &mut self,
        mut session: Option<Session>,
        inbox: &Receiver<Event>,
    ) -> Result<(), PlatformError> {
        let mut failures = 0;
        let mut format_checked = Instant::now();
        loop {
            let wait = if failures > 0 { REOPEN_INTERVAL } else { TICK };
            if stopped(inbox, wait) {
                return Ok(());
            }
            let output = match self.bus.phase() {
                BusPhase::Open(output) => Some(output),
                BusPhase::Starting => None,
                BusPhase::Ended(error) => return Err(error),
            };
            let regrouped = self.follow_processes();
            let mut keep = match (&mut session, &output) {
                (Some(open), Some(output)) => {
                    open.generation == output.generation
                        && !self.processes.is_empty()
                        && (!regrouped || open.tap.set_processes(&self.processes).is_ok())
                }
                _ => false,
            };
            if keep && format_checked.elapsed() >= FORMAT_INTERVAL {
                format_checked = Instant::now();
                keep = session
                    .as_ref()
                    .is_some_and(|open| open.device.end().as_ref() == Ok(&open.end));
            }
            if keep {
                keep = self.supervise(session.as_mut());
            }
            if keep {
                continue;
            }
            // Take the old capture down before the new one starts.
            if session.take().is_some() {
                self.shared.enter(Phase::Starting);
            }
            let Some(output) = output.filter(|_| !self.processes.is_empty()) else {
                self.away = true;
                continue;
            };
            match self.open(&output) {
                Ok(open) => {
                    session = Some(open);
                    failures = 0;
                }
                Err(error) if may_pass(&error) && failures + 1 < REOPEN_ATTEMPTS => failures += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// Reads the app's processes again if anything moved. True when they are
    /// not the ones the tap was given. When the list cannot be read, the old one
    /// stays and the next tick tries again.
    fn follow_processes(&mut self) -> bool {
        let changes = watch::changes();
        if changes == self.changes {
            return false;
        }
        let Ok((processes, playing)) = apps::processes_of(&self.app) else {
            return false;
        };
        self.changes = changes;
        self.playing = playing;
        let regrouped = processes != self.processes;
        self.processes = processes;
        regrouped
    }

    /// Asks the watchdog. False when the capture must be built again.
    fn supervise(&mut self, session: Option<&mut Session>) -> bool {
        let heard = Heard {
            calls: self.shared.health.calls.load(Ordering::Relaxed),
            loud_blocks: self.shared.health.loud_blocks.load(Ordering::Relaxed),
        };
        let verdict = self.watchdog.check(Instant::now(), self.playing, heard);
        let audible = match verdict {
            Verdict::Rebuild => return false,
            Verdict::Fine => true,
            Verdict::NoSignal => false,
        };
        self.shared.set_no_signal(!audible);
        session.is_some_and(|open| open.set_audible(audible).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strips_delay_leaves_out_the_shared_output() {
        assert_eq!(strip_delay_ms(2.0, 1.5), 3.5);
    }

    #[test]
    fn a_missing_app_is_refused_before_anything_opens() {
        let bus = Arc::new(BusShared::new(BusPhase::Starting));
        let app = AppId("quietbus.no.such.app".into());
        let factory: ProcessorFactory = Box::new(|_| panic!("nothing should have been built"));
        let error = start(app, bus, factory).err().unwrap();
        assert!(error.to_string().contains("quietbus.no.such.app"));
    }
}
