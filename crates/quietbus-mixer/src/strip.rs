//! One strip: what the user set, and the lines to its audio thread.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quietbus_core::platform::{ActiveStream, AppId};
use quietbus_dsp::SharedSettings;

use crate::config::StripConfig;
use crate::line::StripLine;
use crate::noise::{needs_restart, NoiseAmounts, NoiseFactory};
use crate::plugins::StripPlugins;
use crate::runner::Runner;
use crate::snapshot::{Condition, StripSnapshot};

/// Names a strip.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum StripId {
    /// The microphone.
    Mic,
    /// An app.
    App(AppId),
}

/// How noise removal is doing in the newest stream of a strip.
#[derive(Default)]
struct Health {
    problem: Option<String>,
    failed_blocks: Vec<Arc<AtomicU32>>,
}

/// Written when a stream is built, read by the window. Never touched by an
/// audio thread, so a lock is fine.
#[derive(Clone, Default)]
pub(crate) struct NoiseHealth(Arc<Mutex<Health>>);

impl NoiseHealth {
    fn lock(&self) -> MutexGuard<'_, Health> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn report(&self, problem: Option<String>, failed_blocks: Vec<Arc<AtomicU32>>) {
        *self.lock() = Health {
            problem,
            failed_blocks,
        };
    }

    fn read(&self) -> (Option<String>, u32) {
        let health = self.lock();
        let counts = health.failed_blocks.iter();
        let failed = counts.fold(0_u32, |sum, n| {
            sum.saturating_add(n.load(Ordering::Relaxed))
        });
        (health.problem.clone(), failed)
    }
}

pub(crate) struct Strip {
    config: StripConfig,
    pub(crate) shared: Arc<SharedSettings>,
    pub(crate) amounts: Arc<NoiseAmounts>,
    pub(crate) line: StripLine,
    pub(crate) health: NoiseHealth,
    /// `None` when the host has no plugins.
    pub(crate) plugins: Option<StripPlugins>,
    pub(crate) runner: Runner<dyn ActiveStream>,
}

impl Strip {
    pub(crate) fn new(config: StripConfig, plugins: Option<StripPlugins>) -> Self {
        Self {
            config,
            shared: Arc::new(SharedSettings::new(config.heard())),
            amounts: Arc::new(NoiseAmounts::new(&config.noise)),
            line: StripLine::default(),
            health: NoiseHealth::default(),
            plugins,
            runner: Runner::default(),
        }
    }

    pub(crate) fn config(&self) -> &StripConfig {
        &self.config
    }

    /// Takes new settings. Stops the stream and returns true if they need
    /// another one.
    pub(crate) fn change(&mut self, config: StripConfig) -> bool {
        let restart = needs_restart(&self.config.noise, &config.noise);
        self.config = config;
        self.shared.store(config.heard());
        self.amounts.store(&config.noise);
        if restart {
            self.runner.stop();
        }
        restart
    }

    /// The recent peak as a linear sample value. A stopped strip is silent.
    pub(crate) fn peak(&self) -> f32 {
        self.runner.stream().map_or(0.0, |_| self.line.level())
    }

    pub(crate) fn snapshot(
        &self,
        id: &StripId,
        condition: Condition,
        factory: &dyn NoiseFactory,
    ) -> StripSnapshot {
        let stats = self.runner.stream().map(ActiveStream::stats);
        let (noise_problem, noise_failures) = match stats {
            Some(_) => {
                let (problem, failures) = self.health.read();
                let failures = failures.saturating_add(factory.missed_blocks(id));
                (problem.or_else(|| factory.problem(id)), failures)
            }
            None => (None, 0),
        };
        let plugins = self.plugins.as_ref().filter(|_| stats.is_some());
        StripSnapshot {
            plugin_delay_frames: plugins.map_or(0, StripPlugins::delay_frames),
            config: self.config,
            condition,
            level: self.peak(),
            line: self.line.clone(),
            stats,
            noise_delay_frames: factory.latency_frames(self.config.noise.model),
            noise_problem,
            noise_failures,
        }
    }
}
