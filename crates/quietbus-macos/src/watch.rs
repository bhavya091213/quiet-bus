//! Tells the rest of the backend when Core Audio objects change.
#![allow(unsafe_code)] // Core Audio is a C interface.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};

use objc2_core_audio::{
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioHardwarePropertyProcessObjectList,
    kAudioHardwarePropertyServiceRestarted, kAudioProcessPropertyIsRunningOutput,
    AudioObjectAddPropertyListener, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectRemovePropertyListener,
};
use quietbus_core::platform::PlatformError;

use crate::hal;

type Callback = Arc<dyn Fn() + Send + Sync>;

/// Core Audio may still be calling a listener while it is removed, so it gets
/// a number to look up here instead of a pointer that could dangle.
static CALLBACKS: Mutex<Option<HashMap<usize, Callback>>> = Mutex::new(None);
static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(1);

fn callbacks() -> MutexGuard<'static, Option<HashMap<usize, Callback>>> {
    CALLBACKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs on a Core Audio notification thread, never on an audio thread. Do not
/// use it for `kAudioDeviceProcessorOverload`, which arrives on an audio thread.
unsafe extern "C-unwind" fn notify(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    token: *mut c_void,
) -> i32 {
    let callback = callbacks()
        .as_ref()
        .and_then(|map| map.get(&(token as usize)).cloned());
    if let Some(callback) = callback {
        callback();
    }
    0
}

/// Calls a function whenever one property changes, until dropped.
pub struct Listener {
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    token: usize,
}

impl Listener {
    pub fn new(
        object: AudioObjectID,
        address: AudioObjectPropertyAddress,
        callback: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, PlatformError> {
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        callbacks()
            .get_or_insert_with(HashMap::new)
            .insert(token, Arc::new(callback));
        let listener = Self {
            object,
            address,
            token,
        };
        // SAFETY: `notify` never dereferences the token.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                object,
                NonNull::from(&address),
                Some(notify),
                token as *mut c_void,
            )
        };
        hal::check(status, "watching for changes")?;
        Ok(listener)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the same arguments as when it was added. Failure only means
        // the object is already gone.
        unsafe {
            AudioObjectRemovePropertyListener(
                self.object,
                NonNull::from(&self.address),
                Some(notify),
                self.token as *mut c_void,
            );
        }
        // Taken out first: dropping the callback must not happen under the lock.
        let removed = callbacks().as_mut().and_then(|map| map.remove(&self.token));
        drop(removed);
    }
}

static CHANGES: AtomicU64 = AtomicU64::new(0);
static RESTARTS: AtomicU64 = AtomicU64::new(0);
/// Listeners that live as long as the audio service.
static SYSTEM_LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());
static PROCESSES: Mutex<Option<HashMap<AudioObjectID, Listener>>> = Mutex::new(None);

/// Grows when devices, defaults or apps change. Starts watching on first use.
pub fn changes() -> u64 {
    start();
    CHANGES.load(Ordering::Relaxed)
}

/// Grows when the audio service was restarted. It then forgets every listener
/// and callback, so streams must open their devices again.
pub fn restarts() -> u64 {
    start();
    RESTARTS.load(Ordering::Relaxed)
}

fn start() {
    static START: Once = Once::new();
    START.call_once(|| {
        // Before listening, so that only the notification thread calls it later.
        follow_processes();
        listen();
    });
}

/// Replaces the listeners for the whole system.
fn listen() {
    let wanted: [(_, fn()); 5] = [
        (kAudioHardwarePropertyDevices, bump),
        (kAudioHardwarePropertyDefaultInputDevice, bump),
        (kAudioHardwarePropertyDefaultOutputDevice, bump),
        (kAudioHardwarePropertyProcessObjectList, processes_changed),
        (kAudioHardwarePropertyServiceRestarted, service_restarted),
    ];
    let listeners = wanted
        .into_iter()
        .filter_map(|(selector, callback)| {
            Listener::new(hal::SYSTEM, hal::global(selector), callback).ok()
        })
        .collect();
    let mut current = SYSTEM_LISTENERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let old = std::mem::replace(&mut *current, listeners);
    // Removing listeners calls Core Audio, so not under the lock.
    drop(current);
    drop(old);
}

fn processes_changed() {
    follow_processes();
    bump();
}

/// Process ids may be used again, so all listeners are replaced, not only
/// those of processes that are gone.
fn service_restarted() {
    let old = PROCESSES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    drop(old);
    follow_processes();
    listen();
    RESTARTS.fetch_add(1, Ordering::Relaxed);
    bump();
}

fn bump() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// Watches each process, to notice when it starts or stops playing.
fn follow_processes() {
    let list = hal::global(kAudioHardwarePropertyProcessObjectList);
    let Ok(current) = hal::get_ids(hal::SYSTEM, list) else {
        return;
    };
    let current: HashSet<_> = current.into_iter().collect();
    let mut guard = PROCESSES.lock().unwrap_or_else(PoisonError::into_inner);
    let watched = guard.get_or_insert_with(HashMap::new);
    watched.retain(|id, _| current.contains(id));
    for id in current {
        if !watched.contains_key(&id) {
            let playing = hal::global(kAudioProcessPropertyIsRunningOutput);
            // A process may exit at any moment, so failure is normal.
            watched.extend(Listener::new(id, playing, bump).ok().map(|l| (id, l)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{devices, session::End};

    fn tokens() -> Vec<usize> {
        let listeners = SYSTEM_LISTENERS.lock().unwrap();
        listeners.iter().map(|listener| listener.token).collect()
    }

    /// Only the notification is simulated; the audio service keeps running.
    #[test]
    fn a_restarted_service_is_watched_again_and_reopens_streams() {
        let (restarts_before, changes_before) = (restarts(), changes());
        let old = tokens();
        assert_eq!(old.len(), 5);
        let device = devices::list().unwrap().into_iter().next();
        let read = || device.as_ref().map(|d| End::read(&d.id, d.direction));
        let end = read();
        assert_eq!(end, read());

        service_restarted();

        assert_eq!(restarts(), restarts_before + 1);
        assert!(changes() > changes_before);
        let new = tokens();
        assert_eq!(new.len(), 5);
        assert!(new.iter().all(|token| !old.contains(token)));
        assert!(PROCESSES.lock().unwrap().is_some());
        assert!(end.is_none() || end != read());
    }
}
