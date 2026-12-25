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
use crate::{devices, sessions};

/// One unplugged device causes a burst of messages. Waiting this long turns it
/// into one refresh.
const SETTLE: Duration = Duration::from_millis(50);

/// How long to wait when the Windows audio service is not running, or when a
/// device could not be watched.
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
    let mut announced = Vec::new();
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
    announced: &mut Vec<SessionWatch>,
) -> Result<(), PlatformError> {
    let enumerator = devices::enumerator()?;
    let _devices = DeviceWatch::new(&enumerator, sender)?;
    let mut unwatched = devices::active(&enumerator, eRender)?;
    let mut endpoints = watch_endpoints(&mut unwatched, sender);
    publish(announced);

    loop {
        // `run` holds a sender, so receiving cannot fail. Only a device that is
        // not watched yet needs the clock: without one, this uses no CPU.
        let first = if unwatched.is_empty() {
            events.recv().ok()
        } else {
            events.recv_timeout(RETRY).ok()
        };
        let mut is_news = first.is_some();
        if settle(first, events, sender, announced) {
            return Ok(());
        }
        if !unwatched.is_empty() {
            let watched = watch_endpoints(&mut unwatched, sender);
            is_news |= !watched.is_empty();
            endpoints.extend(watched);
        }
        if is_news {
            publish(announced);
        }
    }
}

/// Watches what it can and leaves the other devices in the list, to try again.
fn watch_endpoints(unwatched: &mut Vec<IMMDevice>, sender: &Sender<Event>) -> Vec<EndpointWatch> {
    let mut watched = Vec::new();
    unwatched.retain(|device| {
        let watch = EndpointWatch::new(device, sender).ok();
        let failed = watch.is_none();
        watched.extend(watch);
        failed
    });
    watched
}

/// Takes in `next` and what follows shortly after it. True when the
/// registrations are out of date.
fn settle(
    mut next: Option<Event>,
    events: &Receiver<Event>,
    sender: &Sender<Event>,
    announced: &mut Vec<SessionWatch>,
) -> bool {
    let mut must_rebuild = false;
    let settled = Instant::now() + SETTLE;
    while let Some(event) = next {
        match event {
            Event::Changed => {}
            Event::Rebuild => must_rebuild = true,
            Event::SessionCreated(session) => {
                let watch = session
                    .get()
                    .cast()
                    .and_then(|s| SessionWatch::new(s, sender));
                announced.extend(watch.ok());
            }
        }
        let left = settled.saturating_duration_since(Instant::now());
        next = events.recv_timeout(left).ok();
    }
    must_rebuild
}

/// Forgets ended sessions, shares the rest, then tells the UI to look again.
fn publish(announced: &mut Vec<SessionWatch>) {
    announced.retain(|watch| sessions::is_alive(&watch.session));
    let shared = announced
        .iter()
        // SAFETY: the session came from a notification in this apartment, and
        // `announced()` is only called inside it.
        .map(|watch| unsafe { MtaBound::new(watch.session.clone()) })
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
    _sessions: Vec<SessionWatch>,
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
            _sessions: Vec::new(),
        };
        // Listing after registering leaves no gap, and turns notifications on.
        watch._sessions = sessions::all(&watch.manager)?
            .into_iter()
            .filter_map(|session| SessionWatch::new(session, sender).ok())
            .collect();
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
