//! Steps the worker by hand, so no result depends on timing.

mod chain;
mod rig;
mod start;
mod trouble;

use std::time::Instant;

use super::*;
use crate::status::ActiveCompute;
use rig::{Fake, Rig, DELAY};

#[test]
fn every_block_size_gives_the_same_delay() {
    for delay in [0, 100, DELAY, 700] {
        for size in [1, 64, 128, 441, 480, 481] {
            let mut rig = Rig::with(delay, &[], &[]);
            assert_eq!(rig.audio.latency_frames(), 2 * HOP + delay);
            while rig.sent < 20 * HOP {
                assert!(rig.play(size), "block {size} at {}", rig.sent);
                rig.work();
            }
            assert_eq!(rig.clean_frames, rig.sent - 2 * HOP - delay);
            assert_eq!(rig.status.missed_hops(), 0);
        }
    }
}

#[test]
fn mixed_block_sizes_stay_aligned() {
    let mut rig = Rig::new(&[]);
    for size in [1, 480, 64, 0, 441, 13, 128, 479, 300].repeat(20) {
        assert!(rig.play(size));
        rig.work();
    }
}

#[test]
fn blocks_longer_than_a_hop_fail_but_keep_their_place_in_time() {
    let mut rig = Rig::new(&[]);
    for _ in 0..50 {
        assert!(!rig.play(1_000), "needs audio from this very block");
        rig.work();
    }
    assert_eq!(rig.status.active(), ActiveCompute::Accelerator);
    // `play` checks the place in time of every frame that follows.
    while rig.sent < 60_000 {
        assert!(rig.play(128) || rig.sent < 52_000);
        rig.work();
    }
}

#[test]
fn a_reset_forgets_everything_on_its_way() {
    // How many hops the worker handles before and after the reset.
    for (before, after) in [(0, 0), (1, 0), (0, 1), (2, 1), (9, 9)] {
        for partial in [0, 1, 100, HOP - 1] {
            let mut rig = Rig::new(&[]);
            rig.run(6);
            rig.stall(1);
            rig.play(partial);
            rig.step(before);
            rig.reset();
            rig.step(after);
            assert_eq!(rig.run(20), 0, "{before} {after} {partial}");
            assert_eq!(rig.status.active(), ActiveCompute::Accelerator);
        }
    }
}

#[test]
fn many_resets_do_not_clog_the_queues() {
    let mut rig = Rig::new(&[]);
    for _ in 0..3 * QUEUE_HOPS {
        rig.run(1);
        rig.reset();
        rig.reset();
    }
    assert_eq!(rig.run(20), 0);
    for _ in 0..3 * QUEUE_HOPS {
        rig.stall(1);
        rig.reset();
    }
    rig.work();
    assert_eq!(rig.run(20), 0);
}

#[test]
fn models_must_agree_on_the_delay() {
    let (accelerator, _log) = Fake::boxed(1.0, 960, &[]);
    let (cpu, _cpu_log) = Fake::boxed(-1.0, 480, &[]);
    assert!(matches!(
        WorkerDenoiser::new(accelerator, cpu).err(),
        Some(WorkerError::DifferentDelay {
            accelerator: 960,
            cpu: 480
        })
    ));
}

/// The only test here with a real thread. It gives the worker seconds, not
/// milliseconds.
#[test]
fn a_real_thread_cleans_audio_and_stops_promptly() {
    let (accelerator, _log) = Fake::boxed(1.0, DELAY, &[]);
    let (cpu, _cpu_log) = Fake::boxed(1.0, DELAY, &[]);
    let mut denoiser = WorkerDenoiser::new(accelerator, cpu).unwrap();
    assert_eq!(denoiser.latency_frames(), 2 * HOP + DELAY);
    let start = Instant::now();
    let mut output = [0.0; HOP];
    let mut clean = 0;
    while clean < 20 && start.elapsed() < Duration::from_secs(20) {
        let ok = denoiser.process(&[0.5; HOP], &mut output).is_ok();
        clean += usize::from(ok && output == [0.5; HOP]);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(clean, 20);
    let start = Instant::now();
    drop(denoiser);
    assert!(start.elapsed() < Duration::from_secs(2));
}
