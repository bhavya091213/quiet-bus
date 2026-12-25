//! What the parts of one strip tell each other and the window.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use quietbus_neural::WorkerHealth;

const WORKER_ENDED: &str = "The noise model stopped because of a fault. \
                            Turn the mic or the app mix off and on to load it again.";

const LARGE_BLOCKS: &str = "This sound device works in steps too long for the voice model. \
                            Try another device or turn the model off.";

/// Shared by the removers of all channels of a strip. The audio thread only
/// touches the atomics.
#[derive(Debug, Default)]
pub(crate) struct Status {
    /// Models still loading. A failed one is no longer loading.
    loading: AtomicUsize,
    /// Channels whose model cannot be heard yet. They start together, because
    /// one clean and one noisy side would sound broken.
    waiting: AtomicUsize,
    has_large_blocks: AtomicBool,
    /// Blocks played without a model that should have been heard.
    missed: AtomicU32,
    /// Tells a model that ended from one that is only late.
    workers: Mutex<Vec<WorkerHealth>>,
    room: Mutex<Option<String>>,
    model: Mutex<Option<String>>,
}

impl Status {
    /// Called for every channel, before any audio runs.
    pub(crate) fn expect_model(&self) {
        self.loading.fetch_add(1, Ordering::Relaxed);
        self.waiting.fetch_add(1, Ordering::Relaxed);
    }

    /// The end of loading, good or bad.
    pub(crate) fn loaded(&self, problem: Option<String>) {
        if problem.is_some() {
            *lock(&self.model) = problem;
        }
        self.loading.fetch_sub(1, Ordering::Release);
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire) > 0
    }

    /// A channel's model gives sound now. Real-time safe.
    pub(crate) fn settled(&self) {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
    }

    /// Real-time safe.
    pub(crate) fn is_everyone_ready(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) == 0
    }

    /// Real-time safe.
    pub(crate) fn missed(&self) {
        self.missed.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn missed_blocks(&self) -> u32 {
        self.missed.load(Ordering::Relaxed)
    }

    /// Called by the loader, before the audio thread has the model.
    pub(crate) fn watch(&self, worker: WorkerHealth) {
        lock(&self.workers).push(worker);
    }

    /// Blocks are longer than the model was started for. Real-time safe.
    pub(crate) fn saw_large_block(&self) {
        self.has_large_blocks.store(true, Ordering::Relaxed);
    }

    pub(crate) fn set_room_problem(&self, problem: Option<String>) {
        *lock(&self.room) = problem;
    }

    pub(crate) fn problem(&self) -> Option<String> {
        let model = lock(&self.model).clone();
        let has_ended = lock(&self.workers).iter().any(|w| !w.is_running());
        let is_late = self.has_large_blocks.load(Ordering::Relaxed);
        model
            .or_else(|| has_ended.then(|| WORKER_ENDED.into()))
            .or_else(|| is_late.then(|| LARGE_BLOCKS.into()))
            .or_else(|| lock(&self.room).clone())
    }
}

/// Nothing here can be left half changed, so a panic elsewhere does no harm.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Turns an error into a sentence for the window.
pub(crate) fn sentence(error: &impl std::fmt::Display) -> String {
    let text = error.to_string();
    let mut letters = text.chars();
    letters.next().map_or(String::new(), |first| {
        let first = first.to_uppercase();
        format!("{first}{}.", letters.as_str().trim_end_matches('.'))
    })
}
