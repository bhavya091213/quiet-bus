//! Combines the health of an app's captures into one strip. No OS calls, so it is
//! tested anywhere.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quietbus_core::platform::{PlatformError, StreamState, StreamStats};

use crate::health::Health;

/// Looks in a row that must find a playing app silent before it is reported. An
/// app may start its stream a moment before its sound.
const SILENT_LOOKS: u32 = 8;

#[derive(Default)]
struct View {
    feeds: Vec<Arc<Health>>,
    earlier_dropouts: u64,
    silent_looks: u32,
    ended: Option<PlatformError>,
}

/// Shared by the strip's control thread and the UI, never an audio thread.
pub(crate) struct StripHealth {
    view: Mutex<View>,
    output: Arc<Health>,
}

impl StripHealth {
    /// `output` belongs to the bus the strip plays on.
    pub(crate) fn new(output: Arc<Health>) -> Self {
        let view = Mutex::default();
        Self { view, output }
    }

    pub(crate) fn add(&self, feed: Arc<Health>) {
        self.lock().feeds.push(feed);
    }

    /// Forgets a capture but keeps its dropouts. Call it after the capture stopped.
    pub(crate) fn remove(&self, feed: &Arc<Health>) {
        let mut view = self.lock();
        view.earlier_dropouts += feed.stats().dropouts;
        view.feeds.retain(|kept| !Arc::ptr_eq(kept, feed));
    }

    /// True when captures are open and none of them hears anything.
    pub(crate) fn is_silent(&self) -> bool {
        let view = self.lock();
        !view.feeds.is_empty()
            && view
                .feeds
                .iter()
                .all(|feed| feed.state() != StreamState::Running)
    }

    /// Call it at every look, with whether a silent app says it is playing.
    pub(crate) fn look(&self, plays_silence: bool) {
        let mut view = self.lock();
        view.silent_looks = if plays_silence {
            view.silent_looks.saturating_add(1)
        } else {
            0
        };
    }

    /// The first reason wins.
    pub(crate) fn end(&self, error: PlatformError) {
        self.lock().ended.get_or_insert(error);
    }

    /// A quiet app is `Running`: silence is normal until the app says it plays.
    pub(crate) fn state(&self) -> StreamState {
        let view = self.lock();
        match &view.ended {
            Some(error) => StreamState::Ended(error.clone()),
            None if view.feeds.is_empty() => StreamState::Starting,
            None if view.silent_looks >= SILENT_LOOKS => StreamState::NoSignal,
            None => StreamState::Running,
        }
    }

    pub(crate) fn stats(&self) -> StreamStats {
        let view = self.lock();
        let mut total = StreamStats {
            dropouts: view.earlier_dropouts,
            latency_ms: 0.0,
        };
        for feed in view.feeds.iter().map(|feed| feed.stats()) {
            total.dropouts += feed.dropouts;
            total.latency_ms = total.latency_ms.max(feed.latency_ms);
        }
        if total.latency_ms > 0.0 {
            total.latency_ms += self.output.stats().latency_ms;
        }
        total
    }

    fn lock(&self) -> MutexGuard<'_, View> {
        self.view.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip() -> StripHealth {
        StripHealth::new(Arc::default())
    }

    #[test]
    fn a_playing_app_that_stays_silent_has_no_signal() {
        let strip = strip();
        assert_eq!(strip.state(), StreamState::Starting);
        assert!(!strip.is_silent());
        strip.add(Arc::default());
        assert!(strip.is_silent());
        assert_eq!(strip.state(), StreamState::Running);
        for _ in 0..SILENT_LOOKS {
            strip.look(true);
        }
        assert_eq!(strip.state(), StreamState::NoSignal);
        strip.look(false);
        assert_eq!(strip.state(), StreamState::Running);
    }

    #[test]
    fn one_capture_with_sound_is_enough() {
        let strip = strip();
        let heard = Arc::new(Health::default());
        strip.add(Arc::default());
        strip.add(Arc::clone(&heard));
        heard.meters().audio_arrived(false);
        assert!(!strip.is_silent());
        heard.meters().audio_arrived(true);
        assert!(strip.is_silent());
    }

    #[test]
    fn dropouts_outlive_a_capture() {
        let strip = strip();
        let feed = Arc::new(Health::default());
        strip.add(Arc::clone(&feed));
        feed.meters().count_loss();
        assert_eq!(strip.stats().dropouts, 1);
        strip.remove(&feed);
        assert_eq!(strip.stats().dropouts, 1);
        assert_eq!(strip.state(), StreamState::Starting);
        strip.end(PlatformError::PermissionDenied);
        strip.end(PlatformError::Os("later".into()));
        let expected = StreamState::Ended(PlatformError::PermissionDenied);
        assert_eq!(strip.state(), expected);
    }
}
