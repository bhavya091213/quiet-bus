//! Keeps a mic route running while devices change.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use quietbus_core::bridge::BridgeMonitor;
use quietbus_core::platform::{
    ActiveStream, MicPermission, MicRoute, PlatformError, ProcessorFactory, StreamState,
    StreamStats, VirtualCable,
};

use crate::mic_io::Health;
use crate::permission;
use crate::session::{Ends, Session};

/// Catches what no notification reports, such as a restarted audio service.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
const PERMISSION_INTERVAL: Duration = Duration::from_millis(200);
pub const REOPEN_ATTEMPTS: usize = 5;
pub const REOPEN_INTERVAL: Duration = Duration::from_millis(200);
/// Exact zeros for this long mean a muted or blocked mic. Real ones have noise.
const SILENCE_SECONDS: f64 = 2.0;
/// More restarts than this within the window means another app fights us.
const MAX_RESTARTS: usize = 8;
const RESTART_WINDOW: Duration = Duration::from_secs(10);

pub enum Event {
    DeviceChanged,
    Stop,
}

/// What the control thread last did.
enum Phase {
    Starting,
    Open {
        monitor: BridgeMonitor,
        fixed_delay_ms: f32,
        input_rate: f64,
    },
    Ended(PlatformError),
}

struct Status {
    phase: Phase,
    /// From sessions before the current one. Each restart adds one.
    earlier_dropouts: u64,
}

/// Shared by the handle, the control thread and, for `health`, the callbacks.
struct Shared {
    status: Mutex<Status>,
    health: Arc<Health>,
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

    /// Replaces the phase and keeps the finished session's dropouts.
    fn enter(&self, phase: Phase) {
        let mut status = self.status();
        if let Phase::Open { monitor, .. } = &status.phase {
            status.earlier_dropouts += monitor.dropouts();
        }
        status.phase = phase;
    }

    fn opened(&self, session: &Session) {
        self.enter(Phase::Open {
            monitor: session.monitor.clone(),
            fixed_delay_ms: session.fixed_delay_ms,
            input_rate: session.ends.input.rate,
        });
    }

    fn restarting(&self) {
        self.enter(Phase::Starting);
        self.status().earlier_dropouts += 1;
        self.health.input_running.store(false, Ordering::Relaxed);
        self.health.output_running.store(false, Ordering::Relaxed);
    }

    /// A long gap can count twice: as a skipped block and as an empty bridge.
    fn stats(&self) -> StreamStats {
        let status = self.status();
        let skips = self.health.skips.load(Ordering::Relaxed);
        let (dropouts, latency_ms) = match &status.phase {
            Phase::Open {
                monitor,
                fixed_delay_ms,
                ..
            } => (monitor.dropouts(), fixed_delay_ms + monitor.delay_ms()),
            Phase::Starting | Phase::Ended(_) => (0, 0.0),
        };
        StreamStats {
            dropouts: status.earlier_dropouts + skips + dropouts,
            latency_ms,
        }
    }

    fn state(&self) -> StreamState {
        let input_rate = match &self.status().phase {
            Phase::Starting => return StreamState::Starting,
            Phase::Ended(error) => return StreamState::Ended(error.clone()),
            Phase::Open { input_rate, .. } => *input_rate,
        };
        let health = &self.health;
        let running = health.input_running.load(Ordering::Relaxed)
            && health.output_running.load(Ordering::Relaxed);
        let silent = health.silent_frames.load(Ordering::Relaxed) as f64;
        if !running {
            StreamState::Starting
        } else if silent >= SILENCE_SECONDS * input_rate {
            StreamState::NoSignal
        } else {
            StreamState::Running
        }
    }
}

/// Handle to a running mic route.
struct MicStream {
    shared: Arc<Shared>,
    events: Sender<Event>,
    control: Option<JoinHandle<()>>,
}

impl ActiveStream for MicStream {
    fn stats(&self) -> StreamStats {
        self.shared.stats()
    }

    fn state(&self) -> StreamState {
        self.shared.state()
    }
}

impl Drop for MicStream {
    fn drop(&mut self) {
        // Both fail only when the thread has already ended.
        let _ = self.events.send(Event::Stop);
        if let Some(control) = self.control.take() {
            let _ = control.join();
        }
    }
}

pub fn start(
    route: MicRoute,
    cable: Option<&VirtualCable>,
    mut factory: ProcessorFactory,
) -> Result<Box<dyn ActiveStream>, PlatformError> {
    if let Some(cable) = cable {
        cable.reject_as_source(&route.input)?;
    }
    if route.input == route.virtual_mic {
        return Err(PlatformError::Unsupported(
            "the virtual mic cannot also be a source".into(),
        ));
    }
    Ends::read(&route)?;
    let (events, inbox) = channel();
    let shared = Arc::new(Shared::new());
    let session = match permission::status() {
        MicPermission::Denied => return Err(PlatformError::PermissionDenied),
        MicPermission::NotDetermined => {
            permission::request()?;
            None
        }
        MicPermission::Granted | MicPermission::Unknown => {
            let session = Session::open(&route, &mut factory, &shared.health, &events)?;
            shared.opened(&session);
            Some(session)
        }
    };
    let control = Control {
        route,
        factory,
        shared: Arc::clone(&shared),
        events: events.clone(),
        inbox,
    };
    let thread = std::thread::Builder::new()
        .name("quietbus-mic".into())
        .spawn(move || control.run(session))
        .map_err(|error| PlatformError::Os(error.to_string()))?;
    Ok(Box::new(MicStream {
        shared,
        events,
        control: Some(thread),
    }))
}

/// Owns the session and rebuilds it. Not an audio thread, so it may block.
struct Control {
    route: MicRoute,
    factory: ProcessorFactory,
    shared: Arc<Shared>,
    events: Sender<Event>,
    inbox: Receiver<Event>,
}

impl Control {
    fn run(mut self, session: Option<Session>) {
        if let Err(error) = self.keep_running(session) {
            self.shared.enter(Phase::Ended(error));
        }
    }

    /// Returns `Ok` when the user stops the stream.
    fn keep_running(&mut self, session: Option<Session>) -> Result<(), PlatformError> {
        let mut session = match session {
            Some(session) => session,
            None if self.wait_for_permission()? => self.open()?,
            None => return Ok(()),
        };
        let mut restarts = RestartLimit::default();
        while !self.stopped(CHECK_INTERVAL) {
            if Ends::read(&self.route)? == session.ends {
                continue;
            }
            restarts.record(Instant::now())?;
            // Stop the old callbacks before the new ones start.
            drop(session);
            self.shared.restarting();
            session = match self.reopen()? {
                Some(session) => session,
                None => return Ok(()),
            };
        }
        Ok(())
    }

    /// Opens again after a change. A device can refuse for a moment while it
    /// switches format. `None` when the stream was stopped meanwhile.
    fn reopen(&mut self) -> Result<Option<Session>, PlatformError> {
        for _ in 1..REOPEN_ATTEMPTS {
            match self.open() {
                Err(PlatformError::Os(_)) => {}
                other => return other.map(Some),
            }
            if self.stopped(REOPEN_INTERVAL) {
                return Ok(None);
            }
        }
        self.open().map(Some)
    }

    fn open(&mut self) -> Result<Session, PlatformError> {
        let session = Session::open(
            &self.route,
            &mut self.factory,
            &self.shared.health,
            &self.events,
        )?;
        self.shared.opened(&session);
        Ok(session)
    }

    /// Waits for the answer to the prompt. False when the stream was stopped.
    fn wait_for_permission(&self) -> Result<bool, PlatformError> {
        loop {
            match permission::status() {
                MicPermission::Denied => return Err(PlatformError::PermissionDenied),
                MicPermission::NotDetermined => {}
                MicPermission::Granted | MicPermission::Unknown => return Ok(true),
            }
            if self.stopped(PERMISSION_INTERVAL) {
                return Ok(false);
            }
        }
    }

    fn stopped(&self, wait: Duration) -> bool {
        stopped(&self.inbox, wait)
    }
}

/// Waits for news. One device change sends several events, so it takes all that
/// are there.
pub fn stopped(inbox: &Receiver<Event>, wait: Duration) -> bool {
    match inbox.recv_timeout(wait) {
        Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => true,
        Ok(Event::DeviceChanged) | Err(RecvTimeoutError::Timeout) => {
            inbox.try_iter().any(|e| matches!(e, Event::Stop))
        }
    }
}

/// Gives up when another app keeps changing the device back.
#[derive(Default)]
pub struct RestartLimit(VecDeque<Instant>);

impl RestartLimit {
    pub fn record(&mut self, now: Instant) -> Result<(), PlatformError> {
        self.0
            .retain(|then| now.duration_since(*then) < RESTART_WINDOW);
        self.0.push_back(now);
        if self.0.len() > MAX_RESTARTS {
            return Err(PlatformError::Os(
                "another app keeps changing the device's format".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quietbus_core::bridge::{clock_bridge, BridgeConfig};
    use quietbus_core::platform::{Device, DeviceId, Direction};

    fn open_phase() -> Phase {
        let (_, reader) = clock_bridge(BridgeConfig {
            input_rate: 48_000.0,
            output_rate: 48_000.0,
            channels: 1,
            target_ms: 1.0,
            max_block: 64,
        })
        .unwrap();
        Phase::Open {
            monitor: reader.monitor(),
            fixed_delay_ms: 3.0,
            input_rate: 48_000.0,
        }
    }

    fn never_built() -> ProcessorFactory {
        Box::new(|_| panic!("no device should have been opened"))
    }

    fn route(input: &str) -> MicRoute {
        MicRoute {
            input: DeviceId(input.into()),
            input_channel: 0,
            virtual_mic: DeviceId("cable".into()),
        }
    }

    #[test]
    fn state_follows_the_devices() {
        let shared = Shared::new();
        assert_eq!(shared.state(), StreamState::Starting);
        shared.enter(open_phase());
        assert_eq!(shared.state(), StreamState::Starting);
        shared.health.input_running.store(true, Ordering::Relaxed);
        shared.health.output_running.store(true, Ordering::Relaxed);
        assert_eq!(shared.state(), StreamState::Running);
        shared.health.silent_frames.store(96_000, Ordering::Relaxed);
        assert_eq!(shared.state(), StreamState::NoSignal);
        shared.enter(Phase::Ended(PlatformError::PermissionDenied));
        let ended = StreamState::Ended(PlatformError::PermissionDenied);
        assert_eq!(shared.state(), ended);
    }

    #[test]
    fn dropouts_never_go_down_across_a_restart() {
        let shared = Shared::new();
        shared.enter(open_phase());
        shared.health.skips.store(2, Ordering::Relaxed);
        assert_eq!(shared.stats().dropouts, 2);
        assert!((shared.stats().latency_ms - 3.0).abs() < 1.0e-6);
        shared.restarting();
        assert_eq!(shared.state(), StreamState::Starting);
        shared.enter(open_phase());
        assert_eq!(shared.stats().dropouts, 3);
    }

    #[test]
    fn gives_up_only_when_restarts_come_quickly() {
        let start = Instant::now();
        let mut slow = RestartLimit::default();
        for n in 0..50 {
            assert!(slow.record(start + RESTART_WINDOW * n).is_ok());
        }
        let mut quick = RestartLimit::default();
        for _ in 0..MAX_RESTARTS {
            assert!(quick.record(start).is_ok());
        }
        assert!(quick.record(start).is_err());
    }

    #[test]
    fn refuses_to_record_the_virtual_mic() {
        let end = |id: &str, direction| Device {
            id: DeviceId(id.into()),
            name: id.into(),
            direction,
            channels: 2,
            is_virtual: true,
            is_default: false,
        };
        let cable = VirtualCable {
            playback: end("cable", Direction::Output),
            recording: end("cable-out", Direction::Input),
        };
        for input in ["cable", "cable-out"] {
            let error = start(route(input), Some(&cable), never_built()).err();
            assert!(matches!(error, Some(PlatformError::Unsupported(_))));
        }
        let error = start(route("cable"), None, never_built()).err();
        assert!(matches!(error, Some(PlatformError::Unsupported(_))));
    }

    #[test]
    fn a_missing_mic_is_reported_before_anything_opens() {
        let error = start(route("quietbus-no-such-device"), None, never_built()).err();
        let missing = DeviceId("quietbus-no-such-device".into());
        assert_eq!(error, Some(PlatformError::DeviceNotFound(missing)));
    }
}
