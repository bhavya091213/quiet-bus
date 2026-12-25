//! Runs both ends of the clock bridge at full speed on two threads.
#![allow(clippy::unwrap_used)] // The clippy.toml switch misses test helpers.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeReader, BridgeWriter};

const RATE: f64 = 48_000.0;
const TONE_HZ: f64 = 997.0;
const LEVEL: f64 = 0.5;
const WRITE_BLOCK: usize = 128;
const READ_BLOCK: usize = 96;
const FRAMES: usize = 60 * 48_000;
/// The reader waits until the writer is this many frames ahead, enough to start.
/// The writer pauses `SPREAD` frames beyond that. The lead thus varies by less
/// than the bridge's target, so a sound bridge never runs out.
const LEAD: usize = 1_024;
const SPREAD: usize = 384;

/// How far each side has got. `Relaxed` on purpose: these counters must not
/// order the audio for the bridge, or they would hide a race inside it.
#[derive(Default)]
struct Progress {
    written: AtomicUsize,
    read: AtomicUsize,
    /// Stops the other side from waiting for ever after a failed assertion.
    stopped: AtomicBool,
}

impl Progress {
    fn wait_until(&self, ready: impl Fn(usize, usize) -> bool) -> bool {
        loop {
            let read = self.read.load(Ordering::Relaxed);
            let written = self.written.load(Ordering::Relaxed);
            if ready(written, read) {
                return true;
            }
            if self.stopped.load(Ordering::Relaxed) {
                return false;
            }
            thread::yield_now();
        }
    }
}

struct StopOnDrop<'a>(&'a Progress);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::Relaxed);
    }
}

fn write_tone(mut writer: BridgeWriter, progress: &Progress) {
    let _stop = StopOnDrop(progress);
    let mut block = [0.0_f32; WRITE_BLOCK * 2];
    let mut written = 0;
    while progress.wait_until(|_, read| written < read + LEAD + SPREAD) {
        for (n, frame) in block.chunks_exact_mut(2).enumerate() {
            let phase = 2.0 * PI * TONE_HZ * (written + n) as f64 / RATE;
            let value = (LEVEL * phase.sin()) as f32;
            frame.copy_from_slice(&[value, -0.5 * value]);
        }
        writer.write(&block);
        written += WRITE_BLOCK;
        progress.written.store(written, Ordering::Relaxed);
    }
}

/// Returns the sharpest bend in the waveform and its peak.
fn read_tone(mut reader: BridgeReader, progress: &Progress) -> (f64, f64) {
    let _stop = StopOnDrop(progress);
    let mut block = [0.0_f32; READ_BLOCK * 2];
    let (mut bend, mut peak, mut last) = (0.0_f64, 0.0_f64, [0.0_f64; 2]);
    for read in (0..FRAMES).step_by(READ_BLOCK) {
        assert!(
            progress.wait_until(|written, _| written >= read + LEAD),
            "the writer stopped early"
        );
        reader.read(&mut block);
        for frame in block.chunks_exact(2) {
            let value = f64::from(frame[0]);
            let right = f64::from(frame[1]);
            assert!((right + 0.5 * value).abs() < 1.0e-5, "torn frame at {read}");
            if read > RATE as usize {
                bend = bend.max((value - 2.0 * last[0] + last[1]).abs());
                peak = peak.max(value.abs());
            }
            last = [value, last[0]];
        }
        progress.read.store(read + READ_BLOCK, Ordering::Relaxed);
    }
    (bend, peak)
}

#[test]
fn audio_crosses_threads_whole_and_in_order() {
    let (writer, reader) = clock_bridge(BridgeConfig {
        input_rate: RATE as f32,
        output_rate: RATE as f32,
        channels: 2,
        target_ms: 15.0,
        input_block: WRITE_BLOCK,
        max_block: 512,
    })
    .unwrap();
    let monitor = reader.monitor();
    let progress = Progress::default();
    let (bend, peak) = thread::scope(|scope| {
        scope.spawn(|| write_tone(writer, &progress));
        read_tone(reader, &progress)
    });
    assert_eq!(monitor.dropouts(), 0);
    // A lost, repeated or swapped frame bends the tone far more than this.
    let clean = LEVEL * (2.0 * PI * TONE_HZ / RATE).powi(2);
    assert!(bend < clean * 1.05, "bend {bend} of {clean}");
    assert!((peak - LEVEL).abs() < 0.005, "peak {peak}");
}
