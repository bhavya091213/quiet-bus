//! What a stream tells the UI. Audio threads only touch the atomics in [`Meters`].

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quietbus_core::bridge::BridgeMonitor;
use quietbus_core::platform::{PlatformError, StreamState, StreamStats};

/// Written by audio threads without waiting for anyone.
#[derive(Debug, Default)]
pub(crate) struct Meters {
    lost: AtomicU64,
    queued_ms: AtomicU32,
    flowing: AtomicBool,
    no_signal: AtomicBool,
}

impl Meters {
    /// The device lost audio, or its buffer ran empty.
    pub(crate) fn count_loss(&self) {
        self.lost.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_queued_ms(&self, queued: f32) {
        self.queued_ms.store(queued.to_bits(), Ordering::Relaxed);
    }

    /// Nothing arrived for a while.
    pub(crate) fn nothing_arrived(&self) {
        self.no_signal.store(true, Ordering::Relaxed);
    }

    /// Audio arrived; `no_signal` when it has been exact zeros for a while.
    pub(crate) fn audio_arrived(&self, no_signal: bool) {
        self.no_signal.store(no_signal, Ordering::Relaxed);
        self.flowing.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
struct Session {
    bridge: Option<BridgeMonitor>,
    fixed_ms: f32,
    /// Dropouts from bridges that were replaced.
    earlier_dropouts: u64,
    ended: Option<PlatformError>,
}

/// One stream's health, across every rebuild. The lock is only for the UI and
/// the control thread, never for an audio thread.
#[derive(Debug, Default)]
pub(crate) struct Health {
    meters: Arc<Meters>,
    session: Mutex<Session>,
}

impl Health {
    pub(crate) fn meters(&self) -> Arc<Meters> {
        Arc::clone(&self.meters)
    }

    /// New devices are open. An output that mixes has no bridge of its own.
    /// The state is "starting" until audio arrives.
    pub(crate) fn begin(&self, bridge: Option<BridgeMonitor>, fixed_ms: f32) {
        self.pause();
        let mut session = self.lock();
        session.bridge = bridge;
        session.fixed_ms = fixed_ms;
    }

    /// The devices are closed for now. Only call it once the audio threads stopped.
    pub(crate) fn pause(&self) {
        self.meters.flowing.store(false, Ordering::Relaxed);
        self.meters.no_signal.store(false, Ordering::Relaxed);
        let mut session = self.lock();
        if let Some(bridge) = session.bridge.take() {
            session.earlier_dropouts += bridge.dropouts();
        }
    }

    /// The devices closed while audio was wanted, and will open again. If they
    /// had been open, the listener hears a gap, so it counts as a dropout.
    pub(crate) fn interrupted(&self, were_open: bool) {
        self.pause();
        if were_open {
            self.meters.count_loss();
        }
    }

    /// The stream is over for good. The first reason wins.
    pub(crate) fn end(&self, error: PlatformError) {
        self.pause();
        self.lock().ended.get_or_insert(error);
    }

    pub(crate) fn state(&self) -> StreamState {
        if let Some(error) = &self.lock().ended {
            return StreamState::Ended(error.clone());
        }
        // First, because a device may open and then never send anything.
        if self.meters.no_signal.load(Ordering::Relaxed) {
            StreamState::NoSignal
        } else if !self.meters.flowing.load(Ordering::Relaxed) {
            StreamState::Starting
        } else {
            StreamState::Running
        }
    }

    /// One long stall can count more than once, because the microphone, the
    /// bridge and the output each notice their own part of it. The delay is
    /// computed from buffer sizes, so converters and drivers are not in it. It
    /// is zero while no audio flows.
    pub(crate) fn stats(&self) -> StreamStats {
        let session = self.lock();
        let bridge = session.bridge.as_ref();
        let flowing = self.meters.flowing.load(Ordering::Relaxed);
        let queued = f32::from_bits(self.meters.queued_ms.load(Ordering::Relaxed));
        StreamStats {
            dropouts: self.meters.lost.load(Ordering::Relaxed)
                + session.earlier_dropouts
                + bridge.map_or(0, BridgeMonitor::dropouts),
            latency_ms: if flowing {
                session.fixed_ms + bridge.map_or(0.0, BridgeMonitor::delay_ms) + queued
            } else {
                0.0
            },
        }
    }

    fn lock(&self) -> MutexGuard<'_, Session> {
        // Nothing panics while holding it, and the numbers stay usable anyway.
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeReader, BridgeWriter};

    fn bridge() -> (BridgeWriter, BridgeReader) {
        clock_bridge(BridgeConfig {
            input_rate: 48_000.0,
            output_rate: 48_000.0,
            channels: 1,
            target_ms: 2.0,
            input_block: 128,
            max_block: 128,
        })
        .unwrap()
    }

    /// Runs a bridge until it plays, then lets it run dry once.
    fn drop_once(writer: &mut BridgeWriter, reader: &mut BridgeReader) {
        writer.write(&[0.5; 512]);
        reader.read(&mut [0.0; 128]);
        reader.read(&mut [0.0; 1_024]);
        assert_eq!(reader.monitor().dropouts(), 1);
    }

    #[test]
    fn the_state_follows_the_audio() {
        let health = Health::default();
        assert_eq!(health.state(), StreamState::Starting);
        let (_writer, reader) = bridge();
        health.begin(Some(reader.monitor()), 1.0);
        assert_eq!(health.state(), StreamState::Starting);
        health.meters().audio_arrived(false);
        assert_eq!(health.state(), StreamState::Running);
        health.meters().audio_arrived(true);
        assert_eq!(health.state(), StreamState::NoSignal);
        health.meters().audio_arrived(false);
        health.meters().nothing_arrived();
        assert_eq!(health.state(), StreamState::NoSignal);
        health.pause();
        assert_eq!(health.state(), StreamState::Starting);
        health.end(PlatformError::PermissionDenied);
        health.end(PlatformError::Os("later".into()));
        let expected = StreamState::Ended(PlatformError::PermissionDenied);
        assert_eq!(health.state(), expected);
    }

    #[test]
    fn a_device_that_never_sends_anything_has_no_signal() {
        let health = Health::default();
        health.begin(None, 0.0);
        health.meters().nothing_arrived();
        assert_eq!(health.state(), StreamState::NoSignal);
        health.begin(None, 0.0);
        assert_eq!(health.state(), StreamState::Starting);
    }

    #[test]
    fn reopening_counts_one_dropout_if_audio_was_open() {
        let health = Health::default();
        health.begin(None, 0.0);
        health.meters().audio_arrived(false);
        health.interrupted(true);
        assert_eq!(health.stats().dropouts, 1);
        assert_eq!(health.state(), StreamState::Starting);
        // Failing to open again is still the same gap.
        health.interrupted(false);
        assert_eq!(health.stats().dropouts, 1);
    }

    #[test]
    fn dropouts_survive_a_rebuild() {
        let health = Health::default();
        for expected in [1, 2] {
            let (mut writer, mut reader) = bridge();
            health.begin(Some(reader.monitor()), 0.0);
            drop_once(&mut writer, &mut reader);
            assert_eq!(health.stats().dropouts, expected);
        }
        health.meters().count_loss();
        health.end(PlatformError::PermissionDenied);
        assert_eq!(health.stats().dropouts, 3);
    }

    #[test]
    fn delay_is_the_sum_of_its_parts_and_only_while_audio_flows() {
        let health = Health::default();
        let (mut writer, mut reader) = bridge();
        health.begin(Some(reader.monitor()), 4.0);
        writer.write(&[0.5; 512]);
        reader.read(&mut [0.0; 128]);
        health.meters().set_queued_ms(3.0);
        assert_eq!(health.stats().latency_ms, 0.0);
        health.meters().audio_arrived(false);
        let expected = 7.0 + reader.monitor().delay_ms();
        assert_eq!(health.stats().latency_ms, expected);
        assert!(expected > 7.0);
    }
}
