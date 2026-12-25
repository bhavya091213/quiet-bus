//! Where the main thread, which owns the plugins, and the mixer meet.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quietbus_core::platform::StreamFormat;
use quietbus_core::processor::BlockProcessor;
use quietbus_plugins::host::PluginError;
use quietbus_plugins::{ChainFeed, LiveChain, PluginChain, PluginRack};

use super::SavedPlugin;
use crate::strip::StripId;

/// The plugin side of every strip. Make one, give it to
/// [`Mixer::with_plugins`](crate::Mixer::with_plugins) and keep a copy on the
/// main thread. The strips appear in it as the mixer finds them.
#[derive(Default)]
pub struct PluginBoard(Mutex<Vec<(StripId, StripPlugins)>>);

impl PluginBoard {
    fn lock(&self) -> MutexGuard<'_, Vec<(StripId, StripPlugins)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every strip that can have plugins.
    #[must_use]
    pub fn strips(&self) -> Vec<StripId> {
        self.lock().iter().map(|(id, _)| id.clone()).collect()
    }

    /// The mailbox of a strip, or `None` for an app that never ran.
    #[must_use]
    pub fn strip(&self, id: &StripId) -> Option<StripPlugins> {
        let strips = self.lock();
        let (_, plugins) = strips.iter().find(|(known, _)| known == id)?;
        Some(plugins.clone())
    }

    pub(crate) fn add(&self, id: StripId, saved: Vec<SavedPlugin>) -> StripPlugins {
        let plugins = StripPlugins::default();
        plugins.lock().saved = saved;
        let mut strips = self.lock();
        strips.retain(|(known, _)| *known != id);
        strips.push((id, plugins.clone()));
        plugins
    }
}

/// What became of a chain given to [`StripPlugins::offer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Offered {
    /// The stream plays it from its next block on.
    Playing,
    /// Its delay is new. It waits for the strip's next stream.
    NeedsRestart,
    /// It was made for another format, or no stream was ever built. It is gone:
    /// prepare again for [`StripPlugins::format`].
    Outdated,
}

#[derive(Default)]
struct Mailbox {
    saved: Vec<SavedPlugin>,
    is_edited: bool,
    /// The way into the newest stream.
    feed: Option<ChainFeed>,
    format: Option<StreamFormat>,
    /// The newest stream was built without a chain from the main thread.
    is_dry: bool,
    /// For the next stream.
    waiting: Option<PluginChain>,
    /// The mixer has not restarted the strip for `waiting` yet.
    must_restart: bool,
    /// Delay of the plugins in the newest stream, in frames.
    delay: usize,
    /// How many streams were built.
    streams: u64,
}

/// One strip's mailbox. Copies share it. It is locked for moments only and
/// never by an audio thread.
#[derive(Clone, Default)]
pub struct StripPlugins(Arc<Mutex<Mailbox>>);

impl StripPlugins {
    fn lock(&self) -> MutexGuard<'_, Mailbox> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The plugins this strip should have.
    #[must_use]
    pub fn saved(&self) -> Vec<SavedPlugin> {
        self.lock().saved.clone()
    }

    /// Replaces the list. The mixer saves it on its next tick or when it is
    /// dropped. This does not change what is heard: see [`StripPlugins::offer`].
    pub fn edit(&self, plugins: Vec<SavedPlugin>) {
        let mut mailbox = self.lock();
        mailbox.saved = plugins;
        mailbox.is_edited = true;
    }

    /// The format of the newest stream, or `None` before the first.
    #[must_use]
    pub fn format(&self) -> Option<StreamFormat> {
        self.lock().format
    }

    /// Whether a stream lives that would play a new chain.
    pub(crate) fn is_running(&self) -> bool {
        self.lock().feed.as_ref().is_some_and(ChainFeed::is_live)
    }

    /// The format to prepare a chain for, when the newest stream had to start
    /// without one.
    #[must_use]
    pub fn wanted(&self) -> Option<StreamFormat> {
        let mailbox = self.lock();
        mailbox.format.filter(|_| mailbox.is_dry)
    }

    /// True while a chain waits for the next stream. The mixer restarts the
    /// strip on its next tick.
    #[must_use]
    pub fn needs_restart(&self) -> bool {
        self.lock().waiting.is_some()
    }

    /// How many streams this strip has had. A new number with a
    /// [`StripPlugins::wanted`] format is a new wish.
    #[must_use]
    pub(crate) fn streams(&self) -> u64 {
        self.lock().streams
    }

    /// Delay of the plugins in the newest stream, in frames.
    pub(crate) fn delay_frames(&self) -> usize {
        self.lock().delay
    }

    /// True once for every chain that needs a new stream. Asking only once
    /// means that a backend which builds its stream late is not restarted again.
    pub(crate) fn take_restart(&self) -> bool {
        std::mem::take(&mut self.lock().must_restart)
    }

    /// Hands over a freshly prepared chain. Call it on the main thread.
    pub fn offer(&self, chain: PluginChain) -> Offered {
        let mut mailbox = self.lock();
        let Some(feed) = &mailbox.feed else {
            return Offered::Outdated;
        };
        if mailbox.format != Some(chain.format()) {
            return Offered::Outdated;
        }
        // The lock is held throughout, so no new stream can slip in between.
        let (waiting, offered) = match feed.offer(chain) {
            Ok(()) => (None, Offered::Playing),
            Err(chain) => (Some(chain), Offered::NeedsRestart),
        };
        mailbox.is_dry = false;
        mailbox.must_restart = waiting.is_some();
        let unused = std::mem::replace(&mut mailbox.waiting, waiting);
        drop(mailbox);
        drop(unused);
        offered
    }

    /// Frees what the audio thread has let go of. Call it with the meters.
    pub fn collect(&self) {
        if let Some(feed) = &self.lock().feed {
            feed.collect();
        }
    }

    /// The new list, once after each edit.
    pub(crate) fn take_edit(&self) -> Option<Vec<SavedPlugin>> {
        let mut mailbox = self.lock();
        std::mem::take(&mut mailbox.is_edited).then(|| mailbox.saved.clone())
    }

    /// The plugins of a new stream: the waiting chain, or what the last stream
    /// left behind. Without either that fits, audio passes through unchanged.
    ///
    /// # Errors
    /// Never in practice: only a plugin can refuse to be prepared.
    pub(crate) fn start(&self, format: StreamFormat) -> Result<LiveChain, PluginError> {
        let empty = PluginRack::new().prepare(format).map_err(|(_, e)| e)?;
        let mut mailbox = self.lock();
        let waiting = mailbox.waiting.take();
        mailbox.must_restart = false;
        mailbox.streams += 1;
        // Preparing the waiting chain took the plugins away from the last one,
        // so that one is of no use any more. What a dry stream leaves is empty.
        let left = match &mailbox.feed {
            Some(feed) if waiting.is_none() && !mailbox.is_dry => feed.reclaim(),
            _ => None,
        };
        let (chain, unfit) = match waiting.or(left) {
            Some(chain) if chain.format() == format => (Some(chain), None),
            unfit => (None, unfit),
        };
        mailbox.is_dry = chain.is_none();
        mailbox.format = Some(format);
        let chain = chain.unwrap_or(empty);
        mailbox.delay = chain.latency_frames();
        let (live, feed) = LiveChain::new(chain);
        let last = mailbox.feed.replace(feed);
        drop(mailbox);
        drop((last, unfit));
        Ok(live)
    }
}
