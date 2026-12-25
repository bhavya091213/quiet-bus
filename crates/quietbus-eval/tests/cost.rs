//! Alone in its file: the counters cover the whole process, so other tests
//! running at the same time would be counted too.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use quietbus_eval::Meter;

/// Virtual machines, such as GitHub's Macs, do not count instructions.
fn is_virtual_machine() -> bool {
    let answer = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output()
        .unwrap();
    answer.stdout.trim_ascii() == b"1"
}

fn work(rounds: u64) -> (f64, f64) {
    let meter = Meter::start();
    let worker = std::thread::spawn(move || {
        (0..rounds).fold(0_u64, |sum, n| black_box(sum.wrapping_add(n)));
    });
    worker.join().unwrap();
    let cost = meter.stop();
    (cost.instructions.unwrap() as f64, cost.cpu_seconds.unwrap())
}

#[test]
fn twice_the_work_on_another_thread_costs_twice_as_much() {
    if is_virtual_machine() {
        eprintln!("skipped: a virtual machine has no instruction counter");
        return;
    }
    let (small, _) = work(50_000_000);
    let (large, seconds) = work(100_000_000);
    assert!((large / small - 2.0).abs() < 0.1, "{large} / {small}");
    // At least one instruction per round, and time that passes.
    assert!(small > 5.0e7 && seconds > 0.0);
}
