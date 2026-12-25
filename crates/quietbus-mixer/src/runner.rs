//! One stream that should be running, and what to do when it is not.

use std::time::{Duration, Instant};

use quietbus_core::platform::{ActiveStream, PlatformError, StreamState};

use crate::snapshot::Condition;
use crate::words::explain;

const FIRST_RETRY: Duration = Duration::from_secs(2);
const SLOWEST_RETRY: Duration = Duration::from_secs(60);
/// A stream that ran this long was healthy, so the next failure is a new one.
const HEALTHY: Duration = Duration::from_secs(10);

/// Why a stream is not running.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Failure {
    text: String,
    /// False when only a change to the devices, apps or settings can help.
    passes_with_time: bool,
}

impl Failure {
    /// Something the user has to fix.
    pub(crate) fn lasting(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            passes_with_time: false,
        }
    }

    pub(crate) fn from_platform(error: &PlatformError, refused: &str) -> Self {
        let lasting = matches!(
            error,
            PlatformError::NotImplemented(_) | PlatformError::Unsupported(_)
        );
        Self {
            text: explain(error, refused),
            passes_with_time: !lasting,
        }
    }
}

/// Holds a stream and spaces out attempts to start it again.
pub(crate) struct Runner<S: ActiveStream + ?Sized> {
    stream: Option<Box<S>>,
    opened_at: Option<Instant>,
    problem: Option<String>,
    failures: u32,
    retry_at: Option<Instant>,
}

impl<S: ActiveStream + ?Sized> Default for Runner<S> {
    fn default() -> Self {
        Self {
            stream: None,
            opened_at: None,
            problem: None,
            failures: 0,
            retry_at: None,
        }
    }
}

impl<S: ActiveStream + ?Sized> Runner<S> {
    pub(crate) fn stream(&self) -> Option<&S> {
        self.stream.as_deref()
    }

    pub(crate) fn stream_mut(&mut self) -> Option<&mut S> {
        self.stream.as_deref_mut()
    }

    pub(crate) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// True when it is time to open the stream.
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.stream.is_none()
            && (self.problem.is_none() || self.retry_at.is_some_and(|at| at <= now))
    }

    pub(crate) fn opened(&mut self, stream: Box<S>, now: Instant) {
        self.stream = Some(stream);
        self.opened_at = Some(now);
        self.problem = None;
        self.retry_at = None;
    }

    pub(crate) fn failed(&mut self, failure: Failure, now: Instant) {
        self.stream = None;
        let wait = FIRST_RETRY * 2_u32.pow(self.failures.min(5));
        self.failures = self.failures.saturating_add(1);
        self.retry_at = failure
            .passes_with_time
            .then(|| now + wait.min(SLOWEST_RETRY));
        self.problem = Some(failure.text);
    }

    /// Something changed that may have fixed the problem: try again now.
    pub(crate) fn retry_now(&mut self, now: Instant) {
        if self.problem.is_some() {
            self.retry_at = Some(now);
        }
    }

    /// Drops the stream and forgets the past, as after a choice by the user.
    pub(crate) fn stop(&mut self) {
        *self = Self::default();
    }

    /// Drops the stream so that it is opened again at once. Earlier failures
    /// still count, and a strip that waits after one keeps waiting.
    pub(crate) fn restart(&mut self) {
        self.stream = None;
        self.opened_at = None;
    }

    /// Drops a stream that ended and keeps the reason. True when one did.
    pub(crate) fn collect(&mut self, refused: &str, now: Instant) -> bool {
        match self.stream().map(ActiveStream::state) {
            Some(StreamState::Ended(error)) => {
                self.failed(Failure::from_platform(&error, refused), now);
                return true;
            }
            Some(StreamState::Running) => {
                let healthy = |at: Instant| now.saturating_duration_since(at) >= HEALTHY;
                if self.opened_at.is_some_and(healthy) {
                    self.failures = 0;
                }
            }
            _ => {}
        }
        false
    }

    /// `refused` and `silent` are what to say without permission or sound.
    pub(crate) fn condition(&self, wanted: bool, refused: &str, silent: &str) -> Condition {
        if !wanted {
            return Condition::Off;
        }
        if let Some(problem) = &self.problem {
            return Condition::Problem(problem.clone());
        }
        match self.stream().map(ActiveStream::state) {
            None | Some(StreamState::Starting) => Condition::Starting,
            Some(StreamState::Running) => Condition::Running,
            Some(StreamState::NoSignal) => Condition::Problem(silent.into()),
            Some(StreamState::Ended(error)) => Condition::Problem(explain(&error, refused)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quietbus_core::platform::StreamStats;

    struct Fine;

    impl ActiveStream for Fine {
        fn state(&self) -> StreamState {
            StreamState::Running
        }
        fn stats(&self) -> StreamStats {
            StreamStats::default()
        }
    }

    #[test]
    fn a_restart_opens_at_once_but_does_not_forgive() {
        let start = Instant::now();
        let failure = || Failure {
            text: "no".into(),
            passes_with_time: true,
        };
        let mut runner = Runner::<Fine>::default();
        runner.failed(failure(), start);
        runner.restart();
        assert!(!runner.is_due(start), "it still waits after a failure");
        runner.opened(Box::new(Fine), start);
        runner.restart();
        assert!(runner.stream().is_none() && runner.is_due(start));
        runner.failed(failure(), start);
        assert!(!runner.is_due(start + FIRST_RETRY));
        assert!(runner.is_due(start + FIRST_RETRY * 2));
    }
}
