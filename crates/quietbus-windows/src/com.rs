//! COM setup and helpers for the whole crate.
//!
//! Queries run without touching the calling thread's apartment.
//! A UI thread usually lives in a single-threaded apartment, and Windows only
//! sends session notifications to the multithreaded one. So COM work gets a
//! short-lived thread of its own, and the caller just waits for the answer.

#![allow(unsafe_code)]

use std::thread;

use quietbus_core::platform::PlatformError;
use windows::core::PWSTR;
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT, COINIT_MULTITHREADED,
};

/// Keeps COM running on this thread until dropped. Declare it before any COM
/// object, so that it is dropped last.
pub(crate) struct Com {
    /// COM must be left on the thread that entered it.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Com {
    /// What everything here uses, except where Windows asks for another kind.
    /// Call it only on a thread this crate started.
    pub(crate) fn multithreaded() -> Result<Self, PlatformError> {
        Self::join(COINIT_MULTITHREADED)
    }

    /// Call it only on a thread this crate started.
    pub(crate) fn join(kind: COINIT) -> Result<Self, PlatformError> {
        // SAFETY: no pointers are passed. `Drop` balances a successful call on
        // the same thread, because the guard is not `Send`.
        unsafe { CoInitializeEx(None, kind) }
            .ok()
            .map_err(|error| os_error("starting COM", &error))?;
        Ok(Self {
            _not_send: std::marker::PhantomData,
        })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: balances the successful `CoInitializeEx` in `join`.
        unsafe { CoUninitialize() };
    }
}

/// Runs `work` in the multithreaded apartment and waits for it. Never call it
/// from an audio thread.
pub(crate) fn on_mta<T: Send>(
    work: impl FnOnce() -> Result<T, PlatformError> + Send,
) -> Result<T, PlatformError> {
    thread::scope(|scope| {
        thread::Builder::new()
            .name("quietbus-com".into())
            .spawn_scoped(scope, || {
                let _com = Com::multithreaded()?;
                work()
            })
            .map_err(|error| PlatformError::Os(format!("starting a thread: {error}")))?
            .join()
            .unwrap_or_else(|_| Err(PlatformError::Os("an audio query crashed".into())))
    })
}

/// A COM object that may move between this crate's multithreaded-apartment
/// threads.
pub(crate) struct MtaBound<T>(T);

// SAFETY: every thread in the multithreaded apartment may call an object that
// belongs to it directly. `new` requires that, and only code already in the
// apartment gets the object out again.
unsafe impl<T> Send for MtaBound<T> {}

impl<T: Clone> MtaBound<T> {
    /// # Safety
    /// `object` must belong to the multithreaded apartment, and `get` must only
    /// be called, and the value only dropped, on threads that are in it.
    pub(crate) unsafe fn new(object: T) -> Self {
        Self(object)
    }

    pub(crate) fn get(&self) -> T {
        self.0.clone()
    }
}

/// Copies a string that the callee allocated with the COM allocator, and frees
/// the original.
///
/// # Safety
/// `text` must be null or a null-terminated string from `CoTaskMemAlloc` that
/// nothing else uses or frees.
pub(crate) unsafe fn take_string(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: the caller guarantees a valid, null-terminated string.
    let copy = String::from_utf16_lossy(unsafe { text.as_wide() });
    // SAFETY: the caller hands over the only reference to this allocation.
    unsafe { CoTaskMemFree(Some(text.0.cast())) };
    copy
}

pub(crate) fn os_error(doing: &str, error: &windows::core::Error) -> PlatformError {
    PlatformError::Os(format!("{doing}: {error}"))
}
