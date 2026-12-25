//! The output app strips are mixed into. It follows the user's default device.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use objc2_core_audio::{
    kAudioDevicePropertyDeviceUID, kAudioDevicePropertyPreferredChannelsForStereo,
    kAudioHardwarePropertyDefaultOutputDevice, AudioObjectID,
};
use quietbus_core::platform::{
    ActiveStream, AppBus, AppSource, DeviceId, Direction, OutputTarget, PlatformError,
    ProcessorFactory, StreamFormat, StreamState, StreamStats, VirtualCable,
};

use crate::app_io::{BusHealth, BusOutput, Slots};
use crate::io::IoProc;
use crate::mic::{stopped, Event};
use crate::recovery::{may_pass, Pulse, RestartLimit, REOPEN_ATTEMPTS, REOPEN_INTERVAL};
use crate::session::{hardware_delay_ms, shrink_buffer, watch_end, End};
use crate::watch::Listener;
use crate::{app_stream, devices, hal};

const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// What app strips need to know about the open output.
#[derive(Clone)]
pub struct Output {
    /// Different each time the output is opened.
    pub generation: u64,
    pub rate: f64,
    pub block: u32,
    /// Delay after a strip hands over its audio, in milliseconds.
    pub delay_ms: f32,
    pub slots: Arc<Slots>,
}

#[derive(Clone)]
pub enum BusPhase {
    Starting,
    Open(Output),
    Ended(PlatformError),
}

/// Shared by the bus, its control thread and its apps. Audio threads only use
/// `health` and never lock.
pub struct BusShared {
    phase: Mutex<BusPhase>,
    health: Arc<BusHealth>,
}

impl BusShared {
    pub fn new(phase: BusPhase) -> Self {
        Self {
            phase: Mutex::new(phase),
            health: Arc::default(),
        }
    }

    /// `Starting` until the output has asked for audio. Until then apps must
    /// not be muted, or nobody would hear them.
    pub fn phase(&self) -> BusPhase {
        match self.lock().clone() {
            BusPhase::Open(_) if self.health.calls.load(Ordering::Relaxed) == 0 => {
                BusPhase::Starting
            }
            phase => phase,
        }
    }

    fn enter(&self, phase: BusPhase) {
        *self.lock() = phase;
    }

    fn lock(&self) -> MutexGuard<'_, BusPhase> {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The device and channels to play on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    end: End,
    pair: [usize; 2],
}

impl Place {
    fn read(target: &OutputTarget, cable: Option<&VirtualCable>) -> Result<Self, PlatformError> {
        let (id, first_channel) = match target {
            OutputTarget::SystemDefault => (default_output()?, None),
            OutputTarget::Device { id, first_channel } => (id.clone(), *first_channel),
        };
        if cable.is_some_and(|c| c.playback.id == id) {
            return Err(PlatformError::Unsupported(
                "apps would play into the virtual mic; choose speakers or headphones".into(),
            ));
        }
        let end = End::read(&id, Direction::Output)?;
        let preferred = hal::scoped(
            kAudioDevicePropertyPreferredChannelsForStereo,
            devices::scope(Direction::Output),
        );
        let preferred = hal::get::<[u32; 2]>(end.object, preferred).ok();
        let pair = stereo_pair(end.channels, first_channel, preferred)?;
        Ok(Self { end, pair })
    }
}

fn default_output() -> Result<DeviceId, PlatformError> {
    let address = hal::global(kAudioHardwarePropertyDefaultOutputDevice);
    let device = hal::get::<AudioObjectID>(hal::SYSTEM, address)?;
    if device == 0 {
        return Err(PlatformError::Os("there is no output device".into()));
    }
    hal::get_string(device, hal::global(kAudioDevicePropertyDeviceUID)).map(DeviceId)
}

/// `preferred` counts from one, as Core Audio does.
fn stereo_pair(
    channels: u16,
    first: Option<u16>,
    preferred: Option<[u32; 2]>,
) -> Result<[usize; 2], PlatformError> {
    let channels = usize::from(channels);
    if let Some(first) = first.map(usize::from) {
        if first + 1 >= channels {
            return Err(PlatformError::Unsupported(format!(
                "outputs {} and {} were chosen, but the device has {channels}",
                first + 1,
                first + 2
            )));
        }
        return Ok([first, first + 1]);
    }
    let valid = |n: &u32| (1..=channels).contains(&(*n as usize));
    Ok(match preferred {
        Some(pair) if pair.iter().all(valid) => pair.map(|n| n as usize - 1),
        _ if channels == 1 => [0, 0],
        _ => [0, 1],
    })
}

/// The running output callback. Dropping it stops the mix.
struct BusSession {
    place: Place,
    slots: Arc<Slots>,
    pulse: Pulse,
    _listeners: Vec<Listener>,
    proc: Option<IoProc<BusOutput>>,
}

impl Drop for BusSession {
    fn drop(&mut self) {
        drop(self.proc.take());
        self.slots.close();
    }
}

struct Control {
    target: OutputTarget,
    cable: Option<VirtualCable>,
    master: ProcessorFactory,
    shared: Arc<BusShared>,
    events: Sender<Event>,
    inbox: Receiver<Event>,
    generation: u64,
}

impl Control {
    fn open(&mut self) -> Result<BusSession, PlatformError> {
        let place = Place::read(&self.target, self.cable.as_ref())?;
        let end = place.end;
        let master = (self.master)(StreamFormat {
            sample_rate: end.rate as f32,
            channels: 2,
        })?;
        let block = shrink_buffer(end)?;
        let delay_ms = (f64::from(block) * 2.0 + master.latency_frames() as f64) * 1_000.0
            / end.rate
            + hardware_delay_ms(end, Direction::Output);
        let mut listeners = watch_end(end.object, Direction::Output, &self.events)?;
        if self.target == OutputTarget::SystemDefault {
            let events = self.events.clone();
            let default = hal::global(kAudioHardwarePropertyDefaultOutputDevice);
            listeners.push(Listener::new(hal::SYSTEM, default, move || {
                // A closed channel means the bus is already stopping.
                let _ = events.send(Event::DeviceChanged);
            })?);
        }
        let slots = Arc::<Slots>::default();
        let output = BusOutput::new(
            Arc::clone(&slots),
            master,
            block as usize,
            place.pair,
            Arc::clone(&self.shared.health),
        );
        self.shared.health.calls.store(0, Ordering::Relaxed);
        let proc = IoProc::start(end.object, Direction::Output, output)?;
        self.generation += 1;
        self.shared.enter(BusPhase::Open(Output {
            generation: self.generation,
            rate: end.rate,
            block,
            delay_ms: delay_ms as f32,
            slots: Arc::clone(&slots),
        }));
        Ok(BusSession {
            place,
            slots,
            pulse: Pulse::new(Instant::now()),
            _listeners: listeners,
            proc: Some(proc),
        })
    }

    fn run(mut self, session: BusSession) {
        let reason = match self.keep_running(session) {
            Ok(()) => PlatformError::Os("the app mix was closed".into()),
            Err(error) => error,
        };
        self.shared.enter(BusPhase::Ended(reason));
    }

    /// Returns `Ok` when the user closes the bus.
    fn keep_running(&mut self, mut session: BusSession) -> Result<(), PlatformError> {
        let mut restarts = RestartLimit::default();
        while !stopped(&self.inbox, CHECK_INTERVAL) {
            let place = Place::read(&self.target, self.cable.as_ref());
            let changed = place.as_ref() != Ok(&session.place);
            let calls = self.shared.health.calls.load(Ordering::Relaxed);
            let stalled = session.pulse.stopped(Instant::now(), calls);
            if !changed && !stalled {
                continue;
            }
            if changed {
                restarts.record(Instant::now())?;
            }
            // Apps leave the mix now, which brings their originals back.
            self.shared.enter(BusPhase::Starting);
            self.shared.health.skips.fetch_add(1, Ordering::Relaxed);
            drop(session);
            let mut attempt = 1;
            session = loop {
                match self.open() {
                    Ok(session) => break session,
                    // The default takes a moment to move off an unplugged device.
                    Err(error) if may_pass(&error) && attempt < REOPEN_ATTEMPTS => {}
                    Err(error) => return Err(error),
                }
                attempt += 1;
                if stopped(&self.inbox, REOPEN_INTERVAL) {
                    return Ok(());
                }
            };
        }
        Ok(())
    }
}

struct MacAppBus {
    shared: Arc<BusShared>,
    cable: Option<VirtualCable>,
    events: Sender<Event>,
    control: Option<JoinHandle<()>>,
}

pub fn open(
    target: OutputTarget,
    cable: Option<VirtualCable>,
    master: ProcessorFactory,
) -> Result<Box<dyn AppBus>, PlatformError> {
    let (events, inbox) = channel();
    let shared = Arc::new(BusShared::new(BusPhase::Starting));
    let mut control = Control {
        target,
        cable: cable.clone(),
        master,
        shared: Arc::clone(&shared),
        events: events.clone(),
        inbox,
        generation: 0,
    };
    let session = control.open()?;
    let thread = std::thread::Builder::new()
        .name("quietbus-app-bus".into())
        .spawn(move || control.run(session))
        .map_err(|error| PlatformError::Os(error.to_string()))?;
    Ok(Box::new(MacAppBus {
        shared,
        cable,
        events,
        control: Some(thread),
    }))
}

impl ActiveStream for MacAppBus {
    fn stats(&self) -> StreamStats {
        StreamStats {
            dropouts: self.shared.health.skips.load(Ordering::Relaxed),
            latency_ms: match self.shared.phase() {
                BusPhase::Open(output) => output.delay_ms,
                BusPhase::Starting | BusPhase::Ended(_) => 0.0,
            },
        }
    }

    fn state(&self) -> StreamState {
        match self.shared.phase() {
            BusPhase::Starting => StreamState::Starting,
            BusPhase::Open(_) => StreamState::Running,
            BusPhase::Ended(error) => StreamState::Ended(error),
        }
    }
}

impl AppBus for MacAppBus {
    fn add_app(
        &mut self,
        source: AppSource,
        processor: ProcessorFactory,
    ) -> Result<Box<dyn ActiveStream>, PlatformError> {
        match source {
            AppSource::App(app) => app_stream::start(app, Arc::clone(&self.shared), processor),
            AppSource::AppThroughCable { cable, .. } | AppSource::Cable(cable) => {
                if let Some(mic) = &self.cable {
                    mic.reject_as_source(&cable)?;
                }
                Err(PlatformError::Unsupported(
                    "macOS captures apps directly, without a cable".into(),
                ))
            }
        }
    }
}

impl Drop for MacAppBus {
    fn drop(&mut self) {
        // Both fail only when the thread has already ended.
        let _ = self.events.send(Event::Stop);
        if let Some(control) = self.control.take() {
            let _ = control.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_wait_until_the_output_asks_for_audio() {
        let shared = BusShared::new(BusPhase::Open(Output {
            generation: 1,
            rate: 48_000.0,
            block: 64,
            delay_ms: 3.0,
            slots: Arc::default(),
        }));
        assert!(matches!(shared.phase(), BusPhase::Starting));
        shared.health.calls.store(1, Ordering::Relaxed);
        assert!(matches!(shared.phase(), BusPhase::Open(_)));
        shared.enter(BusPhase::Starting);
        assert!(matches!(shared.phase(), BusPhase::Starting));
    }

    #[test]
    fn picks_channels_the_device_has() {
        assert_eq!(stereo_pair(8, None, Some([3, 4])), Ok([2, 3]));
        assert_eq!(stereo_pair(2, None, Some([0, 9])), Ok([0, 1]));
        assert_eq!(stereo_pair(1, None, None), Ok([0, 0]));
        assert_eq!(stereo_pair(4, Some(2), Some([1, 2])), Ok([2, 3]));
        assert!(stereo_pair(4, Some(3), None).is_err());
    }
}
