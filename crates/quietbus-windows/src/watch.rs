//! Notices devices and apps that come and go.
//!
//! One background thread owns every registration and sleeps until Windows
//! reports something. Callbacks only send it a message: Windows forbids them to
//! block, to unregister, or to release the last reference to an audio object.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use quietbus_core::platform::PlatformError;
use windows::core::{implement, Interface, Ref, BOOL, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionDisconnectReason, AudioSessionState, EDataFlow, ERole,
    IAudioSessionControl, IAudioSessionControl2, IAudioSessionEvents, IAudioSessionEvents_Impl,
    IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl, IMMDevice,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
    PKEY_AudioEngine_DeviceFormat, DEVICE_STATE,
};

use crate::com::{os_error, Com, MtaBound};
use crate::timing::{watch_each, WatchRetries};
use crate::{devices, sessions};

/// One unplugged device causes a burst of messages. Waiting this long turns it
/// into one refresh.
const SETTLE: Duration = Duration::from_millis(50);

/// How long to wait when the Windows audio service is not running.
const RETRY: Duration = Duration::from_secs(2);

static CHANGES: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Sessions reported since the start that are still alive. Windows documents
/// that listing sessions can miss them.
static ANNOUNCED: Mutex<Vec<MtaBound<IAudioSessionControl2>>> = Mutex::new(Vec::new());

pub(crate) fn changes() -> u64 {
    start();
    CHANGES.load(Ordering::Acquire)
}

/// Starts watching, once. It runs until the program ends.
pub(crate) fn start() {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let thread = thread::Builder::new().name("quietbus-watch".into());
    if thread.spawn(run).is_err() {
        // The next poll tries again.
        RUNNING.store(false, Ordering::Release);
    }
}

/// Sessions Windows announced. Call it in the multithreaded apartment.
pub(crate) fn announced() -> Vec<IAudioSessionControl2> {
    let announced = ANNOUNCED.lock().unwrap_or_else(PoisonError::into_inner);
    announced.iter().map(MtaBound::get).collect()
}

enum Event {
    /// Only the answer to a query changed.
    Changed,
    /// Devices or their sessions went away or came back: register again.
    Rebuild,
    SessionCreated(MtaBound<IAudioSessionControl>),
}

fn bump() {
    CHANGES.fetch_add(1, Ordering::Release);
}

fn run() {
    let Ok(_com) = Com::multithreaded() else {
        RUNNING.store(false, Ordering::Release);
        return;
    };
    let (sender, events) = channel();
    let mut announced = Sessions::default();
    let mut was_watching = false;
    loop {
        let is_watching = follow(&sender, &events, &mut announced).is_ok();
        if !is_watching {
            // Say once that the audio service went away, not on every retry.
            if was_watching {
                bump();
            }
            thread::sleep(RETRY);
        }
        was_watching = is_watching;
    }
}

/// Watches until the registrations are out of date.
fn follow(
    sender: &Sender<Event>,
    events: &Receiver<Event>,
    announced: &mut Sessions,
) -> Result<(), PlatformError> {
    let enumerator = devices::enumerator()?;
    let _devices = DeviceWatch::new(&enumerator, sender)?;
    let mut endpoints = Endpoints {
        watched: Vec::new(),
        unwatched: devices::active(&enumerator, eRender)?,
    };
    endpoints.watch(sender);
    announced.watch(sender);
    publish(announced);

    let mut retries = WatchRetries::default();
    loop {
        // `run` holds a sender, so receiving cannot fail. Only what is not watched
        // yet needs the clock: without it, this uses no CPU.
        let is_all_watched = endpoints.is_all_watched() && announced.unwatched.is_empty();
        let first = match retries.pause(is_all_watched) {
            Some(pause) => events.recv_timeout(pause).ok(),
            None => events.recv().ok(),
        };
        let has_event = first.is_some();
        if has_event {
            retries.event();
        }
        if settle(first, events, announced) {
            return Ok(());
        }
        // Both must run, so no short circuit.
        if has_event | endpoints.watch(sender) | announced.watch(sender) {
            publish(announced);
        }
    }
}

/// Every playback device. Those that refused to be watched are tried again.
struct Endpoints {
    watched: Vec<EndpointWatch>,
    unwatched: Vec<IMMDevice>,
}

impl Endpoints {
    /// Watches what is not watched yet. True when something new is.
    fn watch(&mut self, sender: &Sender<Event>) -> bool {
        let mut is_new = false;
        for endpoint in &mut self.watched {
            is_new |= endpoint.sessions.watch(sender);
        }
        // A device that is gone sends `Rebuild`, which makes a new list.
        let new = watch_each(
            &mut self.unwatched,
            |_| true,
            |device| EndpointWatch::new(device, sender).ok(),
        );
        is_new |= !new.is_empty();
        self.watched.extend(new);
        is_new
    }

    fn is_all_watched(&self) -> bool {
        self.unwatched.is_empty()
            && self
                .watched
                .iter()
                .all(|endpoint| endpoint.sessions.unwatched.is_empty())
    }
}

/// Sessions, watched if possible. Those that refused are tried again.
#[derive(Default)]
struct Sessions {
    watched: Vec<SessionWatch>,
    unwatched: Vec<IAudioSessionControl2>,
}

impl Sessions {
    /// Watches what is not watched yet. True when something new is.
    fn watch(&mut self, sender: &Sender<Event>) -> bool {
        let new = watch_each(&mut self.unwatched, sessions::is_alive, |session| {
            SessionWatch::new(session.clone(), sender).ok()
        });
        let is_new = !new.is_empty();
        self.watched.extend(new);
        is_new
    }
}

/// Takes in `next` and what follows shortly after it. True when the
/// registrations are out of date.
fn settle(mut next: Option<Event>, events: &Receiver<Event>, announced: &mut Sessions) -> bool {
    let mut must_rebuild = false;
    let settled = Instant::now() + SETTLE;
    while let Some(event) = next {
        match event {
            Event::Changed => {}
            Event::Rebuild => must_rebuild = true,
            Event::SessionCreated(session) => {
                // Only an object without this interface is lost here.
                announced.unwatched.extend(session.get().cast());
            }
        }
        let left = settled.saturating_duration_since(Instant::now());
        next = events.recv_timeout(left).ok();
    }
    must_rebuild
}

/// Forgets ended sessions, shares the rest, then tells the UI to look again.
fn publish(announced: &mut Sessions) {
    announced
        .watched
        .retain(|watch| sessions::is_alive(&watch.session));
    let watched = announced.watched.iter().map(|watch| &watch.session);
    let shared = watched
        .chain(&announced.unwatched)
        // SAFETY: the session came from a notification in this apartment, and
        // `announced()` is only called inside it.
        .map(|session| unsafe { MtaBound::new(session.clone()) })
        .collect();
    let old = std::mem::replace(
        &mut *ANNOUNCED.lock().unwrap_or_else(PoisonError::into_inner),
        shared,
    );
    // Released here, after the lock, so no COM call runs while holding it.
    drop(old);
    bump();
}

struct DeviceWatch {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl DeviceWatch {
    fn new(
        enumerator: &IMMDeviceEnumerator,
        sender: &Sender<Event>,
    ) -> Result<Self, PlatformError> {
        let client = DeviceEvents(sender.clone()).into();
        // SAFETY: `client` lives until `Drop` has unregistered it.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }
            .map_err(|error| os_error("watching devices", &error))?;
        Ok(Self {
            enumerator: enumerator.clone(),
            client,
        })
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        // It can only fail when the registration is already gone.
        // SAFETY: undoes the registration in `new`, outside any callback.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

/// One playback device: its new sessions and the ones it already has.
struct EndpointWatch {
    manager: IAudioSessionManager2,
    notification: IAudioSessionNotification,
    sessions: Sessions,
}

impl EndpointWatch {
    fn new(device: &IMMDevice, sender: &Sender<Event>) -> windows::core::Result<Self> {
        let manager = sessions::manager(device)?;
        let notification = NewSessions(sender.clone()).into();
        // SAFETY: `notification` lives until `Drop` has unregistered it.
        unsafe { manager.RegisterSessionNotification(&notification) }?;
        let mut watch = Self {
            manager,
            notification,
            sessions: Sessions::default(),
        };
        // Listing after registering leaves no gap, and turns notifications on.
        watch.sessions.unwatched = sessions::all(&watch.manager)?;
        watch.sessions.watch(sender);
        Ok(watch)
    }
}

impl Drop for EndpointWatch {
    fn drop(&mut self) {
        // It can only fail when the registration is already gone.
        // SAFETY: undoes the registration in `new`, outside any callback.
        let _ = unsafe {
            self.manager
                .UnregisterSessionNotification(&self.notification)
        };
    }
}

struct SessionWatch {
    session: IAudioSessionControl2,
    events: IAudioSessionEvents,
}

impl SessionWatch {
    fn new(session: IAudioSessionControl2, sender: &Sender<Event>) -> windows::core::Result<Self> {
        let events = SessionEvents(sender.clone()).into();
        // SAFETY: `events` lives until `Drop` has unregistered it.
        unsafe { session.RegisterAudioSessionNotification(&events) }?;
        Ok(Self { session, events })
    }
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        // It can only fail when the registration is already gone.
        // SAFETY: undoes the registration in `new`, outside any callback.
        let _ = unsafe {
            self.session
                .UnregisterAudioSessionNotification(&self.events)
        };
    }
}

/// Sending fails only when the watching thread is gone, and then nobody needs
/// the message.
fn send(sender: &Sender<Event>, event: Event) -> windows::core::Result<()> {
    let _ = sender.send(event);
    Ok(())
}

#[implement(IMMNotificationClient)]
struct DeviceEvents(Sender<Event>);

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        send(&self.0, Event::Rebuild)
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        send(&self.0, Event::Rebuild)
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        send(&self.0, Event::Rebuild)
    }

    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        role: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        if role == eConsole {
            send(&self.0, Event::Changed)?;
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, key: &PROPERTYKEY) -> windows::core::Result<()> {
        let is_listed = [
            PKEY_Device_FriendlyName,
            PKEY_Device_DeviceDesc,
            PKEY_DeviceInterface_FriendlyName,
            PKEY_AudioEngine_DeviceFormat,
        ]
        .contains(key);
        if is_listed {
            send(&self.0, Event::Changed)?;
        }
        Ok(())
    }
}

#[implement(IAudioSessionNotification)]
struct NewSessions(Sender<Event>);

impl IAudioSessionNotification_Impl for NewSessions_Impl {
    fn OnSessionCreated(&self, session: Ref<IAudioSessionControl>) -> windows::core::Result<()> {
        let session = session.ok()?.clone();
        // SAFETY: notifications arrive in the multithreaded apartment, and the
        // receiving thread is in it too.
        let session = unsafe { MtaBound::new(session) };
        send(&self.0, Event::SessionCreated(session))
    }
}

#[implement(IAudioSessionEvents)]
struct SessionEvents(Sender<Event>);

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnChannelVolumeChanged(
        &self,
        _: u32,
        _: *const f32,
        _: u32,
        _: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnStateChanged(&self, _: AudioSessionState) -> windows::core::Result<()> {
        send(&self.0, Event::Changed)
    }

    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> windows::core::Result<()> {
        send(&self.0, Event::Rebuild)
    }
}
