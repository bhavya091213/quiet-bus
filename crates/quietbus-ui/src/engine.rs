//! Runs the mixer on its own thread, so a slow device or model never freezes
//! the window.
//!
//! The window sends changes and later picks up what they led to. It never waits
//! for the mixer, except briefly when quitting.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use quietbus_core::denoise::{DenoiseSettings, NeuralModel};
use quietbus_mixer::{Mixer, NoiseFactory, Preset, Snapshot, StripId};

use crate::noise::MODELS;

/// How often the mixer looks at devices, apps and failed streams.
const TICK_PERIOD: Duration = Duration::from_secs(1);
/// How often levels are copied out while someone looks at them.
const LEVEL_PERIOD: Duration = Duration::from_millis(50);
/// How long quitting waits for streams to close and settings to be saved.
const QUIT_PATIENCE: Duration = Duration::from_secs(3);

/// Runs on the mixer's thread.
type Change = Box<dyn FnOnce(&mut Mixer) -> Result<(), String> + Send>;

/// Which noise removal this build and computer offer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoiseMenu {
    /// Delay of each entry of [`MODELS`] in frames. `None` cannot be picked.
    pub latencies: [Option<usize>; MODELS.len()],
    /// Which entries of [`Preset::ALL`] work.
    pub presets: [bool; Preset::ALL.len()],
    /// True when a model can run on a GPU or Neural Engine.
    pub has_accelerator: bool,
}

impl NoiseMenu {
    /// Reads the menu from a factory.
    #[must_use]
    pub fn of(noise: &dyn NoiseFactory) -> Self {
        let settings = DenoiseSettings::default();
        Self {
            latencies: MODELS.map(|(model, ..)| noise.latency_frames(model)),
            presets: Preset::ALL.map(|p| p.apply(settings, noise).is_some()),
            has_accelerator: noise.has_accelerator(),
        }
    }

    /// Delay of one model in frames.
    #[must_use]
    pub fn latency_frames(&self, model: NeuralModel) -> Option<usize> {
        let mut entries = MODELS.iter().zip(self.latencies);
        entries.find(|((m, ..), _)| *m == model)?.1
    }

    /// The settings after choosing a preset. `None` when no model for it runs.
    #[must_use]
    pub fn choose(&self, preset: Preset, noise: DenoiseSettings) -> Option<DenoiseSettings> {
        preset.choose(noise, |model| self.latency_frames(model).is_some())
    }
}

/// The mixer as the window last heard of it.
#[derive(Clone, Debug)]
pub struct State {
    /// Everything about streams, devices and settings.
    pub snapshot: Snapshot,
    /// What can be picked for noise removal.
    pub menu: NoiseMenu,
    /// Why the newest request was refused.
    pub refusal: Option<String>,
    /// How many changes it includes.
    applied: u64,
}

#[cfg(test)]
impl State {
    pub(crate) fn new(snapshot: Snapshot, menu: NoiseMenu) -> Self {
        Self {
            snapshot,
            menu,
            refusal: None,
            applied: 0,
        }
    }
}

/// Recent peaks as linear sample values.
#[derive(Clone, Debug, Default)]
pub struct Levels {
    /// The mic strip.
    pub mic: f32,
    /// Every app that runs, by [`AppSnapshot::number`](quietbus_mixer::AppSnapshot).
    pub apps: Vec<(usize, f32)>,
}

/// Where the two threads meet. Locks are held only to copy or swap.
#[derive(Default)]
struct Board {
    state: Mutex<Option<State>>,
    levels: Mutex<Levels>,
    is_watched: AtomicBool,
    /// How many changes are done, also before a state shows them.
    applied: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window's end of the mixer thread. Dropping it stops all audio.
pub struct Engine {
    changes: Option<Sender<Change>>,
    sent: u64,
    /// What `sent` was after the newest change that a state has to include.
    awaited: u64,
    /// How many changes were done when the mixer last made progress, and when.
    progress: (u64, Instant),
    board: Arc<Board>,
    thread: Option<JoinHandle<()>>,
    has_ended: Receiver<()>,
}

impl Engine {
    /// Starts the thread, which then calls `make`. Listing devices can already
    /// be slow, so even that does not happen here.
    ///
    /// # Errors
    /// Fails when the system has no thread to give.
    pub fn start(make: impl FnOnce() -> Mixer + Send + 'static) -> std::io::Result<Self> {
        let (changes, inbox) = mpsc::channel();
        let (ending, has_ended) = mpsc::channel::<()>();
        let board = Arc::new(Board::default());
        let shared = Arc::clone(&board);
        let thread = std::thread::Builder::new()
            .name("quietbus mixer".into())
            .spawn(move || {
                // Dropped last, also after a panic, which tells `drop` below.
                let _ending = ending;
                work(make(), &inbox, &shared);
            })?;
        Ok(Self {
            changes: Some(changes),
            sent: 0,
            awaited: 0,
            progress: (0, Instant::now()),
            board,
            thread: Some(thread),
            has_ended,
        })
    }

    /// Asks for a change. It happens as soon as the mixer is free. An error is
    /// shown as [`State::refusal`] until the next change.
    pub fn change(
        &mut self,
        change: impl FnOnce(&mut Mixer) -> Result<(), String> + Send + 'static,
    ) {
        self.send(Box::new(change));
        self.awaited = self.sent;
    }

    fn send(&mut self, change: Change) {
        // Time spent with nothing to do is not time spent waiting.
        self.waited();
        let sender = self.changes.as_ref();
        if sender.is_some_and(|s| s.send(change).is_ok()) {
            self.sent += 1;
        }
    }

    /// How long the mixer has been stuck on one piece of work while changes
    /// wait. Zero when none do.
    pub fn waited(&mut self) -> Duration {
        let applied = self.board.applied.load(Ordering::Relaxed);
        if applied == self.sent || applied != self.progress.0 {
            self.progress = (applied, Instant::now());
        }
        self.progress.1.elapsed()
    }

    /// The newest state, once. A state from before the last change is dropped,
    /// so a fader being dragged never jumps back.
    pub fn news(&mut self) -> Option<State> {
        let state = lock(&self.board.state).take()?;
        (state.applied >= self.awaited).then_some(state)
    }

    /// The newest levels. They only move while the engine is watched.
    #[must_use]
    pub fn levels(&self) -> Levels {
        lock(&self.board.levels).clone()
    }

    /// Says whether anyone sees the levels. Otherwise the thread wakes once a
    /// second.
    pub fn set_watched(&mut self, watched: bool) {
        let was_watched = self.board.is_watched.swap(watched, Ordering::Relaxed);
        if watched && !was_watched {
            // Wakes the thread, which then also sends the current state. It edits
            // nothing, so an older state is still welcome: at the start that is
            // all there is until every stream has opened.
            self.send(Box::new(|_| Ok(())));
        }
    }

    /// False after the mixer crashed. No audio is processed any more.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Without a sender the thread closes its streams, saves and ends.
        self.changes = None;
        let waited = self.has_ended.recv_timeout(QUIT_PATIENCE);
        if waited == Err(RecvTimeoutError::Timeout) {
            // A driver hangs. The system frees its streams when we exit.
            return;
        }
        if let Some(Err(_)) = self.thread.take().map(JoinHandle::join) {
            eprintln!("quietbus: the mixer had crashed before quitting");
        }
    }
}

fn work(mut mixer: Mixer, inbox: &Receiver<Change>, board: &Board) {
    let menu = NoiseMenu::of(mixer.noise());
    let mut applied = 0;
    let mut refusal = None;
    // The first tick opens streams. The window hears of the mixer before that,
    // so that it can already mute or stop them.
    let mut next_tick = Instant::now();
    let mut is_first = true;
    let publish = |mixer: &Mixer, refusal: &Option<String>, applied| {
        let state = State {
            snapshot: mixer.snapshot(),
            menu: menu.clone(),
            refusal: refusal.clone(),
            applied,
        };
        *lock(&board.state) = Some(state);
    };
    publish(&mixer, &refusal, applied);
    loop {
        let is_watched = board.is_watched.load(Ordering::Relaxed);
        let until_tick = next_tick.saturating_duration_since(Instant::now());
        let wait = if is_watched {
            until_tick.min(LEVEL_PERIOD)
        } else {
            until_tick
        };
        let mut has_news = false;
        match inbox.recv_timeout(wait) {
            Ok(first) => {
                // A dragged fader sends many changes: apply all, then report.
                for change in std::iter::once(first).chain(inbox.try_iter()) {
                    refusal = change(&mut mixer).err();
                    applied += 1;
                    board.applied.store(applied, Ordering::Relaxed);
                }
                has_news = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if Instant::now() >= next_tick {
            mixer.tick();
            next_tick = Instant::now() + TICK_PERIOD;
            has_news |= is_watched || std::mem::take(&mut is_first);
        }
        if has_news {
            publish(&mixer, &refusal, applied);
        }
        if is_watched {
            copy_levels(&mixer, board);
        }
    }
}

fn copy_levels(mixer: &Mixer, board: &Board) {
    let apps = mixer.app_levels().collect();
    let mic = mixer.level(&StripId::Mic);
    *lock(&board.levels) = Levels { mic, apps };
}
