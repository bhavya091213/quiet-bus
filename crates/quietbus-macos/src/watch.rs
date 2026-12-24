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
    kAudioProcessPropertyIsRunningOutput, AudioObjectAddPropertyListener, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectRemovePropertyListener,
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
/// Listeners that live as long as the program.
static SYSTEM_LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());
static PROCESSES: Mutex<Option<HashMap<AudioObjectID, Listener>>> = Mutex::new(None);

/// Grows when devices, defaults or apps change. Starts watching on first use.
pub fn changes() -> u64 {
    static START: Once = Once::new();
    START.call_once(|| {
        // Before listening, so that only the notification thread calls it later.
        follow_processes();
        let mut listeners = Vec::new();
        for selector in [
            kAudioHardwarePropertyDevices,
            kAudioHardwarePropertyDefaultInputDevice,
            kAudioHardwarePropertyDefaultOutputDevice,
        ] {
            listeners.extend(Listener::new(hal::SYSTEM, hal::global(selector), bump).ok());
        }
        let processes = hal::global(kAudioHardwarePropertyProcessObjectList);
        listeners.extend(
            Listener::new(hal::SYSTEM, processes, || {
                follow_processes();
                bump();
            })
            .ok(),
        );
        *SYSTEM_LISTENERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = listeners;
    });
    CHANGES.load(Ordering::Relaxed)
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
