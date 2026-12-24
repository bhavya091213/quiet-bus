//! What every thread here needs: COM, events and audio priority.
#![allow(unsafe_code)]

use std::marker::PhantomData;

use std::thread::ScopedJoinHandle;

use quietbus_core::platform::PlatformError;
use windows::core::{w, Error};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, GetCurrentThread,
    SetEvent, SetThreadPriority, WaitForMultipleObjects, WaitForSingleObject,
    THREAD_PRIORITY_TIME_CRITICAL,
};

use crate::denormals::flush_to_zero;
use crate::wasapi::os_error;

/// Windows does not promise a wake when a device disappears, so audio threads
/// look for themselves this often.
pub(crate) const DEVICE_CHECK_MS: u32 = 200;

/// Keeps COM running on this thread.
pub(crate) struct Com(PhantomData<*const ()>);

impl Com {
    pub(crate) fn join(kind: COINIT) -> Result<Self, PlatformError> {
        // SAFETY: called on a thread this crate started, and matched by the
        // CoUninitialize in Drop, which runs on the same thread (not Send).
        unsafe { CoInitializeEx(None, kind) }
            .ok()
            .map_err(|e| os_error("starting COM", &e))?;
        Ok(Self(PhantomData))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: `join` succeeded on this thread exactly once for this value.
        unsafe { CoUninitialize() };
    }
}

/// A Windows event. Closed when dropped.
#[derive(Debug)]
pub(crate) struct Event(HANDLE);

// SAFETY: a kernel event handle may be used from any thread, and Windows
// synchronises SetEvent and the wait functions itself.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Event {
    /// Resets itself after each wake. For buffer notifications.
    pub(crate) fn pulse() -> Result<Self, PlatformError> {
        Self::create(false)
    }

    /// Stays set, so every waiter sees it. For stopping.
    pub(crate) fn latch() -> Result<Self, PlatformError> {
        Self::create(true)
    }

    fn create(manual_reset: bool) -> Result<Self, PlatformError> {
        // SAFETY: no security attributes and no name are passed. The returned
        // handle is owned by the new value.
        unsafe { CreateEventW(None, manual_reset, false, None) }
            .map(Self)
            .map_err(|e| os_error("creating an event", &e))
    }

    /// Only for handing to Windows while this value lives.
    pub(crate) fn handle(&self) -> HANDLE {
        self.0
    }

    pub(crate) fn set(&self) {
        // SAFETY: the handle is open for as long as `self` lives. It can only
        // fail for an invalid handle, which `create` rules out.
        let _ = unsafe { SetEvent(self.0) };
    }

    /// Waits up to `milliseconds` and says whether the event was set.
    pub(crate) fn wait(&self, milliseconds: u32) -> bool {
        // SAFETY: the handle is open for as long as `self` lives.
        unsafe { WaitForSingleObject(self.0, milliseconds) == WAIT_OBJECT_0 }
    }

    /// Waits until either is set. True when `self` is.
    pub(crate) fn wait_or(&self, other: &Self) -> bool {
        self.wait_or_for(other, u32::MAX) == Some(true)
    }

    /// Like `wait_or`, but gives up after `milliseconds` with `None`.
    pub(crate) fn wait_or_for(&self, other: &Self, milliseconds: u32) -> Option<bool> {
        // SAFETY: both handles are open for as long as the borrows live.
        let woken = unsafe { WaitForMultipleObjects(&[self.0, other.0], false, milliseconds) };
        (woken != WAIT_TIMEOUT).then_some(woken == WAIT_OBJECT_0)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: this value owns the handle and nothing uses it afterwards.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Sets its event when dropped, so a thread that fails or panics still stops
/// the other threads.
pub(crate) struct SetOnDrop<'a>(pub(crate) &'a Event);

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.0.set();
    }
}

/// Gives this thread audio priority and flush-to-zero until dropped.
pub(crate) struct AudioPriority {
    task: Option<HANDLE>,
}

impl AudioPriority {
    pub(crate) fn raise() -> Self {
        flush_to_zero();
        let mut index = 0;
        // SAFETY: the name is a static wide string and `index` is a valid u32
        // that starts at zero, as the function requires.
        let task = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &raw mut index) }.ok();
        if task.is_none() {
            // The scheduler service can be turned off. This is the next best
            // thing, and if it fails too the stream still works.
            // SAFETY: the pseudo handle always means the calling thread.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
        }
        Self { task }
    }
}

impl Drop for AudioPriority {
    fn drop(&mut self) {
        if let Some(task) = self.task {
            // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on this
            // thread (HANDLE is not Send) and is reverted once.
            let _ = unsafe { AvRevertMmThreadCharacteristics(task) };
        }
    }
}

/// Why an audio thread woke up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wake {
    Stop,
    /// The device has work.
    Audio,
    /// Nothing happened for a while. Time to check that the device still exists.
    Check,
}

/// Waits for the device or for `stop`.
pub(crate) fn next_wake(stop: &Event, wake: &Event) -> Result<Wake, Error> {
    // SAFETY: both handles are open for as long as the borrows live.
    let woken = unsafe { WaitForMultipleObjects(&[stop.0, wake.0], false, DEVICE_CHECK_MS) };
    if woken == WAIT_OBJECT_0 {
        Ok(Wake::Stop)
    } else if woken.0 == WAIT_OBJECT_0.0 + 1 {
        Ok(Wake::Audio)
    } else if woken == WAIT_TIMEOUT {
        Ok(Wake::Check)
    } else {
        Err(Error::from_thread())
    }
}

pub(crate) type Outcome = Result<(), PlatformError>;

/// Prepares a thread for audio, and stops the other one when this one is done.
pub(crate) fn audio_thread(stop: &Event, work: impl FnOnce() -> Outcome) -> Outcome {
    let _stop = SetOnDrop(stop);
    let _com = Com::join(COINIT_MULTITHREADED)?;
    let _priority = AudioPriority::raise();
    work()
}

pub(crate) fn finish(thread: ScopedJoinHandle<'_, Outcome>) -> Outcome {
    thread
        .join()
        .unwrap_or_else(|_| Err(stopped_unexpectedly()))
}

pub(crate) fn thread_error(error: &std::io::Error) -> PlatformError {
    PlatformError::Os(format!("starting an audio thread: {error}"))
}

pub(crate) fn stopped_unexpectedly() -> PlatformError {
    PlatformError::Os("the audio thread stopped unexpectedly".into())
}
