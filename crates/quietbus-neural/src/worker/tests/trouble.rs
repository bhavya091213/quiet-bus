//! Late, failing and broken models.

use super::super::engine::MAX_LATE;
use super::super::*;
use super::rig::{Act, Call, Rig, DELAY};
use crate::backend::BackendError;
use crate::status::{ActiveCompute, Fallback};

#[test]
fn a_short_stall_costs_the_late_hops_and_the_one_after() {
    let mut rig = Rig::new(&[]);
    assert_eq!(rig.run(10), 0);
    // Two results are already waiting when the stall begins.
    assert_eq!(rig.stall(5), 3);
    rig.work();
    let calls: Vec<Call> = rig.accelerator.try_iter().collect();
    let skipped = calls.iter().filter(|c| **c == Call::Skip).count();
    assert_eq!(skipped, 3, "{calls:?}");
    // The next result holds part of a skipped hop, so it is not heard.
    assert_eq!(rig.run(20), 1);
    assert_eq!(rig.status.missed_hops(), 4);
    assert_eq!(rig.status.active(), ActiveCompute::Accelerator);
    assert_eq!(rig.status.fallback(), None);
}

#[test]
fn a_result_that_comes_too_late_is_thrown_away() {
    let mut rig = Rig::new(&[]);
    rig.run(10);
    assert_eq!(rig.stall(4), 2);
    // As if the worker had started on both hops just before they were due.
    rig.shared.set_first_open(0);
    rig.step(2);
    // The other two are still in time.
    rig.work();
    assert_eq!(rig.run(20), 0);
    assert_eq!(rig.status.missed_hops(), 2);
}

#[test]
fn too_many_late_hops_move_the_model_to_the_cpu_for_good() {
    let mut rig = Rig::new(&[]);
    rig.run(10);
    assert_eq!(rig.stall(2 + MAX_LATE as usize), MAX_LATE as usize);
    let _ = rig.accelerator.try_iter().count();
    rig.work();
    assert_eq!(rig.status.active(), ActiveCompute::Cpu);
    assert_eq!(rig.status.fallback(), Some(Fallback::TooSlow));
    assert_eq!(rig.cpu.try_iter().next(), Some(Call::Reset));
    assert_eq!(rig.run(20), 1);
    assert_eq!(rig.accelerator.try_iter().count(), 0, "never used again");
}

#[test]
fn one_late_hop_less_keeps_the_accelerator() {
    let mut rig = Rig::new(&[]);
    for _ in 0..5 {
        rig.run(10);
        rig.stall(1 + MAX_LATE as usize);
        rig.work();
    }
    assert_eq!(rig.status.active(), ActiveCompute::Accelerator);
}

#[test]
fn a_full_queue_leaves_a_gap_that_is_not_heard() {
    let mut rig = Rig::new(&[]);
    rig.run(3);
    rig.stall(3 * QUEUE_HOPS);
    rig.work();
    // Two lost hops, then the first one after the gap.
    assert_eq!(rig.run(20), 3);
}

#[test]
fn a_lost_first_hop_after_a_reset_is_not_mistaken_for_silence() {
    let mut rig = Rig::new(&[]);
    rig.stall(QUEUE_HOPS);
    rig.reset();
    // The queue is still full, so these are lost.
    assert_eq!(rig.stall(3), 1);
    rig.work();
    assert_eq!(rig.run(20), 3);
    assert_eq!(rig.status.active(), ActiveCompute::Accelerator);
}

#[test]
fn an_error_or_a_bad_result_hands_over_to_the_cpu() {
    for (act, reason) in [
        (Act::Fail, Fallback::Failed(BackendError { code: -7 })),
        (Act::Nan, Fallback::BadOutput),
    ] {
        for (delay, lost) in [(0, 0), (DELAY, 1), (700, 2)] {
            let script = [Act::Clean, Act::Clean, Act::Clean, act];
            let mut rig = Rig::with(delay, &script, &[]);
            assert_eq!(rig.run(30), lost, "delay {delay}");
            assert_eq!(rig.status.missed_hops(), lost as u64);
            assert_eq!(rig.status.active(), ActiveCompute::Cpu);
            assert_eq!(rig.status.fallback(), Some(reason.clone()));
            assert_eq!(rig.accelerator.try_iter().last(), Some(Call::Process));
        }
    }
}

#[test]
fn the_cpu_model_recovers_from_a_bad_hop() {
    for act in [Act::Fail, Act::Nan] {
        let cpu = [Act::Clean, Act::Clean, Act::Clean, act];
        let mut rig = Rig::with(DELAY, &[Act::Fail], &cpu);
        // The takeover, the bad hop, and the one that would hold part of it.
        assert_eq!(rig.run(30), 3);
    }
}

#[test]
fn both_models_may_fail_on_the_same_hop() {
    let mut rig = Rig::with(DELAY, &[Act::Clean, Act::Fail], &[Act::Nan]);
    assert_eq!(rig.run(30), 2);
}
